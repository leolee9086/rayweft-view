//! Trace a validated GLB, orbit it, and write the final frame to a new PNG.
use anyhow::{Context, Result, ensure};
use rayweft_view::{camera::Orbit, scene::Document, trace::Trace};
use std::{path::PathBuf, time::Instant};
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let path = args.next().context("expected GLB and output PNG")?;
    let output = args.next().context("expected output PNG")?;
    let start = Instant::now();
    let raster = Document::open(&path)?.extract()?;
    let mut camera = Orbit::fit(raster.min, raster.max, 16. / 9.);
    let size = [960, 540];
    let mut trace = Trace::open(
        rayweft_view::device::open(rayweft_view::device::Workload::Trace, None, |_| {})?,
        &path,
        camera,
        size,
    )?;
    println!("ready={:?}", start.elapsed());
    // 同一相机长时间静置，区分随时间出现的离群点与固定材质高光。
    if args.next().as_deref() == Some(std::path::Path::new("--still")) {
        std::fs::create_dir(&output)?;
        for frame in 1..=2048 {
            trace.core.render(1, |_, _| {});
            if [4, 16, 64, 128, 512, 2048].contains(&frame) {
                let img = trace.snapshot()?;
                let mut spots = Vec::new();
                for y in 3..img.height() - 3 {
                    for x in 3..img.width() - 3 {
                        let brightness =
                            |i, j| img.get_pixel(i, j).0[..3].iter().copied().max().unwrap();
                        let peak = brightness(x, y);
                        if peak < 220 {
                            continue;
                        }
                        let mut ring = [0u8; 8];
                        let mut i = 0;
                        for j in [y - 3, y, y + 3] {
                            for k in [x - 3, x, x + 3] {
                                if (k, j) != (x, y) {
                                    ring[i] = brightness(k, j);
                                    i += 1;
                                }
                            }
                        }
                        ring.sort_unstable();
                        if peak.saturating_sub(ring[5]) > 90 {
                            spots.push((x, y));
                        }
                    }
                }
                println!(
                    "frame={frame} isolated={} first={:?}",
                    spots.len(),
                    spots.first()
                );
                img.save(output.join(format!("{frame}.png")))?;
            }
        }
        return Ok(());
    }
    for frame in 0..48 {
        if frame < 16 {
            camera.rotate(2., 0.);
        }
        trace.update(camera, size)?;
        trace.core.render(1, |_, _| {});
    }
    let img = trace.snapshot()?;
    let bg = img.get_pixel(0, 0);
    let count = img
        .pixels()
        .filter(|p| p.0[..3].iter().zip(bg.0).any(|(a, b)| a.abs_diff(b) > 24))
        .count();
    println!(
        "48 frames incl. readback={:?} foreground={count}",
        start.elapsed()
    );
    ensure!(count > 1000, "blank image");
    let mut out = std::io::BufWriter::new(std::fs::File::create_new(output)?);
    img.write_to(&mut out, image::ImageFormat::Png)?;
    std::io::Write::flush(&mut out)?;
    Ok(())
}
