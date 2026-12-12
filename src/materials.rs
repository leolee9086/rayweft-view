//! 文档级非破坏性材质覆盖。插件只提供命令和状态，不拥有窗口、设备或渲染循环。
use crate::scene::{Geometry, Node};
use bevy_ecs::prelude::{Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::Vec3;
use std::{convert::Infallible, sync::Arc};
use threert_render::live::{SurfaceFactors, SurfaceId};

pub struct MaterialPlugin;
pub struct Editor;
impl Service for Editor {
    const NAME: &'static str = "rayweft/material/editor";
}
impl Plugin for MaterialPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Editor))?;
        Ok(())
    }
}
#[derive(Resource, Default)]
pub struct Names(pub std::collections::HashMap<usize, String>);
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub original: SurfaceFactors,
    pub value: SurfaceFactors,
    id: SurfaceId,
}
impl Entry {
    fn index(&self) -> usize {
        match &self.id {
            SurfaceId::Model(_, i) => *i,
            SurfaceId::World(i) => *i as usize,
        }
    }
}
#[derive(Resource, Clone)]
pub struct Layer {
    pub enabled: bool,
    pub entries: Vec<Entry>,
}
#[derive(Clone, Copy)]
pub enum Edit {
    Set(usize, SurfaceFactors),
    Enable(bool),
    ResetAll,
}
impl Editor {
    pub fn attach(&self, world: &mut World, factors: Vec<(SurfaceId, SurfaceFactors)>) {
        let names = world.get_resource::<Names>();
        let mut entries: Vec<_> = factors
            .into_iter()
            .map(|(id, original)| {
                let mut item = Entry {
                    id,
                    original,
                    value: original,
                    name: String::new(),
                };
                let i = item.index();
                let label = names
                    .and_then(|n| n.0.get(&i))
                    .filter(|n| !n.trim().is_empty())
                    .map_or("未命名", String::as_str);
                item.name = if i == usize::MAX {
                    "默认材质".into()
                } else {
                    format!("{} · {}", i + 1, label)
                };
                item
            })
            .collect();
        entries.sort_by_key(Entry::index);
        world.insert_resource(Layer {
            enabled: true,
            entries,
        });
    }
}
impl Layer {
    pub fn overrides(&self) -> Vec<(SurfaceId, SurfaceFactors)> {
        self.entries
            .iter()
            .filter(|e| self.enabled && e.value != e.original)
            .map(|e| (e.id.clone(), e.value))
            .collect()
    }
    // 先验证并提交后端，再发布 ECS 修改；拖动滑块只触碰一个材质。
    pub fn apply(
        &mut self,
        edit: Edit,
        send: impl FnOnce(&[(SurfaceId, SurfaceFactors)]) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        match edit {
            Edit::Set(i, f) => {
                let e = self
                    .entries
                    .get_mut(i)
                    .ok_or_else(|| anyhow::anyhow!("未知材质"))?;
                anyhow::ensure!(
                    f.color
                        .into_iter()
                        .chain([f.metallic, f.roughness])
                        .all(|v| (0.0..=1.).contains(&v)),
                    "PBR 参数越界"
                );
                if self.enabled {
                    send(&[(e.id.clone(), f)])?;
                }
                e.value = f;
            }
            Edit::Enable(on) => {
                if self.enabled != on {
                    let changes: Vec<_> = self
                        .entries
                        .iter()
                        .filter(|e| e.value != e.original)
                        .map(|e| (e.id.clone(), if on { e.value } else { e.original }))
                        .collect();
                    send(&changes)?;
                    self.enabled = on;
                }
            }
            Edit::ResetAll => {
                if self.enabled {
                    let changes: Vec<_> = self
                        .entries
                        .iter()
                        .filter(|e| e.value != e.original)
                        .map(|e| (e.id.clone(), e.original))
                        .collect();
                    send(&changes)?;
                }
                for e in &mut self.entries {
                    e.value = e.original;
                }
            }
        }
        Ok(())
    }
}
// 只在点击时查询 ECS。将射线变换到局部空间，不归一化方向，保证不同缩放实例的距离可比较。
pub fn pick(world: &mut World, origin: Vec3, dir: Vec3) -> Option<usize> {
    let mut best = f32::INFINITY;
    let mut hit = None;
    for (n, g) in world.query::<(&Node, &Geometry)>().iter(world) {
        if n.global.determinant() == 0. {
            continue;
        }
        let inv = n.global.inverse();
        let o = inv.transform_point3(origin);
        let d = inv.transform_vector3(dir);
        for p in g.0.iter() {
            let point = |i: u32| Vec3::from(p.positions[i as usize]);
            for &[a, b, c] in p.indices.as_chunks::<3>().0 {
                let a = point(a);
                let ab = point(b) - a;
                let ac = point(c) - a;
                let h = d.cross(ac);
                let det = ab.dot(h);
                if det == 0. {
                    continue;
                }
                let s = o - a;
                let u = s.dot(h) / det;
                if !(0.0..=1.).contains(&u) {
                    continue;
                }
                let q = s.cross(ab);
                let v = d.dot(q) / det;
                if v < 0. || u + v > 1. {
                    continue;
                }
                let t = ac.dot(q) / det;
                if t > 0. && t < best {
                    best = t;
                    hit = Some(p.material.unwrap_or(usize::MAX));
                }
            }
        }
    }
    let i = hit?;
    world
        .get_resource::<Layer>()?
        .entries
        .binary_search_by_key(&i, Entry::index)
        .ok()
}
