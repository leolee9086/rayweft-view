//! 范围外对象淡化：整屏一次“可见面是否属于范围”的分类，再整屏混向底色。
//! 描边的遮挡深度只录在范围投影框内（省成本）；淡化要盖住范围外的所有对象，
//! 所以单独按整屏录制，复用同一套实例分区、材质组和预览批次，不复制几何。
//! 只写视口呈现目标，不改历史、摄影、截图或离线结果。
use super::{Camera, Partition, Raster};
use rayweft_render_device_api::Pipelines;
use rayweft_render_device_api::geometry::{Batch, geometry_layout, geometry_pipeline, shader};
use wgpu as w;

/// 一次淡化合成的视口参数。
pub struct VeilScene<'a> {
    pub pipelines: &'a Pipelines,
    pub queue: &'a w::Queue,
    pub raster: &'a dyn Raster,
    pub format: w::TextureFormat,
    pub size: [u32; 2],
    pub camera: Camera,
    pub shade: [f32; 3],
    pub fade: f32,
}

struct Renderer {
    format: w::TextureFormat,
    size: [u32; 2],
    depth: w::TextureView,
    mask: w::TextureView,
    classify: w::RenderPipeline,
    mark: w::RenderPipeline,
    composite: w::RenderPipeline,
    camera: w::Buffer,
    geometry: w::BindGroup,
    shade: w::Buffer,
    blend: w::BindGroup,
    uploaded: Option<[f32; 4]>,
}

impl Renderer {
    fn new(pipelines: &Pipelines, format: w::TextureFormat, size: [u32; 2]) -> Self {
        let d = pipelines.device();
        let view = |label, format, usage| {
            d.create_texture(&w::TextureDescriptor {
                label: Some(label),
                size: w::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
            .create_view(&Default::default())
        };
        let depth = view(
            "scope depth",
            w::TextureFormat::Depth32Float,
            w::TextureUsages::RENDER_ATTACHMENT,
        );
        let mask = view(
            "scope mask",
            w::TextureFormat::R8Unorm,
            w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::TEXTURE_BINDING,
        );
        let layout = geometry_layout(d);
        let marks = shader(d, include_str!("veil_mark.wgsl"));
        let (classify, mark) = pipelines.build(|d, cache| {
            (
                geometry_pipeline(
                    d,
                    cache,
                    &layout,
                    &marks,
                    "inside_scope",
                    Some(w::TextureFormat::R8Unorm),
                    w::CompareFunction::Greater,
                ),
                geometry_pipeline(
                    d,
                    cache,
                    &layout,
                    &marks,
                    "mark",
                    Some(w::TextureFormat::R8Unorm),
                    w::CompareFunction::Greater,
                ),
            )
        });
        let veil = d.create_shader_module(w::include_wgsl!("veil.wgsl"));
        let composite = pipelines.build(|d, cache| {
            d.create_render_pipeline(&w::RenderPipelineDescriptor {
                label: Some("scope veil"),
                layout: None,
                vertex: w::VertexState {
                    module: &veil,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(w::FragmentState {
                    module: &veil,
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
        let uniform = |size| {
            d.create_buffer(&w::BufferDescriptor {
                label: Some("scope veil"),
                size,
                usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera = uniform(64);
        let shade = uniform(16);
        let geometry = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("scope veil projection"),
            layout: &classify.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let blend = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("scope veil mask"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: w::BindingResource::TextureView(&mask),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: shade.as_entire_binding(),
                },
            ],
        });
        Self {
            format,
            size,
            depth,
            mask,
            classify,
            mark,
            composite,
            camera,
            geometry,
            shade,
            blend,
            uploaded: None,
        }
    }
}

/// 范围外对象的淡化遮罩。与选区描边分开缓存；只在整屏分类失效时重录。
#[derive(Default)]
pub struct Veil {
    parts: Vec<Partition>,
    visible: bool,
    camera: Option<Camera>,
    dirty: bool,
    gpu: Option<Renderer>,
}

impl Veil {
    /// 换入与描边相同的实例分区：front 是范围，rest 是范围外。
    pub fn replace<'a>(&mut self, meshes: impl Iterator<Item = (&'a [Batch], Vec<u32>)>) {
        self.parts.clear();
        self.parts.extend(meshes.map(|(b, s)| Partition::new(b, s)));
        // 没有范围外实例时只画框，跳过全场分类和全屏合成。
        self.visible = self.parts.iter().any(|p| !p.front.is_empty())
            && self.parts.iter().any(|p| !p.rest.is_empty());
        self.changed();
    }
    pub fn changed(&mut self) {
        self.dirty = true;
    }
    pub fn release(&mut self) {
        self.gpu = None;
    }
    pub fn clear(&mut self) {
        self.parts.clear();
        self.visible = false;
        self.release();
    }
    pub fn active(&self, fade: f32) -> bool {
        self.visible && fade > 0.
    }
    /// 整屏分类一次可见面归属，再整屏混一次。分类只在相机、范围、位姿或
    /// 可见性变化后重录；静止帧只读已有遮罩。
    pub fn draw(
        &mut self,
        scene: VeilScene<'_>,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
    ) {
        if !self.active(scene.fade) {
            return;
        }
        if self
            .gpu
            .as_ref()
            .is_none_or(|g| g.format != scene.format || g.size != scene.size)
        {
            self.gpu = Some(Renderer::new(scene.pipelines, scene.format, scene.size));
            self.camera = None;
        }
        let gpu = self.gpu.as_mut().expect("范围淡化管线");
        if self.dirty || self.camera != Some(scene.camera) {
            let vp = scene.camera.projection * scene.camera.view;
            scene
                .queue
                .write_buffer(&gpu.camera, 0, bytemuck::cast_slice(&vp.to_cols_array()));
            let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
                label: Some("scope visible surfaces"),
                color_attachments: &[Some(w::RenderPassColorAttachment {
                    view: &gpu.mask,
                    depth_slice: None,
                    resolve_target: None,
                    ops: w::Operations {
                        load: w::LoadOp::Clear(w::Color::TRANSPARENT),
                        store: w::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(w::RenderPassDepthStencilAttachment {
                    view: &gpu.depth,
                    depth_ops: Some(w::Operations {
                        load: w::LoadOp::Clear(0.),
                        store: w::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_viewport(0., 0., scene.size[0] as f32, scene.size[1] as f32, 0., 1.);
            pass.set_bind_group(0, &gpu.geometry, &[]);
            // 先记范围可见面的深度；非范围面只在更近处写遮罩，
            // 于是遮罩正好标记“这个像素的可见面不属于当前范围”。
            pass.set_pipeline(&gpu.classify);
            for (mesh, part) in self.parts.iter().enumerate() {
                scene.raster.draw_batches(&mut pass, mesh, &part.front);
            }
            pass.set_pipeline(&gpu.mark);
            for (mesh, part) in self.parts.iter().enumerate() {
                scene.raster.draw_batches(&mut pass, mesh, &part.rest);
            }
            drop(pass);
            self.dirty = false;
        }
        self.camera = Some(scene.camera);
        let shade = [
            scene.shade[0],
            scene.shade[1],
            scene.shade[2],
            scene.fade.clamp(0., 1.),
        ];
        if gpu.uploaded != Some(shade) {
            scene
                .queue
                .write_buffer(&gpu.shade, 0, bytemuck::cast_slice(&shade));
            gpu.uploaded = Some(shade);
        }
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("scope veil"),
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
        pass.set_pipeline(&gpu.composite);
        pass.set_bind_group(0, &gpu.blend, &[]);
        pass.draw(0..3, 0..1);
    }
}
