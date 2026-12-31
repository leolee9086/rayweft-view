//! 文档级非破坏性材质覆盖。插件只提供命令和状态，不拥有窗口、设备或渲染循环。
mod document;
use bevy_ecs::prelude::{Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
pub(crate) use document::{Originals, effective};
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
mod numbers;
pub(crate) use numbers::non_finite;
pub use numbers::validate;
mod displacement;
pub use displacement::{MAX_GEOMETRY_TRIANGLES, MAX_SCENE_TRIANGLES};
mod model_height;

fn recipe(c: &Coating) -> Recipe {
    // 负辐射也可能是刻意输入。只有能无损复原的分解才使用颜色 × 亮度。
    let max = c.emissive.into_iter().map(f32::abs).fold(0f32, f32::max);
    let intensity = if max == 0. && c.emissive == [0.; 3] {
        0.
    } else if max.is_finite() && c.emissive.iter().all(|v| (*v / max) * max == *v) {
        max
    } else {
        1.
    };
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
            ior: c.layer[1],
            coat: c.layer[2],
            coat_rough: c.layer[3],
            thin: c.thin,
            double: c.double,
            cutoff: c.cutoff,
            repeat: [c.uv[0], c.uv[1]],
            offset: [c.uv[2], c.uv[3]],
            degrees: c.rotation.to_degrees(),
            planar: c.planar,
            // 渲染器的 Coating 不含置换；高度置换由文档配方驱动，见本文件的 `sync_displacement`。
            height: 0.,
            height_refine: 1,
            height_map: false,
        },
        maps: c.maps.clone(),
        height_map: None,
    }
}
pub(crate) fn coating(r: &Recipe) -> Coating {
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
pub(crate) fn same(a: &Recipe, b: &Recipe) -> bool {
    a.settings == b.settings
        && a.maps.iter().zip(&b.maps).all(|(x, y)| match (x, y) {
            (Some(x), Some(y)) => Arc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        })
        && match (&a.height_map, &b.height_map) {
            (Some(x), Some(y)) => Arc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        }
}
/// 选择器只观察行版本，用户点取消或读队列拒绝时不能废掉原来那次读取。
/// 每一行独立。常规编辑只递增本行版本；整本重建后按新书的身份隔离。
#[derive(Clone)]
pub struct FileIntent {
    row: usize,
    book: Arc<()>,
    observed: u64,
    token: Arc<()>,
}

#[derive(Default)]
struct ReadState {
    revision: u64,
    owner: Option<Arc<()>>,
}
impl ReadState {
    fn invalidate(&mut self) {
        self.revision += 1;
        self.owner = None;
    }
    fn admit(&mut self, request: &FileIntent, submit: impl FnOnce() -> Result<()>) -> Result<()> {
        ensure!(
            self.revision == request.observed,
            "材质已变更，请重新选择文件"
        );
        // 只在队列接收工作后交接。结果经过事件队列，本次调用结束前不会回到文档。
        submit()?;
        self.revision += 1;
        self.owner = Some(request.token.clone());
        Ok(())
    }
    fn owns(&self, request: &FileIntent) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|token| Arc::ptr_eq(token, &request.token))
    }
}

impl FileIntent {
    pub fn new(world: &World, row: usize) -> Result<Self> {
        let book = world.get_resource::<Book>().context("材质尚未就绪")?;
        let state = &book.rows.get(row).context("材质不存在")?.read;
        Ok(Self {
            row,
            book: book.identity.clone(),
            observed: state.revision,
            token: Arc::new(()),
        })
    }
    /// submit 仅派发后台解码，不能从回调内同步修改文档。
    pub fn submit(&self, world: &mut World, submit: impl FnOnce() -> Result<()>) -> Result<()> {
        let mut book = world.get_resource_mut::<Book>().context("材质尚未就绪")?;
        ensure!(
            Arc::ptr_eq(&self.book, &book.identity),
            "材质已重建，请重新选择文件"
        );
        book.rows
            .get_mut(self.row)
            .context("材质不存在")?
            .read
            .admit(self, submit)
    }
    pub fn row(&self) -> usize {
        self.row
    }
    pub fn current(&self, world: &World) -> bool {
        world
            .get_resource::<Book>()
            .and_then(|b| b.rows.get(self.row))
            .is_some_and(|r| r.read.owns(self))
    }
}

