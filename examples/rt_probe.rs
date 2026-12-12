//! Headless hardware RT smoke test. Readback is for validation, not presentation.
use anyhow::{Result, ensure};
use glam::{Quat, Vec3};
use serde_json::{from_value, json};
use std::{path::Path, time::Instant};
use threert_render::{
    gpu::Gpu,
    live::LiveCore,
    world::{Geometry, Kind, Settings, World},
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const CAMERA: u32 = 4;

fn scene() -> Result<World> {
    let mut world = World::default();
    // 红色自发光让检测独立于外部贴图和灯光预设。
    world.set_material(
        1,
        from_value(json!({
            "name":"signal", "color":[0.0,0.0,0.0], "opacity":1, "metalness":0,
            "roughness":1, "emissive":[1,0,0], "emissiveIntensity":2, "doubleSided":true
        }))?,
    );
    world.set_geometry(
        2,
        Geometry {
            positions: vec![-1., -1., 0., 1., -1., 0., 0., 1., 0.],
            normals: [0., 0., 1.].repeat(3),
            uvs: vec![0.; 6],
            indices: vec![0, 1, 2],
            groups: vec![],
            colors: vec![],
        },
    )?;
    world.set_object(
        3,
        "signal".into(),
        None,
        Kind::Mesh {
            geometry: 2,
            material: 1,
            own_blas: true,
            materials: vec![],
        },
        true,
        false,
    )?;
    let camera =
        from_value(json!({"fov":50,"near":0.1,"far":100,"exposure":{"mode":"manual","ev100":0}}))?;
    world.set_object(
        CAMERA,
        "camera".into(),
        None,
        Kind::Camera(camera),
        true,
        false,
    )?;
    world.set_transform(CAMERA, Vec3::new(-0.6, 0., 4.), Quat::IDENTITY, Vec3::ONE)?;
    world.set_settings(Settings {
        camera: Some(CAMERA),
        ..Default::default()
    });
    Ok(world)
}

// 只比较图像哈希会把采样噪声误当成运动。相机右移，红色重心应向左移。
fn center_x(bgra: &[u8]) -> Result<f64> {
    ensure!(
        bgra.len() == (WIDTH * HEIGHT * 4) as usize,
        "unexpected readback size"
    );
    let mut sum = 0usize;
    let mut count = 0usize;
    for (i, p) in bgra.chunks_exact(4).enumerate() {
        if p[2].saturating_sub(p[0].max(p[1])) > 40 {
            count += 1;
            sum += i % WIDTH as usize;
        }
    }
    ensure!(count > 100, "red triangle missing: {count} pixels");
    Ok(sum as f64 / count as f64)
}

fn main() -> Result<()> {
    let start = Instant::now();
    let gpu = Gpu::new()?;
    let info = gpu.adapter.get_info();
    println!(
        "adapter={} backend={:?} hwrt={} init={:?}",
        info.name,
        info.backend,
        gpu.hwrt,
        start.elapsed()
    );
    ensure!(
        gpu.hwrt
            && gpu
                .device
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
        "hardware ray queries required"
    );
    let mut world = scene()?;
    let mut core = LiveCore::new(
        gpu,
        &world,
        Path::new("."),
        &threert_render::default_presets_dir(),
        WIDTH,
        HEIGHT,
    )?;
    world.take_changes();
    println!("core_ready={:?}", start.elapsed());
    let mut first = 0.;
    for frame in 0..=12 {
        if frame > 0 {
            let x = frame as f32 * 0.1 - 0.6;
            world.set_transform(CAMERA, Vec3::new(x, 0., 4.), Quat::IDENTITY, Vec3::ONE)?;
            ensure!(!core.commit(&mut world)?, "camera motion rebuilt scene");
        }
        core.render(1, |_, _| {});
        if frame % 6 == 0 {
            let x = center_x(&core.read_bgra()?)?;
            println!(
                "frame={frame} center_x={x:.2} elapsed={:?}",
                start.elapsed()
            );
            if frame == 0 {
                first = x;
            } else {
                ensure!(
                    first - x > frame as f64 * 2.,
                    "camera motion not reflected in output"
                );
            }
        }
    }
    Ok(())
}
