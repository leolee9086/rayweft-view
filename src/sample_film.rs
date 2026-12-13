//! 逐帧在线统计。只在任务完成时回读，避免每帧 CPU 等 GPU。
//! 输入为 ThreeRT 的原生路径分量；方差衡量帧间波动，不把复用帧当独立样本。
use anyhow::{Result, ensure};
use wgpu as w;

pub struct SampleFilm {
    pipeline: w::ComputePipeline,
    moments: w::Buffer,
    size: [u32; 2],
    signals: bool,
}
impl SampleFilm {
    pub fn new(d: &w::Device, size: [u32; 2], signals: bool) -> Result<Self> {
        let bytes = u64::from(size[0]) * u64::from(size[1]) * if signals { 96 } else { 32 };
        ensure!(
            bytes <= d.limits().max_storage_buffer_binding_size,
            "样本统计超出设备绑定限制"
        );
        let moments = d.create_buffer(&w::BufferDescriptor {
            label: Some("film mean/m2"),
            size: bytes,
            usage: w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let shader = d.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("Welford RGB"),
            source: w::ShaderSource::Wgsl(
                r#"
struct Stats { mean: vec4<f32>, m2: vec4<f32>, AOV_FIELDS }
// 与 ThreeRT records.wgsl 中 Pixel 保持一致。仅绑定原生一帧一采样的网格。
struct Pixel { diffuse:vec4<f32>, albedo:vec4<f32>, normal:vec4<f32>, emission:vec4<f32>, specular:vec4<f32> }
@group(0) @binding(0) var<storage,read> frame: array<Pixel>;
@group(0) @binding(2) var<storage,read> direct: array<vec4<f32>>;
@group(0) @binding(1) var<storage,read_write> film: array<Stats>;
@compute @workgroup_size(128)
fn accumulate(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if (i>=arrayLength(&film)) {return;}
    let prev=film[i];
    let count=prev.mean.w+1.;
    let px=frame[i];
    let tr=clamp(fract(px.normal.w)*2.,0.,1.);
    let diffuse=px.diffuse.rgb*tr;
    let specular=px.specular.rgb*tr;
    let emission=px.emission.rgb;
    // 分离的直射已乘相机介质，不能再次衰减。
    let lighting=direct[i].rgb;
    let radiance=diffuse+specular+emission+lighting;
    let delta=radiance-prev.mean.rgb;
    AOV_WRITE
    let next=prev.mean.rgb+delta/count;
    film[i].mean=vec4<f32>(next,count);
    film[i].m2=vec4<f32>(prev.m2.rgb+delta*(radiance-next),0.);
}"#.replace("AOV_FIELDS",if signals {"layers:array<vec4<f32>,4>,"}else{""})
.replace("AOV_WRITE",if signals {r#"
    let layers=array<vec3<f32>,4>(diffuse,specular,emission,lighting);
    for(var j=0u;j<4u;j++) {
        let old=prev.layers[j].rgb;
        film[i].layers[j]=vec4<f32>(old+(layers[j]-old)/count,0.);
    }"#}else{""}).into(),
            ),
        });
        let pipeline = d.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("film accumulation"),
            layout: None,
            module: &shader,
            entry_point: Some("accumulate"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            pipeline,
            moments,
            size,
            signals,
        })
    }
    pub fn encode(
        &self,
        d: &w::Device,
        e: &mut w::CommandEncoder,
        source: w::BindingResource<'_>,
        direct: w::BindingResource<'_>,
    ) {
        let group = d.create_bind_group(&w::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: source,
                },
                w::BindGroupEntry {
                    binding: 2,
                    resource: direct,
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: self.moments.as_entire_binding(),
                },
            ],
        });
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups((self.size[0] * self.size[1]).div_ceil(128), 1, 1);
    }
    pub fn read(
        &self,
        d: &w::Device,
        q: &w::Queue,
        n: u32,
    ) -> Result<Vec<(&'static str, Vec<f32>)>> {
        let bytes = self.moments.size();
        let dst = d.create_buffer(&w::BufferDescriptor {
            label: None,
            size: bytes,
            usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut e = d.create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(&self.moments, 0, &dst, 0, bytes);
        q.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        dst.slice(..).map_async(w::MapMode::Read, move |s| {
            let _ = tx.send(s);
        });
        d.poll(w::PollType::wait_indefinitely())?;
        rx.recv()??;
        let view = dst.slice(..).get_mapped_range()?;
        let stride = if self.signals { 24 } else { 8 };
        let mut out = Vec::new();
        // 直接从交错数据提取，不以颜色相减重建漫反射。
        for (channel, name) in [
            "sample-mean",
            "sample-variance",
            "diffuse",
            "specular",
            "emission",
            "direct",
        ]
        .iter()
        .enumerate()
        .take(stride / 4)
        {
            if channel == 1 && n < 2 {
                continue;
            }
            let mut values = Vec::with_capacity((self.size[0] * self.size[1] * 3) as usize);
            for px in bytemuck::cast_slice::<u8, f32>(&view).chunks_exact(stride) {
                ensure!(px[3] == n as f32, "采样计数不一致");
                let rgb = &px[channel * 4..channel * 4 + 3];
                ensure!(rgb.iter().all(|v| v.is_finite()), "非有限光照分量");
                if channel == 1 {
                    values.extend(rgb.iter().map(|v| *v / (n - 1) as f32));
                } else {
                    values.extend_from_slice(rgb);
                }
            }
            out.push((*name, values));
        }
        Ok(out)
    }
}
