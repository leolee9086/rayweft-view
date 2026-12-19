//! Lightweight indexed raster path. The same device can be used by ThreeRT.
use anyhow::{Result, ensure};
use wgpu::{self as w, util::DeviceExt};

pub mod outline;

pub use crate::extract::Vertex;
use crate::extract::{Batch, RasterData};
pub struct Mesh {
    vertices: w::Buffer,
    indices: w::Buffer,
    instances: w::Buffer,
    slots: std::collections::HashMap<bevy_ecs::entity::Entity, (usize, [[f32; 4]; 4])>,
    batches: Vec<Batch>,
    pub textures: std::collections::HashMap<usize, w::BindGroup>,
}
impl Mesh {
    pub fn upload(device: &w::Device, vertices: &[Vertex], indices: &[u32]) -> Result<Self> {
        Self::upload_parts(
            device,
            vertices,
            indices,
            &[glam::Mat4::IDENTITY.to_cols_array_2d()],
            vec![Batch {
                indices: 0..u32::try_from(indices.len())?,
                instances: 0..1,
                image: None,
            }],
        )
    }
    pub fn from_snapshot(device: &w::Device, data: &RasterData) -> Result<Self> {
        ensure!(
            data.entities.len() == data.transforms.len(),
            "实例映射与矩阵数量不符"
        );
        let mut mesh = Self::upload_parts(
            device,
            &data.vertices,
            &data.indices,
            &data.transforms,
            data.batches.clone(),
        )?;
        mesh.slots = data
            .entities
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, (i, data.transforms[i])))
            .collect();
        Ok(mesh)
    }
    /// 新批次仍使用本地贴图表，只把实例槽关联到目标文档。
    pub fn rekey(
        &mut self,
        ids: &std::collections::HashMap<bevy_ecs::entity::Entity, bevy_ecs::entity::Entity>,
    ) {
        self.slots = self.slots.drain().map(|(e, s)| (ids[&e], s)).collect();
    }
    /// 只上传变更实例。按原始批次槽位排序，连续区间合并为一次写入。
    pub fn update_instances(
        &self,
        queue: &w::Queue,
        source: &bevy_ecs::world::World,
        ids: &[bevy_ecs::entity::Entity],
        mut changed: impl FnMut(bevy_ecs::entity::Entity, bool),
    ) -> usize {
        let mut writes = Vec::new();
        for &id in ids {
            if let Some(&(slot, initial)) = self.slots.get(&id) {
                // 齐次坐标 w=0 标识被移出的槽位，恢复时直接上传节点的原矩阵。
                let global = source
                    .get::<crate::scene::Node>(id)
                    .map_or(glam::Mat4::ZERO, |n| n.global)
                    .to_cols_array_2d();
                changed(id, initial != global);
                writes.push((slot, global));
            }
        }
        writes.sort_unstable_by_key(|p| p.0);
        let mut data = Vec::new();
        for run in writes.chunk_by(|a, b| a.0 + 1 == b.0) {
            data.clear();
            data.extend(run.iter().map(|p| p.1));
            queue.write_buffer(
                &self.instances,
                (run[0].0 * std::mem::size_of::<glam::Mat4>()) as u64,
                bytemuck::cast_slice(&data),
            );
        }
        writes.len()
    }
    fn upload_parts(
        device: &w::Device,
        vertices: &[Vertex],
        indices: &[u32],
        instances: &[[[f32; 4]; 4]],
        batches: Vec<Batch>,
    ) -> Result<Self> {
        ensure!(
            !indices.is_empty() && indices.len().is_multiple_of(3),
            "expected indexed triangles"
        );
        ensure!(
            indices.iter().all(|&i| (i as usize) < vertices.len()),
            "vertex index out of bounds"
        );

        let upload = |label, contents: &[u8], usage| -> Result<w::Buffer> {
            ensure!(
                contents.len() as u64 <= device.limits().max_buffer_size,
                "mesh exceeds GPU buffer limit"
            );
            Ok(device.create_buffer_init(&w::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            }))
        };
        Ok(Self {
            vertices: upload(
                "positions and colors",
                bytemuck::cast_slice(vertices),
                w::BufferUsages::VERTEX,
            )?,
            indices: upload(
                "triangle indices",
                bytemuck::cast_slice(indices),
                w::BufferUsages::INDEX,
            )?,
            batches,
            instances: upload(
                "instance transforms",
                bytemuck::cast_slice(instances),
                w::BufferUsages::VERTEX | w::BufferUsages::COPY_DST,
            )?,
            slots: Default::default(),
            textures: Default::default(),
        })
    }
}

