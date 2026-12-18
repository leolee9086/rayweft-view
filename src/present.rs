//! GPU-only presentation. Rebind only when LiveCore replaces its output buffer.
use wgpu::{self as w, util::DeviceExt};
pub struct Presenter {
    pipeline: w::RenderPipeline,
    binding: Option<(w::Buffer, [u32; 4], w::BindGroup)>,
}
impl Presenter {
    pub fn new(pipelines: &rayweft_render_device_api::Pipelines, format: w::TextureFormat) -> Self {
        let device = pipelines.device();
        let shader = device.create_shader_module(w::include_wgsl!("present.wgsl"));
        let pipeline = pipelines.build(|device, cache| {
            device.create_render_pipeline(&w::RenderPipelineDescriptor {
                label: Some("Rayweft RT presentation"),
                layout: None,
                vertex: w::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(w::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache,
            })
        });
        Self {
            pipeline,
            binding: None,
        }
    }
    /// 启动期只创建管线。真实画面首次绘制后才有可供截图的绑定。
    pub fn has_frame(&self) -> bool {
        self.binding.is_some()
    }

    pub fn draw(
        &mut self,
        device: &w::Device,
        encoder: &mut w::CommandEncoder,
        output: &w::Buffer,
        width: u32,
        color: &w::TextureView,
    ) {
        let dest = color.texture().size();
        let dims = [
            width,
            (output.size() / 4 / u64::from(width)) as u32,
            dest.width,
            dest.height,
        ];
        if self
            .binding
            .as_ref()
            .is_none_or(|(old, w, _)| old != output || *w != dims)
        {
            let stride = device.create_buffer_init(&w::util::BufferInitDescriptor {
                label: Some("output stride"),
                contents: bytemuck::cast_slice(&dims),
                usage: w::BufferUsages::UNIFORM,
            });
            let group = device.create_bind_group(&w::BindGroupDescriptor {
                label: Some("RT output"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    w::BindGroupEntry {
                        binding: 0,
                        resource: output.as_entire_binding(),
                    },
                    w::BindGroupEntry {
                        binding: 1,
                        resource: stride.as_entire_binding(),
                    },
                ],
            });
            self.binding = Some((output.clone(), dims, group));
        }
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("present RT"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                depth_slice: None,
                ops: w::Operations {
                    load: w::LoadOp::Clear(w::Color::BLACK),
                    store: w::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.binding.as_ref().unwrap().2, &[]);
        pass.draw(0..3, 0..1);
    }
}
