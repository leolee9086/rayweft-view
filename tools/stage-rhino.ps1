# 固定版 McNeel Rhino3dm，独立 x64 进程。运行包不需要 Rhino 或 Python。
param(
    [Parameter(Mandatory)][string]$Destination,
    [string]$CacheDir="target/rhino3dm",
    [string]$ReleaseDir=(Join-Path $PSScriptRoot "../target/release")
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
foreach ($dir in $CacheDir,$Destination) {
    if (!(Test-Path -LiteralPath $dir -PathType Container)) {
        New-Item -ItemType Directory -Path $dir | Out-Null
    }
}
$CacheDir=(Resolve-Path -LiteralPath $CacheDir).Path
$Destination=(Resolve-Path -LiteralPath $Destination).Path
function Fetch-Checked([string]$Name, [string]$Url, [string]$Hash) {
    $path=Join-Path $CacheDir $Name
    if (!(Test-Path -LiteralPath $path)) {
        $tmp=Join-Path $CacheDir ([IO.Path]::GetRandomFileName())
        Invoke-WebRequest -Uri $Url -OutFile $tmp
        if ((Get-FileHash -LiteralPath $tmp).Hash -ne $Hash) { throw "下载摘要不符：$Name" }
        [IO.File]::Move($tmp, $path)
    } elseif ((Get-FileHash -LiteralPath $path).Hash -ne $Hash) { throw "缓存摘要不符：$Name" }
    (Resolve-Path -LiteralPath $path).Path
}
$pkg=Fetch-Checked 'rhino3dm.8.32.0.nupkg' 'https://api.nuget.org/v3-flatcontainer/rhino3dm/8.32.0/rhino3dm.8.32.0.nupkg' '82DFD49F89E7257AE3BCA8CFC87DB21C504BEC58D6FDFC6B16C82392008E8A9C'
$archive=[IO.Compression.ZipFile]::OpenRead($pkg)
try {
    foreach($item in 'lib/net48/Rhino3dm.dll','runtimes/win-x64/native/librhino3dm_native.dll') {
        $entry=$archive.GetEntry($item)
        if (!$entry) {throw "缺少 $item"}
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,(Join-Path $Destination $entry.Name),$true)
    }
} finally { $archive.Dispose() }
function Install-Notice([string]$Repo,[string]$Revision,[string]$Hash) {
    $source=Fetch-Checked "$Repo-LICENSE.txt" "https://raw.githubusercontent.com/mcneel/$Repo/$Revision/LICENSE" $Hash
    Copy-Item -LiteralPath $source -Destination $Destination
}
Install-Notice 'rhino3dm' '228547b6f30f4e830ac0c5495f9fe66d270f1419' 'F57A154ACC534312B7E7B2BFF29748BCEF5E1202713B891759A027F7C015F0BD'
Install-Notice 'opennurbs' '00bdd2ce8f3e4cd3d4921343909bbe123b2e9d58' 'DE437CD429817F50999710543B9D3E743B17B35B4C96842393B9D39F7BB9B3BD'
Install-Notice 'draco' '9036ecd96bfe9746046117607bc17366894ec8e1' 'D3709B0FB4B8A94BBB1D02B8A2E484F258B0D9C5C5A01F940391F3FE662CD1A4'

$source=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "../src/plugins/rhino/Reader.cs")).Path
$mesher=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "../src/plugins/rhino/Mesher.cs")).Path
# 使用发布构建目录中的本机库。此脚本也在 cargo test 内运行，不递归启动构建。
$regions=(Resolve-Path -LiteralPath (Join-Path $ReleaseDir "rayweft_regions.dll")).Path
Copy-Item -LiteralPath $regions -Destination $Destination
$compiler=Join-Path $env:WINDIR "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
$library=Join-Path $Destination "Rhino3dm.dll"
$reader=Join-Path $Destination "rayweft-3dm.exe"
& $compiler /nologo /codepage:65001 /platform:x64 /optimize+ /target:exe /warnaserror+ /r:System.Drawing.dll /r:System.Web.Extensions.dll "/r:$library" "/out:$reader" $source $mesher
