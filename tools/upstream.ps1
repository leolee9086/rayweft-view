# 只读取上游主线新增的提交元数据。基点是上次筛选位置，不代表已合入。
# 网络仅用于取官方上游；传 -Through <本地对象> 可在没有网络时跑指定区间。
[CmdletBinding()]
param(
    [string]$Engine = (Join-Path $PSScriptRoot "../../ThreeRT"),
    [ValidatePattern('^[0-9a-f]{40}$')]
    [string]$After = '7d5a8ed1ebefab6d7986550204d2d4bed346f0ba',
    [ValidatePattern('^[0-9a-f]{40}$')]
    [string]$Through
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$Engine = (Resolve-Path -LiteralPath $Engine).Path
if (!$Through) {
    git -C $Engine fetch --no-tags https://github.com/meshy-dev/ThreeRT.git HEAD
    $Through = git -C $Engine rev-parse FETCH_HEAD
}

# 上游有过重建历史的先例，不能把陌生的根当作整个分支都需要移植。
try {
    git -C $Engine merge-base --is-ancestor $After $Through
} catch {
    throw "无法沿上游历史从 $After 走到 $Through；确认本地对象齐全，若历史重建先找同树基点。"
}
$range = $After + '..' + $Through
$count = git -C $Engine rev-list --first-parent --count $range
Write-Host "ThreeRT 上游主线新增 $count 项：$range"
if ($count -eq 0) { return }

# 仅取本项目使用的渲染器与内嵌依赖，不列 Web 示例及应用层改动。
$roots = @(
    'renderer/Cargo.toml', 'renderer/Cargo.lock', 'renderer/src', 'renderer/shaders',
    'renderer/third_party', 'renderer/physics-core', 'renderer/voxel-core'
)
$log = git -C $Engine log --first-parent --name-only --format='@@%H %s' $range -- @roots
function Write-Candidate($commit, $title, $paths) {
    if (!$commit -or !$paths.Count) { return }
    $areas = [System.Collections.Generic.List[string]]::new()
    if ($paths -match '^renderer/(third_party/|Cargo[.])') { $areas.Add('版本和内嵌依赖') }
    if ($paths -match '^renderer/third_party/wgpu-hal/src/vulkan/') { $areas.Add('本地定制的 Vulkan') }
    if ($paths -match '/(cutout[.]rs|trace_(hw|units)[.]wgsl|geometry_surface[.]wgsl|live/(edits|surface_edit)[.]rs)$') { $areas.Add('材质和可见性') }
    if ($paths -match '^renderer/(shaders/|src/(live|gpu)/)') { $areas.Add('光追与实时运行') }
    if (!$areas.Count) { $areas.Add('其他渲染依赖') }
    [pscustomobject]@{
        Area = $areas -join '、'
        Commit = $commit
        Title = $title
        Link = "https://github.com/meshy-dev/ThreeRT/commit/$commit"
    }
}

$commit = $null
$title = $null
$paths = [System.Collections.Generic.List[string]]::new()
foreach ($line in $log) {
    if ($line -match '^@@([0-9a-f]{40}) (.*)$') {
        Write-Candidate $commit $title $paths.ToArray()
        $commit = $Matches[1]
        $title = $Matches[2]
        $paths.Clear()
    } elseif ($line) {
        $paths.Add($line)
    }
}
Write-Candidate $commit $title $paths.ToArray()
