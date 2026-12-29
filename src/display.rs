//! 文档显示状态：命名状态表、按实体稀疏覆盖的显隐规则、裁剪框成员选择与求值缓存。
//! 无状态世界保持零扫描：没有状态表或当前状态没有隐藏规则时不建立任何邻接表。
use crate::{
    camera::{Bookmark, ClipSet, ViewState},
    hierarchy::Trees,
    native::Label,
    scene::Node,
    transforms::{
        Transforms,
        history::SceneChange,
        operation::{Operation, Outcome, Publish, Request},
    },
};
use anyhow::{Result, ensure};
use bevy_ecs::{
    entity::Entity,
    prelude::Resource,
    world::{World, WorldId},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
};

mod incremental;

const DEFAULT_NAME: &str = "默认";

/// 局部显隐规则。缺省为继承。祖先隐藏时子项的显式显示也不能越过。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rule {
    #[default]
    Inherit,
    Show,
    Hide,
}

impl Rule {
    /// 交换层用的稳定编码：0 继承、1 显示、2 隐藏。
    pub fn code(self) -> u8 {
        match self {
            Self::Inherit => 0,
            Self::Show => 1,
            Self::Hide => 2,
        }
    }
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Inherit),
            1 => Some(Self::Show),
            2 => Some(Self::Hide),
            _ => None,
        }
    }
}

/// 一个命名显示状态。`rules` 只保存显式覆盖（Show/Hide），缺失即继承。
#[derive(Clone)]
pub(crate) struct State {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) rules: HashMap<Entity, Rule>,
    pub(crate) clips: ClipSet,
    pub(crate) revision: u64,
}

/// 文档显示状态表。`states` 按 id 升序，`current` 是活动视图绑定的状态。
#[derive(Resource)]
pub(crate) struct Table {
    pub(crate) states: Vec<Arc<State>>,
    pub(crate) current: u64,
    pub(crate) next_id: u64,
    pub(crate) revision: u64,
    pub(crate) seq: u64,
}

impl Table {
    pub(crate) fn state(&self, id: u64) -> Option<&Arc<State>> {
        self.states.iter().find(|s| s.id == id)
    }
    pub(crate) fn current_state(&self) -> &Arc<State> {
        self.state(self.current)
            .or_else(|| self.states.first())
            .expect("显示状态表至少保留一个状态")
    }
    fn snapshot(&self) -> TableSnapshot {
        TableSnapshot {
            states: self.states.clone(),
            current: self.current,
            next_id: self.next_id,
            revision: self.revision,
        }
    }
}

/// 预求值的显隐结果。`hidden` 以共享指针交给 Visibility，内容不变时同一份。
#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Mask {
    hidden: Arc<HashSet<Entity>>,
    // 可见祖先下含隐藏内容的直属子枝数；全可见或已隐藏的节点不占用条目。
    partial: HashMap<Entity, usize>,
    blocked: HashMap<Entity, Entity>,
}

impl Mask {
    fn empty() -> Arc<Self> {
        static EMPTY: OnceLock<Arc<Mask>> = OnceLock::new();
        EMPTY.get_or_init(|| Arc::new(Mask::default())).clone()
    }
}

struct Cached {
    revision: u64,
    topo: u64,
    mask: Arc<Mask>,
}

type Children = HashMap<Entity, Vec<Entity>>;

/// 按状态与拓扑版本缓存求值结果。只读入口用内部可变性，静帧命中不重算。
#[derive(Default, Resource)]
pub(crate) struct Cache {
    entries: Mutex<HashMap<u64, Cached>>,
    // 子项邻接只随拓扑失效；规则编辑复用同一份，不重建也不扫描全树。
    children: Mutex<Option<(u64, Arc<Children>)>>,
}

fn build_children(w: &World) -> Children {
    let mut children = Children::new();
    if let Some(mut query) = w.try_query::<(Entity, &Node)>() {
        for (id, node) in query.iter(w) {
            if let Some(parent) = node.parent {
                children.entry(parent).or_default().push(id);
            }
        }
    }
    children
}

/// 同拓扑下复用子项邻接；没有缓存资源时按需构建一次。
fn children_map(w: &World) -> Arc<Children> {
    let revision = topo(w);
    let Some(cache) = w.get_resource::<Cache>() else {
        return Arc::new(build_children(w));
    };
    {
        let cached = cache.children.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((topo, map)) = &*cached
            && *topo == revision
        {
            return map.clone();
        }
    }
    let map = Arc::new(build_children(w));
    *cache.children.lock().unwrap_or_else(|e| e.into_inner()) = Some((revision, map.clone()));
    map
}

fn kids<'a>(
    forest: Option<&'a crate::hierarchy::Forest>,
    own: Option<&'a Children>,
    id: Entity,
) -> &'a [Entity] {
    if let Some(forest) = forest {
        return forest.nodes.get(&id).map_or(&[], |b| b.children.as_slice());
    }
    own.and_then(|map| map.get(&id))
        .map_or(&[], |v| v.as_slice())
}

