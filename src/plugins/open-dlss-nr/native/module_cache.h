#pragma once
#include <filesystem>
#include <fstream>
#include <cstdlib>
#include <windows.h>
#include "sha256.h"

// Vulkan pipeline cache 不包含 PTX 的 JIT 结果。只保存驱动返回的模块字节，不保存模型。
namespace rw_cache {
namespace fs=std::filesystem;
constexpr size_t maxBytes=16*1024*1024;
inline thread_local fs::path root,offline;
inline thread_local unsigned nativeHits=0;
inline thread_local unsigned hits=0, writes=0;
inline void begin(VkPhysicalDevice physical,const std::string& shaders) noexcept {
    nativeHits=0;
    offline.clear();
    // 产物只在精确匹配计算能力时使用。没有驱动属性、无文件或不接受时仍由 PTX 路径处理。
    try {
        VkPhysicalDeviceCudaKernelLaunchPropertiesNV cuda{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_CUDA_KERNEL_LAUNCH_PROPERTIES_NV};
        VkPhysicalDeviceProperties2 props{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,&cuda};
        vkGetPhysicalDeviceProperties2(physical,&props);
        auto path=fs::path(shaders).parent_path()/"sm_89";
        if(cuda.computeCapabilityMajor==8 && cuda.computeCapabilityMinor==9 && fs::is_directory(path) && !std::getenv("RAYWEFT_NR_NO_AOT")) offline=path;
    } catch(...) {}
    root.clear(); hits=writes=0;
    try {
        const auto* path=_wgetenv(L"RAYWEFT_NR_CACHE");
        if(path && !*path) return;
        if(!path) path=_wgetenv(L"LOCALAPPDATA");
        if(!path || !fs::path(path).is_absolute()) return;
        VkPhysicalDeviceIDProperties id{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES};
        VkPhysicalDeviceProperties2 p{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,&id};
        vkGetPhysicalDeviceProperties2(physical,&p);
        // 将设备/驱动标识合为单一键，避免 Windows 路径超长导致所有缓存静默失效。
        auto identity=sha256Hex(id.deviceUUID,VK_UUID_SIZE)+sha256Hex(id.driverUUID,VK_UUID_SIZE)+std::to_string(p.properties.driverVersion);
        auto dir=fs::path(path)/L"Rayweft"/L"NR-PTX-v1"/sha256Hex((const uint8_t*)identity.data(),identity.size()).substr(0,32);
        fs::create_directories(dir);root=dir;
    } catch(...) {root.clear();}
}
// Windows 会在进程异常退出时释放所有权。不同 PTX 互不阻塞，已发布文件不加锁。
struct CompileLease {
    HANDLE handle=nullptr;
    bool owned=false;
    void acquire(const fs::path& file) {
        auto name=L"Local\\Rayweft.NR."+file.parent_path().filename().wstring()+L"."+file.stem().wstring();
        handle=CreateMutexW(nullptr,FALSE,name.c_str());
        if(!handle)return;
        auto result=WaitForSingleObject(handle,2000);
        owned=result==WAIT_OBJECT_0 || result==WAIT_ABANDONED;
    }
    ~CompileLease(){if(owned)ReleaseMutex(handle);if(handle)CloseHandle(handle);}
};
inline VkResult load(VkDevice d,const VkCudaModuleCreateInfoNV* info,const VkAllocationCallbacks* alloc,VkCudaModuleNV* out) noexcept {
    auto original=[&]{return vkCreateCudaModuleNV(d,info,alloc,out);};
    const bool writable=!root.empty() && vkGetCudaModuleCacheNV;
    if(offline.empty() && !writable) return original();
    auto restore=[&](const fs::path& path){
        std::ifstream in(path,std::ios::binary|std::ios::ate);
        auto size=in.tellg();
        if(size<=64 || size>std::streamoff(maxBytes+64))return false;
        std::string digest(64,' ');
        std::vector<uint8_t> data(size_t(size)-64);
        if(!in.seekg(0).read(digest.data(),64).read((char*)data.data(),data.size()) ||
           digest!=sha256Hex(data.data(),data.size()))return false;
        auto binary=*info;
        binary.pData=data.data();binary.dataSize=data.size();
        return vkCreateCudaModuleNV(d,&binary,alloc,out)==VK_SUCCESS;
    };
    fs::path file;
    CompileLease lease;
    try {
        auto key=sha256Hex(static_cast<const uint8_t*>(info->pData),info->dataSize)+".bin";
        if(!offline.empty() && restore(offline/key)){++nativeHits;return VK_SUCCESS;}
        if(!writable)return original();
        file=root/key;
        if(restore(file)){++hits;return VK_SUCCESS;}
        // 缺失和损坏走同一条修复路径。持有者发布之前，其他实例不能覆盖该文件。
        lease.acquire(file);
        if(restore(file)){++hits;return VK_SUCCESS;}
    }catch(...){return original();}
    auto result=original();
    if(result!=VK_SUCCESS || !lease.owned)return result;
    try {
        size_t size=0;
        auto status=vkGetCudaModuleCacheNV(d,*out,&size,nullptr);
        if(status!=VK_SUCCESS || !size || size>maxBytes){
#ifdef RW_PROFILE
            static thread_local bool warned=false;
            if(!warned) std::fprintf(stderr,"nr_cache_query=%d size=%zu\n",int(status),size);
            warned=true;
#endif
            return result;
        }
        std::vector<uint8_t> data(size);
        if(vkGetCudaModuleCacheNV(d,*out,&size,data.data())!=VK_SUCCESS || size!=data.size())return result;
        auto tmp=file;tmp+=L"."+std::to_wstring(GetCurrentProcessId())+L".tmp";
        std::ofstream os(tmp,std::ios::binary|std::ios::trunc);
        os<<sha256Hex(data.data(),size); os.write((const char*)data.data(),size);os.close();
        if(os && MoveFileExW(tmp.c_str(),file.c_str(),MOVEFILE_REPLACE_EXISTING))++writes;
        else fs::remove(tmp);
    }catch(...){} // 缓存写入失败不能改变已创建模块的所有权。
    return result;
}
}
