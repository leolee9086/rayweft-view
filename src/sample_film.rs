//! 逐帧在线统计。只在任务完成时回读，避免每帧 CPU 等 GPU。
//! 输入为 ThreeRT view_sample：已做样本上限和反射重建，不把方差当独立样本标准误。
use anyhow::{Result, ensure};
use wgpu as w;

pub struct SampleFilm {
    pipeline: w::ComputePipeline,
    moments: w::Buffer,
    size: [u32; 2],
}
impl SampleFilm {
    pub fn new(d: &w::Device, size: [u32; 2]) -> Result<Self> {
        let bytes = u64::from(size[0]) * u64::from(size[1]) * 32;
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
struct Stats { mean: vec4<f32>, m2: vec4<f32> }
@group(0) @binding(0) var<storage,read> frame: array<vec4<f32>>;
@group(0) @binding(1) var<storage,read_write> film: array<Stats>;
@compute @workgroup_size(128)
fn accumulate(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if (i>=arrayLength(&film)) {return;}
    let prev=film[i];
    let count=prev.mean.w+1.;
    let delta=frame[i].rgb-prev.mean.rgb;
    let next=prev.mean.rgb+delta/count;
    film[i].mean=vec4<f32>(next,count);
    film[i].m2=vec4<f32>(prev.m2.rgb+delta*(frame[i].rgb-next),0.);
}"#
                .into(),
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
        })
    }
    pub fn encode(&self, d: &w::Device, e: &mut w::CommandEncoder, source: w::BindingResource<'_>) {
        let group = d.create_bind_group(&w::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: source,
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
    pub fn read(self, d: &w::Device, q: &w::Queue, n: u32) -> Result<(Vec<f32>, Vec<f32>)> {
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
        let mut rgb = Vec::with_capacity((bytes / 32 * 3) as usize);
        let mut variance = Vec::with_capacity(rgb.capacity());
        for px in bytemuck::cast_slice::<u8, [f32; 8]>(&view) {
            ensure!(px[3] == n as f32, "采样计数不一致");
            rgb.extend_from_slice(&px[..3]);
            variance.extend(px[4..7].iter().map(|v| *v / (n - 1) as f32));
        }
        Ok((rgb, variance))
    }
}
