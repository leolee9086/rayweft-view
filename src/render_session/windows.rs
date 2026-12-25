//! 原生积分窗：对照量缝与静态引导采集必须对全幅归属有同一解释。
use super::paged::Schedule;
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub start: u32,
    pub end: u32,
    pub origin: u32,
}

/// 对应锁定 ThreeRT 的 NativeLayout。只从实际工作尺寸、网格与段长还原归属，
/// 并用实际窗数反查；固定边长时重复原点已在引擎中合并，不应计为缝。
pub(super) fn spans(length: u32, axis: usize, segment: &Schedule) -> Result<Vec<Span>> {
    let work = segment.work[axis];
    let count = segment.grid[axis];
    ensure!(
        work > 0 && work <= length && count > 0 && count <= length,
        "非法工作窗几何"
    );
    let travel = length - work;
    ensure!(travel.is_multiple_of(8), "工作窗原点相位错误");
    let mut spans = Vec::with_capacity(count as usize);
    let mut start = 0;
    let mut advance = |end, origin| {
        spans.push(Span { start, end, origin });
        start = end;
    };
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
                advance(x, last);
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
            advance((a + work + b) / 2, a);
        }
    } else {
        ensure!(travel == 0, "单窗与全幅尺寸不符");
    }
    advance(length, travel);
    ensure!(spans.len() == count as usize, "内缝与实际网格不符");
    Ok(spans)
}
