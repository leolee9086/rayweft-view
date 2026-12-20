use super::encode::{exr, png, publish};
use std::{fs, io::Write};

#[test]
fn strips_are_complete_and_only_reorder_channels() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("rgb.png");
    publish(&path, |f| {
        png(f, [3, 2], "{}".into(), |row| {
            row(0, &[5, 7, 13, 19].repeat(3))?;
            row(1, &[254, 2, 1, 0].repeat(3))
        })
    })?;
    let decoded = image::open(&path)?.to_rgb8();
    assert_eq!(
        decoded.as_raw(),
        &[
            13, 7, 5, 13, 7, 5, 13, 7, 5, 1, 2, 254, 1, 2, 254, 1, 2, 254
        ]
    );
    // 即使检查后又出现同名文件，也不能覆盖它。
    assert!(publish(&path, |f| Ok(f.write_all(b"bad")?)).is_err());
    assert_eq!(image::open(&path)?.to_rgb8(), decoded);
    Ok(())
}

#[test]
fn png_missing_repeated_and_reordered_rows_are_never_published() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("missing.png");
    for ys in [&[0][..], &[0, 0], &[1, 0], &[0, 1, 2]] {
        let attempt = publish(&path, |f| {
            png(f, [3, 2], "{}".into(), |row| {
                for &y in ys {
                    row(y, &[0; 12])?;
                }
                Ok(())
            })
        });
        assert!(attempt.is_err() && !path.exists());
        assert_eq!(tmp.path().read_dir()?.count(), 0);
    }
    Ok(())
}

#[test]
fn exr_preserves_bright_negative_and_odd_last_strip_and_aborts_on_failure() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("hdr.exr");
    for mode in [0, 1, 2] {
        let mut starts = vec![];
        let attempt = publish(&path, |f| {
            exr(f, [17, 33], "{}".into(), |y, rows| {
                starts.push(y);
                rows.fill([17.25, -0.25, y as f32 + 0.125, 1.]);
                if y == 32 {
                    match mode {
                        0 => return Err(std::io::Error::other("读盘失败")),
                        1 => rows[0][0] = f32::NAN,
                        _ => {}
                    }
                }
                Ok(())
            })
        });
        assert_eq!(starts, [0, 16, 32]);
        if mode < 2 {
            assert!(attempt.is_err() && !path.exists());
            assert_eq!(tmp.path().read_dir()?.count(), 0);
        } else {
            attempt?;
            let image = image::open(&path)?.to_rgb32f();
            assert_eq!(image.get_pixel(16, 32).0, [17.25, -0.25, 32.125]);
            assert!(fs::metadata(&path)?.len() > 0);
        }
    }
    Ok(())
}
