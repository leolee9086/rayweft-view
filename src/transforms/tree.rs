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

/// 整批删除的实体集合：合并重复根，忽略已被其它根包含的嵌套根，再一次遍历全部子树。
/// 结果以有效根开头（其余按广度优先），`presence` 依赖这个次序核对结构。
pub(crate) fn batch_ids(w: &mut World, roots: &[Entity]) -> Result<Vec<Entity>> {
    ensure!(!roots.is_empty(), "需要选择实体");
    // 整批预检：任何根失效都拒绝，不先删除其它根。
    for &id in roots {
        ensure!(
            w.get::<Node>(id).is_some() && w.get::<Parked>(id).is_none(),
            "节点已删除"
        );
    }
    let wanted: std::collections::HashSet<Entity> = roots.iter().copied().collect();
    let mut effective = Vec::with_capacity(wanted.len());
    let mut kept = std::collections::HashSet::with_capacity(wanted.len());
    let mut ancestors = std::collections::HashSet::new();
    for &id in roots {
        if !kept.insert(id) {
            continue;
        }
        // 祖先里已有本批的根：它会被随祖先一起删除，不再单独作为根。
        ancestors.clear();
        let mut nested = false;
        let mut cursor = w.get::<Node>(id).unwrap().parent;
        while let Some(parent) = cursor {
            if wanted.contains(&parent) {
                nested = true;
                break;
            }
            ensure!(ancestors.insert(parent), "层级存在循环");
            cursor = w.get::<Node>(parent).context("父节点已删除")?.parent;
        }
        if !nested {
            effective.push(id);
        }
    }
    ensure!(!effective.is_empty(), "层级存在循环");
    forest(w, effective)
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
    History::push(w, Entry::Branch(ids.into(), true, Arc::from([])));
}

impl Transforms {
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
        History::push(w, Entry::Branch(Arc::from([id]), true, Arc::from([])));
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
        idle(w)?;
        let ids = batch_ids(w, roots)?;
        let camera = super::active_camera(w);
        ensure!(
            camera.is_none_or(|active| !ids.contains(&active)),
            "请先将活动相机移出此分支"
        );
        let ids: Arc<[Entity]> = ids.into();
        let removed: std::collections::HashSet<_> = ids.iter().copied().collect();
        let changes: Arc<[super::clips::Change]> = super::clips::detach_plan(w, &removed).into();
        let status = publish_branch(w, ids.clone(), false, &changes, sync)?;
        History::push(w, Entry::Branch(ids, false, changes));
        Ok(status)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/tree.rs"]
mod tests;
