//! 当前范围框：独立于选区描边的屏幕空间虚线框。
//! 只读一个矩形与线宽，不采样场景、不写历史或导出目标；合成只在视口呈现目标发生。
use rayweft_render_device_api::Pipelines;
use wgpu as w;

/// 屏幕框（物理像素，左上原点）与墨色。`dash` 为 0 时画实线。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameStyle {
    pub rect: [f32; 4],
    pub ink: [f32; 3],
    pub width: f32,
    pub dash: f32,
    pub duty: f32,
}

impl FrameStyle {
    /// 这次绘制是否可能产生像素。
    pub fn visible(&self) -> bool {
        self.width > 0. && self.rect[2] > self.rect[0] && self.rect[3] > self.rect[1]
    }
    /// 三个 vec4：矩形、墨色与线宽、虚线周期与占空。
    pub fn uniform(&self) -> [f32; 12] {
        let (period, duty) = if self.dash > 0. {
            (self.dash, self.duty.clamp(0., 1.))
        } else {
            (1., 1.)
        };
        [
            self.rect[0],
            self.rect[1],
            self.rect[2],
            self.rect[3],
            self.ink[0],
            self.ink[1],
            self.ink[2],
            self.width,
            period,
            duty,
            0.,
            0.,
        ]
    }
}

struct Renderer {
    format: w::TextureFormat,
    pipeline: w::RenderPipeline,
    uniform: w::Buffer,
    bind: w::BindGroup,
}

impl Renderer {
    fn new(pipelines: &Pipelines, format: w::TextureFormat) -> Self {
        let device = pipelines.device();
        let shader = device.create_shader_module(w::include_wgsl!("frame.wgsl"));
        let pipeline = pipelines.build(|d, cache| {
            d.create_render_pipeline(&w::RenderPipelineDescriptor {
                label: Some("scope frame"),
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
                    compilation_options: Default::default(),
                    targets: &[Some(w::ColorTargetState {
                        format,
                        blend: Some(w::BlendState::ALPHA_BLENDING),
                        write_mask: w::ColorWrites::COLOR,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache,
            })
        });
        let uniform = device.create_buffer(&w::BufferDescriptor {
            label: Some("scope frame"),
            size: 48,
            usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("scope frame"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            format,
            pipeline,
            uniform,
            bind,
        }
    }
}

/// 视口私有的范围框资源。只在呈现目标叠加，静止累积帧不重新分配。
#[derive(Default)]
pub struct Frame {
    gpu: Option<Renderer>,
    uploaded: Option<[f32; 12]>,
}

impl Frame {
    pub fn release(&mut self) {
        self.gpu = None;
        self.uploaded = None;
    }
    pub fn draw(
        &mut self,
        pipelines: &Pipelines,
        queue: &w::Queue,
        format: w::TextureFormat,
        style: &FrameStyle,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
    ) {
        if !style.visible() {
            return;
        }
        if self.gpu.as_ref().is_none_or(|g| g.format != format) {
            self.gpu = Some(Renderer::new(pipelines, format));
            self.uploaded = None;
        }
        let gpu = self.gpu.as_mut().expect("范围框管线");
        let params = style.uniform();
        if self.uploaded != Some(params) {
            queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&params));
            self.uploaded = Some(params);
        }
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("scope frame"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: w::Operations {
                    load: w::LoadOp::Load,
                    store: w::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}
