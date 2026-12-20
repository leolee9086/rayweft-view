//! 深度、表面斜率和覆盖率都是视口私有资源，不写 RT 的 HDR、历史或导出目标。
use super::{
    Dirty, Partition, Preview, Scene,
    region::{Footprint, Region},
};
use crate::preview::geometry_pipeline;
use rayweft_render_device_api::Pipelines;
use wgpu as w;

pub(super) struct Renderer {
    planes: w::RenderPipeline,
    blockers: w::RenderPipeline,
    resolve: w::ComputePipeline,
    blend: w::RenderPipeline,
    camera: w::Buffer,
    params: w::Buffer,
    geometry: w::BindGroup,
    images: Option<Images>,
}
struct Images {
    size: [u32; 2],
    scale: u32,
    // 缓存图只允许在上一次求解过的区域内采样。旧位置不清空也不会留下残线。
    region: Region,
    style: Option<super::Style>,
    front: w::TextureView,
    rest: w::TextureView,
    slopes: w::TextureView,
    resolve: w::BindGroup,
    blend: w::BindGroup,
}

fn scale([w, h]: [u32; 2], limit: u32) -> u32 {
    // 四个等间距、独立深度样本。超大视口保留原生像素，限制临时附件的峰值。
    if w.max(h) <= limit / 2 && u64::from(w) * u64::from(h) <= 4096 * 2304 {
        2
    } else {
        1
    }
}

