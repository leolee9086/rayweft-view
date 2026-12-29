//! 场景树的结构事务。删除时保留实体代次和插件组件，文档查询只看活动节点。
use super::{
    ChildrenIndex, HierarchyRevision, History, Node, Transforms,
    history::{Entry, Parked, SceneChange},
};
use crate::native::Label;
use anyhow::{Context, Result, ensure};
use bevy_ecs::{
    entity_disabling::Disabled,
    prelude::{Entity, World},
};
use glam::Mat4;
use std::sync::Arc;

/// 操作按同一份活动拓扑快照遍历整条分支，根本身也计入。
pub(super) fn branch_ids(w: &mut World, id: Entity) -> Result<Vec<Entity>> {
    forest(w, [id])
}

/// 从若干互不嵌套的根出发，一次广度优先走完它们的完整子树；根先于子。
fn forest(w: &mut World, roots: impl IntoIterator<Item = Entity>) -> Result<Vec<Entity>> {
    let children = &ChildrenIndex::get(w).children;
    let mut ids: Vec<Entity> = roots.into_iter().collect();
    let mut seen: std::collections::HashSet<Entity> = ids.iter().copied().collect();
    ensure!(seen.len() == ids.len(), "层级存在循环");
    let mut i = 0;
    while i < ids.len() {
        let e = ids[i];
        for &child in children.get(&e).into_iter().flatten() {
            ensure!(seen.insert(child), "层级存在循环");
            ids.push(child);
        }
        i += 1;
    }
    Ok(ids)
}

/// 与变换共用祖先覆盖判定。回到输入顺序取根，保证同一批指令的发布次序稳定。
pub(super) fn effective_roots(w: &World, roots: &[Entity]) -> Result<Vec<Entity>> {
    let mut keep = std::collections::HashSet::new();
    super::for_each_root(w, roots, |id, _| {
        keep.insert(id);
        Ok(())
    })?;
    ensure!(
        roots.iter().all(|&id| w.get::<Parked>(id).is_none()),
        "节点已删除"
    );
    Ok(roots.iter().copied().filter(|id| keep.remove(id)).collect())
}

/// 粘贴协议和 `presence` 都要求有效根连续位于最前面。只给根按树序排序，
/// 然后顺着已排好的 children 广度优先写包；不能把整份多根森林直接按前序打平。
pub(crate) fn batch_ids(w: &mut World, roots: &[Entity]) -> Result<Vec<Entity>> {
    let mut ids = effective_roots(w, roots)?;
    crate::hierarchy::Trees.get(w);
    let tree = w.resource::<crate::hierarchy::Forest>();
    ensure!(tree.sort_roots(w, &mut ids), "复制的分支已变化");
    let mut i = 0;
    while i < ids.len() {
        let children = &tree.nodes[&ids[i]].children;
        ids.extend_from_slice(children);
        i += 1;
    }
    Ok(ids)
}

/// 确认框和执行器消费同一批身份，不在确认时按新选区重算或降级成主项。
/// 结构版本包含重挂、插入、停放和恢复。发布前仍核对实际分支和相机保护。
pub struct Deletion {
    world: bevy_ecs::world::WorldId,
    tree: u64,
    selection: u64,
    branches: usize,
    ids: Arc<[Entity]>,
}

impl Deletion {
    pub fn roots(&self) -> &[Entity] {
        &self.ids[..self.branches]
    }

    pub fn affected(&self) -> &[Entity] {
        &self.ids
    }

    pub fn validate(&self, w: &World) -> Result<()> {
        let trees = crate::hierarchy::Trees;
        ensure!(self.world == w.id(), "文档已切换，请重新确认删除");
        ensure!(
            self.tree == trees.revision(w) && self.selection == trees.selection_revision(w),
            "选区或层级已变化，请重新确认删除"
        );
        ensure!(
            super::active_camera(w).is_none_or(|id| !self.ids.contains(&id)),
            "选中分支包含活动相机，请先将相机移出分支"
        );
        ensure!(Transforms.editing_idle(w), "请先结束拖动或播放");
        Ok(())
    }
}