fn topo(w: &World) -> u64 {
    Trees.revision(w)
}

fn lock(cache: &Cache) -> std::sync::MutexGuard<'_, HashMap<u64, Cached>> {
    cache.entries.lock().unwrap_or_else(|e| e.into_inner())
}

fn compute(w: &World, state: &State) -> Mask {
    let active: Vec<Entity> = state
        .rules
        .iter()
        .filter(|(_, r)| **r == Rule::Hide)
        .map(|(e, _)| *e)
        .filter(|&e| w.get::<Node>(e).is_some())
        .collect();
    if active.is_empty() {
        return Mask::default();
    }
    // 层级快照是当前版本时直接借它；否则用本模块按拓扑缓存的子项表。
    let forest = w
        .get_resource::<crate::hierarchy::Forest>()
        .filter(|f| f.revision == topo(w));
    let own = forest.is_none().then(|| children_map(w));
    let mut hidden: HashSet<Entity> = HashSet::new();
    let mut blocked: HashMap<Entity, Entity> = HashMap::new();
    let mut stack: Vec<(Entity, Entity)> = Vec::with_capacity(active.len());
    for &root in &active {
        hidden.insert(root);
        blocked.insert(root, root);
        stack.push((root, root));
    }
    while let Some((id, blocker)) = stack.pop() {
        for &kid in kids(forest, own.as_deref(), id) {
            if !hidden.insert(kid) {
                continue;
            }
            let source = if state.rules.get(&kid) == Some(&Rule::Hide) {
                kid
            } else {
                blocker
            };
            blocked.insert(kid, source);
            stack.push((kid, source));
        }
    }
    let mut mask = Mask {
        hidden: Arc::new(hidden),
        partial: HashMap::new(),
        blocked,
    };
    for root in active {
        mask.propagate(w, root, true);
    }
    mask
}

fn mask_for(w: &World, state: &State) -> Arc<Mask> {
    let revision = state.revision;
    let topo = topo(w);
    let Some(cache) = w.get_resource::<Cache>() else {
        return Arc::new(compute(w, state));
    };
    let mut entries = lock(cache);
    if let Some(cached) = entries.get(&state.id)
        && cached.revision == revision
        && cached.topo == topo
    {
        return cached.mask.clone();
    }
    let mask = Arc::new(compute(w, state));
    entries.insert(
        state.id,
        Cached {
            revision,
            topo,
            mask: mask.clone(),
        },
    );
    mask
}

fn current_mask(w: &World) -> Arc<Mask> {
    match w.get_resource::<Table>() {
        Some(table) => mask_for(w, table.current_state()),
        None => Mask::empty(),
    }
}

fn install_cache(w: &World, state: &State, topo: u64, mask: Arc<Mask>) {
    if let Some(cache) = w.get_resource::<Cache>() {
        lock(cache).insert(
            state.id,
            Cached {
                revision: state.revision,
                topo,
                mask,
            },
        );
    }
}

fn prune_cache(w: &World) {
    let (Some(table), Some(cache)) = (w.get_resource::<Table>(), w.get_resource::<Cache>()) else {
        return;
    };
    let ids: HashSet<u64> = table.states.iter().map(|s| s.id).collect();
    lock(cache).retain(|id, _| ids.contains(id));
}

fn bump(w: &mut World) {
    if let Some(mut table) = w.get_resource_mut::<Table>() {
        table.revision = table.revision.wrapping_add(1);
    }
}

/// 当前活动视图绑定的显示状态。无状态世界返回默认状态 0。
pub fn current(w: &World) -> u64 {
    w.get_resource::<Table>().map_or(0, |t| t.current)
}

/// 显示状态表的变更版本。任何编辑、切换、绑定、撤销或重做都会改变它。
pub fn revision(w: &World) -> u64 {
    w.get_resource::<Table>().map_or(0, |t| t.revision)
}

/// 状态列表条目。`users` 只统计已保存的引用机位数，不含当前活动视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub id: u64,
    pub name: String,
    pub users: usize,
}

/// 列出全部显示状态。无状态世界提供一个可用的默认状态。
pub fn list(w: &World) -> Vec<Info> {
    let Some(table) = w.get_resource::<Table>() else {
        return vec![Info {
            id: 0,
            name: DEFAULT_NAME.to_owned(),
            users: 0,
        }];
    };
    let mut users: HashMap<u64, usize> = HashMap::new();
    if let Some(mut query) = w.try_query::<(Entity, &Bookmark, &Node)>() {
        for (_, bookmark, _) in query.iter(w) {
            if let Some(state) = bookmark.state {
                *users.entry(state).or_default() += 1;
            }
        }
    }
    table
        .states
        .iter()
        .map(|s| Info {
            id: s.id,
            name: s.name.clone(),
            users: users.get(&s.id).copied().unwrap_or(0),
        })
        .collect()
}

