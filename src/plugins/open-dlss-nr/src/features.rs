//! 与 OpenDLSS-NR 的默认设备要求一致。链仅在回调内有效，不能缓存裸指针。
use ash::vk;
use std::ffi::c_void;

// ash 0.38 对应 Vulkan 1.3.281，尚未收录这两种结构。
// 布局及 sType 取自 Khronos Vulkan-Headers v1.4.363 vulkan_core.h。
#[repr(C)]
struct Extra<const N: usize> {
    ty: vk::StructureType,
    next: *mut c_void,
    bits: [vk::Bool32; N],
}

/// 只用于构造独立设备请求。合并进现有设备时不能重复挂载 Vulkan 1.1–1.3 结构。
pub fn with_features<R>(run: impl FnOnce(&mut vk::PhysicalDeviceFeatures2<'_>) -> R) -> R {
    let mut v11 = vk::PhysicalDeviceVulkan11Features::default()
        .storage_buffer16_bit_access(true)
        .uniform_and_storage_buffer16_bit_access(true);
    let mut v12 = vk::PhysicalDeviceVulkan12Features::default()
        .storage_buffer8_bit_access(true)
        .uniform_and_storage_buffer8_bit_access(true)
        .shader_float16(true)
        .shader_int8(true)
        .vulkan_memory_model(true)
        .vulkan_memory_model_device_scope(true)
        .host_query_reset(true)
        .buffer_device_address(true);
    let mut v13 = vk::PhysicalDeviceVulkan13Features::default()
        .subgroup_size_control(true)
        .compute_full_subgroups(true)
        .synchronization2(true)
        .maintenance4(true);
    let mut coop =
        vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default().cooperative_matrix(true);
    let mut exe = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default()
        .pipeline_executable_info(true);
    let mut clock = vk::PhysicalDeviceShaderClockFeaturesKHR::default()
        .shader_subgroup_clock(true)
        .shader_device_clock(true);
    let mut sm = vk::PhysicalDeviceShaderSMBuiltinsFeaturesNV::default().shader_sm_builtins(true);

    let mut root = vk::PhysicalDeviceFeatures2::default()
        .features(
            vk::PhysicalDeviceFeatures::default()
                .shader_int16(true)
                .shader_int64(true),
        )
        .push_next(&mut sm)
        .push_next(&mut clock)
        .push_next(&mut exe)
        .push_next(&mut coop)
        .push_next(&mut v13)
        .push_next(&mut v12)
        .push_next(&mut v11);
    with_extra(root.p_next, |head| {
        root.p_next = head;
        run(&mut root)
    })
}

pub(crate) fn with_extra<R>(tail: *mut c_void, run: impl FnOnce(*mut c_void) -> R) -> R {
    let mut fp8 = Extra {
        ty: vk::StructureType::from_raw(1000567000),
        next: tail,
        bits: [vk::TRUE; 2],
    };
    let mut matrix = Extra {
        ty: vk::StructureType::from_raw(1000593000),
        next: std::ptr::from_mut(&mut fp8).cast(),
        bits: [vk::TRUE; 7],
    };
    run(std::ptr::from_mut(&mut matrix).cast())
}
