use super::*;
use std::io::Write;

fn segment(edge: Option<u32>, work: u32, count: u32, first_frame: u32, frames: u32) -> Schedule {
    Schedule {
        enhancement: None,
        pilot_frames: 32,
        pilot_size: [513; 2],
        edge,
        work: [work; 2],
        grid: [count; 2],
        reverse: false,
        first_frame,
        frames,
    }
}

#[test]
fn real_cuts_merge_repeated_origins_and_bisect_automatic_overlaps() -> Result<()> {
    // 513 的有效原点依次是 0、32、96、160、224、248。64 和末尾两个名义边界均已合并。
    use crate::render_session::windows::spans;
    let fixed = segment(Some(64), 265, 6, 0, 1);
    let windows = spans(513, 0, &fixed)?;
    assert_eq!(
        windows.iter().map(|s| s.origin).collect::<Vec<_>>(),
        [0, 32, 96, 160, 224, 248]
    );
    let cuts = |length, axis, segment: &Schedule| -> Result<Vec<u32>> {
        Ok(spans(length, axis, segment)?
            .iter()
            .skip(1)
            .map(|s| s.start)
            .collect())
    };
    assert_eq!(cuts(513, 0, &fixed)?, [128, 192, 256, 320, 384]);
    let auto = segment(None, 529, 3, 0, 1);
    assert_eq!(cuts(1001, 0, &auto)?, [380, 616]);
    assert!(cuts(1000, 0, &auto).is_err());
    assert!(
        cuts(
            513,
            0,
            &Schedule {
                grid: [7; 2],
                ..fixed
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn every_segment_and_both_passes_contribute_to_the_union() -> Result<()> {
    let a = [
        segment(Some(64), 265, 6, 0, 1),
        segment(Some(64), 329, 4, 1, 3),
    ];
    let b = [segment(Some(200), 497, 2, 0, 4)];
    let cuts = integration_cuts([513; 2], 4, [&a, &b])?;
    let mask = Regions::new([513; 2], &cuts);
    for axis in mask.axes {
        assert_eq!(axis.iter().filter(|&&v| v).count(), 6 * 8);
        assert!(axis[124] && axis[131] && !axis[132]); // 只出现在首段
        assert!(axis[196] && axis[203] && !axis[204]); // 只出现在第二遍
        assert!(!axis[64] && !axis[512]);
    }
    assert!(integration_cuts([513; 2], 4, [&a[1..], &b]).is_err());
    assert!(integration_cuts([513; 2], 4, [&a[..1], &b]).is_err());
    Ok(())
}

fn stored<T: bytemuck::Pod>(pixels: &[T]) -> Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytemuck::cast_slice(pixels))?;
    Ok(file)
}

#[test]
fn short_final_strip_counts_crossings_once_and_ignores_alpha() -> Result<()> {
    let mut mask = Regions {
        axes: [vec![false; 5], vec![false; 17]],
    };
    mask.axes[0][3] = true;
    mask.axes[1][16] = true;
    let mut pixels = [[0u8; 4]; 85];
    let mut a = stored(&pixels)?;
    pixels[0][3] = 255;
    pixels[1][1] = 9;
    pixels[83] = [3, 0, 4, 255];
    assert_eq!(display(&pixels[83]), [4., 0., 3.]);
    let d = mask.compare(
        &mut a,
        &mut stored(&pixels)?,
        display,
        &AtomicBool::new(false),
    )?;
    assert_eq!(d["full"]["changed_pixels"], 2);
    assert_eq!(d["seams"]["pixels"], 21);
    assert_eq!(d["seams"]["changed_channels"], 2);
    assert_eq!(d["seams"]["rmse"], (25_f64 / 63.).sqrt());
    assert_eq!(d["interior"]["max_abs"], 9.);
    Ok(())
}

#[test]
fn single_window_rejects_nan_cancel_and_truncation() -> Result<()> {
    let s = [segment(None, 17, 1, 0, 1)];
    let cuts = integration_cuts([17; 2], 1, [&s, &s])?;
    let mask = Regions::new([17; 2], &cuts);
    let mut pixels = [[1f32; 4]; 289];
    let mut a = stored(&pixels)?;
    pixels[288][3] = f32::NAN;
    let mut b = stored(&pixels)?;
    let stop = AtomicBool::new(false);
    let d = mask.compare(&mut a, &mut b, linear, &stop)?;
    assert!(d["seams"].is_null());
    assert_eq!(d["interior"]["equal"], true);
    assert_eq!(d["full"]["pixels"], 289);
    assert!(
        mask.compare(&mut a, &mut b, linear, &AtomicBool::new(true))
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    b.set_len(288 * 16)?;
    assert!(mask.compare(&mut a, &mut b, linear, &stop).is_err());
    pixels[288][1] = f32::NAN;
    let err = mask
        .compare(&mut a, &mut stored(&pixels)?, linear, &stop)
        .unwrap_err();
    assert!(format!("{err:#}").contains("(16, 16)"));
    Ok(())
}

fn enhanced_segment(mut schedule: Schedule, limit: [u32; 2]) -> Result<Schedule> {
    use crate::render_session::enhance::Layout;
    use rayweft_render_device_api::{TileGuide, TileSpec};
    schedule.enhancement = Some(Layout::new(
        [513; 2],
        TileSpec {
            limit,
            alignment: 8,
            halo: 8,
            blend: 8,
            guide: TileGuide::FirstDistance,
        },
    )?);
    Ok(schedule)
}

#[test]
fn enhanced_samples_use_real_interleaved_layouts_and_odd_tail() -> Result<()> {
    let a = [
        segment(Some(64), 265, 6, 0, 1),
        enhanced_segment(segment(Some(64), 329, 4, 1, 3), [320, 272])?,
    ];
    let b = [enhanced_segment(
        segment(Some(200), 497, 2, 0, 4),
        [256, 320],
    )?];
    let size = [513; 2];
    let passes = [&a[..], &b[..]];
    let cuts = integration_cuts(size, 4, passes)?;
    let mut pixels = vec![[0u8; 4]; 513 * 513];
    let mut left = stored(&pixels)?;
    pixels[0][3] = 255; // 忽略第四通道
    pixels[514][1] = 255; // 未抽查的 (1, 1) 不能计入，也不报告全图结论
    pixels[192 * 513 + 187] = [3, 0, 4, 255]; // 两遍不同后期网格的交点
    pixels[315 * 513 + 199][0] = 6; // 后期与第二遍积分交点
    pixels[512 * 513 + 512][2] = 9;
    let mut right = stored(&pixels)?;
    let d = samples::compare(
        size,
        &cuts,
        passes,
        &mut left,
        &mut right,
        &AtomicBool::new(false),
    )?;
    assert!(d.get("full").is_none());
    assert_eq!(
        d["x"]["integration"],
        json!([[128, 192, 256, 320, 384], [200]])
    );
    assert_eq!(d["x"]["enhancement"], json!([[256], [188, 320]]));
    assert_eq!(d["y"]["enhancement"], json!([[192, 316], [256]]));
    assert_eq!(
        d["x"]["coordinates"],
        json!([
            0, 64, 127, 128, 187, 188, 191, 192, 199, 200, 255, 256, 319, 320, 383, 384, 448, 512
        ])
    );
    assert_eq!(d["x"]["seams"].as_array().unwrap().len(), 14);
    assert_eq!(d["sampled"]["pixels"], 18 * 18);
    assert_eq!(d["sampled"]["changed_pixels"], 3);
    assert_eq!(d["sampled"]["changed_channels"], 4);
    assert_eq!(d["seams"]["pixels"], 18 * 18 - 16);
    assert_eq!(d["seams"]["changed_pixels"], 2);
    assert_eq!(d["seams"]["max_abs"], 6.);
    assert_eq!(d["interior"]["max_abs"], 9.);
    Ok(())
}

#[test]
fn enhanced_samples_reject_missing_layout_cancellation_and_short_display() -> Result<()> {
    let raw = [segment(None, 513, 1, 0, 1)];
    let s = [enhanced_segment(raw[0], [520; 2])?];
    let size = [513; 2];
    let passes = [&s[..], &s[..]];
    let cuts = integration_cuts(size, 1, passes)?;
    let mut a = tempfile::tempfile()?;
    let mut b = tempfile::tempfile()?;
    let bytes = 513 * 513 * 4;
    a.set_len(bytes)?;
    b.set_len(bytes)?;
    let stop = AtomicBool::new(false);
    assert!(samples::compare(size, &cuts, [&s, &raw], &mut a, &mut b, &stop).is_err());
    let d = samples::compare(size, &cuts, passes, &mut a, &mut b, &stop)?;
    assert!(d["seams"].is_null());
    assert_eq!(d["sampled"]["pixels"], 81);
    assert_eq!(d["interior"]["equal"], true);
    let err =
        samples::compare(size, &cuts, passes, &mut a, &mut b, &AtomicBool::new(true)).unwrap_err();
    assert!(err.to_string().contains("取消"));
    b.set_len(bytes - 1)?;
    assert!(samples::compare(size, &cuts, passes, &mut a, &mut b, &stop).is_err());
    Ok(())
}
