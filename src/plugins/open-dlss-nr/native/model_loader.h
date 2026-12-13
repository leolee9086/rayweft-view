#pragma once
#include <windows.h>
#include <bcrypt.h>
#include <atomic>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <thread>
#include <vector>
#include <stdexcept>
#include <string>
#include <algorithm>
#pragma comment(lib,"bcrypt.lib")

namespace rw_model {
using Cancel = int (*)(const void*);
inline thread_local Cancel cancel=nullptr;
inline thread_local const void* token=nullptr;
struct Scope {
    Scope(Cancel cb,const void* data){cancel=cb;token=data;}
    ~Scope(){cancel=nullptr;token=nullptr;}
};
inline std::string digest(const uint8_t* bytes,size_t n){
    unsigned char hash[32];
    if(n>ULONG_MAX || BCryptHash(BCRYPT_SHA256_ALG_HANDLE,nullptr,0,const_cast<PUCHAR>(bytes),ULONG(n),hash,32)<0)
        throw std::runtime_error("Windows SHA-256 failed");
    constexpr char digits[]="0123456789abcdef";
    std::string text;
    for(auto b:hash){text+=digits[b>>4];text+=digits[b&15];}
    return text;
}
inline std::string manifest(const std::string& file){
    std::ifstream stream(std::filesystem::u8path(file),std::ios::binary|std::ios::ate);
    auto size=stream.tellg();
    if(size<=0 || size>1024*1024)throw std::runtime_error("missing or invalid NR manifest");
    std::string text(size_t(size),' ');
    if(!stream.seekg(0).read(text.data(),size) || digest((const uint8_t*)text.data(),text.size())!="8239b5a6b9412d980f1e205b5146dd7a32a38be4e2d443921fac5514d041a549")
        throw std::runtime_error("NR 310.8.0 manifest SHA-256 mismatch");
    return text;
}
// 直接读入模型长期持有的字节，核对的是实际消费的数据，不在校验后重新打开路径。
struct Job {std::string file,hash;size_t size;std::vector<uint8_t>* bytes;};
inline void readAll(std::vector<Job>& jobs){
    auto start=std::chrono::steady_clock::now();
    std::sort(jobs.begin(),jobs.end(),[](auto& a,auto& b){return a.size>b.size;});
    std::atomic<size_t> next{0};
    std::atomic<bool> failed{false};
    auto work=[&,cb=cancel,data=token] {
        while(!failed.load()){
            auto index=next.fetch_add(1);
            if(index>=jobs.size())break;
            if(cb && cb(data))throw std::runtime_error("NR cancelled");
            auto& job=jobs[index];
            std::ifstream stream(std::filesystem::u8path(job.file),std::ios::binary|std::ios::ate);
            if(stream.tellg()!=std::streamoff(job.size))throw std::runtime_error("NR stage length mismatch: "+job.file);
            job.bytes->resize(job.size);
            if(!stream.seekg(0).read((char*)job.bytes->data(),job.size) || digest(job.bytes->data(),job.size)!=job.hash)
                throw std::runtime_error("NR stage SHA-256 mismatch: "+job.file);
        }
    };
    std::exception_ptr errors[3];
    auto run=[&](size_t slot){try{work();}catch(...){errors[slot]=std::current_exception();failed=true;}};
    {
        std::vector<std::jthread> workers;
        for(unsigned n=1;n<std::clamp(std::thread::hardware_concurrency()/4,1u,3u);++n)workers.emplace_back(run,n);
        run(0);
    }
    for(auto& error:errors)if(error)std::rethrow_exception(error);
    std::fprintf(stderr,"nr_read_verify_us=%lld\n",(long long)std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now()-start).count());
}
}
