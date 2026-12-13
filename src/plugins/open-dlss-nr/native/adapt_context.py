"""对固定版本的 Vulkan 上下文生成构建产物；不改上游检出和 ABI。"""
import sys
from pathlib import Path

root = Path(sys.argv[1])
src = (root / 'src/vk_context.cpp').read_text(encoding='utf-8')


def replace_once(old, new):
    global src
    if src.count(old) != 1:
        raise ValueError('上游接口发生变化: ' + old)
    src = src.replace(old, new)


# 32 MiB 暂存页按需复用。异常路径由 Context 销毁整个命令池，不能把旧句柄带到新会话。
replace_once('256ull << 20;  // 256 MiB staging window', '32ull << 20;')
start = src.index('void Context::upload(')
end = src.index('std::vector<uint8_t> Context::download(', start)
src = src[:start] + src[end:]
replace_once('Context::Context() {', '#include "batch_upload.inc"\nContext::Context() {')
replace_once('Context::~Context() {', 'Context::~Context() {\n  pending = {};')
replace_once('void Context::endAndSubmit(VkCommandBuffer commands, bool wait) {',
             'void Context::endAndSubmit(VkCommandBuffer commands, bool wait) {\n  flushCopies(*this);')
replace_once('std::vector<uint8_t> Context::download(const Buffer& source, VkDeviceSize size, VkDeviceSize offset) {',
             'std::vector<uint8_t> Context::download(const Buffer& source, VkDeviceSize size, VkDeviceSize offset) {\n  flushCopies(*this);')
(root / 'build/rw_context.inc').write_text(src, encoding='utf-8')

# 固定清单在解析前校验，分片直接加载至最终 Stage，保留清单顺序。
src = (root / 'src/nr_model.cpp').read_text(encoding='utf-8')
replace_once('#include "nr_model.h"', '#include "nr_model.h"\n#include "model_loader.h"')
start = src.index('  json::Value manifest = json::parse(')
end = src.index('  for (const json::Value& entry : manifest["tensors"]', start)
src = src[:start] + '''  auto manifest = json::parse(rw_model::manifest(directory + "/manifest.json"));
  blockCount_ = (uint32_t)manifest["totals"]["blockCount"].integer();
  std::vector<rw_model::Job> jobs;
  stages_.reserve(manifest["stages"].array.size());
  for (const auto& stage : manifest["stages"].array) {
    auto& dest = stages_.emplace_back();
    dest.id = stage["id"].str();
    jobs.push_back({directory + "/model/" + stage["file"].str(), stage["sha256"].str(),
                    size_t(stage["packedByteLength"].integer()), &dest.bytes});
  }
  rw_model::readAll(jobs);
''' + src[end:]
(root / 'build/rw_model.cpp').write_text(src, encoding='utf-8')
