//! 已落盘像素的回归。测试覆盖写出路径，不需要加载模型或打开设备。
use super::{BAND, EDGE, FILTER_HALO, Overlap, Pixel};
use crate::photo_tiles::Tiles;
use crate::photography::{Settings, srgb};
use anyhow::{Context, Result};

// 前两通道完全由全幅坐标决定；即使跨缝也必须保留黑底和单像素细节。
// 第三通道给每个窗口单独的亮度，便于检验边角混合与缓存覆盖。
fn pattern(x: u32, y: u32, level: f32) -> Pixel {
    [
        if (x ^ y) & 1 == 0 { 0. } else { 1. },
        ((x * 17 + y * 23) % 127) as f32 / 128.,
        level,
    ]
}

fn ramp(p: u32) -> f32 {
    if p < EDGE {
        return 0.;
    }
    let t = (((p % EDGE) as f32 + 0.5) / 64.).min(1.);
    3. * t.powi(2) - 2. * t.powi(3)
}

#[test]
fn enhanced_files_keep_edges_and_blend_four_windows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let full = [EDGE * 2 + 3, EDGE + 73];
    let levels = [[0.125, 0.625, 0.375], [0.5, 0.25, 0.875]];
    for exr in [false, true] {
        let dest = dir.path().join(if exr { "过渡.exr" } else { "过渡.png" });
        let mut tiles = Tiles::new(
            &dest,
            full,
            Settings {
                enhanced: true,
                exr,
                ..Default::default()
            },
            false,
        )?;
        let side = tiles.side as usize;
        let mut data = vec![0.; side * side * 3];
        assert!(tiles.push(&mut data[..12], &dest).is_err());
        for (j, row) in levels.iter().enumerate() {
            for (i, &value) in row.iter().enumerate() {
                let [ox, oy] = tiles.origin()?;
                for (k, p) in data.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    let x = ox + (k % side) as u32;
                    let y = oy + (k / side) as u32;
                    *p = if x < full[0] && y < full[1] {
                        pattern(x, y, value)
                    } else {
                        [f32::NAN; 3]
                    };
                }
                assert_eq!(tiles.push(&mut data, &dest)?, (i, j) == (2, 1));
            }
        }
        let image = image::open(&dest)?;
        assert_eq!([image.width(), image.height()], full);
        // 独立按四个窗口权重计算，不照抄先行后列的实现。
        for y in [
            0,
            EDGE - 1,
            EDGE,
            EDGE + 17,
            EDGE + 63,
            EDGE + 64,
            full[1] - 1,
        ] {
            for x in [
                0,
                EDGE - 1,
                EDGE,
                EDGE + 7,
                EDGE + 32,
                EDGE + 63,
                EDGE + 64,
                EDGE * 2 - 1,
                EDGE * 2,
                full[0] - 1,
            ] {
                let u = ramp(x);
                let v = ramp(y);
                let k = (x / EDGE) as usize;
                let prev = k.saturating_sub(1);
                let value = levels[0][prev] * (1. - u) * (1. - v)
                    + levels[0][k] * u * (1. - v)
                    + levels[1][prev] * (1. - u) * v
                    + levels[1][k] * u * v;
                let want = pattern(x, y, value);
                if exr {
                    let got = image.as_rgb32f().unwrap().get_pixel(x, y).0;
                    assert_eq!(got[..2], want[..2]);
                    assert!(
                        (got[2] - want[2]).abs() < 2e-7,
                        "{x},{y}: {got:?} != {want:?}"
                    );
                } else {
                    let got = image.as_rgb8().unwrap().get_pixel(x, y).0;
                    assert_eq!(got, want.map(srgb), "{x},{y}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn strip_storage_scales_with_width_not_image_area() {
    for (w, h) in [(20480, 11520), (20480, 32768), (1, 32768), (32768, 1)] {
        let state = Overlap::new([w, h]);
        let bytes = (state.bottom.len() + state.right.len()) * size_of::<Pixel>();
        assert_eq!(state.bottom.is_empty(), h <= EDGE);
        assert_eq!(state.right.is_empty(), w <= EDGE);
        assert!(bytes <= (w as usize + EDGE as usize + BAND) * BAND * size_of::<Pixel>());
        println!("enhanced {w}x{h} strip_bytes={bytes}");
    }
}

/// 比较整条接缝和过渡区的最大列均值，不能把一列的跳变搬到隔壁。
/// 渐变的权重只用于扣除各自内部的自然边缘；被测颜色来自实际写出前的缓冲。
fn seam_stats(
    a: &[f32],
    before: &[f32],
    b: &[f32],
    side: usize,
    offset: usize,
    encode: impl Fn(f32) -> f64,
) -> ([f64; 2], [f64; 2], f64) {
    let mut worst = [0f64; 2];
    let mut peak = [0f64; 2];
    let mut shift = 0.;
    let mut samples = 0;
    for i in 0..=BAND {
        let mut sum = [0.; 2];
        let mut count = 0;
        let x = EDGE as usize + i;
        let j = x - offset;
        for y in (96..EDGE as usize).step_by(4) {
            for c in 0..3 {
                let at = |p: &[f32], k: usize| encode(p[(y * side + k) * 3 + c]);
                let da = at(a, x) - at(a, x - 1);
                let db = at(before, j) - at(before, j - 1);
                // 用相邻两端的平均权重扣除原窗口内部梯度，避免把棋盘边缘算进接缝。
                let old = if i == 0 {
                    at(before, j) - at(a, x - 1)
                } else {
                    db
                };
                let new = if i == 0 {
                    at(b, j) - at(a, x - 1)
                } else {
                    at(b, j) - at(b, j - 1)
                };
                let t = 0.5 * (ramp(x as u32) + ramp(x as u32 - 1)) as f64;
                for (n, (d, w)) in [(old, if i == 0 { 0.5 } else { 1. }), (new, t)]
                    .into_iter()
                    .enumerate()
                {
                    let gap = (d - da * (1. - w) - db * w).abs();
                    sum[n] += gap;
                    peak[n] = peak[n].max(gap);
                }
                if i < BAND {
                    shift += at(b, j) - at(before, j);
                    samples += 1;
                }
                count += 1;
            }
        }
        for n in 0..2 {
            worst[n] = worst[n].max(sum[n] / count as f64);
        }
    }
    (worst, peak, shift / samples as f64)
}

/// 已知的两帧需要同时在显示线性和 PNG 量化后减小断层。
/// 指向 open_nr_device 的 A/B/A 录制文件，跳读首、末帧，不需要再次做神经推理。
#[test]
#[ignore = "需要 RAYWEFT_NR_TILE_FRAMES 指向 960 方窗的 A/B/A BGRA8 录制"]
fn recorded_nr_seam() -> Result<()> {
    use crate::photography::decode_bgra;
    use crate::tiled_exr::TileLayout;
    use std::io::{Read, Seek, SeekFrom};
    let mut input =
        std::fs::File::open(std::env::var_os("RAYWEFT_NR_TILE_FRAMES").context("未指定录制文件")?)?;
    let full = [EDGE * 2, EDGE];
    let layout = TileLayout::new(full, EDGE, FILTER_HALO)?;
    let side = layout.side() as usize;
    let mut raw = vec![0; side * side * 4];
    let mut read = |index: u64| -> Result<Vec<f32>> {
        input.seek(SeekFrom::Start(index * raw.len() as u64))?;
        input.read_exact(&mut raw)?;
        Ok(decode_bgra(&raw))
    };
    let left = layout.region(0).unwrap();
    let right = layout.region(1).unwrap();
    let mut state = Overlap::new(full);
    for frame in [0, 3] {
        let mut a = read(frame)?;
        let mut b = read(frame + 4)?;
        let before = b.clone();
        let start = std::time::Instant::now();
        state.apply(left, layout.side(), &mut a);
        state.apply(right, layout.side(), &mut b);
        let elapsed = start.elapsed();
        let measure = |convert: fn(f32) -> f64| {
            seam_stats(&a, &before, &b, side, right.origin()[0] as usize, convert)
        };
        let (worst, peak, mean_shift) = measure(f64::from);
        let (png, png_peak, png_shift) = measure(|v| f64::from(srgb(v)));
        println!(
            "NR frame={} max_column={worst:?} peak={peak:?} mean_shift={mean_shift:.7} two_windows={elapsed:?} png_column={png:?} png_peak={png_peak:?} png_shift={png_shift:.5}",
            frame + 1
        );
        assert!(worst[1] < 0.1 * worst[0] && peak[1] < 0.15 * peak[0]);
        assert!(mean_shift.abs() < 0.005);
        assert!(png[1] < png[0] && png_shift.abs() < 1.0);
    }
    Ok(())
}
