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
