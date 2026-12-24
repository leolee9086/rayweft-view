//! 框节点保存截面锚点。渲染时从锚点派生表面，不向实体网格写入封口。
use super::{History, Node, SceneChange, clips, history::Entry};
use crate::{
    clipping::section::{Pattern, Point},
    scene::Geometry,
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use glam::DVec3;
use std::{collections::HashMap, sync::Arc};

/// 运行时用带代次的实体；仅交换边界使用本批节点表下标。框身份由组件宿主给出。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Binding<T> {
    pub host: T,
    pub axis: usize,
    pub upper: bool,
    pub local: DVec3,
    /// 初次落点相对于框面原点的位置。锚点移动量就是 PAT 的相位增量。
    pub at: Point,
    pub pattern: Arc<Pattern>,
}

impl<T> Binding<T> {
    fn map<U>(&self, host: U) -> Binding<U> {
        Binding {
            host,
            axis: self.axis,
            upper: self.upper,
            local: self.local,
            at: self.at,
            pattern: self.pattern.clone(),
        }
    }
}

#[derive(Component, Default, Clone, PartialEq)]
pub(super) struct Drawings(Arc<[Binding<Entity>]>);

pub(crate) fn snapshot(w: &World, id: Entity) -> Option<&Arc<[Binding<Entity>]>> {
    w.get::<Drawings>(id).map(|items| &items.0)
}

pub(crate) fn bindings(w: &World, id: Entity) -> &[Binding<Entity>] {
    w.get::<Drawings>(id).map_or(&[], |items| &items.0)
}

pub(super) fn records(
    w: &World,
    id: Entity,
    ids: &HashMap<Entity, usize>,
) -> Result<Vec<Binding<usize>>> {
    // 删除后、撤销前节点处于停放区。只存入当前文档里的关系，不串到复用的槽位。
    bindings(w, id)
        .iter()
        .filter(|b| w.get::<Node>(b.host).is_some())
        .map(|b| {
            ensure!(
                w.get::<Geometry>(b.host).is_some(),
                "填充目标已不再是几何实例"
            );
            Ok(b.map(*ids.get(&b.host).context("截面填充引用了未导出的节点")?))
        })
        .collect()
}

pub(super) fn restore(w: &World, items: Vec<Binding<usize>>, nodes: &[Entity]) -> Result<Drawings> {
    let mut result = Vec::with_capacity(items.len());
    for b in items {
        let host = *nodes.get(b.host).context("截面填充节点越界")?;
        ensure!(
            w.get::<Node>(host).is_some() && w.get::<Geometry>(host).is_some(),
            "截面填充需要几何实例"
        );
        // 原面被暂时关闭、排除或移走也是合法文档。只在求截面时决定是否显示。
        ensure!(
            b.axis < 3 && b.local.is_finite() && b.at.iter().all(|v| v.is_finite()),
            "无效的截面锚点"
        );
        result.push(b.map(host));
    }
    Ok(Drawings(result.into()))
}

pub(super) struct Change {
    id: Entity,
    before: Drawings,
    after: Drawings,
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
        ensure!(
            clips::clip(w, self.id).is_some() && w.get::<Drawings>(self.id) == Some(from),
            "截面图案已被其他操作修改"
        );
        w.entity_mut(self.id).insert(to.clone());
        let result = sync(w, SceneChange::Drawing(self.id));
        if result.is_err() {
            w.entity_mut(self.id).insert(from.clone());
        }
        result
    }
}

pub(crate) fn commit<T>(
    w: &mut World,
    id: Entity,
    next: Vec<Binding<Entity>>,
    sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
) -> Result<Option<T>> {
    w.init_resource::<History>();
    debug_assert!(w.resource::<History>().idle());
    let before = w.get::<Drawings>(id).context("没有截面图示层")?.clone();
    if before.0.as_ref() == next {
        return Ok(None);
    }
    let change = Arc::new(Change {
        id,
        before,
        after: Drawings(next.into()),
    });
    let value = change.apply(w, true, sync)?;
    History::push(w, Entry::Drawing(change));
    Ok(Some(value))
}
