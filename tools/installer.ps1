# 从同一份发布目录生成离线、单文件、当前用户 MSI。需要 PowerShell 7 与 WiX 3.14.1。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDir,
    [Parameter(Mandatory)][string]$WixBin,
    [string]$OutputDir = "target"
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Get-Item -LiteralPath $PackageDir
if ($root.Name -notmatch '^rayweft-view-v(\d+)[.](\d+)[.]0-alpha[.](\d+)-windows-x64$') {
    throw '需要 package.ps1 生成的 Windows x64 Alpha 发布目录，不从工作树散装打包。'
}
# Windows Installer 只比较三个数，把不断递增的 Alpha 序号放在第三段。
$version = "$($Matches[1]).$($Matches[2]).$($Matches[3])"
$bin = (Resolve-Path -LiteralPath $WixBin).Path
$dest = [IO.Directory]::CreateDirectory($OutputDir).FullName
$out = Join-Path $dest ($root.Name + ".msi")
if (Test-Path -LiteralPath $out) { throw "请保留已有安装包并使用新的输出目录：$out" }
$build = [IO.Directory]::CreateTempSubdirectory("RayweftMSI-").FullName
Write-Verbose "WiX 构建目录：$build"

# 页面布局、功能、完成时打开设置的条件都由同一份格式清单生成。
$formats = @('SKP','3DM','FBX','OBJ','GLB','GLTF','STL','PLY','USD','USDA','USDC','USDZ','D5A')
$approvedConfigs = @('presets\cinematic.json','plugins\d5a\plugin.json','plugins\d5m\plugin.json')
$required = $approvedConfigs + @(
    'rayweft-view.exe','plugins/rhino/rayweft-3dm.exe',
    'plugins/d5a/rayweft-d5a.exe','plugins/d5m/rayweft-d5m.exe'
)
foreach ($entry in $required) {
    if (!(Test-Path -LiteralPath (Join-Path $root.FullName $entry) -PathType Leaf)) { throw "发布目录缺少 $entry" }
}
$checks = @(
    '<Include xmlns="http://schemas.microsoft.com/wix/2006/wi">'
    for ($n = 0; $n -lt $formats.Count; $n++) {
        $ext = $formats[$n]
        $x = 18 + 83 * ($n % 4)
        $y = 70 + 22 * [math]::Floor($n / 4)
        "<Control Id=`"Box$ext`" Type=`"CheckBox`" X=`"$x`" Y=`"$y`" Width=`"79`" Height=`"18`" Property=`"OPEN_$ext`" CheckBoxValue=`"1`" Text=`".$ext`" />"
    }
    '</Include>'
)
$checks | Set-Content -LiteralPath (Join-Path $build 'Formats.wxi') -Encoding utf8
$selected = ($formats | ForEach-Object { "OPEN_$_ = `"1`"" }) -join " OR "

# 用相对安装路径而不是枚举序号给组件命名，增删一个插件不会改变其余组件的标识。
function PathId([string]$relative) {
    $bytes = [Text.Encoding]::UTF8.GetBytes("Rayweft.View/" + $relative.ToLowerInvariant())
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).Substring(0,32)
}
$components = [Collections.Generic.List[string]]::new()
function PayloadTree([IO.DirectoryInfo]$directory) {
    foreach ($item in (Get-ChildItem -LiteralPath $directory.FullName | Sort-Object Name)) {
        $relative = [IO.Path]::GetRelativePath($root.FullName, $item.FullName)
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.Name -match 'example|sample|demo|fixture|示例|样例|[.](d5a|d5m|d5mesh|pat|usda?|usdc|usdz|skp|3dm|glb|gltf|fbx|obj|stl|ply|bmp|png|jpe?g|webp|exr|hdr|tiff?)$') {
            throw "禁止将示例、场景或重解析点放进安装包：$relative"
        }
        if ($item.Extension -eq '.json' -and $relative -notin $approvedConfigs) { throw "未批准的配置：$relative" }
        $id = PathId $relative
        $name = [Security.SecurityElement]::Escape($item.Name)
        if ($item.PSIsContainer) {
            "<Directory Id=`"D$id`" Name=`"$name`">"
            PayloadTree $item
            '</Directory>'
            continue
        }
        $fileId = if ($relative -eq 'rayweft-view.exe') { 'ViewerExe' } else { "F$id" }
        $source = [Security.SecurityElement]::Escape($item.FullName)
        $components.Add("C$id")
        "<Component Id=`"C$id`" Guid=`"$([guid]::Parse($id))`" Win64=`"yes`">"
        "  <File Id=`"$fileId`" Name=`"$name`" Source=`"$source`" KeyPath=`"yes`" />"
        '</Component>'
    }
}
$payload = @(
    '<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi"><Fragment><DirectoryRef Id="INSTALLDIR">'
    PayloadTree $root
    '</DirectoryRef><ComponentGroup Id="Payload">'
    foreach ($id in $components) { "<ComponentRef Id=`"$id`" />" }
    '</ComponentGroup></Fragment></Wix>'
)
$payloadPath = Join-Path $build 'Payload.wxs'
$payload | Set-Content -LiteralPath $payloadPath -Encoding utf8
$ui = Join-Path $PSScriptRoot 'installer/Viewer.wxs'
$argsCandle = @(
    '-nologo', '-arch', 'x64', "-dVersion=$version", "-dFormats=$($formats -join ';')", "-dSelected=$selected",
    "-I$build", '-out', ($build + '\'), $ui, $payloadPath
)
& (Join-Path $bin 'candle.exe') @argsCandle
if ($LASTEXITCODE) { throw 'WiX 编译失败' }
$argsLight = @(
    '-nologo', '-spdb', '-sval', '-cultures:zh-cn', '-ext', (Join-Path $bin 'WixUIExtension.dll'),
    '-ext', (Join-Path $bin 'WixUtilExtension.dll'), '-out', $out,
    (Join-Path $build 'Viewer.wixobj'), (Join-Path $build 'Payload.wixobj')
)
& (Join-Path $bin 'light.exe') @argsLight
if ($LASTEXITCODE) { throw 'WiX 链接失败' }
Get-Item -LiteralPath $out | Select-Object FullName,Length
