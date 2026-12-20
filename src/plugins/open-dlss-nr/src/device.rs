//! 复用 wgpu 的物理设备、队列族和功能列表，只在创建设备时扩充特性。
use anyhow::{Context, Result, ensure};
use ash::vk;
use wgpu::hal::api::Vulkan;

/// 仅用于 wgpu-hal 30 构建的链。每个 sType 只能出现一次；复用 HAL 已有的
/// 子结构，而不是叠加冲突的 VkPhysicalDeviceVulkan11/12/13Features。
unsafe fn create(
    instance: &ash::Instance,
    gpu: vk::PhysicalDevice,
    mut info: vk::DeviceCreateInfo<'_>,
) -> Result<ash::Device> {
    let mut core = unsafe { *info.p_enabled_features };
    core.shader_int16 = vk::TRUE;
    core.shader_int64 = vk::TRUE;
    info.p_enabled_features = &core;
    // 该链由 physical_device_features 在本次调用中独占创建，节点活到 vkCreateDevice 返回。
    macro_rules! enable {
        ($slot:ident,$ty:ident,$($field:ident),+) => {
            let mut $slot = vk::$ty::default();
            let mut cur=info.p_next.cast_mut().cast::<vk::BaseOutStructure>();
            unsafe {
                while !cur.is_null() && (*cur).s_type != $slot.s_type {
                    cur = (*cur).p_next;
                }
                if cur.is_null() {
                    $slot.p_next = info.p_next.cast_mut();
                    $($slot.$field = vk::TRUE;)+
                    // 写完后再发布指针，不再对栈上的结构创建独占引用。
                    info.p_next = std::ptr::from_mut(&mut $slot).cast();
                } else {
                    let target = &mut *cur.cast::<vk::$ty>();
                    $(target.$field = vk::TRUE;)+
                }
            }
        };
    }
    enable!(
        s16,
        PhysicalDevice16BitStorageFeatures,
        storage_buffer16_bit_access,
        uniform_and_storage_buffer16_bit_access
    );
    enable!(
        s8,
        PhysicalDevice8BitStorageFeatures,
        storage_buffer8_bit_access,
        uniform_and_storage_buffer8_bit_access
    );
    enable!(
        sfi,
        PhysicalDeviceShaderFloat16Int8Features,
        shader_float16,
        shader_int8
    );
    enable!(
        mem,
        PhysicalDeviceVulkanMemoryModelFeatures,
        vulkan_memory_model,
        vulkan_memory_model_device_scope
    );
    enable!(
        reset,
        PhysicalDeviceHostQueryResetFeatures,
        host_query_reset
    );
    enable!(
        addr,
        PhysicalDeviceBufferDeviceAddressFeatures,
        buffer_device_address
    );
    enable!(
        group,
        PhysicalDeviceSubgroupSizeControlFeatures,
        subgroup_size_control,
        compute_full_subgroups
    );
    enable!(
        sync,
        PhysicalDeviceSynchronization2Features,
        synchronization2
    );
    enable!(maint, PhysicalDeviceMaintenance4Features, maintenance4);
    enable!(
        coop,
        PhysicalDeviceCooperativeMatrixFeaturesKHR,
        cooperative_matrix
    );
    enable!(
        exe,
        PhysicalDevicePipelineExecutablePropertiesFeaturesKHR,
        pipeline_executable_info
    );
    enable!(
        clock,
        PhysicalDeviceShaderClockFeaturesKHR,
        shader_subgroup_clock,
        shader_device_clock
    );
    enable!(
        sm,
        PhysicalDeviceShaderSMBuiltinsFeaturesNV,
        shader_sm_builtins
    );
    super::features::with_extra(info.p_next.cast_mut(), |head| {
        info.p_next = head;
        Ok(unsafe { instance.create_device(gpu, &info, None) }?)
    })
}

pub fn open(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let desc = &rayweft_render_device_api::shared_desktop(desc);
    let f = desc.required_features;
    ensure!(adapter.features().contains(f), "设备缺少请求的 wgpu 特性");
    ensure!(
        desc.required_limits.check_limits(&adapter.limits()),
        "请求超出设备限制"
    );
    // 与 HAL 的 open_with_callback 保持相同的队列族选择和所有权转移。
    let opened = unsafe {
        let hal = adapter.as_hal::<Vulkan>().context("需要 Vulkan 后端")?;
        let gpu = hal.raw_physical_device();
        let instance = hal.shared_instance().raw_instance();
        ensure!(
            instance.get_physical_device_properties(gpu).api_version >= vk::API_VERSION_1_3,
            "需要 Vulkan 1.3"
        );
        let mut extensions = hal.required_device_extensions(f);
        let mut features = hal.physical_device_features(&extensions, f);
        extensions.extend(crate::missing_extensions(extensions.iter().copied()));
        let names: Vec<_> = extensions.iter().map(|e| e.as_ptr()).collect();
        // 0 号队列只交给 wgpu，1 号专用于模型上传和预热，同族无需所有权转移。
        ensure!(
            instance.get_physical_device_queue_family_properties(gpu)[0].queue_count >= 2,
            "NR 需要同族第二条队列"
        );
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(0)
            .queue_priorities(&[1.0, 0.25])];
        let info = features.add_to_device_create(
            vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names),
        );
        let raw = create(instance, gpu, info)?;
        hal.device_from_raw(
            raw,
            None,
            &extensions,
            f,
            &desc.required_limits,
            &desc.memory_hints,
            0,
            0,
        )?
    };
    let pair = unsafe { adapter.create_device_from_hal::<Vulkan>(opened, desc) }?;
    eprintln!("open_nr_device=ready adapter={}", adapter.get_info().name);
    Ok(pair)
}
