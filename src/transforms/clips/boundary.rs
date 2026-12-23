//! 面、棱、角拖动只改变框的局部尺寸，不改节点基，也不带动子节点。
use super::{Change, ClipVolume, Entry, History, Mat4, Node, Transforms, clip};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, World};
use std::sync::Arc;

/// 各轴依次为下侧、固定或上侧。只有真实存在的面才允许被抓取。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grip([i8; 3]);

impl Grip {
    pub fn new(shape: ClipVolume, sides: [i8; 3]) -> Option<Self> {
        let (lo, hi) = shape.bounds();
        let valid = sides.iter().enumerate().all(|(i, side)| match side {
            -1 => lo[i].is_some(),
            0 => true,
            1 => hi[i].is_some(),
            _ => false,
        });
        (valid && sides != [0; 3]).then_some(Self(sides))
    }

    pub fn sides(self) -> [i8; 3] {
        self.0
    }

    /// 以按下时的六面和总位移求值。拖过对侧时停在最后一个可表示的正间距，
    /// 不交换两侧身份；反拖回来仍跟随原来的抓手。
    pub fn displaced(self, shape: ClipVolume, delta: [f32; 3]) -> Result<ClipVolume> {
        let (mut lo, mut hi) = shape.bounds();
        for (i, side) in self.0.into_iter().enumerate() {
            if side == 0 {
                continue;
            }
            let (point, opposite) = if side < 0 {
                (&mut lo[i], hi[i])
            } else {
                (&mut hi[i], lo[i])
            };
            let next = point.context("裁剪面已关闭")? + delta[i];
            ensure!(next.is_finite(), "裁剪面位置必须有限");
            *point = Some(match opposite {
                None => next,
                Some(limit) if side < 0 => next.min(limit.next_down()),
                Some(limit) => next.max(limit.next_up()),
            });
        }
        ClipVolume::new(lo, hi)
    }
}

pub(in crate::transforms) struct BoundaryDrag {
    grip: Grip,
    edit: Change,
}

impl Transforms {
    /// 只接收投影这一帧实际使用过的几何。过滤或启用状态以按下时文档为准。
    pub(crate) fn begin_boundary(
        &self,
        w: &mut World,
        id: Entity,
        shape: ClipVolume,
        global: Mat4,
        grip: Grip,
    ) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let before = clip(w, id).context("裁剪框已移除")?.clone();
        ensure!(
            before.shape == shape && w.get::<Node>(id).is_some_and(|n| n.global == global),
            "裁剪框已变化，请重新拖动"
        );
        ensure!(Grip::new(shape, grip.sides()).is_some(), "裁剪面未启用");
        w.resource_mut::<History>().clip_drag = Some(BoundaryDrag {
            grip,
            edit: Change {
                id,
                after: before.clone(),
                before,
            },
        });
        Ok(())
    }

    /// 复用配置编辑的发布与回滚。预览不占用撤销栈，失败保留上次有效状态以便取消。
    pub(crate) fn sample_boundary<T>(
        &self,
        w: &mut World,
        delta: [f32; 3],
        finish: Option<bool>,
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        let drag = w
            .resource::<History>()
            .clip_drag
            .as_ref()
            .context("边界拖动已结束")?;
        let edit = &drag.edit;
        let id = edit.id;
        let initial = edit.before.shape;
        let shape = if finish == Some(false) {
            initial
        } else {
            drag.grip.displaced(initial, delta)?
        };
        let result = if shape == edit.after.shape {
            sync(w, &[])?
        } else {
            let mut after = edit.after.clone();
            after.shape = shape;
            let step = Change {
                id,
                before: edit.after.clone(),
                after,
            };
            let value = step.apply(w, true, |w, _| sync(w, &[id]))?;
            w.resource_mut::<History>()
                .clip_drag
                .as_mut()
                .unwrap()
                .edit
                .after = step.after;
            value
        };
        if let Some(commit) = finish {
            let drag = w.resource_mut::<History>().clip_drag.take().unwrap();
            if commit && initial != shape {
                History::push(w, Entry::Clip(Arc::new(drag.edit)));
            }
        }
        Ok(result)
    }
}
