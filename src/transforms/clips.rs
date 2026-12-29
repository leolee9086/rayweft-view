//! 场景框只记录局部几何和文档内的实例引用。位姿、父子传播和历史都归变换服务。
use super::{History, LiveGesture, Node, SceneChange, Transforms, history::Entry};
use crate::{
    camera::{ClipSet, ViewState},
    clipping::{ClipVolume, Filter, Placed, Visibility},
    native::Label,
    scene::Geometry,
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use glam::Mat4;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// 大范围筛选只在改名单时分配，变换、历史与帧快照都共享同一份。
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub shape: ClipVolume,
    pub filter: Arc<Filter>,
    pub enabled: bool,
}

// 不允许外部单独写组件而绕过验证、历史和快照。
#[derive(Component)]
struct Mounted(Clip);

mod boundary;
pub(super) use boundary::BoundaryDrag;
pub use boundary::Grip;

/// 编辑标记也要显示停用或被当前机位排除的框；停放的实体不属于场景。
pub fn visit(w: &World, mut visit: impl FnMut(Entity, Mat4, &Clip, bool)) {
    let Some(mut query) = w.try_query::<(Entity, &Node, &Mounted)>() else {
        return;
    };
    let views = ViewState::read(w);
    for (id, node, Mounted(config)) in query.iter(w) {
        visit(id, node.global, config, views.current_clips().includes(id));
    }
}

pub fn clip(w: &World, id: Entity) -> Option<&Clip> {
    w.get::<Node>(id)?;
    Some(&w.get::<Mounted>(id)?.0)
}

impl Clip {
    pub(super) fn check_targets(&self, w: &World) -> Result<()> {
        for &id in self
            .filter
            .include
            .iter()
            .flatten()
            .chain(&self.filter.exclude)
        {
            ensure!(
                w.get::<Node>(id).is_some() && w.get::<Geometry>(id).is_some(),
                "裁剪过滤引用的几何实例不可用 {}",
                id.to_bits()
            );
        }
        Ok(())
    }
}

/// 只查询装有框的节点。结构编辑重新校验引用；位姿采样复用已校验的不可变过滤。
fn evaluate(w: &mut World, poses: &HashMap<Entity, Mat4>) -> Result<Option<Visibility>> {
    evaluate_for(
        w,
        poses,
        &ViewState::read(w).current_clips().clone(),
        crate::display::hidden(w),
    )
}

fn evaluate_for(
    w: &mut World,
    poses: &HashMap<Entity, Mat4>,
    scope: &ClipSet,
    hidden: Arc<HashSet<Entity>>,
) -> Result<Option<Visibility>> {
    let mut rows = Vec::new();
    let mut mounted = false;
    for (id, node, Mounted(config)) in w.query::<(Entity, &Node, &Mounted)>().iter(w) {
        mounted = true;
        if poses.is_empty() {
            config.check_targets(w)?;
        }
        let global = poses.get(&id).copied().unwrap_or(node.global);
        let placed = Placed::shared(config.shape, global, config.filter.clone())?;
        if config.enabled && scope.includes(id) {
            rows.push((id, placed));
        }
    }
    // 换父级或进出停放区会改变 ECS 迭代顺序；稳定槽序使相同过滤可复用 GPU 表。
    rows.sort_unstable_by_key(|(id, _)| *id);
    let hides_geometry = hidden
        .iter()
        .any(|&id| w.get::<Node>(id).is_some() && w.get::<Geometry>(id).is_some());
    Ok((mounted || !hidden.is_empty()).then(|| Visibility::mounted(rows, hidden, hides_geometry)))
}

/// 预检在任何 Node 写回之前。未涉及框的编辑、拖动和静帧不发布新快照。
pub(super) fn moving(
    w: &mut World,
    writes: &[usize],
    order: &[super::Step],
    globals: &[Mat4],
) -> Result<Option<Visibility>> {
    if !w.contains_resource::<Visibility>() {
        return Ok(None);
    }
    let mut poses = HashMap::new();
    for &i in writes {
        let id = order[i].id;
        if let Some(Mounted(config)) = w.get::<Mounted>(id) {
            if config.enabled && ViewState::read(w).current_clips().includes(id) {
                poses.insert(id, globals[i]);
            } else {
                // 停用或不在当前机位内也应验证可逆性，但不使画面失效。
                Placed::shared(config.shape, globals[i], config.filter.clone())?;
            }
        }
    }
    if poses.is_empty() {
        return Ok(None);
    }
    evaluate(w, &poses)
}