struct Row {
    read: ReadState,
    state: SurfaceState,
    original: Recipe,
    current: Recipe,
}
type Change = Vec<(usize, Recipe)>;
#[derive(Resource, Default)]
struct Book {
    identity: Arc<()>,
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
        // 所有通道提交成功后再使旧读取失效。失败回滚保留原来的控制权。
        for (index, _) in &previous {
            self.rows[*index].read.invalidate();
        }
        Ok(previous)
    }
}
pub(crate) type Recipes = std::collections::BTreeMap<usize, Recipe>;
pub(crate) use document::freeze;

/// 文档编号才跨建场稳定。编辑器把它映射到面板行，摄影直接映射到本张的材质槽。
struct SourceIds<'a> {
    models: std::collections::HashMap<&'a str, (usize, usize)>,
    count: Option<usize>,
}

impl<'a> SourceIds<'a> {
    fn new(
        libraries: Option<&'a crate::mesh_library::Libraries>,
        count: Option<usize>,
    ) -> Result<Self> {
        let mut models = std::collections::HashMap::new();
        if let Some(libraries) = libraries {
            for lib in &libraries.0 {
                models.insert(lib.uri()?, (lib.material_base, lib.default));
            }
        }
        Ok(Self { models, count })
    }
    fn index(&self, id: &SurfaceId) -> usize {
        match id {
            SurfaceId::World(i) => *i as usize,
            SurfaceId::Model(key, slot) => {
                if let Some(&(base, default)) = self.models.get(key.as_str()) {
                    base + if *slot == usize::MAX { default } else { *slot }
                } else if *slot == usize::MAX
                    && let Some(count) = self.count
                {
                    count - 1
                } else {
                    *slot
                }
            }
        }
    }
}

// 外部几何仍持有原预览网格，但裁后可能不再使用其中某个材质。只查实际提交给引擎的
// mesh；同一库的同一编号有许多实例时，也只取一次材质表。
fn referenced_materials(src: &crate::native::Snapshot) -> Result<std::collections::HashSet<usize>> {
    let mut used = std::collections::HashSet::new();
    let mut meshes = std::collections::HashSet::new();
    for (geometry, _, _, source) in src.instances.iter() {
        let Some(reference) = source else {
            used.extend(geometry.0.iter().filter_map(|p| p.material));
            continue;
        };
        if meshes.insert((reference.library, reference.mesh)) {
            let lib = src
                .libraries
                .0
                .get(reference.library)
                .context("实例网格库越界")?;
            let key = [reference.mesh.to_string()];
            let slots = lib.model()?.model().used_materials(Some(&key));
            used.extend(slots.into_iter().map(|slot| lib.material(slot)));
        }
    }
    Ok(used)
}

