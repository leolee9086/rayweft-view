//! 只消费两份已封版原生成片。在线性和显示工作文件上按行对照，内存与画幅高度无关。
use super::{RenderResult, RenderSession, paged::Schedule};
use crate::image_difference::{Difference, RADIUS};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek},
    sync::atomic::{AtomicBool, Ordering},
};

struct Regions {
    axes: [Vec<bool>; 2],
}

impl Regions {
    fn new(size: [u32; 2], frames: u32, passes: [&[Schedule]; 2]) -> Result<Self> {
        let mut axes = size.map(|n| vec![false; n as usize]);
        // 非末段的历史也影响结果。不同段长会改变邻域和分块原点，因此取所有段的并集。
        for segments in passes {
            let mut next = 0;
            for segment in segments {
                ensure!(
                    segment.first_frame == next && segment.frames > 0,
                    "分段记录不连续"
                );
                next += segment.frames;
                for (axis, mask) in axes.iter_mut().enumerate() {
                    for span in super::windows::spans(size[axis], axis, segment)?
                        .into_iter()
                        .skip(1)
                    {
                        let p = span.start;
                        let lo = p.saturating_sub(RADIUS) as usize;
                        let hi = (p + RADIUS).min(size[axis]) as usize;
                        mask[lo..hi].fill(true);
                    }
                }
            }
            ensure!(next == frames, "分段记录没有覆盖所有帧");
        }
        Ok(Self { axes })
    }

    // 调用方独占本次会话，两版均已封存，没有在读取期间等待其它任务的锁。
    fn compare<T: bytemuck::Pod>(
        &self,
        a: &mut File,
        b: &mut File,
        rgb: impl Fn(&T) -> [f64; 3],
        stop: &AtomicBool,
    ) -> Result<Value> {
        let [xs, ys] = &self.axes;
        let stride = xs.len();
        let bytes = (stride * ys.len() * size_of::<T>()) as u64;
        for file in [&mut *a, &mut *b] {
            ensure!(file.metadata()?.len() == bytes, "成片条带文件长度异常");
            file.rewind()?;
        }
        let mut diff = Difference::default();
        let mut left = vec![T::zeroed(); stride * 16];
        let mut right = vec![T::zeroed(); stride * 16];
        for (i, rows) in ys.chunks(16).enumerate() {
            ensure!(!stop.load(Ordering::Acquire), "已取消");
            let n = stride * rows.len();
            a.read_exact(bytemuck::cast_slice_mut(&mut left[..n]))?;
            b.read_exact(bytemuck::cast_slice_mut(&mut right[..n]))?;
            for (j, &horizontal) in rows.iter().enumerate() {
                for (x, &vertical) in xs.iter().enumerate() {
                    let k = j * stride + x;
                    diff.add(horizontal || vertical, rgb(&left[k]), rgb(&right[k]))
                        .with_context(|| format!("对照成片像素 ({x}, {})", i * 16 + j))?;
                }
            }
        }
        Ok(diff.report())
    }
}

fn linear(p: &[f32; 4]) -> [f64; 3] {
    [p[0], p[1], p[2]].map(f64::from)
}

fn display(p: &[u8; 4]) -> [f64; 3] {
    // 与保存 PNG 一致，只比较可见 RGB；工作文件是 BGRA。
    [p[2], p[1], p[0]].map(f64::from)
}

impl RenderSession {
    pub(crate) fn compare_pages(&self, first: &RenderResult, stop: &AtomicBool) -> Result<Value> {
        let second = self.latest()?;
        ensure!(
            first.stamp.complete
                && second.stamp.complete
                && first.stamp.task != second.stamp.task
                && first.stamp.version < second.stamp.version
                && first.stamp.step == second.stamp.step
                && first.plan.transition(&second.plan).is_none(),
            "对照需要同一计划的两次完整封版"
        );
        let log = self.page_trace.as_deref().context("未记录对照布局")?;
        let split = log
            .iter()
            .skip(1)
            .position(|s| s.first_frame == 0)
            .context("缺少第二遍的分段布局")?
            + 1;
        let segments = [&log[..split], &log[split..]];
        let mask = Regions::new(first.size(), first.stamp.step, segments)?;
        let a = first.pixels.disk.as_ref().context("缺少第一遍底片")?;
        let b = second.pixels.disk.as_ref().context("缺少第二遍底片")?;
        ensure!(!std::ptr::eq(a, b), "两遍不能复用同一底片");
        let hdr = mask.compare(&mut *a.linear()?, &mut *b.linear()?, linear, stop)?;
        let rgb = mask.compare(&mut *a.display()?, &mut *b.display()?, display, stop)?;
        Ok(json!({"segments":segments, "linear":hdr, "display":rgb,
            "shared_pilot":first.plan.profile.cache, "frames_per_pass":first.stamp.step}))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/visual_comparison.rs"]
mod tests;
