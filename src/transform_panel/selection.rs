//! 面板只保留文档选集的显示投影。固定副本另有冻结成员，不跟随主选。
use super::Editor;
use bevy_ecs::{entity::Entity, world::World};
use rayweft_view::{
    gizmos::Gesture,
    hierarchy::Trees,
    scene::Node,
    transforms::{Transforms, active_camera},
};

pub(crate) use rayweft_view::hierarchy::Marks;

/// 主视口可能尚未创建面板；文档级拖动与动画的互斥检查始终有效。
pub(crate) fn ensure_selectable(editor: Option<&Editor>, w: &World) -> anyhow::Result<()> {
    anyhow::ensure!(
        !w.contains_resource::<Gesture>()
            && Transforms.editing_idle(w)
            && editor.is_none_or(|e| !e.grabbing()
                && e.drag.is_none()
                && e.pending.is_none()
                && !e.deferred_cancel),
        "请先结束拖动或播放，再更改选择"
    );
    Ok(())
}

impl Editor {
    pub(crate) fn checked(&self, id: Entity) -> bool {
        self.marked.contains(&id.to_bits().to_string())
    }

    pub(crate) fn checked_count(&self) -> usize {
        self.marked.len()
    }

    /// 只在发起操作时复制句柄；陈旧项交给文档统一拒绝，不能悄悄换成主选。
    pub(crate) fn checked_handles(&self) -> impl Iterator<Item = &String> {
        self.marked.iter()
    }

    pub(super) fn marks_changed(&mut self) {
        self.marks_revision = self.marks_revision.wrapping_add(1);
        self.gizmo.invalidate_frame();
        self.invalidate_center();
        if let Some(clip) = &mut self.clip {
            clip.invalidate_marks();
        }
    }

    pub(crate) fn change_marks(&mut self, w: &mut World, change: Marks) -> anyhow::Result<()> {
        ensure_selectable(Some(self), w)?;
        Trees.mark(w, change)?;
        self.sync_selection(w);
        Ok(())
    }

    /// 仅选择或结构改变时投影。不同文档即使有相同实体编号，也不能复用旧行。
    pub(crate) fn sync_selection(&mut self, w: &World) {
        if self.world != Some(w.id()) {
            let switched = self.world.is_some();
            self.world = Some(w.id());
            if switched {
                self.end_live();
            }
        }
        let stamp = (w.id(), Trees.selection_revision(w), Trees.revision(w));
        if self.selection_stamp == Some(stamp) {
            return;
        }
        let switched = self.selection_stamp.is_some_and(|old| old.0 != w.id());
        self.selection_stamp = Some(stamp);
        // 与另存表单共用失效条件：文档、选区或树结构改变都不能沿用旧挂点。
        let reset_placement = self.placement.take().is_some();
        let primary = Trees.selected(w);
        if switched || !self.showing_entity(primary) {
            self.load(primary.and_then(|id| Transforms.transform_row(w, id)));
            self.error = None;
            self.warning = None;
        }
        let old_count = self.marked.len();
        // 裁剪框编辑时面板投影候选草稿；其余时候投影导出选集，与树勾选保持同一份。
        let ids: Vec<Entity> = if Trees.editing_filter(w) {
            Trees.candidates(w).collect()
        } else {
            Trees.members(w).collect()
        };
        let first = ids.first().copied();
        let previous = std::mem::replace(
            &mut self.marked,
            ids.iter().map(|id| id.to_bits().to_string()).collect(),
        );
        if previous != self.marked {
            // 多选变了，世界增量的累计草稿不再对应同一批根节点。
            self.reset_world();
        }
        if switched || self.marked.is_empty() {
            self.fix_pivot();
        }
        // 单选期间对象可能移动过。第一次扩为组时从此刻的主项取世界枢轴。
        if (reset_placement || switched || old_count <= 1 || self.marked.len() == 1)
            && let Some(id) = primary.filter(|&id| self.checked(id)).or(first)
            && let Some(node) = w.get::<Node>(id)
        {
            self.pivot = node.global.w_axis.truncate().to_array();
        }
        self.marked_camera = active_camera(w)
            .filter(|&id| self.checked(id))
            .and_then(|id| Some((id, w.get::<Node>(id)?.global.w_axis.truncate().to_array())));
        if let Some(point) = crate::selection_save::placement_pivot(w) {
            self.set_placement_pivot(point);
        }
        self.marks_changed();
    }

    /// 提示层只改变视口中的颜色和对象，不改变手柄、描边导出或模型另存的目标。
    pub(crate) fn clip_hint(
        &self,
        w: &World,
        active: Option<Entity>,
    ) -> Option<(
        rayweft_view::preview::outline::Ink,
        &std::sync::Arc<std::collections::HashSet<Entity>>,
    )> {
        if self.targets_group() || !self.current_clip() {
            return None;
        }
        self.clip.as_ref()?.hint(w, active?)
    }

    pub(crate) fn prepare_targets(&mut self, trees: &Trees, w: &mut World) {
        self.sync_selection(w);
        if let Some(clip) = &mut self.clip {
            clip.prepare(trees, w, &self.marked);
        }
    }
}
