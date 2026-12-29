//! 单文档撤销栈。实体创建和位姿编辑按发生顺序交错，渲染成功后才移动栈顶。
use super::{ChildrenIndex, Drag, Edit, History, Node, Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{
    entity_disabling::Disabled,
    prelude::{Bundle, Component, Entity, World},
};
use glam::Mat4;
use std::sync::Arc;

/// 一步历史的来源。协作命令提交前用 Transforms::set_origin 标记，入栈后自动回到人工。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Human,
    Ai,
}

#[derive(Clone)]
pub(super) enum Entry {
    Pose(Arc<[Edit]>, Option<super::LiveGesture>),
    Camera(Arc<super::camera::Change>),
    // 保存创建时的根位姿，用于拒绝外部未登记的覆盖。普通位姿记录无需为矩阵留空间。
    Created(Arc<(Entity, Mat4)>),
    Branch(
        Arc<[Entity]>,
        bool,
        Arc<[super::clips::Change]>,
        Option<Arc<crate::hierarchy::SelectionSnapshot>>,
    ),
    Label(Entity, Option<Arc<str>>, Arc<str>),
    Modifier(Arc<super::modifiers::StackEdit>, Option<super::LiveGesture>),
    Light(Arc<super::lights::Change>),
    Clip(Arc<super::clips::Change>),
    /// 面板连续调节的裁剪配置；相邻同手势记录合并为一步撤销。
    ClipLive(Arc<super::clips::Change>, super::LiveGesture),
    Drawing(Arc<super::drawings::Change>),
    /// 建组与拖放：父边、局部矩阵、兄弟顺序与新建组的停放。
    Organize(Arc<super::organize::Edit>),
    /// 显示状态：命名表、规则、裁剪选择与机位绑定的同一条记录。
    Display(Arc<crate::display::Change>),
}

/// 渲染桥按变更类型消费，不把移除节点误交给仍需读取 Node 的位姿更新。
pub enum SceneChange {
    Poses(Vec<Entity>),
    Inserted(Entity),
    Removed(Entity),
    Branch(Arc<[Entity]>, bool),
    Renamed(Entity),
    Light(Entity),
    Clip(Entity),
    /// 只使图示层失效，不改变位姿、光照或裁剪快照。
    Drawing(Entity),
    /// 显示状态表、显隐、共享关系或机位绑定变化；可见性快照已同步求值。
    Display,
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

/// 显示模块不持有内部历史条目类型，只通过这个入口写入一步显示记录。
pub(crate) fn push_display(w: &mut World, change: Arc<crate::display::Change>) {
    w.init_resource::<History>();
    History::push(w, Entry::Display(change));
}

/// 显示编辑与结构事务共用：先结束拖动或预览。
pub(crate) fn ensure_idle(w: &mut World) -> Result<()> {
    w.init_resource::<History>();
    ensure!(w.resource::<History>().idle(), "请先结束拖动或播放");
    Ok(())
}

impl History {
    // 放弃重做时，仅被撤销的创建记录拥有实体。删除记录引用的同一实体
    // 可能刚被新分支再次删除，此时它由新分支持有，必须保留供撤销。
    fn discard(w: &mut World, entries: Vec<Entry>, redo: bool) {
        for entry in entries {
            if let Entry::Branch(ids, created, _, _) = &entry
                && *created == redo
            {
                for &id in ids.iter() {
                    if w.get::<Parked>(id).is_some() {
                        w.despawn(id);
                    }
                }
            }
            if redo && let Entry::Organize(edit) = &entry {
                edit.discard(w);
            }
            if redo
                && let Entry::Created(item) = entry
                && w.get::<Parked>(item.0).is_some()
            {
                w.despawn(item.0);
            }
        }
        // 只有彻底释放的实体才清理规则引用；停放期间撤销复活仍保留原设置。
        crate::display::forget(w);
    }

