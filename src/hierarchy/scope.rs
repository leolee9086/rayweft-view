//! 文档级选择模式与进入范围。路径只由父子边推导，不读名称；
//! 结构版本变化时才核对并修复路径，常规拾取只沿父链向上。
use super::{
    Forest, SelectionMode, Trees,
    selection::{Active, scope_parent},
};
use crate::{
    scene::Node,
    transforms::{HierarchyRevision, clips::clip},
};
use anyhow::{Result, ensure};
use bevy_ecs::prelude::*;

/// 节点的祖先路径，从外到内，不含自身；父链不完整或成环即止。
pub(super) fn parent_path(w: &World, id: Entity) -> Vec<Entity> {
    let mut path = Vec::new();
    // 只需要防环上界。统计存活实体要扫描所有槽位，不能放进逐层拾取路径。
    let limit = w.entities().len() as usize;
    let mut cursor = w.get::<Node>(id).and_then(|n| n.parent);
    while let Some(parent) = cursor {
        let Some(node) = w.get::<Node>(parent) else {
            break;
        };
        if path.len() >= limit {
            break;
        }
        path.push(parent);
        cursor = node.parent;
    }
    path.reverse();
    path
}

/// 以 node 为最内层的完整进入路径；None 或已移除为根。
pub(super) fn path_to(w: &World, node: Option<Entity>) -> Vec<Entity> {
    let Some(node) = node.filter(|&id| w.get::<Node>(id).is_some()) else {
        return Vec::new();
    };
    let mut path = parent_path(w, node);
    path.push(node);
    path
}

/// 结构变化后把路径修到仍可达的最深进入项：被重挂的组合跟随，全部失效回到根。
pub(super) fn repair(w: &World, path: &[Entity]) -> Vec<Entity> {
    let deepest = path
        .iter()
        .rev()
        .copied()
        .find(|&id| w.get::<Node>(id).is_some());
    path_to(w, deepest)
}

/// 命中节点沿父边向上找到当前范围的直接孩子；范围外为 None。
fn scope_child(w: &World, hit: Entity, scope: Option<Entity>) -> Option<Entity> {
    let mut child = hit;
    let mut node = w.get::<Node>(hit)?;
    let limit = w.entities().len() as usize;
    let mut steps = 0;
    loop {
        if node.parent == scope {
            return Some(child);
        }
        let parent = node.parent?;
        steps += 1;
        if steps > limit {
            return None;
        }
        child = parent;
        node = w.get::<Node>(parent)?;
    }
}

impl Trees {
    /// 当前选择模式；没有选集状态时为直接模式。
    pub fn mode(&self, w: &World) -> SelectionMode {
        w.get_resource::<Active>()
            .map_or(SelectionMode::Direct, |s| s.mode)
    }

