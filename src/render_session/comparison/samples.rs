//! 两遍增强成片的确定性抽查。坐标独立于像素值，随报告一起交付，便于对保存的 PNG 复核。
use super::{Difference, PassCuts, Schedule, display, seam_mask};
use crate::render_session::enhance::Layout;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::atomic::{AtomicBool, Ordering},
};

// 每类、每遍各取至多八条，首尾必取。换边时稀疏的那一遍不会被密集网格挤掉。
fn representative(cuts: &BTreeSet<u32>) -> Vec<u32> {
    const LIMIT: usize = 8;
    let all: Vec<_> = cuts.iter().copied().collect();
    if all.len() <= LIMIT {
        return all;
    }
    (0..LIMIT)
        .map(|i| all[i * (all.len() - 1) / (LIMIT - 1)])
        .collect()
}

#[derive(Serialize)]
struct Axis {
    integration: [Vec<u32>; 2],
    enhancement: [Vec<u32>; 2],
    coordinates: Vec<u32>,
    seams: Vec<u32>,
}

impl Axis {
    fn new(length: u32, axis: usize, native: &PassCuts, layouts: [Layout; 2]) -> Self {
        let post: PassCuts = layouts.map(|layout| layout.cuts(axis).collect());
        // 即使一条缝没被单独挑中，落在它附近的均匀样点仍应算入接缝。
        let mask = seam_mask(length, native.iter().chain(&post).flatten().copied());
        let integration = native.each_ref().map(representative);
        let enhancement = post.each_ref().map(representative);
        let edges = integration.iter().chain(&enhancement).flatten();
        let mut points: BTreeSet<_> = edges.flat_map(|&p| [p - 1, p]).collect();
        // 画幅两端和七处等距位置。奇数尾窗不裁掉最后一列或最后一行。
        points.extend((0..=8).map(|i| i * (length - 1) / 8));
        let coordinates: Vec<_> = points.into_iter().collect();
        let seams = coordinates
            .iter()
            .copied()
            .filter(|&p| mask[p as usize])
            .collect();
        Self {
            integration,
            enhancement,
            coordinates,
            seams,
        }
    }

    fn points(&self) -> impl Iterator<Item = (u32, bool)> + '_ {
        self.coordinates
            .iter()
            .map(|&p| (p, self.seams.binary_search(&p).is_ok()))
    }
}

fn final_layout(segments: &[Schedule]) -> Result<Layout> {
    segments
        .last()
        .and_then(|s| s.enhancement)
        .context("缺少封版时的增强布局")
}

pub(super) fn compare(
    [width, height]: [u32; 2],
    cuts: &[PassCuts; 2],
    passes: [&[Schedule]; 2],
    a: &mut File,
    b: &mut File,
    stop: &AtomicBool,
) -> Result<Value> {
    let layouts = [final_layout(passes[0])?, final_layout(passes[1])?];
    let x = Axis::new(width, 0, &cuts[0], layouts);
    let y = Axis::new(height, 1, &cuts[1], layouts);
    let stride = u64::from(width) * 4;
    let bytes = stride * u64::from(height);
    ensure!(
        a.metadata()?.len() == bytes && b.metadata()?.len() == bytes,
        "显示成片长度异常"
    );
    let mut left = vec![[0u8; 4]; width as usize];
    let mut right = vec![[0u8; 4]; width as usize];
    let mut diff = Difference::default();
    for (row, horizontal) in y.points() {
        ensure!(!stop.load(Ordering::Acquire), "已取消");
        // 两份紧排文件各只读一次所选行，不解码 PNG，也不扫描整幅。
        let pos = SeekFrom::Start(u64::from(row) * stride);
        a.seek(pos)?;
        b.seek(pos)?;
        a.read_exact(bytemuck::cast_slice_mut(&mut left))?;
        b.read_exact(bytemuck::cast_slice_mut(&mut right))?;
        for (column, vertical) in x.points() {
            let i = column as usize;
            diff.add(
                horizontal || vertical,
                display(&left[i]),
                display(&right[i]),
            )?;
        }
    }
    let mut report = diff.sample_report();
    report["x"] = json!(x);
    report["y"] = json!(y);
    Ok(report)
}
