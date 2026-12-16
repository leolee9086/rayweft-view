# 上游工具及着色器按 README 安装一次；后续仅重新链接桥接层。
param([Parameter(Mandatory)][string]$Source,[switch]$ProfileInit)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath $Source).Path
$rev = git -C $root rev-parse HEAD
if ($rev -ne '9d08f4184bbcb9d858e2fb7a7834ec0837a9d2f1') { throw "未验证的 OpenDLSS-NR 版本: $rev" }
$vc = & "$root/scripts/find_vcvars.ps1"
$out = "$root\build"
$objs = ('volk','kernels','reference','nr_graph','vk_context' | ForEach-Object { '"' + (Resolve-Path "$out\obj\$_.obj").Path + '"' }) -join ' '
$flags = '/nologo /std:c++20 /utf-8 /O2 /EHsc /LD /DNOMINMAX /DWIN32_LEAN_AND_MEAN /DVK_ENABLE_BETA_EXTENSIONS'
# 复用独立 Vulkan 帧处理代码，不编译或链接 Filament。构建与推理图匹配的三段着色器。
& "$PSScriptRoot/adapt-context.ps1" $root
foreach ($pass in 'nr_preprocess','nr_composite','velocity_unpack') {
    $shader = if ($pass -eq "nr_preprocess") { "$out/rw_nr_preprocess.comp" } else { "$root/demo/shaders/$pass.comp" }
    & "$root/tools/glslang/bin/glslang.exe" -V --target-env vulkan1.3 "-I$root/demo/shaders" $shader -o "$out/shaders/$pass.comp.spv"
}
if ($ProfileInit) {
    $flags += ' /DRW_PROFILE'
}
$objs = $objs.Replace('"' + (Resolve-Path "$out\obj\vk_context.obj").Path + '"', '"' + $PSScriptRoot + '\profile_context.cpp"')
$cmd = 'call "{0}" >nul && cl {1} /I"{3}" /I"{4}" /I"{2}\tools\Vulkan-Headers\include" /I"{2}\tools\volk" /I"{2}\src" /I"{2}\demo" /Fo"{3}\obj\\" "{4}\bridge.cpp" "{4}\frame_context.cpp" "{3}\rw_model.cpp" {5} /Fe:"{3}\rayweft_nr.dll"' -f $vc,$flags,$root,$out,$PSScriptRoot,$objs
cmd /d /c $cmd
