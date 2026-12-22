# 官方 CUDA / CPU 命令行独立进程，不向查看器进程加载第三方 TBB。
param([Parameter(Mandatory)][string]$Destination, [string]$CacheDir="target")
$ErrorActionPreference='Stop'
$name='oidn-2.5.1.x64.windows'
$zip=Join-Path $CacheDir "$name.zip"
if (!(Test-Path $zip)) {
    Invoke-WebRequest "https://github.com/RenderKit/oidn/releases/download/v2.5.1/$name.zip" -OutFile "$zip.partial"
    Move-Item "$zip.partial" $zip
}
if ((Get-FileHash $zip).Hash -ne 'f11f91bc072a5e3a564515724cb72ab8fcfbc445c84a84c197ff9b16cc01396f') {throw 'OIDN SHA256 mismatch'}
if (!(Test-Path -LiteralPath $Destination -PathType Container)) {
    $null=New-Item -ItemType Directory -Path $Destination
}
$archive=[System.IO.Compression.ZipFile]::OpenRead((Resolve-Path $zip).Path)
try {
    foreach($file in 'bin/oidnDenoise.exe','bin/OpenImageDenoise.dll','bin/OpenImageDenoise_core.dll','bin/OpenImageDenoise_device_cpu.dll','bin/OpenImageDenoise_device_cuda.dll','bin/tbb12.dll','bin/tbbbind.dll','bin/tbbbind_2_0.dll','bin/tbbbind_2_5.dll','doc/LICENSE.txt','doc/third-party-programs.txt','doc/third-party-programs-oneTBB.txt','doc/third-party-programs-DPCPP.txt') {
        $entry=$archive.GetEntry("$name/$file")
        if (!$entry) {throw "Missing $file"}
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,(Join-Path $Destination $entry.Name),$false)
    }
} finally {$archive.Dispose()}
