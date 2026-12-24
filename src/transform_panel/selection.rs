//! 两个面板共用一份勾选。更改勾选不改文档主选，也不进入变换历史。
use super::Editor;
use bevy_ecs::{entity::Entity, world::World};
use rayweft_view::{
    gizmos::Gesture,
    hierarchy::Trees,
    scene::Node,
    transforms::{Transforms, active_camera},
};

pub(crate) enum Marks {
    Toggle(Entity),
    Extend(Vec<Entity>),
    Clear,
}

impl Editor {
    pub(crate) fn checked(&self, id: Entity) -> bool {
        self.marked.contains(&id.to_bits().to_string())
    }

    pub(crate) fn checked_count(&self) -> usize {
        self.marked.len()
    }

    pub(super) fn marks_changed(&mut self) {
        self.gizmo.invalidate_frame();
        self.invalidate_center();
        if let Some(clip) = &mut self.clip {
            clip.invalidate_marks();
        }
    }

    pub(crate) fn change_marks(&mut self, w: &World, change: Marks) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.grabbing()
                && self.drag.is_none()
                && self.pending.is_none()
                && !self.deferred_cancel
                && !w.contains_resource::<Gesture>()
                && Transforms.editing_idle(w),
            "请先结束拖动或播放，再更改多选"
        );
        let add = |editor: &mut Self, id: Entity| {
            if editor.marked.is_empty() {
                editor.pivot = w
                    .get::<Node>(id)
                    .unwrap()
                    .global
                    .w_axis
                    .truncate()
                    .to_array();
            }
            editor.marked.insert(id.to_bits().to_string());
        };
        // 输入来自本次树绘制；整个区间先验证再修改，不能出现半选状态。
        match change {
            Marks::Toggle(id) => {
                anyhow::ensure!(w.get::<Node>(id).is_some(), "勾选的节点已移除");
                if !self.marked.remove(&id.to_bits().to_string()) {
                    add(self, id);
                }
            }
            Marks::Extend(ids) => {
                anyhow::ensure!(
                    ids.iter().all(|&id| w.get::<Node>(id).is_some()),
                    "勾选的节点已移除"
                );
                for id in ids {
                    add(self, id);
                }
            }
            Marks::Clear => self.marked.clear(),
        }
        self.marked_camera = active_camera(w)
            .filter(|&id| self.checked(id))
            .and_then(|id| Some((id, w.get::<Node>(id)?.global.w_axis.truncate().to_array())));
        self.marks_changed();
        if self.marked.is_empty() {
            self.fix_pivot();
        }
        Ok(())
    }

    /// 提示层只改变视口中的颜色和对象。手柄与选中导出仍读 outline_roots。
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
        if let Some(clip) = &mut self.clip {
            clip.prepare(trees, w, &self.marked);
        }
    }
}