    pub(super) fn push(w: &mut World, entry: Entry) {
        let mut h = w.resource_mut::<Self>();
        h.navigation = None;
        let origin = std::mem::take(&mut h.origin);
        // 同一连续手势只占一步撤销：栈顶是同一身份、同一目标且前后连续的记录时，
        // 把新状态并入或整条撤回；其他操作、撤销/重做分支和重做栈都会自然断开。
        let merged = if h.redo.is_empty() {
            h.undo.last_mut().and_then(|last| merge(last, &entry))
        } else {
            None
        };
        if let Some(cancel) = merged {
            if cancel {
                h.undo.pop();
                h.undo_origins.pop();
            }
            return;
        }
        h.undo.push(entry);
        h.undo_origins.push(origin);
        if !h.redo.is_empty() {
            let abandoned = std::mem::take(&mut h.redo);
            h.redo_origins.clear();
            Self::discard(w, abandoned, true);
        }
    }
}

/// 返回 None 表示不能合并；Some(true) 表示手势回到起点，应撤回栈顶记录。
fn merge(last: &mut Entry, next: &Entry) -> Option<bool> {
    match (last, next) {
        (Entry::Pose(before, Some(a)), Entry::Pose(after, Some(b))) if a.same(b) => {
            if before.is_empty() || after.is_empty() {
                return None;
            }
            // 根集合来自 HashSet 遍历且会略过本轮未移动的根：按实体匹配，顺序不参与比较。
            let indices: std::collections::HashMap<_, _> = before
                .iter()
                .enumerate()
                .map(|(index, edit)| (edit.id, index))
                .collect();
            // 先验证整组连续性，再更新栈顶；未移动的根保持上次的 after。
            for new in after.iter() {
                let old = &before[*indices.get(&new.id)?];
                if old.parent != new.parent || old.after != new.before {
                    return None;
                }
            }
            let target = Arc::make_mut(before);
            for new in after.iter() {
                target[indices[&new.id]].after = new.after;
            }
            Some(target.iter().all(|edit| edit.before == edit.after))
        }
        (Entry::Modifier(before, Some(a)), Entry::Modifier(after, Some(b))) if a.same(b) => {
            if before.id != after.id || before.after != after.before {
                return None;
            }
            if before.before == after.after {
                return Some(true);
            }
            Arc::make_mut(before).after = after.after.clone();
            Some(false)
        }
        (Entry::ClipLive(before, a), Entry::ClipLive(after, b)) if a.same(b) => {
            if before.id != after.id || before.after != after.before {
                return None;
            }
            if before.before == after.after {
                return Some(true);
            }
            Arc::make_mut(before).after = after.after.clone();
            Some(false)
        }
        _ => None,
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
            let status = super::clips::publish(w, &[id], |w| bind(w, id))?;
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
            Entry::Drawing(edit) => edit.apply(w, redo, &mut sync)?,
            Entry::Clip(edit) | Entry::ClipLive(edit, _) => edit.apply(w, redo, &mut sync)?,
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
            Entry::Modifier(edit, _) => {
                edit.apply(w, redo)?;
                match sync(w, SceneChange::Poses(Vec::new())) {
                    Ok(value) => value,
                    Err(err) => {
                        edit.apply(w, !redo)?;
                        return Err(err);
                    }
                }
            }
            Entry::Organize(edit) => edit.replay(w, redo, &mut sync)?,
            Entry::Display(edit) => {
                edit.apply(w, redo)?;
                match sync(w, SceneChange::Display) {
                    Ok(value) => value,
                    Err(err) => {
                        edit.apply(w, !redo)?;
                        sync(w, SceneChange::Display)?;
                        return Err(err);
                    }
                }
            }
            Entry::Branch(ids, created, changes, selection) => {
                let status = super::tree::publish_branch(
                    w,
                    ids.clone(),
                    *created == redo,
                    changes,
                    &mut sync,
                )?;
                if !redo && let Some(selection) = selection {
                    crate::hierarchy::Trees.restore_selection(w, selection);
                }
                status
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
                match super::clips::publish(w, &[id], |w| sync(w, change)) {
                    Ok(result) => result,
                    Err(err) => {
                        set_present(w, id, initial, !redo)?;
                        return Err(err);
                    }
                }
            }
            Entry::Camera(edit) => {
                let ids = edit.apply(w, redo)?;
                match sync(w, SceneChange::Poses(ids)) {
                    Ok(value) => value,
                    Err(err) => {
                        let restored = edit.apply(w, !redo)?;
                        sync(w, SceneChange::Poses(restored))?;
                        return Err(err);
                    }
                }
            }
            Entry::Pose(edits, _) => {
                let apply = |w: &mut World, forward| -> Result<SceneChange> {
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
            let origin = h.redo_origins.pop().unwrap_or_default();
            h.undo_origins.push(origin);
        } else {
            h.undo.pop();
            h.redo.push(entry);
            let origin = h.undo_origins.pop().unwrap_or_default();
            h.redo_origins.push(origin);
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
#[path = "../../tests/unit/transforms/history.rs"]
mod tests;
