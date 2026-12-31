# 从空工作目录启动便携包，避免向上找到开发仓库中的同名预设。
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Model,
    [switch]$HardwareRT
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$zip=(Resolve-Path -LiteralPath $Archive).Path
$asset=(Resolve-Path -LiteralPath $Model).Path
$root=New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('光纬 验收-'+[guid]::NewGuid().ToString('N')))
Write-Output "验收目录：$($root.FullName)"
$empty=New-Item -ItemType Directory -Path (Join-Path $root.FullName '空目录')
$install=Join-Path $root.FullName '便携版'
Expand-Archive -LiteralPath $zip -DestinationPath $install
$apps=@(Get-ChildItem -LiteralPath $install -Recurse -File -Filter 'rayweft-view.exe')
if($apps.Count -ne 1){throw '便携包必须包含且仅包含一个主程序'}
$exe=$apps[0]
foreach($relative in @('presets/cinematic.json','LICENSE','README.md','third-party/ThreeRT-NOTICES.md')){
    $item=Get-Item -LiteralPath (Join-Path $exe.DirectoryName $relative)
    if(!$item.Length){throw "发行文件为空：$relative"}
}
$skp=@(Get-ChildItem -LiteralPath (Join-Path $exe.DirectoryName 'third-party') -File -Filter 'skpwright-*-LICENSE-*.txt')
if($skp.Count -ne 1 -or !$skp[0].Length){throw '发行包缺少 skpwright GPL-3.0-only 许可'}
if(Test-Path -LiteralPath (Join-Path $exe.DirectoryName 'plugins/sketchup')){throw '发行包不应再包含旧 SKP 桥'}
$mode=if($HardwareRT){'--smoke-rt'}else{'--smoke'}
$output=Join-Path $root.FullName '验收.png'
Push-Location -LiteralPath $empty.FullName
try {
    $registry = & $exe.FullName --asset-plugins | ConvertFrom-Json
    if ('d5a' -notin $registry.models -or 'd5m' -notin $registry.materials -or '3dm' -notin $registry.models) {
        throw '空工作目录下未发现完整的模型和材质读取能力'
    }
    # 窗口可接收拖放。若中途换模，不能把另一个模型的截图计入本次验收。
    $log=@(& $exe.FullName $mode $asset $output)
    $log | Write-Output
    $imports=@($log | Where-Object { $_.StartsWith('geometry=') })
    if($imports.Count -ne 1){throw "验收期间模型导入次数异常：$($imports.Count)"}
    if(!(Get-Item -LiteralPath $output).Length){throw '未生成可读截图'}
    Write-Output "通过：$mode，截图 $output"
} finally {
    Pop-Location
}