/// 派生世界不建材质书，不把原文档的行号或撤销记录带入后台。
pub(crate) fn bind_frozen(
    trace: &mut Trace,
    src: Option<&crate::native::Snapshot>,
    count: Option<usize>,
    recipes: &Recipes,
) -> Result<()> {
    if recipes.is_empty() {
        return Ok(());
    }
    let ids = SourceIds::new(src.map(|s| &s.libraries), count)?;
    let mut slots = std::collections::HashMap::new();
    for (id, _) in trace.document_surfaces() {
        ensure!(slots.insert(ids.index(&id), id).is_none(), "材质映射冲突");
    }
    // 派生世界（成片、后台）没有材质书，也必须同样置换：先动几何，再逐个套材质覆盖，
    // 免得随后的整场重建冲掉刚设置的覆盖。
    let entries: Vec<(&SurfaceId, &Recipe)> = recipes
        .iter()
        .filter_map(|(index, r)| slots.get(index).map(|id| (id, r)))
        .collect();
    let mut heights = std::collections::HashMap::new();
    for (id, r) in &entries {
        let h = displacement::Height::of(r);
        if let SurfaceId::World(i) = id
            && !h.off()
        {
            heights.insert(*i, h);
        }
    }
    let mut state = Displacement::seed(trace);
    sync_displacement(trace, &heights, &entries, &mut state)?;
    if let Some(note) = state.note() {
        eprintln!("高度置换未生效：{note}");
    }
    // ThreeRT 只注册真正被外部网格引用的材质。整删最后一个实例时槽位消失是合法的，
    // 仍在使用的材质丢槽、错误文档号则不能静默跳过。只在确有缺行时扫描一次。
    let mut referenced = None;
    for (&index, recipe) in recipes {
        let Some(id) = slots.get(&index) else {
            let s = src.context("模型材质编号不匹配")?;
            let external = s.libraries.0.iter().any(|lib| {
                index
                    .checked_sub(lib.material_base)
                    .is_some_and(|i| i <= lib.default)
            });
            let used = match &referenced {
                Some(used) => used,
                None => referenced.insert(referenced_materials(s)?),
            };
            ensure!(
                external && !used.contains(&index),
                "派生场景缺少材质 {index}"
            );
            continue;
        };
        let mut state = trace.core.surface_state(id)?;
        trace
            .core
            .set_coating(&trace.world, &mut state, &coating(recipe))?;
    }
    Ok(())
}

/// 无编辑器时也必须绑定已导入的多通道材质。纯原生场景不必另建编辑记录。
pub fn bind_imported(world: &mut World, trace: &mut Trace) -> Result<()> {
    if world.contains_resource::<Contents>() || world.contains_resource::<Book>() {
        bind_document(world, trace)?;
    }
    Ok(())
}

