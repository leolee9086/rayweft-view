#![cfg(windows)]
use anyhow::Result;
use rayweft_open_dlss_nr::{missing_extensions, open};
use wgpu::hal::api::Vulkan;
#[test]
#[ignore = "需要 Vulkan 硬件光追设备"]
fn shared_device() -> Result<()> {
    let mut config = wgpu::InstanceDescriptor::new_without_display_handle();
    config.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(config);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = open(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: wgpu::Features::EXPERIMENTAL_RAY_QUERY | wgpu::Features::SHADER_F16,
            experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
            ..Default::default()
        },
    )?;
    {
        let hal = unsafe { device.as_hal::<Vulkan>() }.unwrap();
        assert!(missing_extensions(hal.enabled_device_extensions().iter().copied()).is_empty());
    }
    if let Some(dir) = std::env::var_os("RAYWEFT_NR_RUNTIME") {
        let dir = std::path::Path::new(&dir);
        // 独立测试独占队列，此时尚未提交任何帧。
        unsafe {
            let mut session = rayweft_open_dlss_nr::native::Session::open(&device, dir)?;
            assert!(rayweft_open_dlss_nr::native::Session::open(&device, dir).is_err());
            session.probe()?;
            rayweft_open_dlss_nr::check_interop(&session, &device, &queue)?;
            println!("NR Vulkan -> wgpu: 6 frames, all pixels match");
            assert!(session.prepare(std::path::Path::new("."), 0, 768).is_err());
            if let Some(model) = std::env::var_os("RAYWEFT_NR_MODEL") {
                session.prepare(std::path::Path::new(&model), 768, 768)?;
                println!("NR warmup completed");
            }
            drop(session);
            println!("NR kernels loaded and released");
        }
    }
    if let Some(output) = std::env::var_os("RAYWEFT_NR_REPLAY") {
        replay(&device, &queue, std::path::Path::new(&output))?;
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.clear_buffer(&buffer, 0, None);
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::wait_indefinitely())?;
    println!(
        "{}: ray query + NR, queue complete",
        adapter.get_info().name
    );
    Ok(())
}

/// 固定输入和运动轨迹，隔离相机、光追采样数及窗口节奏。输出供独立进程逐像素比较。
fn replay(d: &wgpu::Device, q: &wgpu::Queue, path: &std::path::Path) -> Result<()> {
    use rayweft_render_device_api::Sources;
    use std::{
        io::Write,
        sync::{Arc, mpsc},
    };
    use wgpu::util::DeviceExt;
    let mut pass = rayweft_open_dlss_nr::create_pass();
    let (send, recv) = mpsc::channel();
    pass.set_waker(Arc::new(move || {
        let _ = send.send(());
    }));
    // A/B/A：两个相邻成片窗口共享 288 列，再重放 A 验证重置后不继承 B。
    let tiles = std::env::var_os("RAYWEFT_NR_TILE_REPLAY").is_some();
    let side = if tiles { 960usize } else { 768 };
    let size = [side as u32; 2];
    pass.prepare(d, size)?;
    recv.recv_timeout(std::time::Duration::from_secs(45))?;
    pass.prepare(d, size)?;
    anyhow::ensure!(!pass.pending(), "prepare not finished");
    let storage = |data: &[[f32; 4]]| {
        d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("NR replay"),
            contents: bytemuck::cast_slice(data),
            usage: wgpu::BufferUsages::STORAGE,
        })
    };
    let ae = storage(&[[1., 0., 0., 0.]]);
    let motion = if tiles { 0. } else { 1. };
    let mv = storage(&vec![[motion, 0., 4., 0.]; side * side]);
    let read = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (side * side * 4) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut file = std::fs::File::create_new(path)?;
    let mut first = Vec::new();
    for frame in 0..if tiles { 12 } else { 4 } {
        let mut rgb = Vec::with_capacity(side * side);
        for y in 0..side {
            for x in 0..side {
                let u = if tiles {
                    x + [0, 672, 0][frame / 4]
                } else {
                    (x + side - frame) % side
                };
                let value = if (u / 32 + y / 32) % 2 == 0 { 0.1 } else { 1.5 };
                rgb.push([u as f32 / 512., value, y as f32 / 512., 1.]);
            }
        }
        let hdr = storage(&rgb);
        let mut e = d.create_command_encoder(&Default::default());
        pass.encode(
            d,
            q,
            &mut e,
            Sources {
                radiance: hdr.as_entire_binding(),
                motion: mv.as_entire_binding(),
                auto_exposure: ae.as_entire_binding(),
                trace_size: size,
                film_origin: [if tiles { [0, 672, 0][frame / 4] } else { 0 }, 0],
                exposure: 1.,
                automatic: false,
            },
            frame % 4 == 0,
        )?;
        q.submit([e.finish()]);
        let result = pass.submit(d, q)?.expect("missing neural image");
        let mut copy = d.create_command_encoder(&Default::default());
        copy.copy_buffer_to_buffer(result, 0, &read, 0, read.size());
        q.submit([copy.finish()]);
        let (tx, rx) = mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        d.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        {
            let pixels = read.slice(..).get_mapped_range()?;
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|s| s[..3] != pixels[..3])
            );
            if tiles && frame == 3 {
                first.extend_from_slice(&pixels);
            }
            if tiles && frame == 11 {
                anyhow::ensure!(first == pixels.as_ref(), "重置后相同窗口末帧不同");
            }
            file.write_all(&pixels)?;
        }
        read.unmap();
    }
    Ok(())
}