pub use crate::texture::Texture as Albedo;

// 自动推导的绑定组只属于单条管线。预览和选区取样必须共用原图，
// 显式指定同一布局，避免选择一次再上传一份贴图。
fn geometry_layout(device: &w::Device) -> w::PipelineLayout {
    let entry = |binding, visibility, ty| w::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    let group = |entries: &[w::BindGroupLayoutEntry]| {
        device.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
            label: Some("geometry"),
            entries,
        })
    };
    let vs = w::ShaderStages::VERTEX;
    let fs = w::ShaderStages::FRAGMENT;
    let camera = group(&[entry(
        0,
        vs,
        w::BindingType::Buffer {
            ty: w::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )]);
    let image = group(&[
        entry(
            0,
            fs,
            w::BindingType::Texture {
                sample_type: w::TextureSampleType::Float { filterable: true },
                view_dimension: w::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            1,
            fs,
            w::BindingType::Sampler(w::SamplerBindingType::Filtering),
        ),
    ]);
    device.create_pipeline_layout(&w::PipelineLayoutDescriptor {
        label: Some("geometry"),
        bind_group_layouts: &[Some(&camera), Some(&image)],
        ..Default::default()
    })
}

fn geometry_pipeline(
    device: &w::Device,
    cache: Option<&w::PipelineCache>,
    layout: &w::PipelineLayout,
    shader: &w::ShaderModule,
    fragment: &str,
    target: Option<w::TextureFormat>,
    compare: w::CompareFunction,
) -> w::RenderPipeline {
    let targets = target.map(|f| [Some(f.into())]);
    device.create_render_pipeline(&w::RenderPipelineDescriptor {
            label: Some(fragment),
            layout: Some(layout),
            vertex: w::VertexState {
                module: shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
            buffers: &[
                Some(w::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: w::VertexStepMode::Vertex,
                    attributes: &w::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
                }),
                Some(w::VertexBufferLayout {
                    array_stride: size_of::<glam::Mat4>() as u64,
                    step_mode: w::VertexStepMode::Instance,
                    attributes: &w::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4],
                }),
            ],
            },
            fragment: Some(w::FragmentState {
                module: shader,
                entry_point: Some(fragment),
            targets: targets.as_ref().map_or(&[][..], |t| t.as_slice()),
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(w::DepthStencilState {
                format: w::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
                cache,
            })
}

pub struct Preview {
    layout: w::PipelineLayout,
    shader: w::ShaderModule,
    pipeline: w::RenderPipeline,
    camera: w::Buffer,
    group: w::BindGroup,
    sampler: w::Sampler,
    white: w::BindGroup,
}
impl Preview {
    pub fn new(
        pipelines: &rayweft_render_device_api::Pipelines,
        queue: &w::Queue,
        format: w::TextureFormat,
    ) -> Self {
        let device = pipelines.device();
        let shader = device.create_shader_module(w::include_wgsl!("preview.wgsl"));
        let layout = geometry_layout(device);
        let pipeline = pipelines.build(|device, cache| {
            geometry_pipeline(
                device,
                cache,
                &layout,
                &shader,
                "fs",
                Some(format),
                w::CompareFunction::Less,
            )
        });
        let camera = device.create_buffer(&w::BufferDescriptor {
            label: Some("preview camera"),
            size: 64,
            usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("preview"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&w::SamplerDescriptor {
            address_mode_u: w::AddressMode::Repeat,
            address_mode_v: w::AddressMode::Repeat,
            mag_filter: w::FilterMode::Linear,
            min_filter: w::FilterMode::Linear,
            ..Default::default()
        });
        let white = Self::binding(
            device,
            queue,
            &pipeline,
            &sampler,
            [1, 1],
            w::TextureFormat::Rgba8UnormSrgb,
            &[255; 4],
        );
        Self {
            layout,
            shader,
            sampler,
            white,
            pipeline,
            camera,
            group,
        }
    }
    fn binding(
        device: &w::Device,
        queue: &w::Queue,
        pipeline: &w::RenderPipeline,
        sampler: &w::Sampler,
        [width, height]: [u32; 2],
        format: w::TextureFormat,
        bytes: &[u8],
    ) -> w::BindGroup {
        let size = w::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let tex = device.create_texture(&w::TextureDescriptor {
            label: Some("glTF base color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: w::TextureDimension::D2,
            format,
            usage: w::TextureUsages::TEXTURE_BINDING | w::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            tex.as_image_copy(),
            bytes,
            w::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(
                    width.div_ceil(format.block_dimensions().0)
                        * format.block_copy_size(None).unwrap(),
                ),
                rows_per_image: None,
            },
            size,
        );
        device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("albedo"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: w::BindingResource::TextureView(
                        &tex.create_view(&Default::default()),
                    ),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: w::BindingResource::Sampler(sampler),
                },
            ],
        })
    }
    pub fn texture(
        &self,
        device: &w::Device,
        queue: &w::Queue,
        image: &image::RgbaImage,
    ) -> w::BindGroup {
        Self::binding(
            device,
            queue,
            &self.pipeline,
            &self.sampler,
            [image.width(), image.height()],
            w::TextureFormat::Rgba8UnormSrgb,
            image,
        )
    }
    pub fn albedo(
        &self,
        device: &w::Device,
        queue: &w::Queue,
        pixels: &Albedo,
    ) -> Result<w::BindGroup> {
        let (width, height) = pixels.dimensions();
        if let Some(blocks) = &pixels.blocks
            && device
                .features()
                .contains(blocks.format.required_features())
        {
            return Ok(Self::binding(
                device,
                queue,
                &self.pipeline,
                &self.sampler,
                [width, height],
                blocks.format,
                &blocks.bytes,
            ));
        }
        Ok(self.texture(device, queue, pixels.pixels()))
    }
    pub fn depth(device: &w::Device, size: w::Extent3d) -> w::TextureView {
        device
            .create_texture(&w::TextureDescriptor {
                label: Some("preview depth"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format: w::TextureFormat::Depth32Float,
                usage: w::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }
    pub fn update_camera(&self, queue: &w::Queue, matrix: glam::Mat4) {
        queue.write_buffer(
            &self.camera,
            0,
            bytemuck::cast_slice(&matrix.to_cols_array()),
        );
    }
    pub fn draw(
        &self,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        depth: &w::TextureView,
        mesh: &Mesh,
    ) {
        self.draw_all(encoder, color, depth, std::slice::from_ref(mesh));
    }
    /// 在一个深度通道内连续绘制各次导入，不重新上传旧模型。
    pub fn draw_all(
        &self,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        depth: &w::TextureView,
        meshes: &[Mesh],
    ) {
        let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("raster preview"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                depth_slice: None,
                ops: w::Operations {
                    load: w::LoadOp::Clear(w::Color {
                        r: 0.035,
                        g: 0.045,
                        b: 0.06,
                        a: 1.,
                    }),
                    store: w::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(w::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(w::Operations {
                    load: w::LoadOp::Clear(1.),
                    store: w::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        for mesh in meshes {
            self.draw_batches(&mut pass, mesh, &mesh.batches);
        }
    }
    fn draw_batches(&self, pass: &mut w::RenderPass, mesh: &Mesh, batches: &[Batch]) {
        if batches.is_empty() {
            return;
        }
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), w::IndexFormat::Uint32);
        pass.set_vertex_buffer(1, mesh.instances.slice(..));
        for batch in batches {
            let group = batch
                .image
                .and_then(|key| mesh.textures.get(&key))
                .unwrap_or(&self.white);
            pass.set_bind_group(1, group, &[]);
            pass.draw_indexed(batch.indices.clone(), 0, batch.instances.clone());
        }
    }
}