/// 在任何出图前将文档配方绑定到新光追场景。面板只订阅结果，不能决定材质是否生效。
fn bind_document(world: &mut World, trace: &mut Trace) -> Result<()> {
    let mut layer = Editor.layer(world, trace.document_surfaces())?;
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
            read: ReadState::default(),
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
            let mut imported = r.clone();
            // 显式标定的光学参数优先，贴图仍来自同一个 USD 材质。
            if let Some(settings) = trace.surface_overrides.get(index) {
                imported.settings = settings.clone();
            }
            changes.push((i, imported));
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
    // 绑定完成时世界里的几何还是原始几何：先存副本，再把文档里的置换设置应用上去。
    world.insert_resource(Displacement::seed(trace));
    if sync(world, trace)? {
        rebind_document(world, trace)?;
    }
    Ok(())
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
            height_note: world.get_resource::<Displacement>().and_then(|d| d.note()),
        }));
    }
    pub fn start(&self, document: u64, world: &mut World, trace: &mut Trace) -> Result<()> {
        bind_document(world, trace)?;
        self.publish(document, world);
        Ok(())
    }
    pub fn export(&self, world: &World, only: Option<usize>) -> Result<Contents> {
        document::edited_contents(world, only)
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
                let reset_all = matches!(&cmd, api::Edit::ResetAll);
                let changes = match cmd {
                    api::Edit::Emission(i, color, power) => {
                        let mut r = current(i)?;
                        r.settings.emission = color;
                        r.settings.intensity = power;
                        vec![(i, r)]
                    }
                    api::Edit::Map(i, k, pixels) => {
                        let mut r = current(i)?;
                        if k == api::HEIGHT_SLOT {
                            r.height_map = Some(pixels);
                            r.settings.height_map = true;
                        } else {
                            *r.maps.get_mut(k).context("通道不存在")? = Some(pixels);
                            match k {
                                0 => r.settings.base[..3].fill(1.),
                                2 => r.settings.rough = 1.,
                                3 => r.settings.metal = 1.,
                                4 => r.settings.light_up(1.),
                                6 => r.settings.transmission = 1.,
                                _ => {}
                            }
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
                            for row in &mut book.rows {
                                row.read.invalidate();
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
                // 未改过的行也可能有飞行中的异步请求。重置全部须同时撤销这些意图。
                if reset_all {
                    for row in &mut book.rows {
                        row.read.invalidate();
                    }
                }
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
        // 几何置换只在文档配方的置换参数或高度图变化时重算；没有置换时不触碰几何、不提交。
        if sync(world, trace)? {
            rebind_document(world, trace)?;
        }
        // 置换同步完成后发布快照。
        self.publish(document, world);
        Ok(())
    }
}
type RefinedShape = (Vec<(u32, displacement::Topology)>, Arc<displacement::Shape>);

/// 真实几何置换的缓存：原始几何、已细分的形状、已应用的参数键与未能置换的原因。
/// 拓扑（细分级别、高度源、UV 映射）不变时复用已细分的形状，只改幅度不重新细分；
/// 参数键完全不变则连顶点位置也不重算。
#[derive(Resource, Default)]
pub(crate) struct Displacement {
    originals: std::collections::HashMap<u32, Arc<threert_render::world::Geometry>>,
    applied: std::collections::HashMap<u32, Vec<(u32, displacement::Key)>>,
    shapes: std::collections::HashMap<u32, RefinedShape>,
    /// 外链静态模型（glTF/GLB）的置换状态。
    models: model_height::State,
    /// 未能置换的几何及原因（预算、缺少法线、实例化几何、导入模型）。
    pub(crate) messages: Vec<String>,
}

impl Displacement {
    /// 文档重新绑定前，世界里的几何就是原始几何；之后只读这里的副本。
    fn seed(trace: &Trace) -> Self {
        Self {
            originals: trace
                .world
                .geometries
                .iter()
                .map(|(&id, g)| (id, g.clone()))
                .collect(),
            ..Default::default()
        }
    }
    /// 面板与快照展示的原因：没有问题时为空。
    pub(crate) fn note(&self) -> Option<String> {
        (!self.messages.is_empty()).then(|| self.messages.join("；"))
    }
}

/// 从材质书取开启置换的世界材质；导入模型（SurfaceId::Model）明确不支持并给出原因。
fn heights_of(layer: &Layer, book: &Book) -> std::collections::HashMap<u32, displacement::Height> {
    let mut heights = std::collections::HashMap::new();
    if !layer.enabled {
        return heights;
    }
    for (i, e) in layer.entries.iter().enumerate() {
        let Some(row) = book.rows.get(i) else {
            continue;
        };
        let h = displacement::Height::of(&row.current);
        if h.off() {
            continue;
        }
        match &e.id {
            SurfaceId::World(id) => {
                heights.insert(*id, h);
            }
            // 外链静态模型由 model_height 按配方直接处理，不在这里报不支持。
            SurfaceId::Model(..) => {}
        }
    }
    heights
}

/// 把一组材质的置换设置应用到光追几何。只重算参数键变化的几何；没有置换时不遍历场景、不提交几何。
/// 返回是否触发了整场重建（调用方需要重新绑定材质表）。
fn sync_displacement(
    trace: &mut Trace,
    heights: &std::collections::HashMap<u32, displacement::Height>,
    entries: &[(&SurfaceId, &Recipe)],
    state: &mut Displacement,
) -> Result<bool> {
    use std::collections::HashMap;
    use threert_render::world::Kind;
    // 没有任何置换、之前也没有置换过：不扫描对象、不提交，保持无置换时的性能。
    if heights.is_empty() && state.applied.is_empty() {
        // 外链静态模型自己缓存，仍要同步：没有置换时不提交。
        if state.models.sync(
            &mut trace.world,
            entries.iter().copied(),
            MAX_SCENE_TRIANGLES,
        )? {
            return trace.core.commit(&mut trace.world);
        }
        return Ok(false);
    }
    // 每个几何用到的槽位表（槽号 -> 材质编号）与主材质；实例化几何不支持置换。
    let mut used: HashMap<u32, (Vec<u32>, u32, bool)> = HashMap::new();
    for o in trace.world.objects.values() {
        match &o.kind {
            Kind::Mesh {
                geometry,
                material,
                materials,
                ..
            } => {
                let e = used
                    .entry(*geometry)
                    .or_insert_with(|| (vec![], *material, false));
                e.1 = *material;
                if materials.is_empty() {
                    if e.0.is_empty() {
                        e.0.push(*material);
                    }
                } else {
                    for (k, m) in materials.iter().enumerate() {
                        if e.0.len() <= k {
                            e.0.resize(k + 1, *material);
                        }
                        e.0[k] = *m;
                    }
                }
            }
            Kind::Instanced {
                geometry,
                procedural: false,
                ..
            } => {
                used.entry(*geometry).or_insert_with(|| (vec![], 0, true)).2 = true;
            }
            _ => {}
        }
    }
    // 合计预算只数已置换的几何，不遍历整场。
    let mut total: usize = state
        .applied
        .iter()
        .filter(|(_, key)| !key.is_empty())
        .filter_map(|(gid, _)| trace.world.geometries.get(gid))
        .map(|g| g.indices.len() / 3)
        .sum();
    let mut changed = false;
    let mut keys: Vec<u32> = used.keys().copied().collect();
    keys.sort_unstable();
    for gid in keys {
        let (slots, primary, instanced) = &used[&gid];
        // 分组写的是对象 materials 数组的槽号，材质编号要经 slots 换算。
        let mut ids: Vec<u32> = slots.clone();
        ids.push(*primary);
        ids.sort_unstable();
        ids.dedup();
        let key: Vec<(u32, displacement::Key)> = ids
            .iter()
            .filter_map(|m| heights.get(m).map(|h| (*m, h.key())))
            .collect();
        if key.is_empty() && !state.applied.contains_key(&gid) {
            continue;
        }
        if state.applied.get(&gid) == Some(&key) {
            continue;
        }
        let Some(original) = state.originals.get(&gid).cloned() else {
            continue;
        };
        let was = state.applied.get(&gid).is_some_and(|k| !k.is_empty());
        // 替换、关闭或失败都先归还旧占用，不重复累计被编辑的几何。
        if was && let Some(g) = trace.world.geometries.get(&gid) {
            total = total.saturating_sub(g.indices.len() / 3);
        }
        let result: Result<Option<threert_render::world::Geometry>> = if *instanced {
            Err(anyhow::anyhow!(
                "几何 {gid} 被实例化对象使用，不支持高度置换"
            ))
        } else if key.is_empty() {
            Ok(None)
        } else {
            let hs: Vec<(u32, displacement::Height)> =
                key.iter().map(|(m, _)| (*m, heights[m].clone())).collect();
            let budget = MAX_GEOMETRY_TRIANGLES.min(MAX_SCENE_TRIANGLES.saturating_sub(total));
            let topology: Vec<(u32, displacement::Topology)> =
                hs.iter().map(|(m, h)| (*m, h.topology())).collect();
            // 拓扑没变就复用已细分的形状：只改幅度时这里不重新细分。
            let shape = match state.shapes.get(&gid).filter(|(t, _)| *t == topology) {
                Some((_, s)) => Ok(Some(s.clone())),
                None => match displacement::shape(&original, &hs, slots, *primary, budget) {
                    Ok(Some(s)) => {
                        let s = Arc::new(s);
                        state.shapes.insert(gid, (topology, s.clone()));
                        Ok(Some(s))
                    }
                    Ok(None) => {
                        state.shapes.remove(&gid);
                        Ok(None)
                    }
                    Err(e) => Err(e),
                },
            };
            shape.map(|shape| {
                shape.map(|s| {
                    let amps: Vec<(u32, f32)> = hs.iter().map(|(m, h)| (*m, h.amplitude)).collect();
                    displacement::place(&s, &amps)
                })
            })
        };
        match result {
            Ok(Some(g)) => {
                total += g.indices.len() / 3;
                trace.world.set_geometry(gid, g)?;
                changed = true;
                state.applied.insert(gid, key);
            }
            Ok(None) => {
                if was {
                    trace.world.set_geometry(gid, (*original).clone())?;
                    changed = true;
                }
                // 没有置换的几何不占预算，也不记键：保持与原始几何一致。
                state.applied.remove(&gid);
                state.shapes.remove(&gid);
            }
            Err(e) => {
                state.messages.push(format!("{e:#}"));
                // 失败时回到原始几何，不留半置换的表面；下次改动会重试。
                if was {
                    trace.world.set_geometry(gid, (*original).clone())?;
                    changed = true;
                }
                state.applied.remove(&gid);
                state.shapes.remove(&gid);
            }
        }
    }
    // 外链静态模型（glTF/GLB）的置换由 model_height 负责，与原生几何共用合计预算。
    let remaining = MAX_SCENE_TRIANGLES.saturating_sub(total);
    changed |= state
        .models
        .sync(&mut trace.world, entries.iter().copied(), remaining)?;
    if changed {
        return trace.core.commit(&mut trace.world);
    }
    Ok(false)
}

fn sync(world: &mut World, trace: &mut Trace) -> Result<bool> {
    world.resource_scope(|world, book: bevy_ecs::world::Mut<Book>| -> Result<bool> {
        world.resource_scope(
            |world, mut state: bevy_ecs::world::Mut<Displacement>| -> Result<bool> {
                let layer = world.resource::<Layer>();
                // 启用时把当前全部配方交给置换（含外链静态模型）；关闭时传空，恢复原几何。
                let entries: Vec<(&SurfaceId, &Recipe)> = if layer.enabled {
                    layer
                        .entries
                        .iter()
                        .zip(&book.rows)
                        .map(|(e, r)| (&e.id, &r.current))
                        .collect()
                } else {
                    Vec::new()
                };
                state.messages.clear();
                let heights = heights_of(layer, &book);
                sync_displacement(trace, &heights, &entries, &mut state)
            },
        )
    })
}

pub fn rebind(world: &mut World, trace: &mut Trace) -> Result<()> {
    trace.rebind_caps()?;
    rebind_document(world, trace)
}

pub fn rebind_document(world: &mut World, trace: &mut Trace) -> Result<()> {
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
        let sources = SourceIds::new(
            world.get_resource(),
            world
                .get_resource::<crate::append::MaterialCount>()
                .map(|n| n.0),
        )?;
        let mut entries = Vec::with_capacity(factors.len());
        for (id, original) in factors {
            let i = sources.index(&id);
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
                        .all(f32::is_finite),
                    "PBR 颜色、金属度或粗糙度含非有限数值"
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

/// 只解释已经命中的表面。文档材质编号可以稀疏，不能直接用作面板行号。
/// 未指定材质的旧几何沿用默认键；导入时已分配的默认槽仍用其实际编号。
pub fn row_for_hit(world: &World, hit: &crate::picking::Hit) -> Option<usize> {
    let i = hit.material.unwrap_or(usize::MAX);
    world
        .get_resource::<Layer>()?
        .entries
        .binary_search_by_key(&i, Entry::index)
        .ok()
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn only_accepted_reads_replace_the_owner_of_their_row() -> Result<()> {
        let book = Arc::new(());
        let observe = |row, state: &ReadState| FileIntent {
            row,
            book: book.clone(),
            observed: state.revision,
            token: Arc::new(()),
        };
        let mut first = ReadState::default();
        let mut other = ReadState::default();
        let active = observe(0, &first);
        first.admit(&active, || Ok(()))?;
        let sibling = observe(1, &other);
        other.admit(&sibling, || Ok(()))?;
        drop(observe(0, &first));
        let refused = observe(0, &first);
        let picker = observe(0, &first);
        assert!(first.admit(&refused, || anyhow::bail!("读队列满")).is_err());
        assert!(first.owns(&active));
        assert!(!first.owns(&refused));
        let drag = observe(0, &first);
        first.admit(&drag, || Ok(()))?;
        assert!(
            first
                .admit(&picker, || panic!("迟到的选择不得入队"))
                .is_err()
        );
        assert!(first.owns(&drag));
        assert!(!first.owns(&active));
        let before_edit = observe(0, &first);
        first.invalidate();
        assert!(!first.owns(&drag));
        assert!(
            first
                .admit(&before_edit, || panic!("编辑后不得派发旧请求"))
                .is_err()
        );
        assert!(other.owns(&sibling));
        Ok(())
    }
}
