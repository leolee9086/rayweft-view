//! 仅在启用增强时建立固定纹理。尺寸不变时沿用 VkImage，供上游缓存二级命令缓冲。
use wgpu as w;

pub struct Images {
    pub hdr: w::Texture,
    pub motion: w::Texture,
    pub output: w::Texture,
    hdr_view: w::TextureView,
    motion_view: w::TextureView,
    // 每个输出像素只保留天空、表面、不可复用三种状态。两帧交替，避免同帧读写竞争。
    coverage: [w::TextureView; 2],
    previous: usize,
    params: w::Buffer,
    pipeline: w::ComputePipeline,
}
impl Images {
    pub fn new(
        device: &w::Device,
        cache: Option<&w::PipelineCache>,
        [width, height]: [u32; 2],
    ) -> Self {
        let texture = |label, format, usage| {
            device.create_texture(&w::TextureDescriptor {
                label: Some(label),
                size: w::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format,
                usage: w::TextureUsages::TEXTURE_BINDING | usage,
                view_formats: &[],
            })
        };
        let storage = w::TextureUsages::STORAGE_BINDING;
        let hdr = texture(
            "NR HDR",
            w::TextureFormat::Rgba16Float,
            storage | w::TextureUsages::COPY_SRC,
        );
        let motion = texture(
            "NR velocity",
            w::TextureFormat::Rgba32Uint,
            storage | w::TextureUsages::COPY_SRC,
        );
        let coverage = std::array::from_fn(|_| {
            texture("NR coverage", w::TextureFormat::R32Uint, storage)
                .create_view(&Default::default())
        });
        let output = texture(
            "NR output",
            w::TextureFormat::Rgba8Unorm,
            w::TextureUsages::COPY_DST | w::TextureUsages::RENDER_ATTACHMENT,
        );
        let hdr_view = hdr.create_view(&Default::default());
        let motion_view = motion.create_view(&Default::default());
        let params = device.create_buffer(&w::BufferDescriptor {
            label: Some("NR dimensions"),
            size: 32,
            usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("NR pack"),
            source: w::ShaderSource::Wgsl(include_str!("inputs.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("NR pack"),
            module: &module,
            layout: None,
            entry_point: Some("pack"),
            compilation_options: Default::default(),
            cache,
        });
        Self {
            hdr,
            motion,
            output,
            hdr_view,
            motion_view,
            coverage,
            previous: 0,
            params,
            pipeline,
        }
    }
    /// HAL 的外部写入对 wgpu 初始化追踪器不可见。每次创建纹理时只清一次，
    /// 防止首次采样时的延迟清零覆盖由原生 Vulkan 写入的像素。
    pub fn initialize_output(&self, e: &mut w::CommandEncoder) {
        let view = self.output.create_view(&Default::default());
        let _clear = e.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("NR initialize output"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: w::Operations {
                    load: w::LoadOp::Clear(w::Color::BLACK),
                    store: w::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    pub fn encode(
        &mut self,
        device: &w::Device,
        queue: &w::Queue,
        encoder: &mut w::CommandEncoder,
        source: Sources<'_>,
        reset: bool,
    ) -> anyhow::Result<()> {
        use rayweft_render_device_api::Guide;
        let (guide, still) = match source.guide {
            Guide::Motion(buffer) => (buffer, 0),
            Guide::FirstDistance(buffer) => (buffer, 1),
            Guide::None => anyhow::bail!("NR 需要动态重投影或静帧首击引导"),
        };
        let (w, h) = (self.hdr.width(), self.hdr.height());
        let [tw, th] = source.trace_size;
        let values = [
            w,
            h,
            tw,
            th,
            source.exposure.to_bits(),
            source.automatic as u32,
            reset as u32,
            still,
        ];
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&values));
        let bindings = [
            self.params.as_entire_binding(),
            source.radiance,
            guide,
            source.auto_exposure,
            w::BindingResource::TextureView(&self.hdr_view),
            w::BindingResource::TextureView(&self.motion_view),
            w::BindingResource::TextureView(&self.coverage[self.previous]),
            w::BindingResource::TextureView(&self.coverage[1 - self.previous]),
        ];
        let mut index = 0;
        let entries = bindings.map(|resource| {
            let binding = index;
            index += 1;
            w::BindGroupEntry { binding, resource }
        });
        let group = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("NR inputs"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        {
            let mut pass = encoder.begin_compute_pass(&w::ComputePassDescriptor {
                label: Some("NR inputs"),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.previous = 1 - self.previous;
        encoder.transition_resources(
            std::iter::empty(),
            [&self.hdr, &self.motion, &self.output]
                .into_iter()
                .map(|texture| w::TextureTransition {
                    texture,
                    selector: None,
                    state: w::TextureUses::RESOURCE,
                }),
        );
        Ok(())
    }
}
use rayweft_render_device_api::Sources;
