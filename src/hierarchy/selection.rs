//! 选集、主项与进入范围是同一份文档状态。单击替换，增减保持仍在组内的主项。
//! 层次模式把多选限制在当前范围的直接孩子；直接模式保持原有的任意多选。
//! 只有显式选中裁剪框时，另有一份过滤候选草稿；它不进入导出选集。
use super::{SelectionMode, Trees};
use crate::{
    scene::Node,
    transforms::{HierarchyRevision, clips::clip},
};
use anyhow::{Result, ensure};
use bevy_ecs::prelude::*;
use std::collections::BTreeSet;

#[derive(Resource, Default)]
pub(super) struct Active {
    pub(super) primary: Option<Entity>,
    pub(super) members: BTreeSet<Entity>,
    // 裁剪框过滤候选是单独的编辑草稿，不能被当成导出或变换的选集。
    pub(super) filter_candidates: BTreeSet<Entity>,
    pub(super) candidate_mode: bool,
    pub(super) mode: SelectionMode,
    /// 进入路径从外到内；空表示根范围。只由父子边推导，不读名称。
    pub(super) path: Vec<Entity>,
    /// 上次核对路径时的结构版本；结构未变时不必重新核对。
    pub(super) structure: u64,
    pub(super) revision: u64,
}

/// 当前范围的直接父级：路径里最深的存活节点；空路径或全部失效时为根。
pub(super) fn scope_parent(w: &World, path: &[Entity]) -> Option<Entity> {
    path.iter()
        .rev()
        .copied()
        .find(|&id| w.get::<Node>(id).is_some())
}

/// 节点存活且位于当前范围同级；直接模式不限层级。
fn admits(w: &World, level: Option<Option<Entity>>, id: Entity) -> bool {
    w.get::<Node>(id)
        .is_some_and(|n| level.is_none_or(|parent| n.parent == parent))
}

pub enum Marks {
    Toggle(Entity),
    Extend(Vec<Entity>),
    Clear,
}

impl Active {
    /// 层次模式返回范围父级（Some(None) 为根），直接模式不按层级过滤。
    fn level(&self, w: &World) -> Option<Option<Entity>> {
        (self.mode == SelectionMode::Hierarchical).then(|| scope_parent(w, &self.path))
    }

    /// 与 Trees::selected 同一规则，供已经借出状态的调用者使用。
    pub(super) fn current(&self, w: &World) -> Option<Entity> {
        let level = self.level(w);
        let current = self.primary?;
        if admits(w, level, current) {
            Some(current)
        } else if self.candidate_mode {
            None
        } else {
            self.members
                .iter()
                .copied()
                .find(|&id| admits(w, level, id))
        }
    }

    /// 层次模式：成员只保留当前范围的直接孩子，主项尽量保留，失主时取成员首项。
    pub(super) fn settle(&mut self, w: &World) -> bool {
        let parent = scope_parent(w, &self.path);
        let before = (self.primary, self.members.len());
        self.members
            .retain(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == parent));
        let kept = self.primary.filter(|&id| self.members.contains(&id));
        let mut changed = self.members.len() != before.1;
        if kept.is_none() && self.candidate_mode {
            // 主项离开范围，裁剪过滤草稿一并结束。
            self.candidate_mode = false;
            self.filter_candidates.clear();
            changed = true;
        }
        self.primary = kept.or_else(|| self.members.first().copied());
        changed | (self.primary != before.0)
    }

    /// 层次模式的增减：成员与当前范围同级；跨层勾选跳到该层，Shift 区间只取主项所在层。
    fn mark_leveled(
        &mut self,
        w: &World,
        change: Marks,
        primary: Option<Entity>,
        revision: u64,
    ) -> bool {
        let mut changed = false;
        // 先把路径修到最深仍存活的进入项。
        let path = super::scope::repair(w, &self.path);
        if self.path != path {
            self.path = path;
            self.structure = revision;
            changed = true;
        }
        // 结构变化可能让旧成员离开范围；先按当前范围收束，避免越界成员留在状态里。
        let level = scope_parent(w, &self.path);
        let before = self.members.len();
        self.members
            .retain(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == level));
        changed |= self.members.len() != before;
        match change {
            Marks::Clear => {
                changed |= !self.members.is_empty();
                self.members.clear();
            }
            Marks::Toggle(id) => {
                if w.get::<Node>(id).is_some_and(|n| n.parent == level) {
                    if !self.members.remove(&id) {
                        self.members.insert(id);
                    }
                } else {
                    // 跨层勾选：跳到该行所在层，原成员不在新范围内。
                    self.path = super::scope::parent_path(w, id);
                    self.structure = revision;
                    self.members.clear();
                    self.members.insert(id);
                }
                changed = true;
            }
            Marks::Extend(ids) => {
                // 以主项所在层为准；没有主项时留在当前范围层。
                let target = primary
                    .and_then(|p| w.get::<Node>(p))
                    .map(|n| n.parent)
                    .unwrap_or_else(|| scope_parent(w, &self.path));
                let path = super::scope::path_to(w, target);
                if self.path != path {
                    self.path = path;
                    self.structure = revision;
                    changed = true;
                }
                let before = self.members.len();
                self.members
                    .retain(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == target));
                changed |= self.members.len() != before;
                let before = self.members.len();
                self.members.extend(
                    ids.iter()
                        .copied()
                        .filter(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == target)),
                );
                changed |= self.members.len() != before;
            }
        }
        changed
    }
}

