//! ECS → 静态绘制快照。这里只提取数据，不持有设备、窗口或插件生命周期。
//! 同一个 Geometry 在快照内只写一次。实体映射与矩阵并排，方便后续选取与局部更新。
use crate::scene::{Document, Geometry, Node, Primitive};
use anyhow::{Result, ensure};
use bevy_ecs::entity::Entity;
use glam::{Mat4, Vec3};
use std::{collections::HashMap, ops::Range, sync::Arc};

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub uv: [f32; 2],
}
#[derive(Clone, Debug)]
pub struct Batch {
    pub indices: Range<u32>,
    pub instances: Range<u32>,
    pub image: Option<usize>,
}
pub struct RasterData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub batches: Vec<Batch>,
    pub transforms: Vec<[[f32; 4]; 4]>,
    pub entities: Vec<Entity>,
    pub min: Vec3,
    pub max: Vec3,
    pub triangles: u64,
}
struct Group<'a> {
    parts: &'a [Primitive],
    instances: Vec<(Entity, Mat4)>,
}
impl Document {
    pub fn extract(&mut self) -> Result<RasterData> {
        let mut query = self.world.query::<(Entity, &Node, &Geometry)>();
        let mut groups = Vec::<Group>::new();
        let mut slots = HashMap::new();
        let (mut nv, mut ni, mut count) = (0, 0, 0);
        for (id, node, g) in query.iter(&self.world) {
            // Arc 在整个查询期间存活；地址只在本次提取内部用作共享身份，不持久化。
            let key = Arc::as_ptr(&g.0) as *const Primitive;
            let slot = *slots.entry(key).or_insert_with(|| {
                for p in g.0.iter() {
                    nv += p.positions.len();
                    ni += p.indices.len();
                }
                groups.push(Group {
                    parts: &g.0,
                    instances: Vec::new(),
                });
                groups.len() - 1
            });
            groups[slot].instances.push((id, node.global));
            count += 1;
        }
        let mut out = RasterData {
            vertices: Vec::with_capacity(nv),
            indices: Vec::with_capacity(ni),
            batches: Vec::new(),
            transforms: Vec::with_capacity(count),
            entities: Vec::with_capacity(count),
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
            triangles: 0,
        };
        for group in groups {
            let first = u32::try_from(out.transforms.len())?;
            for (entity, matrix) in &group.instances {
                out.transforms.push(matrix.to_cols_array_2d());
                out.entities.push(*entity);
            }
            let instances = first..u32::try_from(out.transforms.len())?;
            let start_vertex = out.vertices.len();
            for p in group.parts {
                let base = u32::try_from(out.vertices.len())?;
                let [r, g, b, _] = p.color;
                for (i, &position) in p.positions.iter().enumerate() {
                    ensure!(Vec3::from(position).is_finite(), "invalid vertex");
                    out.vertices.push(Vertex {
                        position,
                        color: [r, g, b],
                        uv: p.uv.get(i).copied().unwrap_or_default(),
                    });
                }
                let start = u32::try_from(out.indices.len())?;
                out.indices.extend(p.indices.iter().map(|&i| base + i));
                let end = u32::try_from(out.indices.len())?;
                out.triangles += u64::from((end - start) / 3) * group.instances.len() as u64;
                if let Some(prev) = out.batches.last_mut()
                    && prev.instances == instances
                    && prev.image == p.image
                {
                    prev.indices.end = end;
                } else {
                    out.batches.push(Batch {
                        indices: start..end,
                        instances: instances.clone(),
                        image: p.image,
                    });
                }
            }
            // 同一个线性变换只求一次精确包围盒。重复平移的窗、栏杆等不再逐点重算。
            let mut bounds = HashMap::new();
            for (_, m) in group.instances {
                let linear = glam::Mat3::from_mat4(m);
                let key = linear.to_cols_array().map(f32::to_bits);
                let (lo, hi) = *bounds.entry(key).or_insert_with(|| {
                    let mut lo = Vec3::splat(f32::INFINITY);
                    let mut hi = -lo;
                    for v in &out.vertices[start_vertex..] {
                        let p = linear * Vec3::from(v.position);
                        lo = lo.min(p);
                        hi = hi.max(p);
                    }
                    (lo, hi)
                });
                let offset = m.w_axis.truncate();
                out.min = out.min.min(lo + offset);
                out.max = out.max.max(hi + offset);
            }
        }
        ensure!(
            (out.max - out.min).length().is_finite() && out.max != out.min,
            "invalid scene bounds"
        );
        Ok(out)
    }
}
