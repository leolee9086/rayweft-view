//! 封口独立于导入批次，不参与实例变换回写。它已在双精度中裁好，不能再拿
//! GPU 单精度框面测试同一平面，否则靠近裁剪边界的片元会闪烁。
use super::{Batch, Mesh, Preview, Vertex, w};
use crate::clipping::{Visibility, section::Caps};
use anyhow::{Result, ensure};
use bevy_ecs::world::World;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct CapLayer {
    source: Caps,
    mesh: Option<Mesh>,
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
            if self.mesh.is_some() {
                *self = Self::default();
            }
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
        if Arc::ptr_eq(&self.source.0, &caps.0) {
            return Ok(());
        }
        if caps.0.is_empty() {
            self.mesh = None;
            self.source = caps;
            return Ok(());
        }
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        let mut transforms = Vec::new();
        let mut batches = Vec::new();
        let mut textures = HashMap::new();
        for cap in caps.0.iter() {
            let instance = u32::try_from(transforms.len())?;
            transforms.push(cap.transform.to_cols_array_2d());
            let image = if let Some(texture) = cap.albedo.as_ref() {
                let key = Arc::as_ptr(texture.pixels()) as usize;
                if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(key) {
                    let (w, h) = texture.dimensions();
                    ensure!(
                        w.max(h) <= device.limits().max_texture_dimension_2d,
                        "截面图片超过设备纹理上限"
                    );
                    e.insert(preview.albedo(device, queue, texture)?);
                }
                Some(key)
            } else {
                None
            };
            for p in cap.geometry.0.iter() {
                let base = u32::try_from(positions.len())?;
                let [r, g, b, _] = cap.generated.recipe.settings.base;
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
        mesh.textures = textures;
        self.mesh = Some(mesh);
        self.source = caps;
        Ok(())
    }

    pub fn mesh(&self) -> Option<&Mesh> {
        self.mesh.as_ref()
    }
}
