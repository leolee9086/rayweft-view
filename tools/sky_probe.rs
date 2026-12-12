//! Synthetic linear-light dome, no downloaded assets needed.
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    camera::Orbit,
    environment::{Lighting, Panorama},
    scene::Document,
    trace::Trace,
};
use std::path::PathBuf;
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let path = args.next().context("model.glb output-dir")?;
    let dir = args.next().context("new output directory")?;
    std::fs::create_dir(&dir)?;
    let dome = image::Rgb32FImage::from_fn(512, 256, |x, y| {
        let panel = if (40..112).contains(&x) && (38..100).contains(&y) {
            12.
        } else {
            0.
        };
        let v = y as f32 / 255.;
        let u = x as f32 / 511.;
        image::Rgb([
            panel + 0.12 + 0.42 * u,
            panel + 0.12 + 0.25 * v,
            panel + 0.6 - 0.35 * u,
        ])
    });
    let hdr = dir.join("studio.hdr");
    dome.save(&hdr)?;
    let mut sky = Lighting::new(Panorama::load(&hdr)?);
    let data = Document::open(&path)?.extract()?;
    let camera = Orbit::fit(data.min, data.max, 16. / 9.);
    let mut trace = Trace::open(threert_render::gpu::Gpu::new()?, &path, camera, [640, 360])?;
    let mut previous = None;
    for (name, yaw, ev, visible) in [
        ("base", 0., 0., true),
        ("rotate", 140., 0., true),
        ("dim", 140., -2., true),
        ("hidden", 140., -2., false),
    ] {
        sky.yaw = yaw;
        sky.ev = ev;
        sky.visible = visible;
        let start = std::time::Instant::now();
        trace.environment(&sky)?;
        println!("{name}: update {:?}", start.elapsed());
        for _ in 0..20 {
            trace.core.render(1, |_, _| {});
        }
        let img = trace.snapshot()?;
        let pixel = img.get_pixel(35, 35).0;
        println!("{pixel:?}");
        if let Some(prev) = previous {
            ensure!(pixel != prev, "sky did not change");
        }
        previous = Some(pixel);
        img.save(dir.join(format!("{name}.png")))?;
    }
    Ok(())
}
