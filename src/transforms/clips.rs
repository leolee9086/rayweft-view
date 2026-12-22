//! 场景框只记录局部几何和文档内的实例引用。位姿、父子传播和历史都归变换服务。
use super::{History, Node, SceneChange, Transforms, history::Entry};
use crate::{
    clipping::{ClipVolume, Filter, Placed, Visibility},
    native::Label,
    scene::Geometry,
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use glam::Mat4;
use std::{collections::HashMap, sync::Arc};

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

pub fn clip(w: &World, id: Entity) -> Option<&Clip> {
    w.get::<Node>(id)?;
    Some(&w.get::<Mounted>(id)?.0)
}

impl Clip {
    fn check_targets(&self, w: &World) -> Result<()> {
        for &id in self
            .filter
            .include
            .iter()
            .flatten()
            .chain(&self.filter.exclude)
        {
            ensure!(
                w.get::<Node>(id).is_some() && w.get::<Geometry>(id).is_some(),
                "裁剪过滤需要活动的几何实例 {}，删除前请先解除引用",
                id.to_bits()
            );
        }
        Ok(())
    }
}

/// 只查询装有框的节点。结构编辑重新校验引用；位姿采样复用已校验的不可变过滤。
fn evaluate(w: &mut World, poses: &HashMap<Entity, Mat4>) -> Result<Option<Visibility>> {
    let mut rows = Vec::new();
    let mut mounted = false;
    for (id, node, Mounted(config)) in w.query::<(Entity, &Node, &Mounted)>().iter(w) {
        mounted = true;
        if poses.is_empty() {
            config.check_targets(w)?;
        }
        let global = poses.get(&id).copied().unwrap_or(node.global);
        let placed = Placed::shared(config.shape, global, config.filter.clone())?;
        if config.enabled {
            rows.push((id, placed));
        }
    }
    // 换父级或进出停放区会改变 ECS 迭代顺序；稳定槽序使相同过滤可复用 GPU 表。
    rows.sort_unstable_by_key(|(id, _)| *id);
    Ok(mounted.then(|| Visibility::new(rows.into_iter().map(|(_, b)| b).collect())))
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
            if config.enabled {
                poses.insert(id, globals[i]);
            } else {
                // 停用期间也不允许写入无法再次启用的位姿，但无需失效已有画面。
                Placed::shared(config.shape, globals[i], config.filter.clone())?;
            }
        }
    }
    if poses.is_empty() {
        return Ok(None);
    }
    evaluate(w, &poses)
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
    if !ids.iter().any(|&id| w.get::<Mounted>(id).is_some()) {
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
        return sync(w);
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

pub(super) struct Change {
    id: Entity,
    before: Clip,
    after: Clip,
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
        let result = publish(w, &[id], |w| sync(w, SceneChange::Clip(id)));
        if result.is_err() {
            w.get_mut::<Mounted>(id).unwrap().0 = from.clone();
        }
        result
    }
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
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let before = clip(w, id).context("需要活动的裁剪框")?.clone();
        if before == after {
            return Ok(None);
        }
        let change = Arc::new(Change { id, before, after });
        let status = change.apply(w, true, sync)?;
        History::push(w, Entry::Clip(change));
        Ok(Some(status))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/clips.rs"]
mod tests;
