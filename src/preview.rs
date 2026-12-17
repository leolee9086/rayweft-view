//! Lightweight indexed raster path. The same device can be used by ThreeRT.
use anyhow::{Result, ensure};
use wgpu::{self as w, util::DeviceExt};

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
                let global = source
                    .get::<crate::scene::Node>(id)
                    .expect("已校验变换节点")
                    .global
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

/// 预览共享源 DDS 块，设备未启用 BC 时从文档解码结果上传，不重编码或降采样。
pub enum Albedo {
    Rgba(std::sync::Arc<image::RgbaImage>),
    Blocks {
        width: u32,
        height: u32,
        bytes: std::sync::Arc<Vec<u8>>,
        format: w::TextureFormat,
        start: usize,
        len: usize,
        asset: std::sync::Arc<crate::scene::RenderAsset>,
        index: usize,
    },
}
impl Albedo {
    pub fn from_source(
        asset: Option<&std::sync::Arc<crate::scene::RenderAsset>>,
        index: usize,
        bytes: std::sync::Arc<Vec<u8>>,
    ) -> Result<Self> {
        if let Some(asset) = asset
            && let crate::scene::RenderAsset::Decoded(_, plugins) = asset.as_ref()
            && let Some(Some(plugin)) = plugins.get(index)
            && let Some(crate::texture_plugins::BlockImage {
                size: [width, height],
                range,
                format,
            }) = (plugin.preview)(&bytes)
        {
            return Ok(Self::Blocks {
                width,
                height,
                bytes,
                format,
                start: range.start,
                len: range.len(),
                asset: asset.clone(),
                index,
            });
        }
        Ok(Self::Rgba(std::sync::Arc::new(
            crate::scene::preview_pixels(asset.map(|v| v.as_ref()), index, &bytes)?,
        )))
    }
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Rgba(i) => i.dimensions(),
            Self::Blocks { width, height, .. } => (*width, *height),
        }
    }
}
pub struct Preview {
    pipeline: w::RenderPipeline,
    camera: w::Buffer,
    group: w::BindGroup,
    sampler: w::Sampler,
    white: w::BindGroup,
}
impl Preview {
    pub fn new(device: &w::Device, queue: &w::Queue, format: w::TextureFormat) -> Self {
        let shader = device.create_shader_module(w::include_wgsl!("preview.wgsl"));
        let pipeline = device.create_render_pipeline(&w::RenderPipelineDescriptor {
            label: Some("Rayweft preview"),
            layout: None,
            vertex: w::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(w::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: w::VertexStepMode::Vertex,
                    attributes: &w::vertex_attr_array![0 => Float32x3,1 => Float32x3,2 => Float32x2],
                }),Some(w::VertexBufferLayout{array_stride:64,step_mode:w::VertexStepMode::Instance,attributes:&w::vertex_attr_array![3=>Float32x4,4=>Float32x4,5=>Float32x4,6=>Float32x4]})],
            },
            fragment: Some(w::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(w::DepthStencilState {
                format: w::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(w::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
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
        Ok(match pixels {
            Albedo::Rgba(img) => self.texture(device, queue, img),
            Albedo::Blocks {
                width,
                height,
                bytes,
                format,
                start,
                len,
                asset,
                index,
            } => {
                if device.features().contains(format.required_features()) {
                    Self::binding(
                        device,
                        queue,
                        &self.pipeline,
                        &self.sampler,
                        [*width, *height],
                        *format,
                        &bytes[*start..*start + *len],
                    )
                } else {
                    self.texture(
                        device,
                        queue,
                        &crate::scene::preview_pixels(Some(asset), *index, bytes)?,
                    )
                }
            }
        })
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
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), w::IndexFormat::Uint32);
        pass.set_vertex_buffer(1, mesh.instances.slice(..));
        for batch in &mesh.batches {
            let group = batch
                .image
                .and_then(|key| mesh.textures.get(&key))
                .unwrap_or(&self.white);
            pass.set_bind_group(1, group, &[]);
            pass.draw_indexed(batch.indices.clone(), 0, batch.instances.clone());
        }
    }
}
