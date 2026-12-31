# 在仓库根目录运行。使用当前锁定的依赖树，同时收集第三方声明。
param(
    [string]$OutputDir="target",
    # 历史检查点固定原提交；同一 Cargo 版本下用附加序号区分发行标签。
    [ValidateRange(0, 2147483647)][int]$Checkpoint=0,
    # 允许独立构建目录复用已下载的 OIDN、已编译的 NR 与许可原文。
    [string]$RuntimeDir="target",
    [string]$RhinoCache="target/rhino3dm",
    [string]$LicenseDir,
    [string]$ReaderTargetDir="target/d5-pack"
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$meta=cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$app=$meta.packages | Where-Object name -eq 'rayweft-view'
# 主程序和配套的剖分库必须来自同一个 Cargo 构建目录，避免独立构建时混入旧版。
$releaseDir=Join-Path $meta.target_directory 'release'
$tag="v$($app.version)"
if ($Checkpoint) { $tag += ".$Checkpoint" }
# 内置 SKP 解析器来自自有分叉；许可在仓库根而非 crate 目录，从锁定的 git 检出离线收录。
$skp=@($meta.packages | Where-Object name -eq 'skpwright')
if ($skp.Count -ne 1 -or $skp[0].license -ne 'GPL-3.0-only' -or $skp[0].source -notmatch '^git\+https://github\.com/leolee9086/skpwright(\.git)?\?') {
    throw '依赖树应包含来自 leolee9086/skpwright 分叉的 GPL-3.0-only skpwright'
}
$skp=$skp[0]
$skpRoot=Split-Path $skp.manifest_path
while (!(Test-Path -LiteralPath (Join-Path $skpRoot '.git'))) {
    $parent=Split-Path $skpRoot
    if (!$parent -or $parent -eq $skpRoot) { throw "未找到 skpwright 分叉仓库根：$($skp.manifest_path)" }
    $skpRoot=$parent
}
$skpLicense=Join-Path $skpRoot 'LICENSE'
if (!(Test-Path -LiteralPath $skpLicense -PathType Leaf)) { throw "skpwright 分叉仓库根缺少 LICENSE：$skpRoot" }
$RuntimeDir=(Resolve-Path -LiteralPath $RuntimeDir).Path
$name="rayweft-view-$tag-windows-x64"
$dest=Join-Path $OutputDir $name
New-Item -ItemType Directory -Path $dest | Out-Null
Copy-Item -LiteralPath (Join-Path $releaseDir 'rayweft-view.exe'),'LICENSE','README.md' -Destination $dest
# 运行预设和许可按文件收录。示例由源码仓库单独提供，包外测试也从那里取。
$presets=New-Item -ItemType Directory -Path "$dest/presets"
Copy-Item -LiteralPath 'presets/cinematic.json' -Destination $presets.FullName
$noticesDir=New-Item -ItemType Directory -Path "$dest/third-party"
Copy-Item -LiteralPath 'third-party/ThreeRT-LICENSE' -Destination $noticesDir.FullName
$docs=New-Item -ItemType Directory -Path "$dest/docs"
Copy-Item -LiteralPath 'docs/alpha-162.md' -Destination $docs.FullName
Copy-Item -LiteralPath 'docs/texture-plugins.md','docs/transform-commands.md','docs/emission-receiver.md','docs/enhanced-tiles.md','docs/render-results.md','docs/clip-volumes.md' -Destination $docs.FullName

& "$PSScriptRoot/stage-rhino.ps1" -Destination "$dest/plugins/rhino" -CacheDir $RhinoCache -ReleaseDir $releaseDir
& "$PSScriptRoot/stage-oidn.ps1" -Destination "$dest/plugins/oidn" -CacheDir $RuntimeDir
# 只打包运行库和开源内核产物；模型由首次主动开启的实例下载。
$nr=(New-Item -ItemType Directory -Path "$dest/plugins/open-dlss-nr").FullName
$build=Join-Path $RuntimeDir 'OpenDLSS-NR/build'
$plugin='src/plugins/open-dlss-nr'
go build -trimpath -o "$nr/nr-install.exe" "$plugin/installer/main.go"
$goRoot=go env GOROOT
Copy-Item -LiteralPath "$goRoot/LICENSE" -Destination "$nr/Go-LICENSE.txt"
Copy-Item -LiteralPath "$build/rayweft_nr.dll","$plugin/README.md","$RuntimeDir/OpenDLSS-NR/LICENSE" -Destination $nr
foreach($dir in 'ptx','shaders','sm_89') {
    $sub=(New-Item -ItemType Directory -Path "$nr/$dir").FullName
    $ext=@{ptx='*.ptx';shaders='*.spv';sm_89='*.bin'}[$dir]
    $files=@(Get-ChildItem "$build/$dir" -File -Filter $ext)
    if (!$files.Count){throw "缺少 NR 模块 $dir"}
    $files|Copy-Item -Destination $sub
}
# 标准交换已编译进主程序，不复制本地插件目录。

$engine=$meta.packages | Where-Object name -eq 'threert-render'
$root=Split-Path (Split-Path $engine.manifest_path)
Copy-Item -LiteralPath "$root/THIRD_PARTY_NOTICES.md" -Destination "$dest/third-party/ThreeRT-NOTICES.md"
$notices="$dest/third-party/DEPENDENCIES.txt"
"对应源码及构建说明：https://github.com/leolee9086/rayweft-view/tree/$tag" | Set-Content -LiteralPath $notices -Encoding utf8
$seen=@{}
# 分叉根的许可单独落盘，并在依赖声明中指向它；摘要相同仍只保留一份。
$skpHash=(Get-FileHash -LiteralPath $skpLicense).Hash
$skpNotice="skpwright-$($skp.version)-LICENSE-$($skpHash.Substring(0,8)).txt"
Copy-Item -LiteralPath $skpLicense -Destination "$dest/third-party/$skpNotice"
$seen[$skpHash]=$skpNotice
foreach($p in ($meta.packages | Sort-Object name,version)){
    $base=Split-Path $p.manifest_path
    $files=@(Get-ChildItem -LiteralPath $base -File | Where-Object Name -Match '^(LICEN[CS]E|COPYING|NOTICE)')
    if($p.name -eq 'epaint_default_fonts'){$files+=@(Get-ChildItem -Path "$base/fonts/*.txt" -File)}
    if($p.name -eq 'rquickjs-sys'){$files+=@(Get-ChildItem -Path "$base/quickjs/LICENSE*" -File)}
    if($p.name -eq 'skpwright'){
        # crate 的 LICENSE 是指向仓库根的符号链接。Windows 可能把它检出为路径文本。
        # 只替换这一个入口，保留其它独立的 NOTICE、COPYING 等声明。
        $files=@($files | Where-Object Name -ne 'LICENSE') + @(Get-Item -LiteralPath $skpLicense)
    }
    # 上游清单仍指向原仓库；发行声明统一引用实际使用的自有分叉。
    $repo=if($p.name -eq 'skpwright'){'https://github.com/leolee9086/skpwright'}else{$p.repository}
    $entry="$($p.name) $($p.version) | $($p.license) | $repo | $($p.authors -join '; ')"
    foreach($file in $files){
        $hash=(Get-FileHash -LiteralPath $file.FullName).Hash
        if(!$seen.ContainsKey($hash)){
            $seen[$hash]="$($p.name)-$($p.version)-$($file.Name)-$($hash.Substring(0,8)).txt"
            Copy-Item -LiteralPath $file.FullName -Destination "$dest/third-party/$($seen[$hash])"
        }
        $entry+=" | $($seen[$hash])"
    }
    $entry | Add-Content -LiteralPath $notices -Encoding utf8
}
foreach($repo in 'dshbox/cordis-rs','DelSkayn/rquickjs','sourcefrog/cargo-mutants','ufbx/ufbx','ufbx/ufbx-rust'){
    $leaf="$(Split-Path $repo -Leaf)-LICENSE.txt"
    $output=Join-Path "$dest/third-party" $leaf
    if ($LicenseDir) {
        Copy-Item -LiteralPath (Join-Path $LicenseDir $leaf) -Destination $output
    } else {
        $text=gh api "repos/$repo/license" -H 'Accept: application/vnd.github.raw+json'
        $text | Set-Content -LiteralPath $output -Encoding utf8
    }
    if (!(Get-Item -LiteralPath $output).Length) { throw "许可文件为空：$leaf" }
}
# 两个读取器随正式包提供，仍由通用清单发现。只从本次锁定构建产生的新目录取包，
# 不扫描开发机上的插件目录；独立 ZIP、源码和素材留在发布目录之外。
$readers = "${dest}-readers"
$hostTarget = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = $ReaderTargetDir
    & "$PSScriptRoot/../plugins/d5/package.ps1" -OutputDir $readers -LicenseDir $noticesDir.FullName
} finally {
    $env:CARGO_TARGET_DIR = $hostTarget
}
foreach ($kind in 'd5a','d5m') {
    Copy-Item -LiteralPath "$readers/$kind/plugins/$kind" -Destination "$dest/plugins" -Recurse
}
$registry = & (Join-Path $dest "rayweft-view.exe") --asset-plugins | ConvertFrom-Json
if ('d5a' -notin $registry.models -or 'd5m' -notin $registry.materials -or '3dm' -notin $registry.models) {
    throw '发行目录未能注册 D5A、D5M 或 3DM 读取能力'
}

