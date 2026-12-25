//! 缩放用的角点来自模型，不创建临时裁剪实体。静止累积帧只检查代次，
//! 按下时再验证一次，防止在绘制和执行之间切换文档、主选或改动模型。
use super::{Editor, Handle, Mode};
use anyhow::{Result, ensure};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    gizmos::{Gizmos, markers::ModelBox},
    hierarchy::Trees,
};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Selection {
    world: WorldId,
    scene: u64,
    revision: u64,
    active: Entity,
    roots: Arc<[Entity]>,
    pub(super) bounds: ModelBox,
    pub(super) pivot: glam::Vec3,
}

pub(crate) struct CornerStart {
    target: Selection,
    sides: [i8; 3],
    rule: String,
}

impl Editor {
    fn uniform(&self) -> Option<&str> {
        self.gizmo
            .specs
            .iter()
            .find(|s| s.shape == Handle::Uniform)
            .map(|s| s.name.as_str())
    }

    pub(crate) fn sync_corners(&mut self, trees: &Trees, world: &mut World, scene: u64) {
        let active = trees.selected(world);
        if !self.open
            || self.refresh
            || self.drag.is_some()
            || self.gizmo.mode != Mode::Scale
            || self.uniform().is_none()
            || !self.showing_entity(active)
            || self
                .row
                .as_ref()
                .is_none_or(|row| !matches!(row.kind, "mesh" | "group"))
        {
            self.gizmo.markers.selection = None;
            return;
        }
        let Some(active) = active else { return };
        let pivot = self.world_pivot(self.row.as_ref().unwrap()).into();
        let revision = trees.revision(world);
        if let Some(old) = &self.gizmo.markers.selection
            && (old.world, old.scene, old.revision, old.active)
                == (world.id(), scene, revision, active)
            && old.pivot == pivot
            && self
                .outline_roots(Some(active))
                .eq(old.roots.iter().copied())
        {
            return;
        }
        let roots: Arc<[_]> = self.outline_roots(Some(active)).collect();
        self.gizmo.markers.selection =
            ModelBox::selection(trees, world, &roots).map(|bounds| Selection {
                world: world.id(),
                scene,
                revision,
                active,
                roots,
                bounds,
                pivot,
            });
    }

    pub(super) fn corner_start(&self, sides: [i8; 3]) -> Option<CornerStart> {
        Some(CornerStart {
            target: self.gizmo.markers.selection.clone()?,
            sides,
            rule: self.uniform()?.to_owned(),
        })
    }
}

impl CornerStart {
    pub(crate) fn validate(
        &self,
        editor: &Editor,
        trees: &Trees,
        w: &World,
        scene: u64,
    ) -> Result<()> {
        let target = &self.target;
        let active = trees.selected(w);
        ensure!(
            target.world == w.id() && target.scene == scene && target.revision == trees.revision(w),
            "模型已变化，请重新拖角"
        );
        ensure!(
            active == Some(target.active)
                && editor.open
                && editor.showing_entity(active)
                && editor.uniform() == Some(self.rule.as_str())
                && editor
                    .outline_roots(active)
                    .eq(target.roots.iter().copied()),
            "选区或缩放工具已改变，请重新拖角"
        );
        Ok(())
    }

    pub(crate) fn begin(self, api: &Gizmos, trees: &Trees, w: &mut World) -> Result<()> {
        let target = self.target;
        // 播放停止可能使世界姿态回到基姿；不要用旧投影上的对角改变新姿态。
        ensure!(
            target.world == w.id()
                && ModelBox::selection(trees, w, &target.roots) == Some(target.bounds),
            "模型已移动，请重新拖角"
        );
        let opposite = target.bounds.point(self.sides.map(|s| -s));
        let ids = target
            .roots
            .iter()
            .map(|id| id.to_bits().to_string())
            .collect();
        api.begin(w, ids, self.rule, false, Some(opposite.into()))
    }
}
