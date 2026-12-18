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
    let mut trace = Trace::open(
        rayweft_view::device::open(rayweft_view::device::Workload::Trace, None, |_| {})?,
        &path,
        camera,
        [640, 360],
    )?;
    let mut previous = None;
    let mut reference = None;
    for (name, yaw, ev, visible) in [
        ("base", 0., 0., true),
        ("background", 0., 0., true),
        ("rotate", 140., 0., true),
        ("dim", 140., -2., true),
        ("hidden", 140., -2., false),
    ] {
        sky.yaw = yaw;
        sky.ev = ev;
        sky.background_ev = if name == "background" { -2. } else { 0. };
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
        let mean = |x: u32, y: u32| -> f32 {
            let mut sum = 0.;
            for j in y..y + 24 {
                for i in x..x + 24 {
                    let p = img.get_pixel(i, j);
                    sum += p[0] as f32 + p[1] as f32 + p[2] as f32;
                }
            }
            sum / (24. * 24. * 3.)
        };
        let (bg, model) = (mean(20, 20), mean(310, 145));
        println!("background={bg:.2} interior={model:.2}");
        if name == "base" {
            reference = Some((bg, model));
        }
        if name == "background" {
            let (sky0, model0) = reference.unwrap();
            ensure!(
                bg < sky0 * 0.8 && (model - model0).abs() < 8.,
                "background compensation changed subject or missed sky"
            );
        }
        previous = Some(pixel);
        img.save(dir.join(format!("{name}.png")))?;
    }
    Ok(())
}