/// 单节点显隐求值。`visible` 只看自身与祖先的局部规则，不含裁剪框过滤。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eye {
    pub local: Rule,
    pub visible: bool,
    pub partial: bool,
    pub blocked_by: Option<Entity>,
}

/// 局部规则是继承、显示或隐藏；任一祖先（含自身）隐藏即不可见，显式显示不能越过。
/// `blocked_by` 是最近的隐藏来源（自身为隐藏时就是自身）。`partial` 表示自身可见但有隐藏后代。
pub fn eye(w: &World, id: Entity) -> Eye {
    let Some(table) = w.get_resource::<Table>() else {
        return Eye {
            local: Rule::Inherit,
            visible: true,
            partial: false,
            blocked_by: None,
        };
    };
    let state = table.current_state();
    let local = state.rules.get(&id).copied().unwrap_or(Rule::Inherit);
    let mask = current_mask(w);
    let visible = !mask.hidden.contains(&id);
    Eye {
        local,
        visible,
        partial: visible && mask.partial.contains_key(&id),
        blocked_by: if visible {
            None
        } else {
            mask.blocked.get(&id).copied()
        },
    }
}

/// 已预求值的当前隐藏集。无状态或没有隐藏规则时返回共享空集。
pub fn hidden(w: &World) -> Arc<HashSet<Entity>> {
    current_mask(w).hidden.clone()
}

/// 指定机位（状态）的隐藏集，供离线求值；`None` 表示当前活动状态。
pub(crate) fn hidden_for(w: &World, state: Option<u64>) -> Arc<HashSet<Entity>> {
    let Some(table) = w.get_resource::<Table>() else {
        return Mask::empty().hidden.clone();
    };
    match state.and_then(|id| table.state(id)) {
        Some(state) => mask_for(w, state).hidden.clone(),
        None => current_mask(w).hidden.clone(),
    }
}

/// 拓扑变化时更新当前状态的隐藏集并原子发布。无状态或当前状态没有隐藏规则时零扫描。
pub(crate) fn structure<T>(w: &mut World, sync: impl FnOnce(&mut World) -> Result<T>) -> Result<T> {
    let Some(state) = w.get_resource::<Table>().map(|t| t.current_state().clone()) else {
        return sync(w);
    };
    if !state.rules.values().any(|r| *r == Rule::Hide) {
        return sync(w);
    }
    // 已安装的掩码描述旧拓扑（缓存键的拓扑版本可能已过期），不能按新拓扑重算。
    let previous = w
        .get_resource::<Cache>()
        .and_then(|cache| lock(cache).get(&state.id).map(|cached| cached.mask.clone()))
        .unwrap_or_else(Mask::empty);
    let next = Arc::new(compute(w, &state));
    let topo = topo(w);
    let changed = previous.hidden != next.hidden || previous.partial != next.partial;
    install_cache(w, &state, topo, next);
    match sync(w) {
        Ok(value) => {
            if changed {
                bump(w);
            }
            Ok(value)
        }
        Err(err) => {
            install_cache(w, &state, topo, previous);
            Err(err)
        }
    }
}

/// 显示编辑命令。`operation` 冻结文档与显示版本，执行时过期即拒绝。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Switch(u64),
    Rename(String),
    Duplicate(String),
    Remove { state: u64, replacement: u64 },
    Set(Vec<Entity>, Rule),
    Bind { camera: Entity, state: u64 },
}

/// 提交一次显示编辑。成功只写一条历史并广播 `SceneChange::Display`。
pub fn operation(w: &World, edit: Edit) -> Operation {
    Operation::document(Command {
        world: w.id(),
        revision: revision(w),
        edit,
    })
}

fn name_check(value: &str) -> Result<String> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && !value.chars().any(char::is_control),
        "请输入非空的单行名称"
    );
    Ok(value.to_owned())
}

pub(crate) fn state_exists(w: &World, id: u64) -> bool {
    match w.get_resource::<Table>() {
        Some(table) => table.state(id).is_some(),
        None => id == 0,
    }
}

struct Command {
    world: WorldId,
    revision: u64,
    edit: Edit,
}