/// 仅遍历挂载独立框的实体。相同名称用实体号区分，包含已停用框，供机位提前配置。
pub fn choices(w: &mut World) -> Vec<(Entity, Arc<str>, bool)> {
    let mut rows: Vec<_> = w
        .query_filtered::<(Entity, Option<&Label>, &Mounted), bevy_ecs::query::With<Node>>()
        .iter(w)
        .map(|(id, label, mounted)| {
            (
                id,
                label.map_or_else(|| "裁剪框".into(), |l| l.0.clone()),
                mounted.0.enabled,
            )
        })
        .collect();
    rows.sort_unstable_by_key(|row| row.0);
    rows
}

/// 离线机位可与视口共享裁剪框而不共享显隐。不可仅按框名单命中当前快照。
pub(crate) fn snapshot_for(
    w: &mut World,
    scope: &ClipSet,
    hidden: Arc<HashSet<Entity>>,
) -> Result<Option<Visibility>> {
    scope.check_world(w)?;
    if ViewState::read(w).current_clips() == scope && matches_mask(w, &hidden) {
        return Ok(w.get_resource::<Visibility>().cloned());
    }
    evaluate_for(w, &HashMap::new(), scope, hidden)
}

fn matches_mask(w: &World, hidden: &Arc<HashSet<Entity>>) -> bool {
    match w.get_resource::<Visibility>() {
        None => hidden.is_empty(),
        Some(v) => v.same_mask(hidden),
    }
}

/// 显示表和裁剪名单各自版本化。只改名称或切入等价机位不应重建掩码。
pub(crate) fn select(w: &mut World, next: ClipSet) -> Result<()> {
    next.check_world(w)?;
    let hidden = crate::display::hidden(w);
    let changed = ViewState::read(w).current_clips() != &next;
    if changed || !matches_mask(w, &hidden) {
        let snapshot = evaluate_for(w, &HashMap::new(), &next, hidden)?;
        if changed {
            w.get_resource_or_init::<ViewState>().current = next;
        }
        install(w, snapshot);
    }
    Ok(())
}

fn install(w: &mut World, next: Option<Visibility>) {
    if let Some(v) = next {
        w.insert_resource(v);
    } else {
        w.remove_resource::<Visibility>();
    }
}

/// 进入此处时结构已暂存，调用者负责回滚节点；这里保证快照也随同步成败一起提交。
pub(super) fn publish<T>(
    w: &mut World,
    ids: &[Entity],
    sync: impl FnOnce(&mut World) -> Result<T>,
) -> Result<T> {
    crate::display::structure(w, |w| publish_inner(w, ids, false, sync))
}

/// 同级排序或改父不会移动框的世界姿态，但可能跨越一个隐藏的祖先。
pub(super) fn structure<T>(w: &mut World, sync: impl FnOnce(&mut World) -> Result<T>) -> Result<T> {
    crate::display::structure(w, |w| publish_inner(w, &[], false, sync))
}

fn publish_inner<T>(
    w: &mut World,
    ids: &[Entity],
    refresh: bool,
    sync: impl FnOnce(&mut World) -> Result<T>,
) -> Result<T> {
    if !refresh && !ids.iter().any(|&id| w.get::<Mounted>(id).is_some()) {
        // 停放的实例仍持有 Geometry。不能让删除把 Some(集合) 悄悄扩大到全场。
        if w.contains_resource::<Visibility>()
            && ids
                .iter()
                .any(|&id| w.get::<Node>(id).is_none() && w.get::<Geometry>(id).is_some())
        {
            for Mounted(config) in w.query::<&Mounted>().iter(w) {
                config.check_targets(w)?;
            }
        }
        if matches_mask(w, &crate::display::hidden(w)) {
            return sync(w);
        }
    }
    let next = evaluate(w, &HashMap::new())?;
    let previous = w.get_resource::<Visibility>().cloned();
    install(w, next);
    match sync(w) {
        Ok(value) => Ok(value),
        Err(err) => {
            install(w, previous);
            Err(err)
        }
    }
}