# 阻止旧插件缓存或辅助脚本重新混入成品。
$unexpected = Get-ChildItem -LiteralPath $dest -Recurse -File | Where-Object Name -Match '^(pythonw?[0-9.]*|libpython.*)\.(exe|dll|zip|pyd|lib)$|\.(py|pyc|pyo|pyw|pyd|whl|pyz)$'
if ($unexpected) { throw "发行包包含解释器或脚本：$($unexpected.FullName)" }
Compress-Archive -LiteralPath $dest -DestinationPath "$dest.zip"
# 只读 ZIP 目录，不解压或重算文件摘要。防止测试资产或演示目录重新进入主包。
$archive=[IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath "$dest.zip").Path)
try {
    $examples=@($archive.Entries | Where-Object { $_.FullName.Replace('\','/') -match '(^|/)(examples?|samples?|demos?|fixtures?|示例|样例)(/|$)|(^|/)section-demo[.]|[.](d5a|d5m|d5mesh|pat|usda?|usdc|usdz|skp|3dm|glb|gltf|fbx|obj|ply|stl|png|jpeg|jpg|webp|bmp|exr|hdr|tiff?)$' })
    if ($examples.Count) { throw "发行包不应包含示例或场景文件：$($examples.FullName -join '，')" }
} finally { $archive.Dispose() }
Get-FileHash -LiteralPath "$dest.zip" | Format-List
