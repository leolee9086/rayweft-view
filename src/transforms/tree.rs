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

fn name(value: &str) -> Result<Arc<str>> {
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

pub(super) fn publish<T>(
    w: &mut World,
    ids: Arc<[Entity]>,
    present: bool,
    mut sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
) -> Result<T> {
    presence(w, &ids, present)?;
    match sync(w, SceneChange::Branch(ids.clone(), present)) {
        Ok(result) => Ok(result),
        Err(err) => {
            presence(w, &ids, !present)?;
            Err(err)
        }
    }
}

impl Transforms {
    pub fn group(&self, w: &mut World, parent: Option<Entity>, value: &str) -> Result<Entity> {
        idle(w)?;
        let label = Label(name(value)?);
        ensure!(
            parent.is_none() || parent != crate::trace::active_camera(w),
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
        History::push(w, Entry::Branch(Arc::from([id]), true));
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
        let camera = crate::trace::active_camera(w);
        let children = &ChildrenIndex::get(w).children;
        let mut ids = vec![id];
        let mut i = 0;
        let mut seen = std::collections::HashSet::new();
        while i < ids.len() {
            let e = ids[i];
            ensure!(seen.insert(e), "层级存在循环");
            ensure!(Some(e) != camera, "请先将活动相机移出此分支");
            ids.extend(children.get(&e).into_iter().flatten().copied());
            i += 1;
        }
        let ids: Arc<[Entity]> = ids.into();
        let status = publish(w, ids.clone(), false, sync)?;
        History::push(w, Entry::Branch(ids, false));
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hierarchy::Trees;
    #[test]
    fn chinese_subtree_history_and_rollback() -> Result<()> {
        let mut w = World::new();
        let root = Transforms.group(&mut w, None, "一楼")?;
        let child = Transforms.group(&mut w, Some(root), " 书房 ")?;
        Transforms.rename(&mut w, child, "书房 · 吊灯")?;
        assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房 · 吊灯");
        assert!(Transforms.rename(&mut w, child, " ").is_err());
        assert!(
            Transforms
                .delete_branch::<()>(&mut w, root, |_, _| anyhow::bail!("渲染拒绝"))
                .is_err()
        );
        assert_eq!(Trees.get(&mut w).nodes[&root].children, [child]);
        Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
        assert!(Trees.get(&mut w).nodes.is_empty());
        // 撤销删除后直接再删，切断旧重做分支时不得释放刚停放的节点。
        Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
        Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
        for redo in [false, true, false, false] {
            Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
        }
        assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房");
        assert_eq!(w.get::<Node>(child).unwrap().parent, Some(root));
        Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
        Transforms.rename(&mut w, root, "起居室")?;
        assert!(w.get_entity(child).is_err());
        Ok(())
    }
}
