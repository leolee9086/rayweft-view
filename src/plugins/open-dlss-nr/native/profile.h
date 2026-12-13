#pragma once
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <utility>

// 仅诊断构建注入 Vulkan 调用计时。不改 volk 全局函数表，也不在帧循环逐条打印。
namespace rw_profile {
using Clock = std::chrono::steady_clock;
struct Counter { long long ns=0; unsigned count=0; };
struct Stats {
    Counter CreateComputePipelines, CreateCudaModuleNV, CreateCudaFunctionNV, QueueWaitIdle, QueueSubmit, AllocateMemory, CreateBuffer, CreateShaderModule;
    Clock::time_point start=Clock::now();
};
inline thread_local Stats stats;
template<class Fn, class... Args>
inline auto measure(Counter& c, Fn fn, Args... args) {
    auto start=Clock::now();
    auto result=fn(args...);
    ++c.count;
    c.ns+=std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now()-start).count();
    return result;
}
struct Scope {
    Scope(){stats=Stats{};}
    ~Scope(){
        std::fprintf(stderr,"nr_prepare_us=%lld",static_cast<long long>(std::chrono::duration_cast<std::chrono::microseconds>(Clock::now()-stats.start).count()));
        #define RW_REPORT(name) std::fprintf(stderr," " #name "=%u/%lldus",stats.name.count,stats.name.ns/1000)
        RW_REPORT(CreateComputePipelines);
        RW_REPORT(CreateCudaModuleNV);
        RW_REPORT(CreateCudaFunctionNV);
        RW_REPORT(QueueWaitIdle);
        RW_REPORT(QueueSubmit);
        RW_REPORT(AllocateMemory);
        RW_REPORT(CreateBuffer);
        RW_REPORT(CreateShaderModule);
        #undef RW_REPORT
        std::fprintf(stderr,"\n");
    }
};
}
