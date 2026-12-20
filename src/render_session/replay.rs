//! 证据入口：只允许从线性成片本身恢复显影，不加载场景、旁车 JSON、视口或任何默认后期。
use super::encode;
use anyhow::{Context, Result, ensure};
use exr::{
    block::{self, reader::ChunksReader},
    meta::BlockDescription,
    prelude::{Compression, LineOrder, SampleType, Vec2},
};
use rayweft_view::device::{self, Workload};
use serde::Deserialize;
use std::{
    fs::File,
    io::{BufReader, Write},
    path::Path,
};
use threert_render::live::{DisplayExposure, DisplayProfile};

#[derive(Deserialize)]
struct Conditions {
    schema: u32,
    linear_hdr: bool,
    plan: Plan,
    frame_index: u32,
    exposure: DisplayExposure,
}
#[derive(Deserialize)]
struct Plan {
    size: [u32; 2],
    profile: Profile,
}
#[derive(Deserialize)]
struct Profile {
    display_provider: Option<String>,
    optics: DisplayProfile,
}

// 回放只解码本程序的显影契约，不把任意同名通道的专业 EXR 当成成片。
// 按扫描块解压，落临时线性条带，供全局辉光及最终显示两遍取样；20K 不在内存解整张图。
fn decode(source: &Path, rows: &mut impl Write) -> Result<(Conditions, String)> {
    let reader = block::read(BufReader::new(File::open(source)?), true)?;
    let [header] = reader.headers() else {
        anyhow::bail!("要求单层线性成片")
    };
    let metadata = header
        .own_attributes
        .comments
        .as_ref()
        .context("EXR 缺少成片显影条件")?
        .to_string();
    let conditions: Conditions = serde_json::from_str(&metadata).context("不完整的显影条件")?;
    let [w, h] = conditions.plan.size;
    ensure!(
        conditions.schema == 2
            && conditions.linear_hdr
            && conditions.plan.profile.display_provider.is_none()
            && conditions.plan.profile.optics.supports_replay(),
        "不是受支持的原生线性成片"
    );
    ensure!(
        (1..=32768).contains(&w)
            && (1..=32768).contains(&h)
            && header.layer_size == Vec2(w as usize, h as usize)
            && header.own_attributes.layer_position == Vec2(0, 0)
            && header.shared_attributes.display_window.position == Vec2(0, 0)
            && header.shared_attributes.display_window.size == header.layer_size,
        "EXR 画幅与计划不符"
    );
    ensure!(
        !header.deep
            && header.blocks == BlockDescription::ScanLines
            && header.compression == Compression::ZIP16
            && header.line_order == LineOrder::Increasing
            && header.channels.list.len() == 3
            && header
                .channels
                .list
                .iter()
                .zip(["B", "G", "R"])
                .all(|(c, n)| c.name.to_string() == n
                    && c.sample_type == SampleType::F32
                    && c.sampling == Vec2(1, 1)),
        "要求无损 RGB32F 成片扫描线"
    );
    let mut y = 0;
    let mut line = vec![[1f32; 4]; w as usize];
    for block in reader.all_chunks(true)?.sequential_decompressor(true) {
        let block = block?;
        let count = block.index.pixel_size.height();
        ensure!(
            block.index.pixel_position == Vec2(0, y)
                && block.index.pixel_size.width() == line.len()
                && y + count <= h as usize
                && block.data.len() == count * line.len() * 12,
            "EXR 扫描线缺失或重复"
        );
        for row in block.data.chunks_exact(line.len() * 12) {
            for (c, plane) in [2, 1, 0].into_iter().zip(row.chunks_exact(line.len() * 4)) {
                for (pixel, bytes) in line.iter_mut().zip(plane.as_chunks::<4>().0) {
                    let value = f32::from_ne_bytes(*bytes);
                    ensure!(value.is_finite(), "第 {} 行含非有限辐亮度", y + 1);
                    pixel[c] = value;
                }
            }
            rows.write_all(bytemuck::cast_slice(&line))?;
            y += 1;
        }
    }
    ensure!(y == h as usize, "线性成片缺行");
    Ok((conditions, metadata))
}

pub(crate) fn replay_display(source: &Path, dest: &Path) -> Result<()> {
    ensure!(
        dest.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png")),
        "回放目标须为 PNG"
    );
    let mut rows = tempfile::tempfile_in(dest.parent().context("没有目标目录")?)?;
    let (conditions, metadata) = decode(source, &mut rows)?;
    let size = conditions.plan.size;
    let gpu = device::open(Workload::Trace, None, |_| {})?;
    encode::publish(dest, |file| {
        encode::png(file, size, metadata, |write| {
            conditions.plan.profile.optics.develop(
                &gpu,
                size,
                conditions.frame_index,
                conditions.exposure,
                |first, strip| Ok(super::disk::read_rows(&mut rows, size[0], first, strip)?),
                write,
            )
        })
    })
}
