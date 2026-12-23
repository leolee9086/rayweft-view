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
    let children = &ChildrenIndex::get(w).children;
    let mut ids = vec![id];
    let mut i = 0;
    let mut seen = std::collections::HashSet::new();
    while i < ids.len() {
        let e = ids[i];
        ensure!(seen.insert(e), "层级存在循环");
        ids.extend(children.get(&e).into_iter().flatten().copied());
        i += 1;
    }
    Ok(ids)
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

/// 先校验整个分支，防止中途遇到已被其它系统接管的节点。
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
    if present {
        if let Some(parent) = w.get::<Parked>(ids[0]).unwrap().0.parent {
            ensure!(w.get::<Node>(parent).is_some(), "父节点已移除");
        }
    } else {
        let children = &ChildrenIndex::get(w).children;
        let mut order = vec![ids[0]];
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

impl Transforms {
    pub fn group(&self, w: &mut World, parent: Option<Entity>, value: &str) -> Result<Entity> {
        idle(w)?;
        let label = Label(name(value)?);
        ensure!(
            parent.is_none() || parent != super::active_camera(w),
            "活动相机是导航叶节点"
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
        idle(w)?;
        let camera = super::active_camera(w);
        let ids = branch_ids(w, id)?;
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
