//! 深度、表面斜率和覆盖率都是视口私有资源，不写 RT 的 HDR、历史或导出目标。
use super::{
    Dirty, Scene, Selection,
    region::{Footprint, Region},
};
use rayweft_render_device_api::Pipelines;
use rayweft_render_device_api::geometry::{geometry_layout, geometry_pipeline, shader};
use wgpu as w;

pub(super) struct Renderer {
    pub(super) format: w::TextureFormat,
    pub(super) recordings: [u64; 3],
    planes: w::RenderPipeline,
    blockers: w::RenderPipeline,
    resolve: w::ComputePipeline,
    simplify: w::RenderPipeline,
    linear: w::Sampler,
    blend: w::RenderPipeline,
    camera: w::Buffer,
    params: w::Buffer,
    tint: w::Buffer,
    ink: Option<super::Ink>,
    geometry: w::BindGroup,
    images: Option<Images>,
}
struct Images {
    size: [u32; 2],
    tile: Region,
    scale: u32,
    // 缓存图只允许在上一次求解过的区域内采样。旧位置不清空也不会留下残线。
    region: Region,
    style: Option<super::Style>,
    front: w::TextureView,
    rest: Option<w::TextureView>,
    slopes: w::TextureView,
    resolve: w::BindGroup,
    simplify: w::BindGroup,
    mask: w::TextureView,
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

// 硬件光栅变换的平移即使为整数也会改变插值舍入。固定 (0,0) 原点，
// 只裁右边和下边；左上空白由 scissor 剔除。扩容预留余量，缩到一半才回收。
fn tile(view: [u32; 2], region: Region, previous: Option<Region>) -> Region {
    let mut tile = Region::default();
    for (i, extent) in view.into_iter().enumerate() {
        let end = (region.origin[i] + region.size[i] + 2).min(extent);
        let old = previous.unwrap_or_default();
        let span = old.size[i];
        tile.size[i] = if (end..=end.saturating_mul(2).max(128)).contains(&span) {
            span
        } else {
            (end + (end / 8).clamp(32, 128))
                .next_multiple_of(64)
                .min(extent)
        };
        // 缓存比当前笔触多出约 1/8 屏拖动余量，减少静止遮挡层重录。
        let lo = region.origin[i].saturating_sub(2);
        let margin = extent / 8;
        tile.origin[i] = if old.size[i] == tile.size[i]
            && old.origin[i] <= lo
            && lo - old.origin[i] <= margin * 2
        {
            old.origin[i]
        } else {
            lo.saturating_sub(margin)
        };
    }
    tile
}

fn image_bytes(size: [u32; 2], scale: u32, blockers: bool) -> u64 {
    u64::from(size[0])
        * u64::from(size[1])
        // 常规/细芯候选 RGBA8，加静帧只读的最终覆盖 RG8。
        * u64::from(6 + scale * scale * if blockers { 12 } else { 8 })
}

impl Renderer {
    pub(super) fn new(pipelines: &Pipelines, format: w::TextureFormat) -> Self {
        let d = pipelines.device();
        let solve = d.create_shader_module(w::include_wgsl!("resolve.wgsl"));
        let detail = d.create_shader_module(w::include_wgsl!("symbol.wgsl"));
        let linear = d.create_sampler(&w::SamplerDescriptor {
            mag_filter: w::FilterMode::Linear,
            min_filter: w::FilterMode::Linear,
            ..Default::default()
        });
        let compose = d.create_shader_module(w::include_wgsl!("blend.wgsl"));
        let layout = geometry_layout(d);
        let shader = shader(d, include_str!("planes.wgsl"));
        let (planes, blockers, resolve, simplify, blend) = pipelines.build(|d, cache| {
            let raster = |fs, target| {
                geometry_pipeline(
                    d,
                    cache,
                    &layout,
                    &shader,
                    fs,
                    target,
                    w::CompareFunction::Greater,
                )
            };
            let screen = |label, module, fragment, format, blend| {
                d.create_render_pipeline(&w::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: None,
                    vertex: w::VertexState {
                        module: &compose,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(w::FragmentState {
                        module,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[Some(w::ColorTargetState {
                            format,
                            blend,
                            write_mask: w::ColorWrites::COLOR,
                        })],
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache,
                })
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
                screen(
                    "selection: simplify",
                    &detail,
                    "simplify",
                    w::TextureFormat::Rg8Unorm,
                    None,
                ),
                screen(
                    "selection: composite",
                    &compose,
                    "fs",
                    format,
                    Some(w::BlendState::ALPHA_BLENDING),
                ),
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
        let params = uniform(64);
        let geometry = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("selection projection"),
            layout: &planes.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        Self {
            format,
            tint: uniform(16),
            ink: None,
            planes,
            blockers,
            resolve,
            simplify,
            linear,
            blend,
            camera,
            params,
            geometry,
            images: None,
            recordings: [0; 3],
        }
    }
    pub(super) fn release(&mut self) {
        self.images = None;
    }
    pub(super) fn bytes(&self) -> u64 {
        self.images.as_ref().map_or(0, |im| {
            image_bytes(im.tile.size, im.scale, im.rest.is_some())
        })
    }
    fn allocate(&self, d: &w::Device, size: [u32; 2], tile: Region, blockers: bool) -> Images {
        let scale = scale(size, d.limits().max_texture_dimension_2d);
        let tex = |label, format, step, usage| {
            d.create_texture(&w::TextureDescriptor {
                label: Some(label),
                size: w::Extent3d {
                    width: tile.size[0] * step,
                    height: tile.size[1] * step,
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
        let rest =
            blockers.then(|| tex("occluder z", w::TextureFormat::Depth32Float, scale, render));
        let slopes = tex("selected dq", w::TextureFormat::Rg16Float, scale, render);
        let strokes = tex(
            "visible strokes",
            w::TextureFormat::Rgba8Unorm,
            1,
            w::TextureUsages::STORAGE_BINDING,
        );
        let mask = tex("stroke coverage", w::TextureFormat::Rg8Unorm, 1, render);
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
        let params = |binding| w::BindGroupEntry {
            binding,
            resource: self.params.as_entire_binding(),
        };
        let resolve = bind(
            &self.resolve.get_bind_group_layout(0),
            &[
                view(0, &front),
                view(1, rest.as_ref().unwrap_or(&front)),
                view(2, &slopes),
                params(3),
                view(4, &strokes),
            ],
        );
        let simplify = bind(
            &self.simplify.get_bind_group_layout(0),
            &[
                view(0, &strokes),
                w::BindGroupEntry {
                    binding: 1,
                    resource: w::BindingResource::Sampler(&self.linear),
                },
                params(2),
            ],
        );
        let blend = bind(
            &self.blend.get_bind_group_layout(0),
            &[
                view(0, &mask),
                w::BindGroupEntry {
                    binding: 1,
                    resource: self.tint.as_entire_binding(),
                },
            ],
        );
        Images {
            size,
            tile,
            scale,
            region: Region::default(),
            style: None,
            front,
            rest,
            slopes,
            resolve,
            simplify,
            mask,
            blend,
        }
    }
    pub(super) fn encode(
        &mut self,
        scene: &Scene,
        selection: &Selection,
        footprint: &Footprint,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        mut dirty: Dirty,
    ) {
        // 色彩只参与最终混合。只有从普通选区切到严格遮挡的提示时才需要重解笔触。
        let ink = scene.style.ink;
        if self.ink != Some(ink) {
            let [r, g, b] = ink.linear_rgb();
            scene.queue.write_buffer(
                &self.tint,
                0,
                bytemuck::cast_slice(&[r, g, b, f32::from(ink != super::Ink::Selection)]),
            );
            self.ink = Some(ink);
        }
        let parts = &selection.parts;
        let blockers = selection.blockers;
        // 同一深度策略共用缓存键：三种提示之间只换色；没有遮挡层时四种均可复用。
        let style = super::Style {
            ink: if blockers && ink != super::Ink::Selection {
                super::Ink::Candidate
            } else {
                super::Ink::Selection
            },
            ..scene.style
        };
        let size = scene.size;
        let old = self
            .images
            .as_ref()
            .filter(|im| im.size == size && blockers == im.rest.is_some());
        let resolve = dirty.front || dirty.rest || old.is_none_or(|im| im.style != Some(style));
        if resolve {
            let super::Camera { view, projection } = scene.camera;
            let vp = projection * view;
            let region = footprint.project(vp, size);
            if region.size[0] == 0 {
                self.release();
                return;
            }
            let tile = tile(size, region, old.map(|im| im.tile));
            // 之前裁去的遮挡区域没有有效深度，窗口移动到新范围时必须重录两层。
            if old.is_none_or(|im| im.tile != tile) {
                dirty = Dirty::BOTH;
            }
            if old.is_none_or(|im| im.tile.size != tile.size) {
                self.images = Some(self.allocate(scene.pipelines.device(), size, tile, blockers));
            }
            let im = self.images.as_mut().unwrap();
            im.tile = tile;
            im.region = region;
            im.style = Some(style);
            scene
                .queue
                .write_buffer(&self.camera, 0, bytemuck::cast_slice(&vp.to_cols_array()));
            let scale = im.scale as f32;
            let focal = 0.5 * size[1] as f32 * scale * projection.y_axis.y;
            let params = [
                // 前四个数供交点与分级共用，防止平移后读到上次工作窗的残线。
                region.origin[0] as f32,
                region.origin[1] as f32,
                (region.origin[0] + region.size[0]) as f32,
                (region.origin[1] + region.size[1]) as f32,
                focal,
                style.angle.to_radians().cos(),
                scale,
                if blockers { 1. } else { 0. },
                style.contour.clamp(0., 3.),
                style.crease.clamp(0., 3.),
                style.contour_opacity,
                style.crease_opacity,
                size[0] as f32,
                size[1] as f32,
                // 只衰减被其它对象遮住的选区线，复用原来对齐用的参数槽。
                if style.ink == super::Ink::Selection {
                    0.58
                } else {
                    0.
                },
                0.,
            ];
            scene
                .queue
                .write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
            for (selected, changed) in [(false, dirty.rest), (true, dirty.front)] {
                if !changed || (!selected && !blockers) {
                    continue;
                }
                self.recordings[usize::from(!selected)] += 1;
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
                        view: if selected {
                            &im.front
                        } else {
                            im.rest.as_ref().unwrap()
                        },
                        depth_ops: Some(w::Operations {
                            load: w::LoadOp::Clear(0.),
                            store: w::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_scissor_rect(
                    tile.origin[0] * im.scale,
                    tile.origin[1] * im.scale,
                    (tile.size[0] - tile.origin[0]) * im.scale,
                    (tile.size[1] - tile.origin[1]) * im.scale,
                );
                pass.set_viewport(
                    0.,
                    0.,
                    size[0] as f32 * scale,
                    size[1] as f32 * scale,
                    0.,
                    1.,
                );
                pass.set_pipeline(if selected {
                    &self.planes
                } else {
                    &self.blockers
                });
                pass.set_bind_group(0, &self.geometry, &[]);
                for (mesh, part) in parts.iter().enumerate() {
                    scene.raster.draw_batches(
                        &mut pass,
                        mesh,
                        if selected { &part.front } else { &part.rest },
                    );
                }
            }
        }
        let im = self.images.as_ref().unwrap();
        let [width, height] = im.region.size;
        if resolve {
            self.recordings[2] += 1;
            let mut pass = encoder.begin_compute_pass(&w::ComputePassDescriptor {
                label: Some("selection lines"),
                ..Default::default()
            });
            pass.set_pipeline(&self.resolve);
            pass.set_bind_group(0, &im.resolve, &[]);
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            drop(pass);
            // 笔触跨工作组统计；硬件在独立通道间保证读取的都是这次完整写入的交点。
            screen_pass(
                encoder,
                &im.mask,
                im.region,
                &self.simplify,
                &im.simplify,
                w::LoadOp::Clear(w::Color::TRANSPARENT),
            );
        }
        screen_pass(
            encoder,
            color,
            im.region,
            &self.blend,
            &im.blend,
            w::LoadOp::Load,
        );
    }
}

fn screen_pass(
    encoder: &mut w::CommandEncoder,
    color: &w::TextureView,
    region: Region,
    pipeline: &w::RenderPipeline,
    inputs: &w::BindGroup,
    load: w::LoadOp<w::Color>,
) {
    let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
        label: Some("selection screen"),
        color_attachments: &[Some(w::RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: w::Operations {
                load,
                store: w::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    let [x, y] = region.origin;
    let [width, height] = region.size;
    pass.set_scissor_rect(x, y, width, height);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, inputs, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tile_reuses_occlusion_and_preserves_guard() {
        let view = [1921, 1081];
        let mut last = None;
        let mut changes = 0;
        for x in (0..1912).step_by(8) {
            let r = Region {
                origin: [x, 0],
                size: [8, 80],
            };
            let t = tile(view, r, last);
            assert!(t.origin[0] <= x.saturating_sub(2));
            assert!(t.size[0] >= (x + 10).min(view[0]));
            assert!(t.size[0] <= view[0]);
            if last != Some(t) {
                changes += 1;
            }
            last = Some(t);
        }
        assert!(changes < 90);
        assert_eq!(image_bytes([3840, 2160], 2, false), 3840 * 2160 * 38);
        assert_eq!(image_bytes([1920, 1080], 2, true), 1920 * 1080 * 54);
        assert_eq!(image_bytes([5000, 3000], 1, true), 5000 * 3000 * 18);
    }
}
