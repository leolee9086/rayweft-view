//! 面板数值控件的即时编辑会话。手势身份随拖动或输入焦点存续，松手、失焦或切换对象即丢弃；
//! 文档层只接受已校验的绝对状态或增量，并在历史中合并同一手势的连续采样。
use super::Marked;
use bevy_ecs::world::{World, WorldId};
use glam::Mat4;
use rayweft_view::{
    trace::TransformRow,
    transforms::{
        LiveGesture, PivotMode, SceneChange, Transforms, WorldEdit,
        operation::{Outcome, Publish, Request},
    },
};

/// 当前实体位姿手势的起点基矩阵与最近一次提交目标。
pub(super) struct PoseLive {
    pub(super) entity: String,
    pub(super) base: Mat4,
    pub(super) committed: Mat4,
    pub(super) sent: Option<Mat4>,
    pub(super) gesture: LiveGesture,
}

impl PoseLive {
    pub(super) fn new(row: &TransformRow) -> Self {
        let base = Mat4::from_cols_array(&row.local_matrix);
        Self {
            entity: row.entity.clone(),
            base,
            committed: base,
            sent: None,
            gesture: LiveGesture::default(),
        }
    }

    /// 回读文档：确认自己刚提交的目标；失败回滚或尚未执行时保留草稿；外部改动结束手势。
    pub(super) fn observe(&mut self, local: Mat4) -> bool {
        if let Some(target) = self.sent {
            if local == target {
                self.committed = local;
                self.sent = None;
                true
            } else {
                // 还没执行，或执行失败被回滚：保留手势与草稿，等下一次输入。
                local == self.committed
            }
        } else {
            local == self.committed
        }
    }
}

/// 世界多选增量的草稿累计值：平移/旋转为相对手势起点的和，缩放为积。
#[derive(Clone, Copy, PartialEq)]
pub(super) struct WorldDraft {
    pub(super) shift: [f32; 3],
    pub(super) turn: [f32; 3],
    pub(super) factors: [f32; 3],
}

impl Default for WorldDraft {
    fn default() -> Self {
        Self {
            shift: [0.; 3],
            turn: [0.; 3],
            factors: [1.; 3],
        }
    }
}

/// 世界多选手势状态。confirmed 是已确认写入文档的累计量，草稿相对它求增量。
#[derive(Default)]
pub(super) struct WorldLive {
    pub(super) confirmed: WorldDraft,
    pub(super) pending: Option<WorldDraft>,
    pub(super) gesture: Option<LiveGesture>,
    pub(super) held: bool,
    pub(super) marked: Marked,
}

/// 世界多选实时增量。句柄在文档线程内解析，过期选集或切换文档都整单拒绝。
pub(super) struct LiveWorld {
    pub(super) world: WorldId,
    pub(super) handles: Vec<String>,
    pub(super) edit: WorldEdit,
    pub(super) mode: PivotMode,
    pub(super) gesture: LiveGesture,
}

impl Request for LiveWorld {
    fn validate(&self, api: &Transforms, w: &World) -> anyhow::Result<()> {
        anyhow::ensure!(w.id() == self.world, "文档已切换");
        self.mode.validate(self.edit.pivot)?;
        let ids = api.resolve_selection(w, &self.handles)?;
        anyhow::ensure!(!ids.is_empty(), "需要选择实体");
        self.edit.matrix()?;
        Ok(())
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> anyhow::Result<Outcome> {
        anyhow::ensure!(w.id() == self.world, "文档已切换");
        let ids = api.resolve_selection(w, &self.handles)?;
        let update =
            api.world_edit_live(w, &ids, self.edit, self.mode, &self.gesture, |w, ids| {
                publish(w, SceneChange::Poses(ids.to_vec()))
            })?;
        Ok(Outcome {
            created: None,
            update,
        })
    }
}
