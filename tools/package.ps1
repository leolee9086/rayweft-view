# 在仓库根目录运行。使用当前锁定的依赖树，同时收集第三方声明。
param(
    [string]$OutputDir="target",
    [switch]$StandaloneSkp,
    # 历史检查点固定原提交；同一 Cargo 版本下用附加序号区分发行标签。
    [ValidateRange(0, 2147483647)][int]$Checkpoint=0,
    # 允许独立构建目录复用已下载的 OIDN、已编译的 NR 与许可原文。
    [string]$RuntimeDir="target",
    [string]$RhinoCache="target/rhino3dm",
    [string]$LicenseDir
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$meta=cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$app=$meta.packages | Where-Object name -eq 'rayweft-view'
$tag="v$($app.version)"
if ($Checkpoint) { $tag += ".$Checkpoint" }
$RuntimeDir=(Resolve-Path -LiteralPath $RuntimeDir).Path
$name="rayweft-view-$tag-windows-x64"
$dest=Join-Path $OutputDir $name
New-Item -ItemType Directory -Path $dest | Out-Null
Copy-Item -LiteralPath 'target/release/rayweft-view.exe','LICENSE','README.md' -Destination $dest
# 运行预设和许可按文件收录。示例由源码仓库单独提供，包外测试也从那里取。
$presets=New-Item -ItemType Directory -Path "$dest/presets"
Copy-Item -LiteralPath 'presets/cinematic.json' -Destination $presets.FullName
$noticesDir=New-Item -ItemType Directory -Path "$dest/third-party"
Copy-Item -LiteralPath 'third-party/ThreeRT-LICENSE' -Destination $noticesDir.FullName
$docs=New-Item -ItemType Directory -Path "$dest/docs"
Copy-Item -LiteralPath 'docs/texture-plugins.md','docs/transform-commands.md','docs/emission-receiver.md','docs/enhanced-tiles.md','docs/render-results.md','docs/clip-volumes.md' -Destination $docs.FullName

# 原生桥是可移除插件，不分发 SketchUp 的专有 DLL。
$skpDir=New-Item -ItemType Directory -Path "$dest/plugins/sketchup"
Copy-Item -LiteralPath 'target/release/plugins/sketchup/rayweft-skp.exe' -Destination $skpDir.FullName
$goRoot=go env GOROOT
Copy-Item -LiteralPath "$goRoot/LICENSE" -Destination "$($skpDir.FullName)/Go-LICENSE.txt"
Copy-Item -LiteralPath 'LICENSE' -Destination "$($skpDir.FullName)/LICENSE"
# 默认主包已经包含可移除的桥。仅独立发布桥时再额外压缩。
if ($StandaloneSkp) {
    Compress-Archive -LiteralPath "$dest/plugins" -DestinationPath "$OutputDir/rayweft-skp-$tag-windows-x64.zip"
}
& "$PSScriptRoot/stage-rhino.ps1" -Destination "$dest/plugins/rhino" -CacheDir $RhinoCache
& "$PSScriptRoot/stage-oidn.ps1" -Destination "$dest/plugins/oidn" -CacheDir $RuntimeDir
# 只打包运行库和开源内核产物；模型由首次主动开启的实例下载。
$nr=(New-Item -ItemType Directory -Path "$dest/plugins/open-dlss-nr").FullName
$build=Join-Path $RuntimeDir 'OpenDLSS-NR/build'
$plugin='src/plugins/open-dlss-nr'
go build -trimpath -o "$nr/nr-install.exe" "$plugin/installer/main.go"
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
foreach($p in ($meta.packages | Sort-Object name,version)){
    $base=Split-Path $p.manifest_path
    $files=@(Get-ChildItem -LiteralPath $base -File | Where-Object Name -Match '^(LICEN[CS]E|COPYING|NOTICE)')
    if($p.name -eq 'epaint_default_fonts'){$files+=@(Get-ChildItem -Path "$base/fonts/*.txt" -File)}
    if($p.name -eq 'rquickjs-sys'){$files+=@(Get-ChildItem -Path "$base/quickjs/LICENSE*" -File)}
    $entry="$($p.name) $($p.version) | $($p.license) | $($p.repository) | $($p.authors -join '; ')"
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
# 阻止旧插件缓存或辅助脚本重新混入成品。
$unexpected = Get-ChildItem -LiteralPath $dest -Recurse -File | Where-Object Name -Match '^(pythonw?[0-9.]*|libpython.*)\.(exe|dll|zip|pyd|lib)$|\.(py|pyc|pyo|pyw|pyd|whl|pyz)$'
if ($unexpected) { throw "发行包包含解释器或脚本：$($unexpected.FullName)" }
Compress-Archive -LiteralPath $dest -DestinationPath "$dest.zip"
# 只读 ZIP 目录，不解压或重算文件摘要。防止测试资产或演示目录重新进入主包。
$archive=[IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath "$dest.zip").Path)
try {
    $examples=@($archive.Entries | Where-Object { $_.FullName.Replace('\','/') -match '(^|/)(examples?|samples?|demos?|fixtures?|示例|样例)(/|$)|(^|/)section-demo[.]|[.](pat|usda?|usdc|usdz|skp|3dm|glb|gltf|fbx|obj|ply|stl|png|jpeg|jpg|webp|bmp|exr|hdr|tiff?)$' })
    if ($examples.Count) { throw "发行包不应包含示例或场景文件：$($examples.FullName -join '，')" }
} finally { $archive.Dispose() }
Get-FileHash -LiteralPath "$dest.zip" | Format-List