pub(super) fn name(value: &str) -> Result<Arc<str>> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && !value.chars().any(char::is_control),
        "请输入非空的单行名称"
    );
    Ok(value.into())
}

fn idle(w: &mut World) -> Result<()> {
    w.init_resource::<History>();
    ensure!(w.resource::<History>().idle(), "请先结束拖动");
    Ok(())
}

pub(super) fn label(w: &mut World, id: Entity, value: Option<Arc<str>>) -> Result<()> {
    ensure!(w.get::<Node>(id).is_some(), "节点已删除");
    if let Some(v) = value {
        w.entity_mut(id).insert(Label(v));
    } else {
        w.entity_mut(id).remove::<Label>();
    }
    let mut r = w.get_resource_or_init::<HierarchyRevision>();
    r.0 = r.0.wrapping_add(1);
    Ok(())
}

/// 先校验整批节点及其结构，防止中途遇到已被其它系统接管的节点。
fn presence(w: &mut World, ids: &[Entity], present: bool) -> Result<()> {
    for &id in ids {
        let active = w.get::<Node>(id).is_some();
        ensure!(
            active != present
                && w.get::<Parked>(id).is_some() == present
                && w.get::<Disabled>(id).is_some() == present,
            "节点状态已变化"
        );
    }
    let members: std::collections::HashSet<_> = ids.iter().copied().collect();
    ensure!(members.len() == ids.len(), "分支结构已变化");
    if present {
        // 批内节点的父级随批恢复；只有各棵子树的根需要批外父级仍然活动。
        for &id in ids {
            if let Some(parent) = w.get::<Parked>(id).unwrap().0.parent
                && !members.contains(&parent)
            {
                ensure!(w.get::<Node>(parent).is_some(), "父节点已移除");
            }
        }
    } else {
        // 有效根连续位于队首，其余每个节点必须仍是批内节点的子项。
        let mut order = Vec::with_capacity(ids.len());
        let mut descendants = false;
        for &id in ids {
            let parent = w.get::<Node>(id).unwrap().parent;
            if parent.is_none_or(|parent| !members.contains(&parent)) {
                ensure!(!descendants, "分支结构已变化");
                order.push(id);
            } else {
                descendants = true;
            }
        }
        ensure!(!order.is_empty(), "分支结构已变化");
        let children = &ChildrenIndex::get(w).children;
        for &id in ids {
            order.extend(children.get(&id).into_iter().flatten().copied());
        }
        ensure!(
            order.len() == ids.len()
                && order.iter().collect::<std::collections::HashSet<_>>() == ids.iter().collect(),
            "分支结构已变化"
        );
    }
    for &id in ids {
        let mut entity = w.entity_mut(id);
        if present {
            let (Parked(node), _) = entity.take::<(Parked, Disabled)>().unwrap();
            entity.insert(node);
        } else {
            let node = entity.take::<Node>().unwrap();
            entity.insert((Parked(node), Disabled));
        }
    }
    Ok(())
}

/// 分支的停放状态与过滤解绑作为一个结构事务共同发布。
pub(super) fn publish_branch<T>(
    w: &mut World,
    ids: Arc<[Entity]>,
    present: bool,
    changes: &[super::clips::Change],
    mut sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
) -> Result<T> {
    // 删除时先让过滤失效再停放目标；撤销时先恢复目标再恢复过滤引用。
    let forward = !present;
    super::clips::publish_branch(
        w,
        &ids,
        changes,
        forward,
        |w| presence(w, &ids, present),
        |w| presence(w, &ids, !present),
        |w| sync(w, SceneChange::Branch(ids.clone(), present)),
    )
}

/// 追加已经为这批节点分配了独立句柄，重放沿用删除分支的停放机制。
pub(crate) fn remember_paste(w: &mut World, ids: Vec<Entity>) {
    w.init_resource::<History>();
    History::push(w, Entry::Branch(ids.into(), true, Arc::from([]), None));
}