impl Renderer {
    pub(super) fn new(pipelines: &Pipelines, preview: &Preview, format: w::TextureFormat) -> Self {
        let d = pipelines.device();
        let solve = d.create_shader_module(w::include_wgsl!("resolve.wgsl"));
        let compose = d.create_shader_module(w::include_wgsl!("blend.wgsl"));
        let (planes, blockers, resolve, blend) = pipelines.build(|d, cache| {
            let raster = |fs, target| {
                geometry_pipeline(
                    d,
                    cache,
                    &preview.layout,
                    &preview.shader,
                    fs,
                    target,
                    w::CompareFunction::Greater,
                )
            };
            (
                raster("plane", Some(w::TextureFormat::Rg16Float)),
                raster("blocker", None),
                d.create_compute_pipeline(&w::ComputePipelineDescriptor {
                    label: Some("selection: resolve visible crossings"),
                    layout: None,
                    module: &solve,
                    entry_point: Some("resolve"),
                    compilation_options: Default::default(),
                    cache,
                }),
                d.create_render_pipeline(&w::RenderPipelineDescriptor {
                    label: Some("selection: composite"),
                    layout: None,
                    vertex: w::VertexState {
                        module: &compose,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(w::FragmentState {
                        module: &compose,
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
                }),
            )
        });
        let uniform = |size| {
            d.create_buffer(&w::BufferDescriptor {
                label: Some("selection"),
                size,
                usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera = uniform(64);
        let params = uniform(48);
        let geometry = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("selection projection"),
            layout: &planes.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        Self {
            planes,
            blockers,
            resolve,
            blend,
            camera,
            params,
            geometry,
            images: None,
        }
    }
    pub(super) fn release(&mut self) {
        self.images = None;
    }
    fn allocate(&self, d: &w::Device, size: [u32; 2]) -> Images {
        let scale = scale(size, d.limits().max_texture_dimension_2d);
        let tex = |label, format, step, usage| {
            d.create_texture(&w::TextureDescriptor {
                label: Some(label),
                size: w::Extent3d {
                    width: size[0] * step,
                    height: size[1] * step,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format,
                usage: w::TextureUsages::TEXTURE_BINDING | usage,
                view_formats: &[],
            })
            .create_view(&Default::default())
        };
        let render = w::TextureUsages::RENDER_ATTACHMENT;
        let front = tex("selected z", w::TextureFormat::Depth32Float, scale, render);
        let rest = tex("occluder z", w::TextureFormat::Depth32Float, scale, render);
        let slopes = tex("selected dq", w::TextureFormat::Rg16Float, scale, render);
        let mask = tex(
            "stroke coverage",
            w::TextureFormat::Rgba8Unorm,
            1,
            w::TextureUsages::STORAGE_BINDING,
        );
        let bind = |layout: &w::BindGroupLayout, entries: &[w::BindGroupEntry]| {
            d.create_bind_group(&w::BindGroupDescriptor {
                label: Some("selection images"),
                layout,
                entries,
            })
        };
        let view = |binding, texture| w::BindGroupEntry {
            binding,
            resource: w::BindingResource::TextureView(texture),
        };
        let resolve = bind(
            &self.resolve.get_bind_group_layout(0),
            &[
                view(0, &front),
                view(1, &rest),
                view(2, &slopes),
                w::BindGroupEntry {
                    binding: 3,
                    resource: self.params.as_entire_binding(),
                },
                view(4, &mask),
            ],
        );
        let blend = bind(&self.blend.get_bind_group_layout(0), &[view(0, &mask)]);
        Images {
            size,
            scale,
            region: Region::default(),
            style: None,
            front,
            rest,
            slopes,
            resolve,
            blend,
        }
    }
    pub(super) fn encode(
        &mut self,
        scene: &Scene,
        parts: &[Partition],
        footprint: &Footprint,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        mut dirty: Dirty,
    ) {
        let size = scene.size;
        if self.images.as_ref().is_none_or(|im| im.size != size) {
            self.images = Some(self.allocate(scene.pipelines.device(), size));
            dirty = Dirty::BOTH;
        }
        let im = self.images.as_mut().unwrap();
        let resolve = dirty.front || dirty.rest || im.style != Some(scene.style);
        if resolve {
            im.style = Some(scene.style);
            // 反向 Z：深度在远处仍保留相对精度。还原仿射的 1/w 只需加回常量。
            let (near, far) = scene.camera.planes();
            let fov = scene.camera.vertical_fov().to_radians();
            let projection =
                glam::Mat4::perspective_rh(fov, size[0] as f32 / size[1] as f32, far, near);
            let vp = projection * scene.camera.world_matrix().inverse();
            im.region = footprint.project(vp, size);
            scene
                .queue
                .write_buffer(&self.camera, 0, bytemuck::cast_slice(&vp.to_cols_array()));
            let style = scene.style;
            let scale = im.scale as f32;
            let focal = 0.5 * size[1] as f32 * scale * projection.y_axis.y;
            let params = [
                near / (far - near),
                focal,
                style.angle.to_radians().cos(),
                scale,
                style.contour.clamp(0., 3.),
                style.crease.clamp(0., 3.),
                style.contour_opacity,
                style.crease_opacity,
                im.region.origin[0] as f32,
                im.region.origin[1] as f32,
                0.,
                0.,
            ];
            scene
                .queue
                .write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
            for (selected, changed) in [(false, dirty.rest), (true, dirty.front)] {
                if !changed {
                    continue;
                }
                let attachments = [Some(w::RenderPassColorAttachment {
                    view: &im.slopes,
                    resolve_target: None,
                    depth_slice: None,
                    ops: w::Operations {
                        load: w::LoadOp::Clear(w::Color::TRANSPARENT),
                        store: w::StoreOp::Store,
                    },
                })];
                let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
                    label: Some(if selected {
                        "selected planes"
                    } else {
                        "selection blockers"
                    }),
                    color_attachments: if selected { &attachments } else { &[] },
                    depth_stencil_attachment: Some(w::RenderPassDepthStencilAttachment {
                        view: if selected { &im.front } else { &im.rest },
                        depth_ops: Some(w::Operations {
                            load: w::LoadOp::Clear(0.),
                            store: w::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(if selected {
                    &self.planes
                } else {
                    &self.blockers
                });
                pass.set_bind_group(0, &self.geometry, &[]);
                for (mesh, part) in scene.meshes.iter().zip(parts) {
                    scene.preview.draw_batches(
                        &mut pass,
                        mesh,
                        if selected { &part.front } else { &part.rest },
                    );
                }
            }
        }
        // 即使选区离屏，也提交变动的遮挡层。它可能在选区回到屏内时被复用。
        let [width, height] = im.region.size;
        if width == 0 {
            return;
        }
        if resolve {
            let mut pass = encoder.begin_compute_pass(&w::ComputePassDescriptor {
                label: Some("selection lines"),
                ..Default::default()
            });
            pass.set_pipeline(&self.resolve);
            pass.set_bind_group(0, &im.resolve, &[]);
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("selection overlay"),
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
        let [x, y] = im.region.origin;
        pass.set_scissor_rect(x, y, width, height);
        pass.set_pipeline(&self.blend);
        pass.set_bind_group(0, &im.blend, &[]);
        pass.draw(0..3, 0..1);
    }
}
