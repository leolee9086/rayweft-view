//! Trace a validated GLB, orbit it, and write the final frame to a new PNG.
use anyhow::{Context, Result, ensure};
use rayweft_view::{camera::Orbit, scene::Document, trace::Trace};
use std::{path::PathBuf, time::Instant};
use threert_render::gpu::Gpu;
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let path = args.next().context("expected GLB and output PNG")?;
    let output = args.next().context("expected output PNG")?;
    let start = Instant::now();
    let raster = Document::open(&path)?.extract()?;
    let mut camera = Orbit::fit(raster.min, raster.max, 16. / 9.);
    let size = [960, 540];
    let mut trace = Trace::open(Gpu::new()?, &path, camera, size)?;
    println!("ready={:?}", start.elapsed());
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
