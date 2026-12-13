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
