use super::*;
fn pixel(x: u32, y: u32) -> [f32; 3] {
    [
        (x % 251) as f32 / 256.,
        (y % 241) as f32 / 256.,
        ((x * 31 + y * 13) % 239) as f32 / 256.,
    ]
}
#[test]
fn waiting_for_enhancement_does_not_restart_window() -> Result<()> {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = tmp.path().join("wait.exr");
    let mut t = Tiles::new(
        &path,
        [EDGE + 1, 3],
        Settings {
            enhanced: true,
            exr: true,
            ..Default::default()
        },
        false,
    )?;
    let mut calls = 0;
    assert!(t.begin_once(|_, _| anyhow::bail!("模拟失败")).is_err());
    for block in 0..2 {
        for wait in 0..8 {
            assert_eq!(
                t.begin_once(|_, _| {
                    calls += 1;
                    Ok(())
                })?,
                wait == 0
            );
        }
        assert_eq!(calls, block + 1);
        assert_eq!(t.window_starts(), calls);
        let mut data = vec![0.; (3 * t.side * t.side) as usize];
        assert_eq!(t.push(&mut data, &path)?, block == 1);
    }
    Ok(())
}
#[test]
fn tiled_pixel_baseline() -> Result<()> {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    for [w, h] in [[EDGE * 2, EDGE], [4097, 2161], [EDGE + 1, EDGE + 1]] {
        for halo in [16, 96] {
            let mut sinks = Vec::new();
            for exr in [false, true] {
                let ext = if exr { "exr" } else { "png" };
                let p = tmp.path().join(format!("{w}-{h}-{halo}.{ext}"));
                let t = Tiles::new(
                    &p,
                    [w, h],
                    Settings {
                        exr,
                        denoise: halo == 96,
                        ..Default::default()
                    },
                    false,
                )?;
                sinks.push((p, t));
            }
            let side = EDGE + halo * 2;
            let mut data = vec![-1.; (side * side * 3) as usize];
            let mut hits = vec![0u8; (w * h) as usize];
            // 独立按全图像素区间生成真值；邻域哨兵不得出现在任何成片中。
            for y in (0..h).step_by(EDGE as usize) {
                for x in (0..w).step_by(EDGE as usize) {
                    data.fill(-1.);
                    let origin = [x.saturating_sub(halo), y.saturating_sub(halo)];
                    for j in y..h.min(y + EDGE) {
                        for i in x..w.min(x + EDGE) {
                            let at = (((j - origin[1]) * side + i - origin[0]) * 3) as usize;
                            data[at..at + 3].copy_from_slice(&pixel(i, j));
                            hits[(j * w + i) as usize] += 1;
                        }
                    }
                    for (p, t) in &mut sinks {
                        assert_eq!(t.origin()?, origin);
                        assert_eq!(t.push(&mut data, p)?, x + EDGE >= w && y + EDGE >= h);
                    }
                }
            }
            assert!(hits.iter().all(|n| *n == 1));
            for (p, t) in sinks {
                let img = image::open(&p)?;
                let exr = p.extension().unwrap() == "exr";
                let digest = md5::compute(img.as_bytes());
                println!("{} {digest:x}", p.file_name().unwrap().to_string_lossy());
                assert_eq!([img.width(), img.height()], t.full());
                if exr {
                    for (x, y, q) in img.into_rgb32f().enumerate_pixels() {
                        assert_eq!(q.0, pixel(x, y));
                    }
                } else {
                    for (x, y, q) in img.into_rgb8().enumerate_pixels() {
                        assert_eq!(q.0, pixel(x, y).map(srgb));
                    }
                }
                if let Some(dir) = std::env::var_os("RAYWEFT_TILE_BASELINE") {
                    let ref_path = Path::new(&dir).join(p.file_name().unwrap());
                    if std::env::var_os("RAYWEFT_TILE_RECORD").is_some() {
                        ensure!(!ref_path.exists(), "拒绝覆盖基线");
                        std::fs::copy(&p, ref_path)?;
                    } else {
                        assert_eq!(
                            image::open(ref_path)?.as_bytes(),
                            image::open(&p)?.as_bytes(),
                            "基线不同"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}
