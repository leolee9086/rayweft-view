// Windows x64 C ABI：句柄借自宿主，不跨 DLL 传递 STL 对象或异常。
#include "rw_nr_pass.h"
#include "prefetch.h"
#include "model_loader.h"
#ifdef RW_PROFILE
#include "profile.h"
#endif
#include "reference.h"
#include <atomic>
#include <memory>
#include <cmath>
#define API extern "C" __declspec(dllexport)
namespace {
// volk 分发表为模块级状态。主渲染线程独占会话，不能跨设备覆盖分发表。
std::atomic_flag busy = ATOMIC_FLAG_INIT;
struct Session {
    GpuDevice device;
    std::string shaders, model;
    std::unique_ptr<NrPass> pass;
    bool pending = false;
};
template<class F> int guarded(char* error, size_t cap, F fn) noexcept {
    try { fn(); return 0; }
    catch (const std::exception& e) { if (error && cap) std::snprintf(error,cap,"%s",e.what()); }
    catch (...) { if (error && cap) std::snprintf(error,cap,"unknown OpenDLSS-NR error"); }
    return -1;
}
}


API int rw_nr_open_v3(VkInstance i, VkPhysicalDevice p, VkDevice d, uint32_t family,
                      const char* shaders, Session** out, char* err, size_t cap) noexcept {
    return guarded(err,cap,[&]{
        if (!i || !p || !d || !shaders || !out) throw std::invalid_argument("invalid device");
        *out = nullptr;
        if (busy.test_and_set()) throw std::runtime_error("NR session already active");
        try { *out = new Session{{i,p,d,family,0,1,false},shaders}; }
        catch (...) { busy.clear(); throw; }
    });
}
// 诊断路径不依赖权重。只在无推理图、队列空闲时显式调用。
API int rw_nr_probe_v2(Session* s,char* err,size_t cap) noexcept {
    return guarded(err,cap,[&]{
        if (!s || s->pass) throw std::invalid_argument("invalid probe state");
        auto& d=s->device;
        vk::Context context((VkInstance)d.instance,(VkPhysicalDevice)d.physicalDevice,(VkDevice)d.device,d.queueFamily,d.nrQueueIndex);
        nr::Kernels kernels(context,s->shaders);
        kernels.setSiluTable(ref::siluTable());
        for(auto name:{"nr_preprocess","nr_composite","velocity_unpack"})
            context.loadShaderModule(s->shaders+"/"+name+".comp.spv");
    });
}
API int rw_nr_prepare_v3(Session* s, const char* dir, uint32_t w,uint32_t h,rw_model::Cancel check,const void* data,char* err,size_t cap) noexcept {
    rw_model::Scope binding(check,data);
    return guarded(err,cap,[&]{
        if (!s || s->pending || !dir || !w || !h || w>65535 || h>65535) throw std::invalid_argument("invalid frame");
#ifdef RW_PROFILE
        rw_profile::Scope scope;
#endif
        auto g=nr::Geometry::fromValid(w,h);
        if (uint64_t(g.fullWidth)*g.fullHeight > UINT32_MAX/64) throw std::overflow_error("feature buffer too large");
        if (!s->pass) {
            // 首次构造 Context 时 volk 尚未装载实例函数，先初始化设备查询入口。
            if(volkInitialize()!=VK_SUCCESS) throw std::runtime_error("Vulkan loader unavailable");
            volkLoadInstance((VkInstance)s->device.instance);
            rw_cache::begin((VkPhysicalDevice)s->device.physicalDevice,s->shaders);
            rw_cache::Batch batch(s->shaders);
            s->model=dir;
            s->pass=std::make_unique<NrPass>(s->device,w,h,s->model,s->shaders,s->shaders);
        } else {
            // resize 在新的准备线程执行，必须恢复该线程的设备标识和离线模块路径。
            rw_cache::begin((VkPhysicalDevice)s->device.physicalDevice,s->shaders);
            if (s->model!=dir) throw std::invalid_argument("model switch requires new session");
            if (s->pass->width()!=w || s->pass->height()!=h) s->pass->resize(w,h);
        }
        std::fprintf(stderr,"nr_cache_hits=%u writes=%u aot=%u\n",rw_cache::hits,rw_cache::writes,rw_cache::nativeHits);
        s->pass->resetHistory();
    });
}
// 三张固定纹理均从 shader-read 开始并返回同一布局；替换纹理前排空旧提交。
API int rw_nr_frame_v3(Session* s,VkCommandBuffer cmd,VkImage color,VkImage velocity,VkImage output,
                       const float* sky,float intensity,uint32_t reset,uint32_t origin,char* err,size_t cap) noexcept {
    return guarded(err,cap,[&]{
        if (!s || !s->pass || s->pending || !cmd || !color || !velocity || !output || !sky ||
            !(intensity>=0 && intensity<=1)) throw std::invalid_argument("invalid frame state");
        auto& pass=*s->pass;
        if (reset) pass.resetHistory();
        NrControls controls;
        controls.intensity=intensity;
        auto image=[&](VkImage handle,VkFormat format){return GpuImage{(uint64_t)handle,(uint32_t)format,
            NrPass::shaderReadOnlyLayout(),pass.width(),pass.height()};};
        auto frame=pass.beginFrame(controls,sky,origin);
        pass.recordStamp(cmd,frame,NrPass::kFrameStart);
        pass.record(cmd,frame,image(color,VK_FORMAT_R16G16B16A16_SFLOAT),image(velocity,VK_FORMAT_R32G32B32A32_UINT),image(output,VK_FORMAT_R8G8B8A8_UNORM));
        // 上游以 fragment 采样为终点；光纬在 compute 中将 RGBA 转为 BGRA。
        VkMemoryBarrier publish{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
        publish.srcAccessMask=VK_ACCESS_TRANSFER_WRITE_BIT;
        publish.dstAccessMask=VK_ACCESS_SHADER_READ_BIT;
        vkCmdPipelineBarrier(cmd,VK_PIPELINE_STAGE_TRANSFER_BIT,VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                             0,1,&publish,0,nullptr,0,nullptr);
        pass.recordStamp(cmd,frame,NrPass::kPresentEnd);
        s->pending=true;
    });
}
// 跨 API 同步自检：无需权重，按真实合成输出的布局往返写入一个可精确比较的颜色。
// 不进入推理会话的帧路径，也不能将该纹理标记为网络结果。
API int rw_nr_test_transfer_v2(Session* s,VkCommandBuffer cmd,VkImage image,uint32_t rgba) noexcept {
    if(!s || s->pass || !cmd || !image || !vkCmdClearColorImage) return -1;
    VkImageMemoryBarrier b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
    b.oldLayout=VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    b.newLayout=VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    b.srcQueueFamilyIndex=b.dstQueueFamilyIndex=VK_QUEUE_FAMILY_IGNORED;
    b.srcAccessMask=VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
    b.dstAccessMask=VK_ACCESS_TRANSFER_WRITE_BIT;
    b.image=image;
    b.subresourceRange={VK_IMAGE_ASPECT_COLOR_BIT,0,1,0,1};
    vkCmdPipelineBarrier(cmd,VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,VK_PIPELINE_STAGE_TRANSFER_BIT,0,0,nullptr,0,nullptr,1,&b);
    VkClearColorValue value{};
    for(unsigned i=0;i<4;i++) value.float32[i]=float((rgba>>(8*i))&255)/255.f;
    vkCmdClearColorImage(cmd,image,b.newLayout,&value,1,&b.subresourceRange);
    b.oldLayout=VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    b.newLayout=VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    b.srcAccessMask=VK_ACCESS_TRANSFER_WRITE_BIT;
    b.dstAccessMask=VK_ACCESS_SHADER_READ_BIT;
    vkCmdPipelineBarrier(cmd,VK_PIPELINE_STAGE_TRANSFER_BIT,VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,0,0,nullptr,0,nullptr,1,&b);
    return 0;
}
// 仅在宿主成功提交后轮换历史，丢帧不沿用未写入的像素。
API void rw_nr_finish_v2(Session* s,uint32_t submitted) noexcept {
    if (!s || !s->pending) return;
    if (submitted) s->pass->endFrame(); else s->pass->resetHistory();
    s->pending=false;
}
API void rw_nr_close_v2(Session* s) noexcept { if(s){delete s;busy.clear();} }
