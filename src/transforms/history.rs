//! 单文档撤销栈。实体创建和位姿编辑按发生顺序交错，渲染成功后才移动栈顶。
use super::{ChildrenIndex, Drag, Edit, History, Node, Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{
    entity_disabling::Disabled,
    prelude::{Bundle, Component, Entity, World},
};
use glam::Mat4;
use std::sync::Arc;

#[derive(Clone)]
pub(super) enum Entry {
    Pose(Arc<[Edit]>),
    // 保存创建时的根位姿，用于拒绝外部未登记的覆盖。普通位姿记录无需为矩阵留空间。
    Created(Arc<(Entity, Mat4)>),
    Branch(Arc<[Entity]>, bool),
    Label(Entity, Option<Arc<str>>, Arc<str>),
    Modifier(Arc<super::modifiers::StackEdit>),
    Light(Arc<super::lights::Change>),
}

/// 渲染桥按变更类型消费，不把移除节点误交给仍需读取 Node 的位姿更新。
pub enum SceneChange {
    Poses(Vec<Entity>),
    Inserted(Entity),
    Removed(Entity),
    Branch(Arc<[Entity]>, bool),
    Renamed(Entity),
    Light(Entity),
}

// 保留同一代次的实体和插件组件，重做不需要重新读文件，也不必改写未来记录中的句柄。
// Disabled 屏蔽普通查询；同时移走 Node，直接按句柄读写也无法访问已撤销节点。
#[derive(Component)]
pub(crate) struct Parked(pub(crate) Node);

/// 更改实体是否属于场景。只接管本服务的停放标记，不擅自恢复外部停用的节点。
fn set_present(w: &mut World, id: Entity, initial: Mat4, present: bool) -> Result<SceneChange> {
    if present {
        ensure!(w.get::<Node>(id).is_none(), "已撤销的实体被其他系统修改");
        let mut entity = w.get_entity_mut(id).context("保留实体已删除")?;
        let (Parked(node), _) = entity
            .take::<(Parked, Disabled)>()
            .context("创建记录已失效")?;
        entity.insert(node);
        return Ok(SceneChange::Inserted(id));
    }
    let node = w.get::<Node>(id).context("节点已删除")?;
    ensure!(
        node.parent.is_none() && node.local == initial && w.get::<Disabled>(id).is_none(),
        "新增节点被其他系统修改"
    );
    ensure!(
        !ChildrenIndex::get(w).children.contains_key(&id),
        "节点仍有子项"
    );
    let mut entity = w.entity_mut(id);
    let node = entity.take::<Node>().context("节点已删除")?;
    entity.insert((Parked(node), Disabled));
    Ok(SceneChange::Removed(id))
}

impl History {
    // 放弃重做时，仅被撤销的创建记录拥有实体。删除记录引用的同一实体
    // 可能刚被新分支再次删除，此时它由新分支持有，必须保留供撤销。
    fn discard(w: &mut World, entries: Vec<Entry>, redo: bool) {
        for entry in entries {
            if let Entry::Branch(ids, created) = &entry
                && *created == redo
            {
                for &id in ids.iter() {
                    if w.get::<Parked>(id).is_some() {
                        w.despawn(id);
                    }
                }
            }
            if redo
                && let Entry::Created(item) = entry
                && w.get::<Parked>(item.0).is_some()
            {
                w.despawn(item.0);
            }
        }
    }

    pub(super) fn push(w: &mut World, entry: Entry) {
        let mut h = w.resource_mut::<Self>();
        h.navigation = None;
        h.undo.push(entry);
        if !h.redo.is_empty() {
            let abandoned = std::mem::take(&mut h.redo);
            Self::discard(w, abandoned, true);
        }
    }
}

impl Transforms {
    /// 新建活动根节点。原子绑定成功后才写入历史，失败时不破坏既有重做分支。
    pub fn create_root<T>(
        &self,
        w: &mut World,
        bundle: impl Bundle,
        bind: impl FnOnce(&mut World, Entity) -> Result<T>,
    ) -> Result<(Entity, T)> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let id = w.spawn(bundle).id();
        let result = (|| {
            let node = w.get::<Node>(id).context("新实体缺少位姿")?;
            ensure!(
                node.parent.is_none() && w.get::<Disabled>(id).is_none(),
                "需要活动的根节点"
            );
            let local = node.local;
            let status = bind(w, id)?;
            History::push(w, Entry::Created(Arc::new((id, local))));
            Ok((id, status))
        })();
        if result.is_err() {
            w.despawn(id);
        }
        result
    }

    /// 外部系统接管文档时，保留场景上当前的实体，回收仅供重做使用的实体。
    pub fn invalidate_history(&self, w: &mut World) {
        if let Some(h) = w.remove_resource::<History>() {
            History::discard(w, h.undo, false);
            History::discard(w, h.redo, true);
        }
    }

    /// 位姿提交失败时反向同步旧位姿。结构同步须原子发布，失败只恢复文档。
    pub fn replay_with<T>(
        &self,
        w: &mut World,
        redo: bool,
        mut sync: impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        let h = w.get_resource::<History>().context("暂无历史")?;
        ensure!(h.idle(), "请先结束拖动");
        let entry = (if redo { h.redo.last() } else { h.undo.last() })
            .context("暂无可用记录")?
            .clone();
        let result = match &entry {
            Entry::Light(edit) => {
                let id = edit.apply(w, redo)?;
                match sync(w, SceneChange::Light(id)) {
                    Ok(value) => value,
                    Err(err) => {
                        edit.apply(w, !redo)?;
                        return Err(err);
                    }
                }
            }
            Entry::Modifier(edit) => {
                edit.apply(w, redo)?;
                match sync(w, SceneChange::Poses(Vec::new())) {
                    Ok(value) => value,
                    Err(err) => {
                        edit.apply(w, !redo)?;
                        return Err(err);
                    }
                }
            }
            Entry::Branch(ids, created) => {
                super::tree::publish(w, ids.clone(), *created == redo, &mut sync)?
            }
            Entry::Label(id, before, after) => {
                let (from, to) = if redo {
                    (before.clone(), Some(after.clone()))
                } else {
                    (Some(after.clone()), before.clone())
                };
                ensure!(
                    w.get::<crate::native::Label>(*id).map(|v| &v.0) == from.as_ref(),
                    "名称被其他系统修改"
                );
                super::tree::label(w, *id, to)?;
                match sync(w, SceneChange::Renamed(*id)) {
                    Ok(v) => v,
                    Err(err) => {
                        super::tree::label(w, *id, from)?;
                        return Err(err);
                    }
                }
            }
            Entry::Created(item) => {
                let (id, initial) = **item;
                let change = set_present(w, id, initial, redo)?;
                match sync(w, change) {
                    Ok(result) => result,
                    Err(err) => {
                        set_present(w, id, initial, !redo)?;
                        return Err(err);
                    }
                }
            }
            Entry::Pose(edits) => {
                let apply = |w: &mut World, forward| -> Result<SceneChange> {
                    if let [e] = edits.as_ref()
                        && e.parent != e.next_parent
                    {
                        Self::link(w, *e, forward)?;
                        return Ok(SceneChange::Poses(Vec::new()));
                    }
                    let order = Drag::forest(w, edits)?;
                    Ok(SceneChange::Poses(Drag::propagate(
                        w, &order, edits, forward,
                    )?))
                };
                let change = apply(w, redo)?;
                match sync(w, change) {
                    Ok(result) => result,
                    Err(err) => {
                        let restored = apply(w, !redo)?;
                        sync(w, restored)?;
                        return Err(err);
                    }
                }
            }
        };
        let mut h = w.resource_mut::<History>();
        h.navigation = None;
        if redo {
            h.redo.pop();
            h.undo.push(entry);
        } else {
            h.undo.pop();
            h.redo.push(entry);
        }
        Ok(result)
    }

    // 旧版仅消费位姿的调用者无法移除渲染对象，不能吞掉结构记录。
    fn replay_poses(&self, w: &mut World, redo: bool) -> Result<Vec<Entity>> {
        self.replay_with(w, redo, |_, change| match change {
            SceneChange::Poses(ids) => Ok(ids),
            _ => anyhow::bail!("结构变更需要通过 replay_with 同步"),
        })
    }

    pub fn undo(&self, w: &mut World) -> Result<Vec<Entity>> {
        self.replay_poses(w, false)
    }
    pub fn redo(&self, w: &mut World) -> Result<Vec<Entity>> {
        self.replay_poses(w, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hierarchy::Trees;
    use glam::Vec3;

    fn root() -> Node {
        Node {
            source_index: 0,
            parent: None,
            local: Mat4::IDENTITY,
            global: Mat4::IDENTITY,
        }
    }
    fn create(w: &mut World) -> Result<Entity> {
        Ok(Transforms.create_root(w, root(), |_, _| Ok(()))?.0)
    }
    fn play(w: &mut World, redo: bool) -> Result<SceneChange> {
        Transforms.replay_with(w, redo, |_, change| Ok(change))
    }

    #[test]
    fn creation_reuses_handle_and_orders_pose_parent_and_navigation() -> Result<()> {
        let mut w = World::new();
        let parent = w.spawn(root()).id();
        let camera = w.spawn(root()).id();
        let move_camera = |w: &mut World, x| {
            Transforms.navigate_leaf(w, camera, Mat4::from_translation(Vec3::X * x))
        };
        move_camera(&mut w, 1.)?;
        let id = create(&mut w)?;
        Trees.select(&mut w, id)?;
        let handle = id.to_bits().to_string();
        Transforms.reparent(&mut w, id, Some(parent))?;
        Transforms.world_batch(
            &mut w,
            &[parent, id],
            Mat4::from_translation(Vec3::Y),
            |_, _| Ok(()),
        )?;
        move_camera(&mut w, 2.)?;
        move_camera(&mut w, 3.)?;
        play(&mut w, false)?;
        assert_eq!(w.get::<Node>(camera).unwrap().global.w_axis.x, 1.);
        play(&mut w, false)?;
        play(&mut w, false)?;
        assert!(Trees.get(&mut w).roots.contains(&id));
        assert!(matches!(play(&mut w,false)?, SceneChange::Removed(e) if e == id));
        assert_eq!(Trees.selected(&w), None);
        assert!(!Trees.get(&mut w).nodes.contains_key(&id));
        assert!(Transforms.resolve(&w, &handle).is_err());
        assert!(!w.query::<Entity>().iter(&w).any(|e| e == id));
        play(&mut w, false)?;
        assert_eq!(w.get::<Node>(camera).unwrap().global, Mat4::IDENTITY);
        play(&mut w, true)?;
        assert!(matches!(play(&mut w,true)?, SceneChange::Inserted(e) if e == id));
        assert_eq!(Transforms.resolve(&w, &handle)?, id);
        assert_eq!(Trees.selected(&w), Some(id));
        play(&mut w, true)?;
        play(&mut w, true)?;
        assert_eq!(Trees.get(&mut w).nodes[&parent].children, [id]);
        assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.y, 1.);
        Ok(())
    }

    #[test]
    fn rejected_binding_keeps_selection_pose_and_history_cursor() -> Result<()> {
        let mut w = World::new();
        let id = create(&mut w)?;
        Trees.select(&mut w, id)?;
        let reject =
            |_: &mut World, _: SceneChange| -> Result<()> { anyhow::bail!("模拟绑定失败") };
        assert!(Transforms.replay_with(&mut w, false, reject).is_err());
        assert_eq!(Trees.selected(&w), Some(id));
        play(&mut w, false)?;
        assert!(Transforms.replay_with(&mut w, true, reject).is_err());
        assert!(w.get::<Node>(id).is_none());
        let mut rejected = None;
        let failed = Transforms.create_root(&mut w, root(), |_, entity| -> Result<()> {
            rejected = Some(entity);
            anyhow::bail!("加载失败")
        });
        assert!(failed.is_err());
        assert!(w.get_entity(rejected.unwrap()).is_err());
        play(&mut w, true)?;
        Transforms.begin(&mut w, id)?;
        assert!(create(&mut w).is_err());
        Transforms.translate_to(&mut w, Vec3::X)?;
        Transforms.commit(&mut w)?;
        let mut calls = 0;
        let result = Transforms.replay_with(&mut w, false, |_, _| {
            calls += 1;
            ensure!(calls > 1, "模拟位姿提交失败");
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
        assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.x, 1.);
        play(&mut w, false)?;
        assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
        Ok(())
    }

    #[test]
    fn abandoned_branch_reclaims_only_parked_entities() -> Result<()> {
        let mut w = World::new();
        let keep = create(&mut w)?;
        let old = create(&mut w)?;
        let child = w
            .spawn(Node {
                parent: Some(old),
                ..root()
            })
            .id();
        assert!(play(&mut w, false).is_err());
        w.despawn(child);
        play(&mut w, false)?;
        // 无位移的拖动保留重做。新操作才分叉，之后旧句柄彻底失效。
        Transforms.begin(&mut w, keep)?;
        Transforms.commit(&mut w)?;
        assert!(w.get::<Parked>(old).is_some());
        Transforms.world_batch(&mut w, &[keep], Mat4::from_translation(Vec3::X), |_, _| {
            Ok(())
        })?;
        assert!(w.get_entity(old).is_err());
        assert!(play(&mut w, true).is_err());
        let orphan = create(&mut w)?;
        play(&mut w, false)?;
        Transforms.invalidate_history(&mut w);
        assert!(w.get_entity(orphan).is_err());
        assert!(w.get::<Node>(keep).is_some());
        Ok(())
    }
}
