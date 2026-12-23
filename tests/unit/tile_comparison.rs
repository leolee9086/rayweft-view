use super::{TileIndex, TileLayout, TiledExr};
use anyhow::Result;
use std::{
    fs::OpenOptions,
    io::{Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::AtomicBool,
};

/// 每个像素有唯一的位置编码，保护带留 NaN，误用保护带或错行不能靠纯色过关。
fn write_image(
    path: &Path,
    layout: TileLayout,
    reverse: bool,
    edit: impl Fn(u32, u32, &mut [f32]),
) -> Result<TileIndex> {
    TiledExr::new(path, layout)?.pipeline(|send| {
        for n in 0..layout.count() {
            let id = if reverse { layout.count() - 1 - n } else { n };
            let region = layout.region(id).unwrap();
            let side = layout.side();
            let mut data = vec![f32::NAN; (side * side * 3) as usize];
            for j in 0..region.extent[1] {
                for i in 0..region.extent[0] {
                    let x = region.index[0] * layout.edge + i;
                    let y = region.index[1] * layout.edge + j;
                    let start = ((y - region.origin[1]) * side + x - region.origin[0]) as usize * 3;
                    let rgb = &mut data[start..start + 3];
                    rgb.copy_from_slice(&[x as f32, y as f32, (x + y * layout.full[0]) as f32]);
                    edit(x, y, rgb);
                }
            }
            send(region, data)?;
        }
        Ok(())
    })
}

#[test]
fn misaligned_grids_count_crossings_once_and_clip_short_tails() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (p, q) = (dir.path().join("first"), dir.path().join("second"));
    let a = write_image(&p, TileLayout::new([41, 33], 16, 3)?, true, |_, _, _| {})?;
    let b = write_image(&q, TileLayout::new([41, 33], 20, 2)?, false, |x, y, v| {
        match (x, y) {
            (0, 0) => v[1] += 4., // 画幅外缘不是内缝
            (12, 12) => {
                v[0] += 3.;
                v[1] += 4.;
            } // 横纵交点和左边界
            (23, 0) => v[2] -= 2., // 只有第二遍的内缝覆盖
            (24, 24) => v[2] += 1., // 恰好离开两条内缝
            (40, 32) => v[0] += 1., // 末行和末列只剩一个像素
            _ => {}
        }
    })?;
    let stop = AtomicBool::new(false);
    let r = a.compare(&p, &b, &q, &stop)?;
    assert_eq!(r, b.compare(&q, &a, &p, &stop)?);
    // 内缝 x=[12,24)∪[28,41)，y=[12,24)∪[28,33)，剩余 16×16。
    for (name, pixels, changed, channels, sum, max) in [
        ("full", 1353, 5, 6, 47., 4.),
        ("seams", 1097, 3, 4, 30., 4.),
        ("interior", 256, 2, 2, 17., 4.),
    ] {
        let e = &r[name];
        assert_eq!(e["equal"], false);
        assert_eq!(e["pixels"], pixels);
        assert_eq!(e["changed_pixels"], changed);
        assert_eq!(e["changed_channels"], channels);
        assert_eq!(e["max_abs"], max);
        assert_eq!(e["rmse"], (sum / (3. * f64::from(pixels))).sqrt());
    }
    Ok(())
}

#[test]
fn no_seams_are_distinct_from_zero_error_on_seams() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (i, edge) in [16, 64].into_iter().enumerate() {
        let layout = TileLayout::new([48, 32], edge, 4)?;
        let p = dir.path().join(format!("f{i}"));
        let q = dir.path().join(format!("r{i}"));
        let a = write_image(&p, layout, false, |_, _, _| {})?;
        let b = write_image(&q, layout, true, |x, _, v| {
            if x == 0 {
                v[0] = -0.;
            }
        })?;
        let r = a.compare(&p, &b, &q, &AtomicBool::new(false))?;
        assert_eq!(r["full"]["equal"], true);
        assert_eq!(r["full"]["max_abs"], 0.);
        if edge == 64 {
            assert!(r["seams"].is_null());
            assert_eq!(r["interior"], r["full"]);
        } else {
            assert_eq!(r["seams"]["pixels"], 48 * 32 - 32 * 24);
            assert_eq!(r["seams"]["rmse"], 0.);
        }
    }
    Ok(())
}

#[test]
fn reject_non_finite_samples_but_preserve_large_finite_deltas() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let p = dir.path().join("finite");
    let layout = TileLayout::new([19, 11], 8, 1)?;
    let a = write_image(&p, layout, false, |_, _, v| v[1] = f32::MAX)?;
    let stop = AtomicBool::new(false);
    for (i, sample) in [-f32::MAX, f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
        .into_iter()
        .enumerate()
    {
        let q = dir.path().join(i.to_string());
        let b = write_image(&q, layout, true, |x, y, v| {
            v[1] = if x == 18 && y == 10 { sample } else { f32::MAX }
        })?;
        let r = a.compare(&p, &b, &q, &stop);
        if sample.is_finite() {
            let r = r?;
            assert_eq!(r["full"]["max_abs"], 2. * f64::from(f32::MAX));
            assert_eq!(r["full"]["changed_channels"], 1);
        } else {
            assert!(format!("{:#}", r.unwrap_err()).contains("(18, 10)"));
        }
    }
    Ok(())
}

#[test]
fn stop_on_cancel_or_bad_file_instead_of_reporting_equality() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (p, q) = (dir.path().join("first"), dir.path().join("second"));
    let layout = TileLayout::new([35, 19], 16, 2)?;
    let a = write_image(&p, layout, false, |_, _, _| {})?;
    let b = write_image(&q, layout, true, |_, _, _| {})?;
    let stop = AtomicBool::new(false);
    assert!(
        a.compare(&p, &b, &q, &AtomicBool::new(true))
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    let odd = dir.path().join("odd");
    let c = write_image(&odd, TileLayout::new([35, 20], 16, 0)?, false, |_, _, _| {})?;
    assert!(a.compare(&p, &c, &odd, &stop).is_err());
    let mut f = OpenOptions::new().write(true).open(&q)?;
    // 第 4 块的字节数损坏；即使文件总长没变也必须失败。
    f.seek(SeekFrom::Start(b.offsets[3] + 16))?;
    f.write_all(&0u32.to_le_bytes())?;
    drop(f);
    assert!(
        a.compare(&p, &b, &q, &stop)
            .unwrap_err()
            .to_string()
            .contains("分块头")
    );
    OpenOptions::new()
        .write(true)
        .open(&p)?
        .set_len(a.len - 1)?;
    assert!(
        a.compare(&p, &a, &p, &stop)
            .unwrap_err()
            .to_string()
            .contains("长度")
    );
    Ok(())
}
