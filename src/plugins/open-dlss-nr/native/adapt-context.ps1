# 固定上游版本：匹配必须唯一，禁止静默生成错误的上下文。
param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference='Stop'
function Replace-Once([string]$Text,[string]$Before,[string]$After) {
    if ($Text.IndexOf($Before,[StringComparison]::Ordinal) -lt 0 -or $Text.IndexOf($Before,[StringComparison]::Ordinal) -ne $Text.LastIndexOf($Before,[StringComparison]::Ordinal)) { throw "上游接口发生变化: $Before" }
    $Text.Replace($Before,$After)
}
function Replace-Span([string]$Text,[string]$Start,[string]$End,[string]$Body) {
    $i=$Text.IndexOf($Start,[StringComparison]::Ordinal)
    $j=$Text.IndexOf($End,[StringComparison]::Ordinal)
    if ($i -lt 0 -or $j -le $i) { throw "上游区段已变更: $Start" }
    $Text.Substring(0,$i)+$Body+$Text.Substring($j)
}
$src=[IO.File]::ReadAllText("$Root/src/vk_context.cpp").Replace("`r`n","`n")
$src=Replace-Once $src '256ull << 20;  // 256 MiB staging window' '32ull << 20;'
$src=Replace-Span $src 'void Context::upload(' 'std::vector<uint8_t> Context::download(' ''
$src=Replace-Once $src 'Context::Context() {' ('#include "batch_upload.inc"'+"`n"+'Context::Context() {')
$src=Replace-Once $src 'Context::~Context() {' "Context::~Context() {`n  pending = {};"
foreach($sig in 'void Context::endAndSubmit(VkCommandBuffer commands, bool wait) {','std::vector<uint8_t> Context::download(const Buffer& source, VkDeviceSize size, VkDeviceSize offset) {') {
    $src=Replace-Once $src $sig ($sig+"`n  flushCopies(*this);")
}
[IO.File]::WriteAllText("$Root/build/rw_context.inc",$src)
$src=[IO.File]::ReadAllText("$Root/src/nr_model.cpp").Replace("`r`n","`n")
$src=Replace-Once $src '#include "nr_model.h"' ('#include "nr_model.h"'+"`n"+'#include "model_loader.h"')
$body=@'
  auto manifest = json::parse(rw_model::manifest(directory + "/manifest.json"));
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
'@
$src=Replace-Span $src '  json::Value manifest = json::parse(' '  for (const json::Value& entry : manifest["tensors"]' ($body+"`n")
[IO.File]::WriteAllText("$Root/build/rw_model.cpp",$src)

# 每个历史段从同一噪声序列起点开始。全局 frames_ 仍决定在途帧奇偶和时间查询，不能重置。
$pass=[IO.File]::ReadAllText("$Root/demo/nr_pass.cpp")
$pass=Replace-Once $pass 'block.seed = frames_;' 'block.seed = framesSinceReset_;'
[IO.File]::WriteAllText("$Root/build/rw_nr_pass.cpp",$pass)
