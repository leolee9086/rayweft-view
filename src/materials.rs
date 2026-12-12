//! 文档级非破坏性材质覆盖。插件只提供命令和状态，不拥有窗口、设备或渲染循环。
use crate::scene::{Geometry, Node};
use bevy_ecs::prelude::{Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::Vec3;
use std::{convert::Infallible, sync::Arc};
use threert_render::live::{SurfaceFactors, SurfaceId};

use rayweft_material_api as api;
use std::sync::RwLock;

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
use crate::{archive::Contents, trace::Trace};
use anyhow::{Context as _, Result, ensure};
use api::{Recipe, Settings};
use threert_render::live::{Coating, SurfaceState};
pub fn validate(s: &Settings) -> Result<()> {
    ensure!(
        s.base
            .iter()
            .chain(&s.emission)
            .all(|x| (0.0..=1.).contains(x))
            && [
                s.metal,
                s.rough,
                s.spec,
                s.ao,
                s.transmission,
                s.cutoff,
                s.coat,
                s.coat_rough
            ]
            .into_iter()
            .all(|v| (0.0..=1.).contains(&v)),
        "材质系数越界"
    );
    ensure!(
        (1.0..=5.).contains(&s.ior)
            && (0.0..=1e6).contains(&s.intensity)
            && (-10.0..=10.).contains(&s.normal)
            && s.repeat
                .iter()
                .chain(&s.offset)
                .chain([&s.degrees])
                .all(|v| v.is_finite() && v.abs() <= 1e6),
        "材质参数无效"
    );
    Ok(())
}
fn recipe(c: &Coating) -> Recipe {
    let intensity = c.emissive.into_iter().fold(0f32, f32::max);
    let emission = if intensity > 0. {
        c.emissive.map(|v| v / intensity)
    } else {
        [1.; 3]
    };
    Recipe {
        settings: Settings {
            base: c.base,
            rough: c.params[1],
            metal: c.params[0],
            spec: c.params[2],
            normal: c.params[3],
            ao: c.ao,
            emission,
            intensity,
            transmission: c.layer[0],
            ior: c.layer[1].max(1.),
            coat: c.layer[2],
            coat_rough: c.layer[3],
            thin: c.thin,
            double: c.double,
            cutoff: c.cutoff,
            repeat: [c.uv[0], c.uv[1]],
            offset: [c.uv[2], c.uv[3]],
            degrees: c.rotation.to_degrees(),
            planar: c.planar,
        },
        maps: c.maps.clone(),
    }
}
fn coating(r: &Recipe) -> Coating {
    let s = &r.settings;
    Coating {
        base: s.base,
        params: [s.metal, s.rough, s.spec, s.normal],
        ao: s.ao,
        layer: [s.transmission, s.ior, s.coat, s.coat_rough],
        uv: [s.repeat[0], s.repeat[1], s.offset[0], s.offset[1]],
        rotation: s.degrees.to_radians(),
        thin: s.thin,
        double: s.double,
        cutoff: s.cutoff,
        planar: s.planar,
        emissive: s.emission.map(|v| v * s.intensity),
        maps: r.maps.clone(),
    }
}
fn same(a: &Recipe, b: &Recipe) -> bool {
    a.settings == b.settings
        && a.maps.iter().zip(&b.maps).all(|(x, y)| match (x, y) {
            (Some(x), Some(y)) => Arc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        })
}
struct Row {
    state: SurfaceState,
    original: Recipe,
    current: Recipe,
}
type Change = Vec<(usize, Recipe)>;
#[derive(Resource, Default)]
struct Book {
    gesture: Option<(usize, u64)>,
    rows: Vec<Row>,
    undo: Vec<Change>,
    redo: Vec<Change>,
}
impl Book {
    fn swap(&mut self, trace: &mut Trace, changes: &Change, on: bool) -> Result<Change> {
        for (i, r) in changes {
            ensure!(*i < self.rows.len(), "未知材质");
            validate(&r.settings)?;
        }
        let mut previous: Change = vec![];
        for (i, r) in changes {
            let row = &mut self.rows[*i];
            if on
                && let Err(err) = trace
                    .core
                    .set_coating(&trace.world, &mut row.state, &coating(r))
            {
                for (j, before) in previous.into_iter().rev() {
                    let item = &mut self.rows[j];
                    trace
                        .core
                        .set_coating(&trace.world, &mut item.state, &coating(&before))?;
                    item.current = before;
                }
                return Err(err);
            }
            previous.push((*i, std::mem::replace(&mut row.current, r.clone())));
        }
        Ok(previous)
    }
}
impl Bridge {
    pub fn bind(&self, dispatch: Dispatch) {
        *self.dispatch.write().unwrap() = Some(dispatch);
    }
    pub fn clear(&self) {
        *self.snapshot.write().unwrap() = None;
    }
    fn publish(&self, document: u64, world: &World) {
        let layer = world.resource::<Layer>();
        let book = world.resource::<Book>();
        let entries = layer
            .entries
            .iter()
            .zip(&book.rows)
            .map(|(e, row)| {
                let r = &row.current;
                let s = &r.settings;
                api::Entry {
                    name: e.name.clone(),
                    original: factors(e.original),
                    value: api::Factors {
                        color: [s.base[0], s.base[1], s.base[2]],
                        roughness: s.rough,
                        metallic: s.metal,
                    },
                    albedo: None,
                    recipe: r.clone(),
                    changed: !same(&row.original, r),
                }
            })
            .collect();
        *self.snapshot.write().unwrap() = Some(Arc::new(api::Snapshot {
            document,
            enabled: layer.enabled,
            entries,
        }));
    }
    pub fn start(&self, document: u64, world: &mut World, trace: &mut Trace) -> Result<()> {
        Editor.attach(world, trace.core.surface_factors());
        let layer = world.resource::<Layer>();
        let mut book = Book::default();
        for e in &layer.entries {
            let state = trace.core.surface_state(&e.id)?;
            let original = recipe(&state.source);
            book.rows.push(Row {
                state,
                current: original.clone(),
                original,
            });
        }
        let mut enabled = true;
        if let Some(contents) = world.get_resource::<Contents>() {
            enabled = contents.enabled;
            let mut changes = vec![];
            for (index, _, r) in &contents.items {
                let i = layer
                    .entries
                    .binary_search_by_key(index, Entry::index)
                    .map_err(|_| anyhow::anyhow!("模型材质编号不匹配"))?;
                changes.push((i, r.clone()));
            }
            book.swap(trace, &changes, enabled)?;
        }
        world.resource_mut::<Layer>().enabled = enabled;
        world.insert_resource(book);
        world.remove_resource::<Contents>();
        self.publish(document, world);
        Ok(())
    }
    pub fn export(&self, world: &World, only: Option<usize>) -> Result<Contents> {
        let layer = world.get_resource::<Layer>().context("等待光追就绪")?;
        let book = world.resource::<Book>();
        let mut items = vec![];
        for (i, (e, row)) in layer.entries.iter().zip(&book.rows).enumerate() {
            if only.is_some_and(|n| n != i) {
                continue;
            }
            let recipe = if only.is_some() || layer.enabled {
                &row.current
            } else {
                &row.original
            };
            items.push((e.index(), e.name.clone(), recipe.clone()));
        }
        ensure!(only.is_none() || items.len() == 1, "未选择材质");
        Ok(Contents {
            enabled: layer.enabled,
            items,
        })
    }
    pub fn execute(
        &self,
        document: u64,
        world: &mut World,
        trace: &mut Trace,
        cmd: api::Edit,
    ) -> Result<()> {
        ensure!(
            self.snapshot
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|s| s.document == document),
            "材质文档已切换"
        );
        world.resource_scope(
            |world, mut book: bevy_ecs::world::Mut<Book>| -> Result<()> {
                let mut layer = world.resource_mut::<Layer>();
                let on = layer.enabled;
                let last = book.gesture.take();
                let current = |i: usize| {
                    book.rows
                        .get(i)
                        .map(|r| r.current.clone())
                        .context("未知材质")
                };

                let gesture = match &cmd {
                    api::Edit::Drag(i, id, _) => Some((*i, *id)),
                    _ => None,
                };
                let changes = match cmd {
                    api::Edit::Emission(i, color, power) => {
                        let mut r = current(i)?;
                        r.settings.emission = color;
                        r.settings.intensity = power;
                        vec![(i, r)]
                    }
                    api::Edit::Map(i, k, pixels) => {
                        let mut r = current(i)?;
                        *r.maps.get_mut(k).context("通道不存在")? = Some(pixels);
                        match k {
                            0 => r.settings.base[..3].fill(1.),
                            2 => r.settings.rough = 1.,
                            3 => r.settings.metal = 1.,
                            4 => r.settings.light_up(1.),
                            6 => r.settings.transmission = 1.,
                            _ => {}
                        }
                        vec![(i, r)]
                    }
                    api::Edit::Drag(i, _, r) => vec![(i, *r)],
                    api::Edit::Set(i, f) => {
                        let mut r = current(i)?;
                        r.settings.base[..3].copy_from_slice(&f.color);
                        r.settings.metal = f.metallic;
                        r.settings.rough = f.roughness;
                        vec![(i, r)]
                    }
                    api::Edit::Replace(i, r) => vec![(i, *r)],
                    api::Edit::Reset(i) => {
                        vec![(i, book.rows.get(i).context("未知材质")?.original.clone())]
                    }
                    api::Edit::ResetAll => book
                        .rows
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| !same(&r.original, &r.current))
                        .map(|(i, r)| (i, r.original.clone()))
                        .collect(),
                    api::Edit::Enable(enabled) => {
                        if on != enabled {
                            let changes = book
                                .rows
                                .iter()
                                .enumerate()
                                .filter(|(_, r)| !same(&r.original, &r.current))
                                .map(|(i, r)| {
                                    (
                                        i,
                                        if enabled {
                                            r.current.clone()
                                        } else {
                                            r.original.clone()
                                        },
                                    )
                                })
                                .collect();
                            let prev = book.swap(trace, &changes, true)?;
                            if !enabled {
                                for (i, r) in prev {
                                    book.rows[i].current = r;
                                }
                            }
                            layer.enabled = enabled;
                        }
                        return Ok(());
                    }
                    api::Edit::Albedo { index, pixels, .. } => {
                        let mut r = current(index)?;
                        r.maps[0] = Some(pixels);
                        r.settings.base[..3].fill(1.);
                        vec![(index, r)]
                    }
                    api::Edit::Undo | api::Edit::Redo => {
                        let undo = matches!(cmd, api::Edit::Undo);
                        let next = if undo {
                            book.undo.last()
                        } else {
                            book.redo.last()
                        }
                        .context("没有更多记录")?
                        .clone();
                        let prev = book.swap(trace, &next, on)?;
                        if undo {
                            book.undo.pop();
                            book.redo.push(prev);
                        } else {
                            book.redo.pop();
                            book.undo.push(prev);
                        }
                        return Ok(());
                    }
                    _ => anyhow::bail!("文件命令需要宿主处理"),
                };
                let prev = book.swap(trace, &changes, on)?;
                book.gesture = gesture;
                if !prev.is_empty() && (gesture.is_none() || gesture != last) {
                    book.undo.push(prev);
                    if book.undo.len() > 32 {
                        book.undo.remove(0);
                    }
                    book.redo.clear();
                }
                Ok(())
            },
        )?;
        self.publish(document, world);
        Ok(())
    }
}
pub fn rebind(world: &mut World, trace: &mut Trace) -> Result<()> {
    if !world.contains_resource::<Book>() {
        return Ok(());
    }
    world.resource_scope(
        |world, mut book: bevy_ecs::world::Mut<Book>| -> Result<()> {
            let layer = world.resource::<Layer>();
            for (row, e) in book.rows.iter_mut().zip(&layer.entries) {
                row.state = trace.core.surface_state(&e.id)?;
                if layer.enabled && !same(&row.original, &row.current) {
                    trace
                        .core
                        .set_coating(&trace.world, &mut row.state, &coating(&row.current))?;
                }
            }
            Ok(())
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
