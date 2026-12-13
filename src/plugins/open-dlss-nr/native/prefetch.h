#pragma once
#include "module_cache.h"
#include <thread>
#include <atomic>
#include <sstream>
#include <algorithm>

namespace rw_cache {
// 仅为固定版本的预取提示：768×768 与 1100×720 两次真实录制的交集。
// 不改变图的路由选择；未命中的特化仍按上游实际请求编译。
inline constexpr const char* common[] = {
    "block32_e4m3_f130.ptx",
    "block32_e4m3_f2.ptx",
    "block32_e4m3_f48.ptx",
    "block32_e4m3_f66.ptx",
    "block32_e4m3_f74.ptx",
    "ffn_e4m3_C128_R4.ptx",
    "ffn_e4m3_C128_R4_proj.ptx",
    "ffn_e4m3_C256_R3.ptx",
    "ffn_e4m3_C64_R4.ptx",
    "ffn_e4m3_C64_R4_proj.ptx",
    "gemm2_e4m3_K128_f13.ptx",
    "gemm2_e4m3_K128_f4.ptx",
    "gemm2_e4m3_K128_f5.ptx",
    "gemm2_e4m3_K128_f8.ptx",
    "gemm2_e4m3_K256_f13.ptx",
    "gemm2_e4m3_K256_f4.ptx",
    "gemm2_e4m3_K256_f5.ptx",
    "gemm2_e4m3_K256_f8.ptx",
    "gemm2_e4m3_K32_f4.ptx",
    "gemm2_e4m3_K512_f8.ptx",
    "gemm2_e4m3_K64_f13.ptx",
    "gemm2_e4m3_K64_f4.ptx",
    "gemm2_e4m3_K64_f5.ptx",
    "gemmt_e4m3_K1024_f0_p8_s4.ptx",
    "gemmv_e4m3_K512_f13_s1_m96.ptx",
    "gemmv_e4m3_K512_f4_s1_m96.ptx",
    "gemmv_e4m3_K512_f5_s1_m96.ptx",
    "qkv_e4m3_K128.ptx",
    "qkv_e4m3_K256.ptx",
    "qkv_e4m3_K512.ptx",
    "qkv_e4m3_K64.ptx",
    "reduce_e4m3_s4_f8.ptx",
};
class Prefetch {
    std::atomic<unsigned> next{0}, published{0};
    std::vector<std::jthread> workers;
    fs::path directory,cache;
    void run(VkDevice device,std::stop_token stop) noexcept {
        try {
            root=cache;
            while(!stop.stop_requested()) {
                unsigned index=next.fetch_add(1);
                if(index>=std::size(common))break;
                // 轮换起点让多个进程更容易各自编译不同模块。
                auto name=common[(index+GetCurrentProcessId()/4)%std::size(common)];
                std::ifstream in(directory/name);
                if(!in)continue;
                std::ostringstream stream;stream<<in.rdbuf();auto text=stream.str();
                if(text.empty()||in.bad())continue;
                if(fs::exists(cache/(sha256Hex((const uint8_t*)text.c_str(),text.size()+1)+".bin")))continue;
                VkCudaModuleCreateInfoNV info{VK_STRUCTURE_TYPE_CUDA_MODULE_CREATE_INFO_NV};
                info.pData=text.c_str();info.dataSize=text.size()+1;
                VkCudaModuleNV module=VK_NULL_HANDLE;
                if(load(device,&info,nullptr,&module)==VK_SUCCESS)vkDestroyCudaModuleNV(device,module,nullptr);
            }
            published.fetch_add(writes);
        }catch(...){} // 预取永不作为实际执行成功的依据。
    }
public:
    explicit Prefetch(const std::string& shaders) : directory(fs::path(shaders).parent_path()/"ptx"),cache(root){}
    void start(VkDevice device) noexcept {
        if(!offline.empty()||cache.empty()||std::getenv("DLSS5VK_PTX_DIR")||std::getenv("RAYWEFT_NR_NO_PREFETCH"))return;
        try {
            auto count=std::clamp(std::thread::hardware_concurrency()/4,1u,3u);
            for(unsigned i=0;i<count;++i)workers.emplace_back([this,device](std::stop_token stop){run(device,stop);});
        }catch(...){}
    }
    ~Prefetch(){
        for(auto& worker:workers)worker.request_stop();
        workers.clear();
        std::fprintf(stderr,"nr_prefetch_published=%u\n",published.load());
    }
};
inline thread_local Prefetch* current=nullptr;
struct Batch {
    Prefetch jobs;
    explicit Batch(const std::string& shaders):jobs(shaders){current=&jobs;}
    ~Batch(){current=nullptr;}
};
// volk 的设备函数表初始化完毕后才能启动工作线程。整个批次在会话移交之前结束。
inline void loaded(VkDevice device){volkLoadDevice(device);if(current)current->start(device);}
}