impl Command {
    fn check(&self, w: &World) -> Result<()> {
        ensure!(w.id() == self.world, "文档已切换");
        ensure!(revision(w) == self.revision, "显示状态已变化，请重新操作");
        ensure!(Transforms.editing_idle(w), "请先结束拖动或播放");
        match &self.edit {
            Edit::Switch(id) => ensure!(state_exists(w, *id), "显示状态不存在"),
            Edit::Rename(name) | Edit::Duplicate(name) => {
                name_check(name)?;
            }
            Edit::Remove { state, replacement } => {
                ensure!(state_exists(w, *state), "显示状态不存在");
                ensure!(state_exists(w, *replacement), "替换显示状态不存在");
                ensure!(state != replacement, "替换状态不能是待删除状态");
                let count = w.get_resource::<Table>().map_or(1, |t| t.states.len());
                ensure!(count > 1, "不能删除最后一个显示状态");
            }
            Edit::Set(ids, _) => {
                for &id in ids {
                    ensure!(w.get::<Node>(id).is_some(), "节点已删除");
                }
            }
            Edit::Bind { camera, state } => {
                ensure!(
                    w.get::<Node>(*camera).is_some() && w.get::<Bookmark>(*camera).is_some(),
                    "该节点不是已保存机位"
                );
                ensure!(state_exists(w, *state), "显示状态不存在");
            }
        }
        Ok(())
    }
}

impl Request for Command {
    fn validate(&self, _api: &Transforms, w: &World) -> Result<()> {
        self.check(w)
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        self.validate(api, w)?;
        crate::transforms::history::ensure_idle(w)?;
        let Some(change) = apply_edit(w, &self.edit)? else {
            return Ok(Outcome {
                created: None,
                update: (0, false),
            });
        };
        if let Err(err) = publish(w, SceneChange::Display) {
            change.apply(w, false)?;
            // 同步失败不消耗版本：回滚后仍保持编辑前的显示版本。
            if let Some(mut table) = w.get_resource_mut::<Table>() {
                table.revision = self.revision;
            }
            return Err(err);
        }
        crate::transforms::history::push_display(w, Arc::new(change));
        Ok(Outcome {
            created: None,
            update: (0, false),
        })
    }
}

/// 第一次显示编辑或新建机位时从当前活动视图的裁剪选择物化默认状态。
pub(crate) fn materialize(w: &mut World) {
    if w.get_resource::<Table>().is_none() {
        let clips = ViewState::read(w).current_clips().clone();
        w.insert_resource(Table {
            states: vec![Arc::new(State {
                id: 0,
                name: DEFAULT_NAME.to_owned(),
                rules: HashMap::new(),
                clips,
                revision: 1,
            })],
            current: 0,
            next_id: 1,
            revision: 1,
            seq: 1,
        });
    }
    w.init_resource::<Cache>();
}

fn clone_state(table: &mut Table, id: u64) -> State {
    let state = table.state(id).expect("显示状态");
    (**state).clone()
}

fn put_state(table: &mut Table, mut state: State) {
    table.seq = table.seq.wrapping_add(1);
    state.revision = table.seq;
    let index = table
        .states
        .iter()
        .position(|s| s.id == state.id)
        .expect("显示状态");
    table.states[index] = Arc::new(state);
}

fn recalled(w: &World) -> Option<Entity> {
    w.get_resource::<ViewState>().and_then(|v| v.recalled)
}

fn live_bookmarks(w: &World) -> Vec<(Entity, Option<u64>)> {
    let mut rows = Vec::new();
    if let Some(mut query) = w.try_query::<(Entity, &Bookmark, &Node)>() {
        for (id, bookmark, _) in query.iter(w) {
            rows.push((id, bookmark.state));
        }
    }
    rows
}

