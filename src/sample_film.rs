//! 逐帧在线统计。只在任务完成时回读，避免每帧 CPU 等 GPU。
//! 输入为 ThreeRT 的原生路径分量；方差衡量帧间波动，不把复用帧当独立样本。
use anyhow::{Result, ensure};
use threert_render::gpu::Gpu;
use wgpu as w;

pub struct SampleFilm {
    pipeline: w::ComputePipeline,
    moments: w::Buffer,
    // 首次读回时才申请。只有 GPU 已完成复制、CPU 已解除映射后才能再次使用。
    readback: Option<w::Buffer>,
    bytes_per_pixel: u64,
    size: [u32; 2],
    output: FilmOutput,
}
#[derive(Clone, Copy)]
enum FilmOutput {
    Mean,
    Stats { signals: bool, guides: bool },
}
impl SampleFilm {
    /// 成片只消费 RGB 均值和计数；不分配、累积或回读未使用的二阶矩。
    pub fn mean(gpu: &Gpu, size: [u32; 2]) -> Result<Self> {
        Self::create(gpu, size, FilmOutput::Mean)
    }
    pub fn with_guides(gpu: &Gpu, size: [u32; 2], signals: bool, guides: bool) -> Result<Self> {
        Self::create(gpu, size, FilmOutput::Stats { signals, guides })
    }
    fn create(gpu: &Gpu, size: [u32; 2], output: FilmOutput) -> Result<Self> {
        let d = &gpu.device;
        let (signals, guides, variance) = match output {
            FilmOutput::Mean => (false, false, false),
            FilmOutput::Stats { signals, guides } => (signals, guides, true),
        };
        // 直接从同一次光线采样读取属性；不借用末帧或经过时域混合的屏幕引导。
        let mut layers = Vec::new();
        if signals {
            layers.extend(["diffuse", "specular", "emission", "lighting"]);
        }
        if guides {
            layers.extend([
                "clamp(px.albedo.rgb,vec3<f32>(0.),vec3<f32>(1.))",
                "clamp(px.normal.xyz,vec3<f32>(-1.),vec3<f32>(1.))",
            ]);
        }
        let n = layers.len();
        let bytes_per_pixel = 16 * (1 + u64::from(variance) + n as u64);
        let moments = Self::storage(d, size, bytes_per_pixel)?;
        let shader = d.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("Welford RGB"),
            source: w::ShaderSource::Wgsl(
                r#"
struct Stats { mean: vec4<f32>, MOMENT_FIELD AOV_FIELDS }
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
    let next=prev.mean.rgb+delta/count;
    let y=vec3<f32>(0.2126,0.7152,0.0722);
    let dy=dot(radiance-next,y);
    AOV_WRITE
    film[i].mean=vec4<f32>(next,count);
    MOMENT_WRITE
}"#.replace("MOMENT_FIELD", if variance {"m2: vec4<f32>,"} else {""})
.replace("MOMENT_WRITE", if variance {"film[i].m2=vec4<f32>(prev.m2.rgb+delta*(radiance-next),prev.m2.w+dot(delta,y)*dy);"} else {""})
.replace("AOV_FIELDS",&if n>0 {format!("layers:array<vec4<f32>,{n}>,")}else{String::new()})
.replace("AOV_WRITE",if n>0 {r#"
    let layers=array<vec3<f32>,NUM>(LAYERS);
    for(var j=0u;j<NUMu;j++) {
        let old=prev.layers[j].rgb;
        // Welford 交叉矩：Cov(Y_i,Y_total) 保留负相关，四项之和是总亮度方差。
        let diff=layers[j]-old;
        film[i].layers[j]=vec4<f32>(old+diff/count,prev.layers[j].w+dot(diff,y)*dy);
    }"#}else{""}).replace("NUM",&n.to_string()).replace("LAYERS",&layers.join(",")).into(),
            ),
        });
        let pipeline = rayweft_view::device::pipelines(gpu).build(|d, cache| {
            d.create_compute_pipeline(&w::ComputePipelineDescriptor {
                label: Some("film accumulation"),
                layout: None,
                module: &shader,
                entry_point: Some("accumulate"),
                compilation_options: Default::default(),
                cache,
            })
        });
        Ok(Self {
            pipeline,
            moments,
            readback: None,
            bytes_per_pixel,
            size,
            output,
        })
    }

    fn storage(d: &w::Device, [w, h]: [u32; 2], bytes_per_pixel: u64) -> Result<w::Buffer> {
        let pixels = u64::from(w) * u64::from(h);
        ensure!(
            pixels != 0 && pixels <= d.limits().max_storage_buffer_binding_size / bytes_per_pixel,
            "样本统计尺寸为空或超出设备绑定限制"
        );
        Ok(d.create_buffer(&w::BufferDescriptor {
            label: Some("film mean/m2"),
            size: pixels * bytes_per_pixel,
            usage: w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    }

    /// 分块尺寸对照只改变缓冲。着色器从绑定长度取得像素数，管线只取决于统计通道。
    pub fn resize(&mut self, d: &w::Device, size: [u32; 2]) -> Result<()> {
        if self.size != size {
            self.moments = Self::storage(d, size, self.bytes_per_pixel)?;
            self.readback = None;
            self.size = size;
        }
        Ok(())
    }

    /// previous 是当前块或机位已经提交的有效样本数，不是交互帧号或训练帧数。
    pub fn encode(
        &self,
        d: &w::Device,
        e: &mut w::CommandEncoder,
        previous: u32,
        source: w::BindingResource<'_>,
        direct: w::BindingResource<'_>,
    ) {
        // 清空与新序列首样本写在同一个编码器里；暂停、先导和未取得输入都不会清空。
        if previous == 0 {
            e.clear_buffer(&self.moments, 0, None);
        }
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
        &mut self,
        d: &w::Device,
        q: &w::Queue,
        n: u32,
    ) -> Result<Vec<(&'static str, Vec<f32>)>> {
        let bytes = self.moments.size();
        let dst = self.readback.take().unwrap_or_else(|| {
            d.create_buffer(&w::BufferDescriptor {
                label: Some("film readback"),
                size: bytes,
                usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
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
        // 解码校验也可能失败。先让视图离开作用域并解除映射，再把结果交给调用方。
        let result = {
            let view = dst.slice(..).get_mapped_range()?;
            self.decode(&view, n)
        };
        dst.unmap();
        self.readback = Some(dst);
        result
    }

    fn decode(&self, data: &[u8], n: u32) -> Result<Vec<(&'static str, Vec<f32>)>> {
        let mut names = vec!["sample-mean"];
        let (signals, guides) = match self.output {
            FilmOutput::Mean => (false, false),
            FilmOutput::Stats { signals, guides } => {
                names.push("sample-variance");
                (signals, guides)
            }
        };
        if signals {
            names.extend(["diffuse", "specular", "emission", "direct"]);
        }
        if guides {
            names.extend(["guide-albedo", "guide-normal"]);
        }
        let stride = names.len() * 4;
        let mut out = Vec::new();
        // 直接从交错数据提取，不以颜色相减重建漫反射。
        for (channel, name) in names.iter().enumerate() {
            if channel == 1 && n < 2 {
                continue;
            }
            let mut values = Vec::with_capacity((self.size[0] * self.size[1] * 3) as usize);
            for px in bytemuck::cast_slice::<u8, f32>(data).chunks_exact(stride) {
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
        if signals && n > 1 {
            // 沿用各 vec4 的 w，不额外占用 GPU 统计缓冲。两个浮点 RGB 容器不是颜色。
            let mut dse = Vec::new();
            let mut total = Vec::new();
            for px in bytemuck::cast_slice::<u8, f32>(data).chunks_exact(stride) {
                let [d, s, e, l, v] = [11, 15, 19, 23, 7].map(|i| px[i] / (n - 1) as f32);
                let residual = v - (d + s + e + l);
                ensure!(
                    [d, s, e, l, v, residual].iter().all(|a| a.is_finite()),
                    "非有限亮度协方差"
                );
                dse.extend([d, s, e]);
                total.extend([l, v, residual]);
            }
            out.push(("cov-diffuse-specular-emission", dse));
            out.push(("cov-direct-variance-residual", total));
        }
        Ok(out)
    }
}

#[cfg(test)]
#[path = "../tests/unit/sample_film.rs"]
mod tests;
