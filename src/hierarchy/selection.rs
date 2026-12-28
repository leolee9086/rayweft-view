//! 选集和主项是同一个文档资源。单击替换，增减保持仍在组内的主项。
//! 只有显式选中裁剪框时，另有一份过滤候选草稿；它不进入导出选集。
use super::Trees;
use crate::{scene::Node, transforms::clips::clip};
use anyhow::{Result, ensure};
use bevy_ecs::prelude::*;
use std::collections::BTreeSet;

#[derive(Resource, Default)]
struct Active {
    primary: Option<Entity>,
    members: BTreeSet<Entity>,
    // 裁剪框过滤候选是单独的编辑草稿，不能被当成导出或变换的选集。
    filter_candidates: BTreeSet<Entity>,
    candidate_mode: bool,
    revision: u64,
}

pub enum Marks {
    Toggle(Entity),
    Extend(Vec<Entity>),
    Clear,
}

impl Trees {
    /// 撤销创建时实体会停放，重做用原标识恢复。读时排除停放项；
    /// 只有下一次主动改选才丢弃它们，不在渲染同步可能回滚时改写选集。
    pub fn members<'a>(&self, w: &'a World) -> impl Iterator<Item = Entity> + 'a {
        w.get_resource::<Active>()
            .into_iter()
            .flat_map(|s| s.members.iter().copied())
            .filter(|&id| w.get::<Node>(id).is_some())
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
        let state = w.get_resource::<Active>()?;
        let current = state.primary?;
        if w.get::<Node>(current).is_some() {
            Some(current)
        } else if state.candidate_mode {
            None
        } else {
            self.members(w).next()
        }
    }

    pub fn editing_filter(&self, w: &World) -> bool {
        w.get_resource::<Active>().is_some_and(|s| s.candidate_mode) && self.selected(w).is_some()
    }

    pub fn selection_revision(&self, w: &World) -> u64 {
        w.get_resource::<Active>().map_or(0, |s| s.revision)
    }

    /// 树、视口、创建新节点和远程定位共用，重选当前主项也要收束为单选。
    pub fn select(&self, w: &mut World, id: Entity) -> Result<()> {
        ensure!(w.get::<Node>(id).is_some(), "实体已移除");
        let candidate_mode = clip(w, id).is_some();
        let mut s = w.get_resource_or_init::<Active>();
        s.primary = Some(id);
        s.candidate_mode = candidate_mode;
        s.members.clear();
        s.members.insert(id);
        s.filter_candidates.clear();
        s.revision = s.revision.wrapping_add(1);
        Ok(())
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
        let first = requested.first().copied();
        w.init_resource::<Active>();
        w.resource_scope(|w, mut s: Mut<Active>| {
            if editing_clip {
                // 编辑裁剪框时只改候选草稿，主项和导出选集保持不动。
                s.filter_candidates
                    .retain(|&id| w.get::<Node>(id).is_some());
                match change {
                    Marks::Toggle(id) => {
                        if !s.filter_candidates.remove(&id) {
                            s.filter_candidates.insert(id);
                        }
                    }
                    Marks::Extend(ids) => s.filter_candidates.extend(ids),
                    Marks::Clear => s.filter_candidates.clear(),
                }
            } else {
                if s.candidate_mode {
                    s.candidate_mode = false;
                    s.filter_candidates.clear();
                }
                s.members.retain(|&id| w.get::<Node>(id).is_some());
                match change {
                    Marks::Toggle(id) => {
                        if !s.members.remove(&id) {
                            s.members.insert(id);
                        }
                    }
                    Marks::Extend(ids) => s.members.extend(ids),
                    Marks::Clear => s.members.clear(),
                }
                s.primary = primary
                    .filter(|id| s.members.contains(id))
                    .or_else(|| first.filter(|id| s.members.contains(id)))
                    .or_else(|| s.members.first().copied());
            }
            s.revision = s.revision.wrapping_add(1);
        });
        Ok(())
    }
}