/// 结构操作共用同一份选区快照，避免保存停放的旧实体或把裁剪框候选并进成员。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionSnapshot {
    pub(crate) primary: Option<Entity>,
    pub(crate) members: Vec<Entity>,
    pub(crate) candidates: Option<Vec<Entity>>,
}

impl Trees {
    pub(crate) fn selection_snapshot(&self, w: &World) -> SelectionSnapshot {
        SelectionSnapshot {
            primary: self.selected(w),
            members: self.members(w).collect(),
            candidates: self.editing_filter(w).then(|| self.candidates(w).collect()),
        }
    }

    /// 只在结构和渲染发布均成功后调用。按现在的模式重新定位主项所在层，
    /// 不倒退选择代次，也不改写后来切换的选择模式。
    pub(crate) fn restore_selection(&self, w: &mut World, snapshot: &SelectionSnapshot) {
        let Some(primary) = snapshot.primary.filter(|&id| w.get::<Node>(id).is_some()) else {
            self.clear_selection(w);
            return;
        };
        let members = &snapshot.members;
        let candidates = snapshot.candidates.as_deref();
        let mode = self.mode(w);
        let path = if mode == SelectionMode::Hierarchical {
            super::scope::parent_path(w, primary)
        } else {
            Vec::new()
        };
        let level = (mode == SelectionMode::Hierarchical).then(|| path.last().copied());
        w.insert_resource(Active {
            primary: Some(primary),
            members: members
                .iter()
                .copied()
                .filter(|&id| admits(w, level, id))
                .collect(),
            filter_candidates: candidates
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|&id| w.get::<Node>(id).is_some())
                .collect(),
            candidate_mode: candidates.is_some() && clip(w, primary).is_some(),
            mode,
            path,
            structure: self.revision(w),
            revision: self.selection_revision(w).wrapping_add(1),
        });
    }

    /// 撤销创建时实体会停放，重做用原标识恢复。读时排除停放项；
    /// 只有下一次主动改选才丢弃它们，不在渲染同步可能回滚时改写选集。
    pub fn members<'a>(&self, w: &'a World) -> impl Iterator<Item = Entity> + 'a {
        let level = w.get_resource::<Active>().and_then(|s| {
            (s.mode == SelectionMode::Hierarchical).then(|| scope_parent(w, &s.path))
        });
        w.get_resource::<Active>()
            .into_iter()
            .flat_map(|s| s.members.iter().copied())
            .filter(move |&id| admits(w, level, id))
    }

    /// 另存只取导出选集；裁剪框的过滤候选是编辑草稿，不能混进来。
    /// 从文档取同一组选项，绝不因显示缓存过期而落到另一组或整个场景。
    pub fn export_roots(&self, w: &World) -> Result<Vec<Entity>> {
        ensure!(
            !self.editing_filter(w),
            "正在编辑裁剪框的过滤候选，请先选择模型或组合再另存"
        );
        let roots: Vec<_> = self.members(w).collect();
        ensure!(!roots.is_empty(), "请先选中模型或组合");
        Ok(roots)
    }

    /// 命中是否落在选集内。视口允许命中组内任意后代，树行必须精确匹配。
    /// 沿父链查有序选集，不为一次右键临时复制全部成员或构建森林。
    pub fn selection_covers(&self, w: &World, mut hit: Entity, descendants: bool) -> bool {
        let Some(active) = w.get_resource::<Active>() else {
            return false;
        };
        let level = active.level(w);
        // 父链最多经过全部实体槽位一次；`World::entity_count` 本身是 O(全表)，只取一次上界。
        for _ in 0..w.entities().len() {
            let Some(node) = w.get::<Node>(hit) else {
                break;
            };
            if level.is_none_or(|parent| node.parent == parent) && active.members.contains(&hit) {
                return true;
            }
            let Some(parent) = node.parent.filter(|_| descendants) else {
                break;
            };
            hit = parent;
        }
        false
    }

    /// 当前裁剪框的过滤候选草稿。只在主项仍是存活裁剪框时有效，不属于导出选集。
    pub fn candidates<'a>(&self, w: &'a World) -> impl Iterator<Item = Entity> + 'a {
        w.get_resource::<Active>()
            .filter(|s| s.candidate_mode && s.primary.is_some_and(|id| w.get::<Node>(id).is_some()))
            .into_iter()
            .flat_map(|s| s.filter_candidates.iter().copied())
            .filter(|&id| w.get::<Node>(id).is_some())
    }

    pub fn selected(&self, w: &World) -> Option<Entity> {
        w.get_resource::<Active>()?.current(w)
    }

    pub fn editing_filter(&self, w: &World) -> bool {
        w.get_resource::<Active>().is_some_and(|s| s.candidate_mode) && self.selected(w).is_some()
    }

    pub fn selection_revision(&self, w: &World) -> u64 {
        w.get_resource::<Active>().map_or(0, |s| s.revision)
    }

    /// 树、视口、创建新节点和远程定位共用，重选当前主项也要收束为单选。
    /// 层次模式自动把进入路径对齐到目标所在层。
    pub fn select(&self, w: &mut World, id: Entity) -> Result<()> {
        ensure!(w.get::<Node>(id).is_some(), "实体已移除");
        let candidate_mode = clip(w, id).is_some();
        let path =
            (self.mode(w) == SelectionMode::Hierarchical).then(|| super::scope::parent_path(w, id));
        if path.is_some() {
            w.init_resource::<HierarchyRevision>();
        }
        let revision = self.revision(w);
        w.init_resource::<Active>();
        w.resource_scope(|_, mut s: Mut<Active>| {
            let mut changed = s.primary != Some(id)
                || s.candidate_mode != candidate_mode
                || !s.filter_candidates.is_empty()
                || s.members.len() != 1
                || !s.members.contains(&id);
            if let Some(path) = path
                && s.path != path
            {
                s.path = path;
                s.structure = revision;
                changed = true;
            }
            s.primary = Some(id);
            s.candidate_mode = candidate_mode;
            s.members.clear();
            s.members.insert(id);
            s.filter_candidates.clear();
            if changed {
                s.revision = s.revision.wrapping_add(1);
            }
        });
        Ok(())
    }

    /// 清空选集、主项与裁剪过滤草稿；选择模式和进入路径保持不变。
    pub fn clear_selection(&self, w: &mut World) {
        let Some(s) = w.get_resource::<Active>() else {
            return;
        };
        if s.members.is_empty()
            && s.primary.is_none()
            && !s.candidate_mode
            && s.filter_candidates.is_empty()
        {
            return;
        }
        let mut s = w.resource_mut::<Active>();
        s.primary = None;
        s.members.clear();
        s.candidate_mode = false;
        s.filter_candidates.clear();
        s.revision = s.revision.wrapping_add(1);
    }

    pub fn mark(&self, w: &mut World, change: Marks) -> Result<()> {
        // 先验证整段，任何过期节点都不能造成半选，也不能清掉上一组。
        let requested = match &change {
            Marks::Toggle(id) => std::slice::from_ref(id),
            Marks::Extend(ids) => ids.as_slice(),
            Marks::Clear => &[],
        };
        ensure!(
            requested.iter().all(|&id| w.get::<Node>(id).is_some()),
            "选择的节点已移除"
        );
        let primary = self.selected(w);
        let editing_clip =
            primary.is_some() && w.get_resource::<Active>().is_some_and(|s| s.candidate_mode);
        if self.mode(w) == SelectionMode::Hierarchical {
            w.init_resource::<HierarchyRevision>();
        }
        let revision = self.revision(w);
        let first = requested.first().copied();
        w.init_resource::<Active>();
        w.resource_scope(|w, mut s: Mut<Active>| {
            let mut changed = false;
            if editing_clip {
                // 编辑裁剪框时只改候选草稿，主项和导出选集保持不动。
                let before = s.filter_candidates.len();
                s.filter_candidates
                    .retain(|&id| w.get::<Node>(id).is_some());
                changed |= s.filter_candidates.len() != before;
                match change {
                    Marks::Toggle(id) => {
                        if !s.filter_candidates.remove(&id) {
                            s.filter_candidates.insert(id);
                        }
                        changed = true;
                    }
                    Marks::Extend(ids) => {
                        let before = s.filter_candidates.len();
                        s.filter_candidates.extend(ids);
                        changed |= s.filter_candidates.len() != before;
                    }
                    Marks::Clear => {
                        changed |= !s.filter_candidates.is_empty();
                        s.filter_candidates.clear();
                    }
                }
            } else {
                if s.candidate_mode {
                    s.candidate_mode = false;
                    s.filter_candidates.clear();
                    changed = true;
                }
                let before = s.members.len();
                s.members.retain(|&id| w.get::<Node>(id).is_some());
                changed |= s.members.len() != before;
                let before_primary = s.primary;
                if s.mode == SelectionMode::Direct {
                    match change {
                        Marks::Toggle(id) => {
                            if !s.members.remove(&id) {
                                s.members.insert(id);
                            }
                            changed = true;
                        }
                        Marks::Extend(ids) => {
                            let before = s.members.len();
                            s.members.extend(ids);
                            changed |= s.members.len() != before;
                        }
                        Marks::Clear => {
                            changed |= !s.members.is_empty();
                            s.members.clear();
                        }
                    }
                } else {
                    changed |= s.mark_leveled(w, change, primary, revision);
                }
                s.primary = primary
                    .filter(|id| s.members.contains(id))
                    .or_else(|| first.filter(|id| s.members.contains(id)))
                    .or_else(|| s.members.first().copied());
                changed |= s.primary != before_primary;
            }
            if changed {
                s.revision = s.revision.wrapping_add(1);
            }
        });
        Ok(())
    }
}
