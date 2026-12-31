# 从本仓库根运行。输出目录必须是新的；不扫描或复制用户的插件、素材和缓存。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$LicenseDir,
    [ValidateSet("all", "d5a", "d5m")][string]$Package="all"
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$manifest=Join-Path $PSScriptRoot 'Cargo.toml'
$top=Resolve-Path (Join-Path $PSScriptRoot '../..')
$meta=cargo metadata --manifest-path $manifest --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$release=Join-Path $meta.target_directory release
$packages=@{}; $nodes=@{}
foreach ($p in $meta.packages) { $packages[$p.id]=$p }
foreach ($n in $meta.resolve.nodes) { $nodes[$n.id]=$n }
$root=(New-Item -ItemType Directory -Path $OutputDir).FullName
foreach ($kind in "d5a", "d5m") {
    if ($Package -notin 'all',$kind) { continue }
    $src=Join-Path $PSScriptRoot $(if ($kind -eq "d5a") {"model"} else {"material"})
    $name="rayweft-$kind"
    $bin=$meta.packages | Where-Object name -eq $name
    $config=Get-Content -LiteralPath "$src/plugin.json" -Raw | ConvertFrom-Json
    if ($config.version -ne $bin.version -or $config.executable -ne "$name.exe") { throw "清单与构建版本不符：$name" }
    cargo build --manifest-path $manifest --locked --offline --release -p $name
    $dest=(New-Item -ItemType Directory -Path "$root/$kind/plugins/$kind").FullName
    Copy-Item -LiteralPath "$release/$name.exe","$src/plugin.json","$top/LICENSE","$PSScriptRoot/README.md" -Destination $dest
    $notices=(New-Item -ItemType Directory -Path "$dest/third-party").FullName
    # 只沿本包的普通依赖与构建依赖收集，不把模型库算入材质包。
    $queue=[Collections.Generic.Queue[string]]::new(); $queue.Enqueue($bin.id)
    $seen=@{}; $files=@{}
    while ($queue.Count) {
        $id=$queue.Dequeue()
        if ($seen[$id]) { continue }
        $seen[$id]=$true
        foreach ($d in $nodes[$id].deps) {
            if (@($d.dep_kinds | Where-Object { $_.kind -ne "dev" }).Count) { $queue.Enqueue($d.pkg) }
        }
        $p=$packages[$id]
        if (!$p.source) { continue }
        $base=Split-Path $p.manifest_path
        $licenses=@(Get-ChildItem -LiteralPath $base -File | Where-Object Name -Match '^(LICEN[CS]E|COPYING|NOTICE)')
        if ($p.name -eq "ufbx") {
            $licenses+=@(Get-Item -LiteralPath "$LicenseDir/ufbx-LICENSE.txt","$LicenseDir/ufbx-rust-LICENSE.txt")
        }
        if (!$licenses.Count) { throw "缺少许可：$($p.name)" }
        $line="$($p.name) $($p.version) | $($p.license) | $($p.repository)"
        foreach ($f in $licenses) {
            if (!$f.Length) { throw "许可为空：$f" }
            $hash=(Get-FileHash -LiteralPath $f.FullName).Hash
            if (!$files[$hash]) {
                $files[$hash]="$($p.name)-$($f.Name)-$($hash.Substring(0,8)).txt"
                Copy-Item -LiteralPath $f.FullName -Destination "$notices/$($files[$hash])"
            }
            $line+=" | $($files[$hash])"
        }
        $line | Add-Content -LiteralPath "$notices/DEPENDENCIES.txt" -Encoding utf8
    }
    $zip="$root/$name-$($bin.version)-windows-x64.zip"
    Compress-Archive -LiteralPath "$root/$kind/plugins" -DestinationPath $zip
    Get-FileHash -LiteralPath $zip
}
