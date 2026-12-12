//! 文档级非破坏性材质覆盖。插件只提供命令和状态，不拥有窗口、设备或渲染循环。
use crate::scene::{Geometry, Node};
use bevy_ecs::prelude::{Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::Vec3;
use std::{convert::Infallible, sync::Arc};
use threert_render::live::{SurfaceFactors, SurfaceId};

use rayweft_material_api as api;
use std::sync::RwLock;
use threert_render::live::{AlbedoLease, LiveCore};
type Dispatch = Box<dyn Fn(u64, api::Edit) -> anyhow::Result<()> + Send + Sync>;
/// 仅组合根能绑定事件循环。外部消费者只获取 Materials，不能越过调度直接修改 ECS。
#[derive(Default)]
pub struct Bridge {
    snapshot: RwLock<Option<Arc<api::Snapshot>>>,
    dispatch: RwLock<Option<Dispatch>>,
}
impl Service for Bridge {
    const NAME: &'static str = "rayweft/internal/material-dispatch";
}
impl api::MaterialService for Bridge {
    fn snapshot(&self) -> Option<Arc<api::Snapshot>> {
        self.snapshot.read().unwrap().clone()
    }
    fn submit(&self, document: u64, cmd: api::Edit) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.snapshot().is_some_and(|s| s.document == document),
            "材质文档已切换"
        );
        let dispatch = self.dispatch.read().unwrap();
        dispatch
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("未连接材质宿主"))?(document, cmd)
    }
}
fn factors(f: SurfaceFactors) -> api::Factors {
    api::Factors {
        color: f.color,
        metallic: f.metallic,
        roughness: f.roughness,
    }
}
impl Bridge {
    pub fn bind(&self, dispatch: Dispatch) {
        *self.dispatch.write().unwrap() = Some(dispatch);
    }
    pub fn clear(&self) {
        *self.snapshot.write().unwrap() = None;
    }
    pub fn publish(&self, document: u64, world: &World) {
        let layer = world.resource::<Layer>();
        let maps = world.resource::<Maps>();
        let entries = layer
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| api::Entry {
                name: e.name.clone(),
                original: factors(e.original),
                value: factors(e.value),
                albedo: maps.0.get(&i).map(|m| m.label.clone()),
            })
            .collect();
        *self.snapshot.write().unwrap() = Some(Arc::new(api::Snapshot {
            document,
            enabled: layer.enabled,
            entries,
        }));
    }
    pub fn start(&self, document: u64, world: &mut World, core: &LiveCore) {
        Editor.attach(world, core.surface_factors());
        world.insert_resource(Maps::default());
        self.publish(document, world);
    }
    pub fn execute(
        &self,
        document: u64,
        world: &mut World,
        core: &mut LiveCore,
        cmd: api::Edit,
    ) -> anyhow::Result<()> {
        world.resource_scope(
            |world, mut maps: bevy_ecs::world::Mut<Maps>| -> anyhow::Result<()> {
                let mut layer = world.resource_mut::<Layer>();
                let command = match cmd {
                    api::Edit::Set(i, f) => Edit::Set(
                        i,
                        SurfaceFactors {
                            color: f.color,
                            metallic: f.metallic,
                            roughness: f.roughness,
                        },
                    ),
                    api::Edit::Enable(on) => {
                        for map in maps.0.values() {
                            core.enable_albedo(&map.lease, on)?;
                        }
                        Edit::Enable(on)
                    }
                    api::Edit::ResetAll => {
                        for map in maps.0.values() {
                            core.restore_albedo(&map.lease)?;
                        }
                        maps.0.clear();
                        Edit::ResetAll
                    }
                    api::Edit::Reset(i) => {
                        let e = layer
                            .entries
                            .get(i)
                            .ok_or_else(|| anyhow::anyhow!("未知材质"))?;
                        if let Some(m) = maps.0.get(&i) {
                            core.restore_albedo(&m.lease)?;
                            maps.0.remove(&i);
                        }
                        Edit::Set(i, e.original)
                    }
                    api::Edit::Albedo {
                        index,
                        label,
                        pixels,
                    } => {
                        anyhow::ensure!(layer.enabled, "请先启用材质覆盖");
                        let e = layer
                            .entries
                            .get(index)
                            .ok_or_else(|| anyhow::anyhow!("未知材质"))?;
                        let lease = core.replace_albedo(
                            &e.id,
                            pixels.clone(),
                            maps.0.get(&index).map(|m| &m.lease),
                        )?;
                        maps.0.insert(
                            index,
                            Replacement {
                                label,
                                lease,
                                pixels,
                            },
                        );
                        // 第一次贴图替换使用白色乘数，避免被旧的纯色材质染黑；之后仍可在面板染色。
                        Edit::Set(
                            index,
                            SurfaceFactors {
                                color: [1.; 3],
                                ..e.value
                            },
                        )
                    }
                };
                layer.apply(command, |rows| core.edit_surfaces(rows))
            },
        )?;
        self.publish(document, world);
        Ok(())
    }
}
#[derive(Resource, Default)]
struct Maps(std::collections::HashMap<usize, Replacement>);
struct Replacement {
    label: String,
    lease: AlbedoLease,
    pixels: Arc<image::RgbaImage>,
}
/// 只有后端确实重建时才重新上传图片，旧槽位不能跨场景复用。
pub fn rebind(world: &mut World, core: &mut LiveCore) -> anyhow::Result<()> {
    if !world.contains_resource::<Maps>() {
        return Ok(());
    }
    world.resource_scope(
        |world, mut maps: bevy_ecs::world::Mut<Maps>| -> anyhow::Result<()> {
            let layer = world.resource::<Layer>();
            for (&i, m) in &mut maps.0 {
                m.lease = core.replace_albedo(&layer.entries[i].id, m.pixels.clone(), None)?;
                if !layer.enabled {
                    core.enable_albedo(&m.lease, false)?;
                }
            }
            core.edit_surfaces(&layer.overrides())
        },
    )
}
pub struct MaterialPlugin;
pub struct Editor;
impl Plugin for MaterialPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let bridge = Arc::new(Bridge::default());
        let _host = ctx.provide(bridge.clone())?;
        let _api = ctx.provide(Arc::new(api::Materials(bridge)))?;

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
