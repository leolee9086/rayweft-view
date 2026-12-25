# 由离线队列测试调用。只把正式读取器放在测试程序旁，样本和生成器放到独立临时目录。
param([Parameter(Mandatory)][string]$Destination, [Parameter(Mandatory)][string]$WorkDir,
      [string]$CacheDir="target/rhino3dm")
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
& "$PSScriptRoot/stage-rhino.ps1" -Destination $Destination -CacheDir $CacheDir
Copy-Item -LiteralPath "$Destination/Rhino3dm.dll","$Destination/librhino3dm_native.dll" -Destination $WorkDir
$compiler=Join-Path $env:WINDIR "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
$source=(Resolve-Path -LiteralPath "$PSScriptRoot/../tests/formats/rhino.cs").Path
$fixture=Join-Path $WorkDir "fixture.exe"
& $compiler /nologo /platform:x64 /target:exe /codepage:65001 /warnaserror+ /r:System.Drawing.dll "/r:$WorkDir/Rhino3dm.dll" "/out:$fixture" $source
& $fixture $WorkDir
