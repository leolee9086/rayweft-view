//! Headless hardware RT smoke test. Readback is for validation, not presentation.
use anyhow::{Result, ensure};
use glam::{Quat, Vec3};
use serde_json::{from_value, json};
use std::{path::Path, time::Instant};
use threert_render::{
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
    for (i, p) in bgra.as_chunks::<4>().0.iter().enumerate() {
        if p[2].saturating_sub(p[0].max(p[1])) > 40 {
            count += 1;
            sum += i % WIDTH as usize;
        }
    }
    ensure!(count > 100, "red triangle missing: {count} pixels");
    Ok(sum as f64 / count as f64)
}

fn draw_preview(
    pipelines: &rayweft_render_device_api::Pipelines,
    queue: &wgpu::Queue,
) -> Result<f64> {
    let device = pipelines.device();
    use rayweft_view::preview::{Mesh, Preview, Vertex};
    let size = wgpu::Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    };
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = Preview::depth(device, size);
    let raster = Preview::new(pipelines, queue, format);
    let vertices = [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]].map(|position| Vertex {
        position,
        color: [1., 0., 0.],
        uv: [0.; 2],
    });
    let mesh = Mesh::upload(device, &vertices, &[0, 1, 2])?;
    let projection =
        glam::Mat4::perspective_rh(50f32.to_radians(), WIDTH as f32 / HEIGHT as f32, 0.1, 100.);
    raster.update_camera(
        queue,
        projection * glam::Mat4::from_translation(Vec3::new(0.6, 0., -4.)),
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    raster.draw(
        &mut encoder,
        &texture.create_view(&Default::default()),
        &depth,
        &mesh,
    );
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe readback"),
        size: u64::from(WIDTH * HEIGHT * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;
    center_x(&staging.slice(..).get_mapped_range()?)
}

fn main() -> Result<()> {
    let start = Instant::now();
    let gpu = rayweft_view::device::open(rayweft_view::device::Workload::Trace, None, |_| {})?;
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
    let pipelines = rayweft_view::device::pipelines(&gpu);
    let device = gpu.device.clone();
    let queue = gpu.queue.clone();
    let builder = std::thread::spawn(move || -> Result<_> {
        let world = scene()?;
        let core = LiveCore::new(
            gpu,
            &world,
            Path::new("."),
            &threert_render::default_presets_dir(),
            WIDTH,
            HEIGHT,
        )?;
        Ok((world, core, start.elapsed()))
    });
    let preview = draw_preview(&pipelines, &queue);
    let preview_at = start.elapsed();
    let (mut world, mut core, ready_at) = builder
        .join()
        .map_err(|_| anyhow::anyhow!("RT builder panicked"))??;
    let preview_x = preview?;
    println!("preview_x={preview_x:.2} preview_ready={preview_at:?} rt_ready={ready_at:?}");
    ensure!(
        core.g.device == device && core.g.queue == queue,
        "device or queue changed"
    );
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
                ensure!(
                    (x - preview_x).abs() < 1.,
                    "preview and RT cameras disagree"
                );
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