/// 删除分支前只记录存活框的过滤交集。包含空集保持为空集，停用的框也保留其设置。
pub(super) fn detach_plan(w: &mut World, removed: &HashSet<Entity>) -> Vec<Change> {
    let mut changes = Vec::new();
    for (id, Mounted(before)) in w.query::<(Entity, &Mounted)>().iter(w) {
        if removed.contains(&id)
            || (before
                .filter
                .include
                .as_ref()
                .is_none_or(|set| set.is_disjoint(removed))
                && before.filter.exclude.is_disjoint(removed))
        {
            continue;
        }
        let mut filter = (*before.filter).clone();
        if let Some(include) = &mut filter.include {
            include.retain(|target| !removed.contains(target));
        }
        filter.exclude.retain(|target| !removed.contains(target));
        changes.push(Change {
            id,
            before: before.clone(),
            after: Clip {
                filter: Arc::new(filter),
                ..before.clone()
            },
        });
    }
    changes
}

/// 发布整组删除和过滤变更。先校验整批，再改变配置；任何失败都恢复配置和节点状态。
pub(super) fn publish_branch<T>(
    w: &mut World,
    ids: &[Entity],
    changes: &[Change],
    forward: bool,
    transition: impl FnOnce(&mut World) -> Result<()>,
    rollback: impl FnOnce(&mut World) -> Result<()>,
    sync: impl FnOnce(&mut World) -> Result<T>,
) -> Result<T> {
    let refresh = !changes.is_empty() || ids.iter().any(|&id| w.get::<Mounted>(id).is_some());
    for change in changes {
        ensure!(
            clip(w, change.id) == Some(change.pair(forward).0),
            "裁剪框已被其他操作修改"
        );
    }
    for change in changes {
        if forward {
            let (_, to) = change.pair(true);
            w.get_mut::<Mounted>(change.id).unwrap().0 = to.clone();
        }
    }
    if let Err(err) = transition(w) {
        if forward {
            for change in changes {
                let (from, _) = change.pair(true);
                w.get_mut::<Mounted>(change.id).unwrap().0 = from.clone();
            }
        }
        return Err(err);
    }
    if !forward {
        for change in changes {
            let (_, to) = change.pair(false);
            w.get_mut::<Mounted>(change.id).unwrap().0 = to.clone();
        }
    }
    let result = crate::display::structure(w, |w| publish_inner(w, ids, refresh, sync));
    match result {
        Ok(value) => Ok(value),
        Err(err) => {
            let rollback_result = if forward {
                rollback(w)
            } else {
                for change in changes {
                    let (from, _) = change.pair(false);
                    w.get_mut::<Mounted>(change.id).unwrap().0 = from.clone();
                }
                rollback(w)
            };
            if forward {
                for change in changes {
                    let (from, _) = change.pair(true);
                    w.get_mut::<Mounted>(change.id).unwrap().0 = from.clone();
                }
            }
            rollback_result?;
            Err(err)
        }
    }
}

#[derive(Clone)]
pub(super) struct Change {
    pub(super) id: Entity,
    pub(super) before: Clip,
    pub(super) after: Clip,
}

impl Change {
    fn pair(&self, forward: bool) -> (&Clip, &Clip) {
        if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        }
    }
}

impl Change {
    pub(super) fn apply<T>(
        &self,
        w: &mut World,
        forward: bool,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let id = self.id;
        ensure!(clip(w, id) == Some(from), "裁剪框已被其他操作修改");
        w.get_mut::<Mounted>(id).unwrap().0 = to.clone();
        let result = publish_inner(w, &[id], true, |w| sync(w, SceneChange::Clip(id)));
        if result.is_err() {
            w.get_mut::<Mounted>(id).unwrap().0 = from.clone();
        }
        result
    }
}

/// 只在文档交换边界使用的节点表下标，离开表之前必须重新绑定。
pub(crate) struct Record {
    pub node: usize,
    pub enabled: bool,
    pub shape: ClipVolume,
    pub include: Option<Vec<usize>>,
    pub exclude: Vec<usize>,
    pub drawings: Vec<super::drawings::Binding<usize>>,
}

