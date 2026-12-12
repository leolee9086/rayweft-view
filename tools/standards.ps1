# 从仓库根目录执行。仅导入或导出时启动独立的官方 SDK 进程。
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$dest='target/release/plugins/standards'
if (!(Test-Path "$dest/python.exe")) {
    $zip='target/python-3.13.7-embed-amd64.zip'
    if (!(Test-Path $zip)) { Invoke-WebRequest 'https://www.python.org/ftp/python/3.13.7/python-3.13.7-embed-amd64.zip' -OutFile $zip }
    if ((Get-FileHash $zip).Hash -ne 'F6CCA216A359BE84797CABB54149CE5E062AFB16CC7567EB7FC51CACB2D86B65') {throw 'Python SDK 文件不匹配'}
    Expand-Archive -LiteralPath $zip -DestinationPath $dest
}
if (!(Test-Path "$dest/pxr") -or !(Test-Path "$dest/MaterialX")) {
    python -m pip install --target $dest --python-version 3.13 --platform win_amd64 --abi cp313 --only-binary=:all: --no-compile usd-core==26.11 MaterialX==1.39.6
}
Copy-Item src/plugins/standards/*.py -Destination $dest
& "$dest/python.exe" -I -B -c "from pxr import Usd;import MaterialX;print(Usd.GetVersion(),MaterialX.__version__)"