    /// 进入路径，从外到内；空表示根范围。结构变化后先用 sync_scope 修复。
    pub fn scope<'a>(&self, w: &'a World) -> &'a [Entity] {
        match w.get_resource::<Active>() {
            Some(s) => &s.path,
            None => &[],
        }
    }

    /// 切换选择模式。进入层次模式时尽量保留主项：范围对齐到主项所在层，成员收束到同级。
    pub fn set_mode(&self, w: &mut World, mode: SelectionMode) {
        if self.mode(w) == mode {
            return;
        }
        // 主项按切换前的模式取，不能被新模式的层级过滤先筛掉。
        let primary = self.selected(w);
        w.init_resource::<HierarchyRevision>();
        let revision = self.revision(w);
        // 首次切换也要使旧的菜单快照、双击和面板投影失效。
        w.init_resource::<Active>();
        w.resource_scope(|w, mut s: Mut<Active>| {
            s.mode = mode;
            if mode == SelectionMode::Hierarchical {
                // 有主项时范围对齐到主项所在层；没有主项则保留原路径按结构修复。
                let path = match primary {
                    Some(primary) => parent_path(w, primary),
                    None => repair(w, &s.path),
                };
                s.path = path;
                s.structure = revision;
                s.settle(w);
            }
            s.revision = s.revision.wrapping_add(1);
        });
    }

    /// 结构版本变化后核对并修复进入路径，层次模式下同时收束越界成员。
    /// 结构未变时不扫描、不递增代次。
    pub fn sync_scope(&self, w: &mut World) {
        w.init_resource::<HierarchyRevision>();
        let revision = self.revision(w);
        if !w
            .get_resource::<Active>()
            .is_some_and(|s| s.structure != revision)
        {
            return;
        }
        w.resource_scope(|w, mut s: Mut<Active>| {
            let mut changed = false;
            let path = repair(w, &s.path);
            if s.path != path {
                s.path = path;
                changed = true;
            }
            s.structure = revision;
            if s.mode == SelectionMode::Hierarchical {
                changed |= s.settle(w);
            }
            if changed {
                s.revision = s.revision.wrapping_add(1);
            }
        });
    }

    /// 视口命中归到当前范围：直接模式保留原命中，层次模式取范围内的直接孩子。
    /// 只读、O(深度)，不构建森林。
    pub fn scope_target(&self, w: &World, hit: Entity) -> Option<Entity> {
        if self.mode(w) == SelectionMode::Direct {
            return Some(hit);
        }
        scope_child(w, hit, scope_parent(w, self.scope(w)))
    }

    /// 能否进入一层：层次模式下 id 是当前范围内的组合。只读、不建森林；
    /// 森林已随结构版本刷新时 O(1)，否则只扫描一次父边。
    pub fn can_enter(&self, w: &World, id: Entity) -> bool {
        if self.mode(w) != SelectionMode::Hierarchical {
            return false;
        }
        if w.get::<Node>(id).and_then(|n| n.parent) != scope_parent(w, self.scope(w)) {
            return false;
        }
        match w.get_resource::<Forest>() {
            Some(forest) if forest.revision == self.revision(w) => forest
                .nodes
                .get(&id)
                .is_some_and(|branch| !branch.children.is_empty()),
            _ => w
                .iter_entities()
                .any(|entity| entity.get::<Node>().is_some_and(|n| n.parent == Some(id))),
        }
    }

    /// 只进一层：id 必须是当前范围内的组合；叶子返回 false 且不改状态。
    pub fn enter(&self, w: &mut World, id: Entity) -> Result<bool> {
        ensure!(w.get::<Node>(id).is_some(), "节点已删除");
        if self.mode(w) != SelectionMode::Hierarchical {
            return Ok(false);
        }
        w.init_resource::<HierarchyRevision>();
        let revision = self.revision(w);
        let path = repair(w, self.scope(w));
        ensure!(
            w.get::<Node>(id).and_then(|n| n.parent) == path.last().copied(),
            "只能进入当前范围内的组合"
        );
        let group = self
            .get(w)
            .nodes
            .get(&id)
            .is_some_and(|branch| !branch.children.is_empty());
        w.init_resource::<Active>();
        Ok(w.resource_scope(|w, mut s: Mut<Active>| {
            let mut changed = s.path != path;
            s.path = path;
            s.structure = revision;
            if !group {
                changed |= s.settle(w);
                if changed {
                    s.revision = s.revision.wrapping_add(1);
                }
                return false;
            }
            s.path.push(id);
            s.settle(w);
            s.revision = s.revision.wrapping_add(1);
            true
        }))
    }

    /// 退到指定路径长度，并选回刚离开的那层组合；depth 超过当前路径时报错。
    pub fn leave(&self, w: &mut World, depth: usize) -> Result<bool> {
        if self.mode(w) != SelectionMode::Hierarchical {
            return Ok(false);
        }
        w.init_resource::<HierarchyRevision>();
        let revision = self.revision(w);
        if !w.contains_resource::<Active>() {
            ensure!(depth == 0, "退出深度超出当前进入路径");
            return Ok(false);
        }
        w.resource_scope(|w, mut s: Mut<Active>| -> Result<bool> {
            let path = repair(w, &s.path);
            let mut changed = s.path != path;
            s.path = path;
            s.structure = revision;
            ensure!(depth <= s.path.len(), "退出深度超出当前进入路径");
            if depth == s.path.len() {
                changed |= s.settle(w);
                if changed {
                    s.revision = s.revision.wrapping_add(1);
                }
                return Ok(false);
            }
            let left = s.path[depth];
            s.path.truncate(depth);
            s.primary = Some(left);
            s.candidate_mode = clip(w, left).is_some();
            s.members.clear();
            s.members.insert(left);
            s.filter_candidates.clear();
            s.revision = s.revision.wrapping_add(1);
            Ok(true)
        })
    }
}
