//! 文档级非破坏性材质覆盖。插件只提供命令和状态，不拥有窗口、设备或渲染循环。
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
        let mut layer = Editor.layer(world, trace.core.surface_factors())?;
        let old = world.get_resource::<Book>();
        if let Some(previous) = world.get_resource::<Layer>() {
            // 材质书中的历史和面板选项都按行索引。追加只能在尾部增加行。
            ensure!(
                layer
                    .entries
                    .iter()
                    .map(Entry::index)
                    .take(previous.entries.len())
                    .eq(previous.entries.iter().map(Entry::index)),
                "重建导致原有材质顺序变化"
            );
            layer.enabled = previous.enabled;
        } else if let Some(c) = world.get_resource::<Contents>() {
            layer.enabled = c.enabled;
        }
        let mut book = Book::default();
        for (i, e) in layer.entries.iter().enumerate() {
            let mut state = trace.core.surface_state(&e.id)?;
            let (original, current) = if let Some(r) = old.and_then(|b| b.rows.get(i)) {
                if layer.enabled && !same(&r.original, &r.current) {
                    trace
                        .core
                        .set_coating(&trace.world, &mut state, &coating(&r.current))?;
                }
                (r.original.clone(), r.current.clone())
            } else {
                let r = recipe(&state.source);
                (r.clone(), r)
            };
            book.rows.push(Row {
                state,
                original,
                current,
            });
        }
        if let Some(contents) = world.get_resource::<Contents>() {
            let mut changes = vec![];
            for (index, _, r) in &contents.items {
                let i = layer
                    .entries
                    .binary_search_by_key(index, Entry::index)
                    .map_err(|_| anyhow::anyhow!("模型材质编号不匹配"))?;
                changes.push((i, r.clone()));
            }
            book.swap(trace, &changes, layer.enabled)?;
        }
        if let Some(previous) = world.remove_resource::<Book>() {
            book.undo = previous.undo;
            book.redo = previous.redo;
        }
        world.insert_resource(layer);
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
    document_index: usize,
}
impl Entry {
    fn index(&self) -> usize {
        self.document_index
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
        world.insert_resource(self.layer(world, factors).expect("材质映射无效"));
    }
    fn layer(&self, world: &World, factors: Vec<(SurfaceId, SurfaceFactors)>) -> Result<Layer> {
        let names = world.get_resource::<Names>();
        let mut sources = std::collections::HashMap::new();
        if let Some(libs) = world.get_resource::<crate::mesh_library::Libraries>() {
            for lib in &libs.0 {
                sources.insert(lib.uri()?, (lib.material_base, lib.default));
            }
        }
        let mut entries = Vec::with_capacity(factors.len());
        for (id, original) in factors {
            let i = match &id {
                SurfaceId::World(i) => *i as usize,
                SurfaceId::Model(key, slot) => {
                    if let Some(&(base, default)) = sources.get(key.as_str()) {
                        base + if *slot == usize::MAX { default } else { *slot }
                    } else if *slot == usize::MAX
                        && let Some(count) = world.get_resource::<crate::append::MaterialCount>()
                    {
                        count.0 - 1
                    } else {
                        *slot
                    }
                }
            };
            let mut item = Entry {
                id,
                document_index: i,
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
            entries.push(item);
        }
        entries.sort_by_key(Entry::index);
        ensure!(
            entries.windows(2).all(|p| p[0].index() != p[1].index()),
            "材质映射冲突"
        );
        Ok(Layer {
            enabled: true,
            entries,
        })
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
    let i = crate::picking::Picking
        .ray(world, origin, dir)?
        .material
        .unwrap_or(usize::MAX);
    world
        .get_resource::<Layer>()?
        .entries
        .binary_search_by_key(&i, Entry::index)
        .ok()
}
