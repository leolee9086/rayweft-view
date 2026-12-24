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

/// 对应锁定 ThreeRT 的 NativeLayout。只从实际工作尺寸、网格与段长还原归属，
/// 并用实际窗数反查；固定边长时重复原点已在引擎中合并，不应计为缝。
fn cuts(length: u32, axis: usize, segment: &Schedule) -> Result<Vec<u32>> {
    let work = segment.work[axis];
    let count = segment.grid[axis];
    ensure!(
        work > 0 && work <= length && count > 0 && count <= length,
        "非法工作窗几何"
    );
    let travel = length - work;
    ensure!(travel.is_multiple_of(8), "工作窗原点相位错误");
    let mut cuts = Vec::with_capacity(count as usize - 1);
    let halo = 80 + 16 * segment.frames;
    if let Some(edge) = segment.edge {
        ensure!(
            edge > 0 && travel == (length.saturating_sub(edge + 2 * halo + 7) & !7),
            "固定窗尺寸与分段邻域不符"
        );
        let mut last = 0;
        for x in (edge..length).step_by(edge as usize) {
            let origin = (x.saturating_sub(halo) & !7).min(travel);
            if origin != last {
                cuts.push(x);
                last = origin;
            }
        }
        ensure!(last == travel, "末窗没有覆盖画幅边界");
    } else if count > 1 {
        // 自动模式在相邻实际工作窗的重叠区中点切换，不按等距块边长估算。
        let origin = |i| 8 * (i * (travel / 8) / (count - 1));
        for i in 1..count {
            let (a, b) = (origin(i - 1), origin(i));
            ensure!(a < b && a + work >= b + 2 * halo, "自动工作窗重叠不足");
            cuts.push((a + work + b) / 2);
        }
    } else {
        ensure!(travel == 0, "单窗与全幅尺寸不符");
    }
    ensure!(cuts.len() + 1 == count as usize, "内缝与实际网格不符");
    Ok(cuts)
}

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
                    for p in cuts(size[axis], axis, segment)? {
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
