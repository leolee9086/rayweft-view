//! 封口独立于导入批次，不参与实例变换回写。它已在双精度中裁好，不能再拿
//! GPU 单精度框面测试同一平面，否则靠近裁剪边界的片元会闪烁。
use super::{Batch, Mesh, Preview, Vertex, w};
use crate::clipping::{Visibility, section::Caps};
use anyhow::{Result, ensure};
use bevy_ecs::world::World;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct CapLayer {
    frame: Option<Frame>,
}

// 保留上一帧来源：网格贴图表中的像素地址只在来源活着时才是安全的身份。
// 绑定同时依赖创建它的设备和预览管线的布局；换管线连静帧也要重建。
struct Frame {
    source: Caps,
    pipeline: Arc<w::RenderPipeline>,
    mesh: Mesh,
}

impl CapLayer {
    pub fn sync(
        &mut self,
        world: &World,
        scope: Option<&Visibility>,
        preview: &Preview,
        device: &w::Device,
        queue: &w::Queue,
    ) -> Result<()> {
        let Some(scope) = scope else {
            self.frame = None;
            return Ok(());
        };
        self.upload(scope.caps(world)?, preview, device, queue)
    }

    pub fn upload(
        &mut self,
        caps: Caps,
        preview: &Preview,
        device: &w::Device,
        queue: &w::Queue,
    ) -> Result<()> {
        if caps.0.is_empty() {
            self.frame = None;
            return Ok(());
        }
        let previous = self
            .frame
            .as_ref()
            .filter(|f| Arc::ptr_eq(&f.pipeline, &preview.pipeline));
        if previous.is_some_and(|f| Arc::ptr_eq(&f.source.0, &caps.0)) {
            return Ok(());
        }
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        let mut transforms = Vec::with_capacity(caps.0.len());
        let mut cutouts = Vec::with_capacity(caps.0.len());
        let mut batches = Vec::new();
        let mut textures = HashMap::new();
        for cap in caps.0.iter() {
            let instance = u32::try_from(transforms.len())?;
            transforms.push(cap.transform.to_cols_array_2d());
            let settings = &cap.generated.recipe.settings;
            let [r, g, b, opacity] = settings.base;
            cutouts.push([opacity, settings.cutoff]);
            let image = if let Some(texture) = cap.albedo.as_ref() {
                let key = Arc::as_ptr(texture.pixels()) as usize;
                if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(key) {
                    if let Some(binding) = previous.and_then(|f| f.mesh.textures.get(&key)) {
                        e.insert(binding.clone());
                    } else {
                        let (w, h) = texture.dimensions();
                        ensure!(
                            w.max(h) <= device.limits().max_texture_dimension_2d,
                            "截面图片超过设备纹理上限"
                        );
                        e.insert(preview.albedo(device, queue, texture)?);
                    }
                }
                Some(key)
            } else {
                None
            };
            for p in cap.geometry.0.iter() {
                let base = u32::try_from(positions.len())?;
                positions.extend(
                    p.positions
                        .iter()
                        .zip(&p.uv)
                        .map(|(&position, &uv)| Vertex {
                            position,
                            uv,
                            color: [r, g, b],
                        }),
                );
                u32::try_from(positions.len())?;
                let start = u32::try_from(indices.len())?;
                indices.extend(p.indices.iter().map(|i| base + i));
                batches.push(Batch {
                    indices: start..u32::try_from(indices.len())?,
                    instances: instance..instance + 1,
                    image,
                });
            }
        }
        let mut mesh = Mesh::upload_parts(device, &positions, &indices, &transforms, batches)?;
        mesh.bind_cutouts(device, preview, &cutouts)?;
        mesh.textures = textures;
        // 所有资源创建成功再替换。新网格只携带本帧实际引用的绑定。
        self.frame = Some(Frame {
            source: caps,
            pipeline: preview.pipeline.clone(),
            mesh,
        });
        Ok(())
    }

    pub fn mesh(&self) -> Option<&Mesh> {
        self.frame.as_ref().map(|f| &f.mesh)
    }
}