fn apply_edit(w: &mut World, edit: &Edit) -> Result<Option<Change>> {
    materialize(w);
    let before = w.get_resource::<Table>().expect("显示状态表").snapshot();
    let mut bindings: Vec<(Entity, Option<u64>, Option<u64>)> = Vec::new();
    // 先归并本次真正改变了阻挡关系的根；同批父子交叉只遍历一次。
    let dirty = if let Edit::Set(ids, rule) = edit {
        let old = w.resource::<Table>().current_state();
        let changed: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| (old.rules.get(id) == Some(&Rule::Hide)) != (*rule == Rule::Hide))
            .collect();
        let roots = if changed.len() < 2 {
            changed
        } else {
            Transforms.branch_roots(w, &changed)?
        };
        Some(roots.into_boxed_slice())
    } else {
        None
    };
    let mut changed = false;
    match edit {
        Edit::Switch(id) => {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            if table.current != *id {
                table.current = *id;
                changed = true;
            }
        }
        Edit::Rename(name) => {
            let name = name_check(name)?;
            let mut table = w.get_resource_mut::<Table>().unwrap();
            let current = table.current;
            let mut state = clone_state(&mut table, current);
            if state.name != name {
                state.name = name;
                put_state(&mut table, state);
                changed = true;
            }
        }
        Edit::Duplicate(name) => {
            let name = name_check(name)?;
            let (id, current) = {
                let mut table = w.get_resource_mut::<Table>().unwrap();
                let current = table.current;
                let mut copy = clone_state(&mut table, current);
                let id = table.next_id;
                table.next_id = table.next_id.wrapping_add(1);
                copy.id = id;
                copy.name = name;
                table.seq = table.seq.wrapping_add(1);
                copy.revision = table.seq;
                table.states.push(Arc::new(copy));
                table.states.sort_unstable_by_key(|s| s.id);
                table.current = id;
                (id, current)
            };
            changed = true;
            // 当前在编辑的已取回机位跟随副本，其他共享机位仍绑定原状态。
            if let Some(camera) = recalled(w)
                && w.get::<Node>(camera).is_some()
                && w.get::<Bookmark>(camera)
                    .is_some_and(|b| b.state == Some(current))
            {
                w.get_mut::<Bookmark>(camera).unwrap().state = Some(id);
                bindings.push((camera, Some(current), Some(id)));
            }
        }
        Edit::Remove { state, replacement } => {
            let cams: Vec<(Entity, Option<u64>)> = live_bookmarks(w)
                .into_iter()
                .filter(|(_, bound)| *bound == Some(*state))
                .collect();
            for (camera, before_state) in cams {
                w.get_mut::<Bookmark>(camera).unwrap().state = Some(*replacement);
                bindings.push((camera, before_state, Some(*replacement)));
            }
            let mut table = w.get_resource_mut::<Table>().unwrap();
            table.states.retain(|s| s.id != *state);
            if table.current == *state {
                table.current = *replacement;
            }
            changed = true;
        }
        Edit::Set(ids, rule) => {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            let current = table.current;
            let mut state = clone_state(&mut table, current);
            let mut any = false;
            for &id in ids {
                match rule {
                    Rule::Inherit => any |= state.rules.remove(&id).is_some(),
                    r => any |= state.rules.insert(id, *r) != Some(*r),
                }
            }
            if any {
                put_state(&mut table, state);
                changed = true;
            }
        }
        Edit::Bind { camera, state } => {
            let before_state = w.get::<Bookmark>(*camera).and_then(|b| b.state);
            if before_state != Some(*state) {
                w.get_mut::<Bookmark>(*camera).unwrap().state = Some(*state);
                bindings.push((*camera, before_state, Some(*state)));
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    if let Some(roots) = &dirty {
        incremental::refresh(w, &before, roots);
    }
    let mut change = finish(w, before, bindings)?;
    if let Some(change) = &mut change {
        change.dirty = dirty;
    }
    Ok(change)
}

/// 各机位的裁剪镜像随绑定状态更新；只改确实不一致的项。
fn sync_mirrors(w: &mut World) {
    let updates = {
        let Some(table) = w.get_resource::<Table>() else {
            return;
        };
        let mut updates = Vec::new();
        if let Some(mut query) = w.try_query::<(Entity, &Bookmark)>() {
            for (id, bookmark) in query.iter(w) {
                if let Some(state) = bookmark.state.and_then(|s| table.state(s))
                    && state.clips != bookmark.clips
                {
                    updates.push((id, state.clips.clone()));
                }
            }
        }
        updates
    };
    for (id, clips) in updates {
        if let Some(mut bookmark) = w.get_mut::<Bookmark>(id) {
            bookmark.clips = clips;
        }
    }
}

/// 当前状态的裁剪选择交给裁剪服务原子更新活动视图并重算可见性。
/// 不提前写 ViewState.current，否则 select 会误判名单未变而跳过求值。
fn apply_view(w: &mut World) -> Result<()> {
    let Some(clips) = w
        .get_resource::<Table>()
        .map(|table| table.current_state().clips.clone())
    else {
        return Ok(());
    };
    crate::transforms::clips::select(w, clips)
}

fn rollback(
    w: &mut World,
    before: &TableSnapshot,
    bindings: &[(Entity, Option<u64>, Option<u64>)],
) {
    if let Some(mut table) = w.get_resource_mut::<Table>() {
        table.states = before.states.clone();
        table.current = before.current;
        table.next_id = before.next_id;
        table.revision = before.revision;
    }
    for (entity, before_state, _) in bindings {
        if let Some(mut bookmark) = w.get_mut::<Bookmark>(*entity) {
            bookmark.state = *before_state;
        }
    }
    sync_mirrors(w);
    let _ = apply_view(w);
    prune_cache(w);
}

fn finish(
    w: &mut World,
    before: TableSnapshot,
    bindings: Vec<(Entity, Option<u64>, Option<u64>)>,
) -> Result<Option<Change>> {
    bump(w);
    sync_mirrors(w);
    if let Err(err) = apply_view(w) {
        rollback(w, &before, &bindings);
        return Err(err);
    }
    prune_cache(w);
    let after = w.get_resource::<Table>().expect("显示状态表").snapshot();
    Ok(Some(Change {
        dirty: None,
        before,
        after,
        bindings,
    }))
}

/// 表快照只复制状态表头与共享指针；未改动的状态在前后记录间共享同一份。
#[derive(Clone)]
struct TableSnapshot {
    states: Vec<Arc<State>>,
    current: u64,
    next_id: u64,
    // 只用于失败回滚：恢复编辑前的版本号，避免作废其他未过期的显示请求。
    revision: u64,
}

/// 一步显示历史的完整记录。绑定只记变化项；撤销/重做会同步镜像并重算可见性。
pub(crate) struct Change {
    dirty: Option<Box<[Entity]>>,
    before: TableSnapshot,
    after: TableSnapshot,
    bindings: Vec<(Entity, Option<u64>, Option<u64>)>,
}

impl Change {
    pub(crate) fn apply(&self, w: &mut World, forward: bool) -> Result<()> {
        let Some(table) = w.get_resource::<Table>() else {
            return Ok(());
        };
        let before = table.snapshot();
        let previous: Vec<(Entity, Option<u64>, Option<u64>)> = self
            .bindings
            .iter()
            .map(|(entity, before, after)| {
                (*entity, if forward { *before } else { *after }, *after)
            })
            .collect();
        for (entity, before_state, after_state) in &self.bindings {
            if let Some(mut bookmark) = w.get_mut::<Bookmark>(*entity) {
                bookmark.state = if forward { *after_state } else { *before_state };
            }
        }
        {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            let snapshot = if forward { &self.after } else { &self.before };
            table.states = snapshot.states.clone();
            table.current = snapshot.current;
            table.next_id = snapshot.next_id;
            table.revision = table.revision.wrapping_add(1);
        }
        if let Some(roots) = &self.dirty {
            incremental::refresh(w, &before, roots);
        }
        sync_mirrors(w);
        if let Err(err) = apply_view(w) {
            rollback(w, &before, &previous);
            return Err(err);
        }
        prune_cache(w);
        Ok(())
    }
}

fn users_of(w: &World, state: u64) -> usize {
    live_bookmarks(w)
        .into_iter()
        .filter(|(_, bound)| *bound == Some(state))
        .count()
}

/// 相机改当前机位的裁剪名单。当前状态仍被已保存机位引用时，先把活动视图拆到副本再改。
pub(crate) fn set_current_clips(w: &mut World, next: ClipSet) -> Result<Option<Change>> {
    next.check_world(w)?;
    materialize(w);
    let (state, before) = {
        let table = w.get_resource::<Table>().unwrap();
        (table.current_state().clone(), table.snapshot())
    };
    if state.clips == next {
        return Ok(None);
    }
    let shared = users_of(w, state.id) > 0;
    {
        let mut table = w.get_resource_mut::<Table>().unwrap();
        if shared {
            let id = table.next_id;
            table.next_id = table.next_id.wrapping_add(1);
            table.seq = table.seq.wrapping_add(1);
            let mut copy = (*state).clone();
            copy.id = id;
            copy.revision = table.seq;
            copy.clips = next;
            table.states.push(Arc::new(copy));
            table.states.sort_unstable_by_key(|s| s.id);
            table.current = id;
        } else {
            let mut state = clone_state(&mut table, state.id);
            state.clips = next;
            put_state(&mut table, state);
        }
    }
    finish(w, before, Vec::new())
}

/// 取回已保存机位：切到它绑定的状态并应用其裁剪选择，作为相机同一条历史。
pub(crate) fn recall(w: &mut World, state: Option<u64>, clips: ClipSet) -> Result<Option<Change>> {
    materialize(w);
    let before = w.get_resource::<Table>().unwrap().snapshot();
    let mut changed = false;
    {
        let mut table = w.get_resource_mut::<Table>().unwrap();
        if let Some(id) = state
            && table.state(id).is_some()
            && table.current != id
        {
            table.current = id;
            changed = true;
        }
        let current = table.current;
        let mut state = clone_state(&mut table, current);
        if state.clips != clips {
            state.clips = clips;
            put_state(&mut table, state);
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    finish(w, before, Vec::new())
}

/// 无状态导入或追加时，为仍没有有效绑定的机位各建一个独立状态。
pub(crate) fn adopt_legacy(w: &mut World) {
    materialize(w);
    let mut clips_rows: Vec<(Entity, Option<u64>, ClipSet)> = Vec::new();
    if let Some(mut query) = w.try_query::<(Entity, &Bookmark, &Node)>() {
        for (id, bookmark, _) in query.iter(w) {
            clips_rows.push((id, bookmark.state, bookmark.clips.clone()));
        }
    }
    let existing: HashSet<u64> = w
        .get_resource::<Table>()
        .map(|t| t.states.iter().map(|s| s.id).collect())
        .unwrap_or_default();
    let mut changed = false;
    for (camera, state, clips) in clips_rows {
        if state.is_some_and(|id| existing.contains(&id)) {
            continue;
        }
        let clips = if clips.check_world(w).is_ok() {
            clips
        } else {
            ClipSet::default()
        };
        let name = w
            .get::<Label>(camera)
            .map(|l| l.0.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "机位".to_owned());
        let id = {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            let id = table.next_id;
            table.next_id = table.next_id.wrapping_add(1);
            table.seq = table.seq.wrapping_add(1);
            let state = State {
                id,
                name,
                rules: HashMap::new(),
                clips,
                revision: table.seq,
            };
            table.states.push(Arc::new(state));
            table.states.sort_unstable_by_key(|s| s.id);
            id
        };
        if let Some(mut bookmark) = w.get_mut::<Bookmark>(camera) {
            bookmark.state = Some(id);
        }
        changed = true;
    }
    if changed {
        bump(w);
        sync_mirrors(w);
        let _ = apply_view(w);
        prune_cache(w);
    }
}

/// 彻底释放的实体不再保留规则引用。停放期间撤销复活不受影响。
pub(crate) fn forget(w: &mut World) {
    let Some(states) = w.get_resource::<Table>().map(|t| t.states.clone()) else {
        return;
    };
    let mut seq = w.get_resource::<Table>().unwrap().seq;
    let mut changed = false;
    let mut next = Vec::with_capacity(states.len());
    for state in states {
        if state.rules.keys().all(|e| w.get_entity(*e).is_ok()) {
            next.push(state);
            continue;
        }
        let mut fresh = (*state).clone();
        fresh.rules.retain(|e, _| w.get_entity(*e).is_ok());
        seq = seq.wrapping_add(1);
        fresh.revision = seq;
        next.push(Arc::new(fresh));
        changed = true;
    }
    if changed {
        {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            table.states = next;
            table.seq = seq;
            table.revision = table.revision.wrapping_add(1);
        }
        prune_cache(w);
    }
}

// ===== 存档、追加与粘贴的状态交换接口 =====\n
/// 裁剪框成员选择的三种语义：跟随场景、明确无框、指定框。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipChoice {
    Scene,
    Empty,
    Only(Vec<Entity>),
}

impl ClipChoice {
    fn of(set: &ClipSet) -> Self {
        match set.ids() {
            None => Self::Scene,
            Some([]) => Self::Empty,
            Some(ids) => Self::Only(ids.to_vec()),
        }
    }
    fn resolve(&self, w: &World) -> Result<ClipSet> {
        match self {
            Self::Scene => Ok(ClipSet::default()),
            Self::Empty => Ok(ClipSet::empty(w)),
            Self::Only(ids) => ClipSet::only(w, ids.clone()),
        }
    }
    fn remap(&self, w: &World, map: &HashMap<Entity, Entity>) -> ClipSet {
        match self {
            Self::Scene => ClipSet::default(),
            Self::Empty => ClipSet::empty(w),
            Self::Only(ids) => {
                let mapped = ids.iter().filter_map(|id| map.get(id).copied()).collect();
                ClipSet::from_ids(w, mapped)
            }
        }
    }
}

/// 单个显示状态的交换数据。实体号只在当前文档内有效。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSnapshot {
    pub id: u64,
    pub name: String,
    pub rules: Vec<(Entity, Rule)>,
    pub clips: ClipChoice,
}

/// 整份文档显示状态的交换数据。`bindings` 只含已保存机位；活动视图即 `current`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub current: u64,
    pub states: Vec<StateSnapshot>,
    pub bindings: Vec<(Entity, u64)>,
}

/// 只读导出，不触发求值。无状态世界导出默认状态 0。
pub fn snapshot(w: &World) -> Snapshot {
    let Some(table) = w.get_resource::<Table>() else {
        return Snapshot {
            current: 0,
            states: vec![StateSnapshot {
                id: 0,
                name: DEFAULT_NAME.to_owned(),
                rules: Vec::new(),
                clips: ClipChoice::of(ViewState::read(w).current_clips()),
            }],
            bindings: Vec::new(),
        };
    };
    let states = table
        .states
        .iter()
        .map(|s| {
            let mut rules: Vec<(Entity, Rule)> = s.rules.iter().map(|(e, r)| (*e, *r)).collect();
            rules.sort_unstable_by_key(|(e, _)| e.to_bits());
            StateSnapshot {
                id: s.id,
                name: s.name.clone(),
                rules,
                clips: ClipChoice::of(&s.clips),
            }
        })
        .collect();
    let mut bindings: Vec<(Entity, u64)> = live_bookmarks(w)
        .into_iter()
        .filter_map(|(id, state)| state.map(|s| (id, s)))
        .collect();
    bindings.sort_unstable_by_key(|(id, _)| id.to_bits());
    Snapshot {
        current: table.current,
        states,
        bindings,
    }
}

/// 新解码文档整表替换。不写历史；未绑定的机位按裁剪选择各建独立状态。
pub fn restore(w: &mut World, snapshot: &Snapshot) -> Result<()> {
    ensure!(!snapshot.states.is_empty(), "显示状态表不能为空");
    let mut seen = HashSet::new();
    let mut states = Vec::with_capacity(snapshot.states.len());
    // 状态版本号在文档内单调递增，避免与已缓存的旧内容同键。
    let mut seq = w.get_resource::<Table>().map_or(0, |t| t.seq);
    for state in &snapshot.states {
        ensure!(seen.insert(state.id), "显示状态编号重复");
        let name = name_check(&state.name)?;
        seq += 1;
        states.push(Arc::new(State {
            id: state.id,
            name,
            rules: state
                .rules
                .iter()
                .filter(|(_, r)| *r != Rule::Inherit)
                .map(|(e, r)| (*e, *r))
                .collect(),
            clips: state.clips.resolve(w)?,
            revision: seq,
        }));
    }
    states.sort_unstable_by_key(|s| s.id);
    let current = if seen.contains(&snapshot.current) {
        snapshot.current
    } else {
        states[0].id
    };
    let next_id = states
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .wrapping_add(1);
    let revision = w
        .get_resource::<Table>()
        .map_or(0, |t| t.revision)
        .wrapping_add(1);
    w.insert_resource(Table {
        states,
        current,
        next_id,
        revision,
        seq,
    });
    w.init_resource::<Cache>();
    let bindings: HashMap<Entity, u64> = snapshot.bindings.iter().copied().collect();
    for (camera, _) in live_bookmarks(w) {
        if let Some(mut bookmark) = w.get_mut::<Bookmark>(camera) {
            bookmark.state = bindings.get(&camera).copied();
        }
    }
    adopt_legacy(w);
    sync_mirrors(w);
    apply_view(w)?;
    prune_cache(w);
    Ok(())
}

/// 追加整份文档：来源状态各自分配新 id，规则与裁剪按 `map` 重映射，机位绑定跟随。
/// 目标当前状态与已有绑定不变。
pub fn merge(
    w: &mut World,
    snapshot: &Snapshot,
    map: &HashMap<Entity, Entity>,
) -> Result<HashMap<u64, u64>> {
    materialize(w);
    let mut ids = HashMap::new();
    let mut fresh = Vec::with_capacity(snapshot.states.len());
    for state in &snapshot.states {
        let (id, seq) = {
            let mut table = w.get_resource_mut::<Table>().unwrap();
            let id = table.next_id;
            table.next_id = table.next_id.wrapping_add(1);
            table.seq = table.seq.wrapping_add(1);
            (id, table.seq)
        };
        let rules = state
            .rules
            .iter()
            .filter(|(_, r)| *r != Rule::Inherit)
            .filter_map(|(entity, rule)| map.get(entity).map(|mapped| (*mapped, *rule)))
            .collect();
        fresh.push(Arc::new(State {
            id,
            name: state.name.clone(),
            rules,
            clips: state.clips.remap(w, map),
            revision: seq,
        }));
        ids.insert(state.id, id);
    }
    {
        let mut table = w.get_resource_mut::<Table>().unwrap();
        table.states.extend(fresh);
        table.states.sort_unstable_by_key(|s| s.id);
        table.revision = table.revision.wrapping_add(1);
    }
    for (camera, state) in &snapshot.bindings {
        let Some(dst) = map.get(camera).copied() else {
            continue;
        };
        let Some(new_state) = ids.get(state).copied() else {
            continue;
        };
        if w.get::<Bookmark>(dst).is_some()
            && let Some(mut bookmark) = w.get_mut::<Bookmark>(dst)
        {
            bookmark.state = Some(new_state);
        }
    }
    adopt_legacy(w);
    sync_mirrors(w);
    apply_view(w)?;
    Ok(ids)
}

/// 跨窗口粘贴：只把规则并入目标当前状态，不新增状态、不改绑定与当前选择。
pub fn paste(w: &mut World, rules: &[(Entity, Rule)]) -> Result<()> {
    for (id, _) in rules {
        ensure!(w.get::<Node>(*id).is_some(), "节点已删除");
    }
    materialize(w);
    let before = w.get_resource::<Table>().unwrap().snapshot();
    let mut changed = false;
    {
        let mut table = w.get_resource_mut::<Table>().unwrap();
        let current = table.current;
        let mut state = clone_state(&mut table, current);
        for (id, rule) in rules {
            match rule {
                Rule::Inherit => changed |= state.rules.remove(id).is_some(),
                r => changed |= state.rules.insert(*id, *r) != Some(*r),
            }
        }
        if changed {
            put_state(&mut table, state);
        }
    }
    if changed {
        let _ = finish(w, before, Vec::new())?;
    }
    Ok(())
}

/// 已保存机位绑定的显示状态。停放的机位返回 None。
pub fn camera_state(w: &World, camera: Entity) -> Option<u64> {
    w.get::<Node>(camera)?;
    w.get::<Bookmark>(camera).and_then(|b| b.state)
}

#[cfg(test)]
#[path = "../tests/unit/display.rs"]
mod tests;