pub(crate) fn records(w: &mut World, ids: &HashMap<Entity, usize>) -> Result<Vec<Record>> {
    let index = |e: &Entity| ids.get(e).copied().context("裁剪框引用了未导出的节点");
    let indices = |set: &std::collections::HashSet<Entity>| -> Result<Vec<usize>> {
        let mut v = set.iter().map(index).collect::<Result<Vec<_>>>()?;
        v.sort_unstable();
        Ok(v)
    };
    let mut result = Vec::new();
    for (id, Mounted(config), node) in w.query::<(Entity, &Mounted, &Node)>().iter(w) {
        config.check_targets(w)?;
        Placed::shared(config.shape, node.global, config.filter.clone())?;
        result.push(Record {
            node: index(&id)?,
            drawings: super::drawings::records(w, id, ids)?,
            enabled: config.enabled,
            shape: config.shape,
            include: config.filter.include.as_ref().map(indices).transpose()?,
            exclude: indices(&config.filter.exclude)?,
        });
    }
    result.sort_unstable_by_key(|r| r.node);
    Ok(result)
}

/// 打开和追加都在发布文档前调用。每条记录只允许指向本批新节点，不进入撤销栈。
pub(crate) fn restore(w: &mut World, records: Vec<Record>, nodes: &[Entity]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let entity = |i: usize| nodes.get(i).copied().context("裁剪框节点越界");
    let targets = |v: Vec<usize>| v.into_iter().map(entity).collect::<Result<_>>();
    let mut staged = HashMap::new();
    for r in records {
        let id = entity(r.node)?;
        ensure!(
            w.get::<Node>(id).is_some()
                && w.get::<Geometry>(id).is_none()
                && w.get::<Mounted>(id).is_none(),
            "裁剪框需要独立的变换节点"
        );
        let config = Clip {
            enabled: r.enabled,
            shape: r.shape,
            filter: Arc::new(Filter {
                include: r.include.map(targets).transpose()?,
                exclude: targets(r.exclude)?,
            }),
        };
        let drawings = super::drawings::restore(w, r.drawings, nodes)?;
        ensure!(
            staged.insert(id, (Mounted(config), drawings)).is_none(),
            "同一节点重复绑定裁剪框"
        );
    }
    for (id, mounted) in staged {
        w.entity_mut(id).insert(mounted);
    }
    // 失败时由导入器放弃本批新节点；已有框和旧快照不变。
    let visibility = evaluate(w, &HashMap::new())?;
    install(w, visibility);
    Ok(())
}

impl Transforms {
    pub fn create_clip<T>(
        &self,
        w: &mut World,
        name: &str,
        global: Mat4,
        config: Clip,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<(Entity, T)> {
        let bundle = (
            Node {
                source_index: usize::MAX,
                parent: None,
                local: global,
                global,
            },
            Label(super::tree::name(name)?),
            Mounted(config),
            super::drawings::Drawings::default(),
        );
        self.create_root(w, bundle, |w, id| sync(w, SceneChange::Inserted(id)))
    }

    /// 相同配置不产生历史，不触发同步，也不截断已有的重做分支。
    pub fn configure_clip<T>(
        &self,
        w: &mut World,
        id: Entity,
        after: Clip,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        self.configure_clip_gesture(w, id, after, None, sync)
    }

    /// 面板实时边界：同一手势内的相邻配置在历史中合并为一步撤销。
    pub fn configure_clip_live<T>(
        &self,
        w: &mut World,
        id: Entity,
        after: Clip,
        gesture: &LiveGesture,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        self.configure_clip_gesture(w, id, after, Some(gesture.clone()), sync)
    }

    fn configure_clip_gesture<T>(
        &self,
        w: &mut World,
        id: Entity,
        after: Clip,
        gesture: Option<LiveGesture>,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let before = clip(w, id).context("需要活动的裁剪框")?.clone();
        if before == after {
            return Ok(None);
        }
        let change = Arc::new(Change { id, before, after });
        let status = change.apply(w, true, sync)?;
        History::push(
            w,
            match gesture {
                Some(gesture) => Entry::ClipLive(change, gesture),
                None => Entry::Clip(change),
            },
        );
        Ok(Some(status))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/clips.rs"]
mod tests;
