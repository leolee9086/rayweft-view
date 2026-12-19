//! 只依赖增强插件的公开设备接口，不需要借用插件私有状态。
use ash::vk;
use rayweft_open_dlss_nr::{EXTENSIONS, missing_extensions, with_features};
use std::ffi::CStr;

#[test]
fn enabled_subset_is_not_physical_support() {
    assert!(missing_extensions(EXTENSIONS.iter().copied()).is_empty());
    assert_eq!(
        missing_extensions(EXTENSIONS[1..].iter().copied()),
        [EXTENSIONS[0]]
    );
}

#[test]
#[ignore = "需要实际 Vulkan 设备"]
fn local_vulkan() -> Result<(), Box<dyn std::error::Error>> {
    // 只有独立测试创建实例；插件执行时不能另选一张卡或每帧枚举设备。
    unsafe {
        let entry = ash::Entry::load()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        )?;
        let result = (|| -> Result<bool, vk::Result> {
            let mut found = false;
            for gpu in instance.enumerate_physical_devices()? {
                let props = instance.get_physical_device_properties(gpu);
                let extensions = instance.enumerate_device_extension_properties(gpu)?;
                let missing = missing_extensions(
                    extensions
                        .iter()
                        .map(|e| CStr::from_ptr(e.extension_name.as_ptr())),
                );
                println!(
                    "{:?}: missing={missing:?}",
                    CStr::from_ptr(props.device_name.as_ptr())
                );
                if !missing.is_empty() || props.api_version < vk::API_VERSION_1_3 {
                    continue;
                }
                let Some(index) = instance
                    .get_physical_device_queue_family_properties(gpu)
                    .iter()
                    .position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
                else {
                    continue;
                };
                let queues = [vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(index as u32)
                    .queue_priorities(&[1.0])];
                let names: Vec<_> = EXTENSIONS.iter().map(|e| e.as_ptr()).collect();
                let device = with_features(|features| {
                    instance.create_device(
                        gpu,
                        &vk::DeviceCreateInfo::default()
                            .queue_create_infos(&queues)
                            .enabled_extension_names(&names)
                            .push_next(features),
                        None,
                    )
                });
                match device {
                    Ok(device) => {
                        device.destroy_device(None);
                        found = true;
                        println!("NR device created and destroyed");
                    }
                    Err(e) => eprintln!("vkCreateDevice: {e:?}"),
                }
            }
            Ok(found)
        })();
        instance.destroy_instance(None);
        assert!(result?, "没有满足 OpenDLSS-NR 扩展需求的设备");
    }
    Ok(())
}
