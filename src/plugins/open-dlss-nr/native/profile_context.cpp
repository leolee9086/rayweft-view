// 先加载声明，只改上游实现中的调用点。固定上游源码保持不变。
#include "vk_context.h"
#include "prefetch.h"
#define volkLoadDevice(device) rw_cache::loaded(device)
#ifdef RW_PROFILE
#include "profile.h"
#define vkCreateComputePipelines(...) rw_profile::measure(rw_profile::stats.CreateComputePipelines, vkCreateComputePipelines, __VA_ARGS__)
#define vkCreateCudaModuleNV(...) rw_profile::measure(rw_profile::stats.CreateCudaModuleNV, rw_cache::load, __VA_ARGS__)
#define vkCreateCudaFunctionNV(...) rw_profile::measure(rw_profile::stats.CreateCudaFunctionNV, vkCreateCudaFunctionNV, __VA_ARGS__)
#define vkQueueWaitIdle(...) rw_profile::measure(rw_profile::stats.QueueWaitIdle, vkQueueWaitIdle, __VA_ARGS__)
#define vkQueueSubmit(...) rw_profile::measure(rw_profile::stats.QueueSubmit, vkQueueSubmit, __VA_ARGS__)
#define vkAllocateMemory(...) rw_profile::measure(rw_profile::stats.AllocateMemory, vkAllocateMemory, __VA_ARGS__)
#define vkCreateBuffer(...) rw_profile::measure(rw_profile::stats.CreateBuffer, vkCreateBuffer, __VA_ARGS__)
#define vkCreateShaderModule(...) rw_profile::measure(rw_profile::stats.CreateShaderModule, vkCreateShaderModule, __VA_ARGS__)
#else
#define vkCreateCudaModuleNV(...) rw_cache::load(__VA_ARGS__)
#endif
// 宿主在释放会话前已等待引用它的渲染提交。只允许等待插件自己的队列。
#define vkDeviceWaitIdle(device) vkQueueWaitIdle(queue_)
#include "rw_context.inc"
