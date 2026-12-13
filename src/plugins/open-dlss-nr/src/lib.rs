//! OpenDLSS-NR 的 Vulkan 设备需求。只检查渲染器选中的设备，不按显卡型号筛选。
use std::ffi::CStr;
mod device;
mod features;
pub mod inputs;
pub mod native;
mod pass;
pub use device::open;
pub use pass::{check_interop, new as create_pass};

/// 便携版相对可执行文件定位；开发目录仍可显式覆盖。
pub fn runtime_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("RAYWEFT_NR_RUNTIME")
        .map(Into::into)
        .or_else(|| {
            let dir = std::env::current_exe()
                .ok()?
                .parent()?
                .join("plugins/open-dlss-nr");
            dir.join("rayweft_nr.dll").is_file().then_some(dir)
        })
}
pub struct OpenNrPlugin;
impl cordis::Plugin for OpenNrPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = cordis::service::ServicePublishError;
    fn prepare(&self, _: ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: cordis::Context, _: &()) -> Result<(), Self::ApplyError> {
        let _provider = ctx.provide(std::sync::Arc::new(
            rayweft_render_device_api::DeviceProvider {
                open,
                create: pass::new,
                label: "DLSS 5 · OpenDLSS-NR",
                start_enabled: std::env::var("RAYWEFT_OPEN_NR").as_deref() == Ok("1"),
            },
        ))?;
        Ok(())
    }
}
pub use features::with_features;

/// 对应上游 Context 的默认设备创建路径（包括计时及 SM 查询）。
pub const EXTENSIONS: &[&CStr] = &[
    c"VK_KHR_cooperative_matrix",
    c"VK_EXT_shader_float8",
    c"VK_KHR_pipeline_executable_properties",
    c"VK_NV_cooperative_matrix2",
    c"VK_NV_cuda_kernel_launch",
    c"VK_KHR_shader_clock",
    c"VK_NV_shader_sm_builtins",
];

/// 设备创建前检查物理支持，创建后检查逻辑设备实际启用集合。
/// 两次检查不能互相代替；扩展齐全也不等于模型已就绪。
pub fn missing_extensions<'a>(available: impl IntoIterator<Item = &'a CStr>) -> Vec<&'static CStr> {
    let mut missing = EXTENSIONS.to_vec();
    for name in available {
        missing.retain(|&required| required != name);
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk;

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
}