impl Transforms {
    /// 拖动开始时只归并根，不扫描后代；提交时仍由文档按树序校验和排列。
    pub fn branch_roots(&self, w: &World, roots: &[Entity]) -> Result<Vec<Entity>> {
        effective_roots(w, roots)
    }

    pub fn prepare_deletion(&self, w: &mut World, roots: &[Entity]) -> Result<Deletion> {
        let effective = effective_roots(w, roots)?;
        let branches = effective.len();
        let ids = forest(w, effective)?;
        let trees = crate::hierarchy::Trees;
        let plan = Deletion {
            world: w.id(),
            tree: trees.revision(w),
            selection: trees.selection_revision(w),
            branches,
            ids: ids.into(),
        };
        plan.validate(w)?;
        ensure!(
            plan.ids
                .iter()
                .all(|&id| w.get::<Disabled>(id).is_none() && w.get::<Parked>(id).is_none()),
            "分支包含已停用或被接管的节点"
        );
        Ok(plan)
    }

    pub fn group(&self, w: &mut World, parent: Option<Entity>, value: &str) -> Result<Entity> {
        idle(w)?;
        let label = Label(name(value)?);
        ensure!(
            !parent.is_some_and(|p| super::is_camera(w, p)),
            "相机是叶节点"
        );
        let global = match parent {
            Some(id) => w.get::<Node>(id).context("父节点已删除")?.global,
            None => Mat4::IDENTITY,
        };
        let id = w
            .spawn((
                Node {
                    local: Mat4::IDENTITY,
                    global,
                    parent,
                    source_index: usize::MAX,
                },
                label,
            ))
            .id();
        // 新子组会继承隐藏祖先；不能等到用户下一次点眼睛才更新显示快照。
        if let Err(error) = super::clips::structure(w, |_| Ok(())) {
            w.despawn(id);
            return Err(error);
        }
        History::push(w, Entry::Branch(Arc::from([id]), true, Arc::from([]), None));
        Ok(id)
    }
    pub fn rename(&self, w: &mut World, id: Entity, value: &str) -> Result<()> {
        idle(w)?;
        let value = name(value)?;
        let old = w.get::<Label>(id).map(|v| v.0.clone());
        ensure!(w.get::<Node>(id).is_some(), "节点已删除");
        if old.as_deref() != Some(&*value) {
            label(w, id, Some(value.clone()))?;
            History::push(w, Entry::Label(id, old, value));
        }
        Ok(())
    }
    pub fn delete_branch<T>(
        &self,
        w: &mut World,
        id: Entity,
        sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        self.delete_branches(w, &[id], sync)
    }
    /// 一次删除选中的多棵子树：重复和嵌套根合并为一批，整批预检后只发布一次、只记一步撤销。
    pub fn delete_branches<T>(
        &self,
        w: &mut World,
        roots: &[Entity],
        sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        let plan = self.prepare_deletion(w, roots)?;
        self.apply_deletion(w, plan, false, sync)
    }

    pub fn commit_deletion<T>(
        &self,
        w: &mut World,
        plan: Deletion,
        sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        self.apply_deletion(w, plan, true, sync)
    }

    fn apply_deletion<T>(
        &self,
        w: &mut World,
        plan: Deletion,
        selected: bool,
        sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        plan.validate(w)?;
        idle(w)?;
        let ids = plan.ids;
        let removed: std::collections::HashSet<_> = ids.iter().copied().collect();
        // 按句柄删单项不能把人拉回旧选择。只在整份选择随本次删除消失时恢复。
        let selection = selected
            .then(|| crate::hierarchy::Trees.selection_snapshot(w))
            .filter(|s| s.primary.is_some() && s.members.iter().all(|id| removed.contains(id)))
            .map(Arc::new);
        let changes: Arc<[super::clips::Change]> = super::clips::detach_plan(w, &removed).into();
        let status = publish_branch(w, ids.clone(), false, &changes, sync)?;
        History::push(w, Entry::Branch(ids, false, changes, selection));
        Ok(status)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/tree.rs"]
mod tests;
