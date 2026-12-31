# 仅供一次性 GitHub Windows 托管机：这里会真正安装并卸载 MSI，不能在工作桌面运行。
[CmdletBinding()]
param([Parameter(Mandatory)][string]$WixBin)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw '仅在一次性托管机测试注册和升级'
}
$build = [IO.Directory]::CreateTempSubdirectory("RayweftCheck-").FullName
$install = Join-Path $env:LOCALAPPDATA 'Programs/Rayweft View'
$state = 'HKCU:\Software\Rayweft\View'
$apps = 'HKCU:\Software\RegisteredApplications'
$types = 'HKCU:\Software\Classes'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) '光纬看模.lnk'
if ((Test-Path $install) -or (Test-Path $state)) { throw "运行器上已有安装，不能用作测试环境" }

# 用带相同入口名的少量占位文件单测安装器。不依赖 GPU、商业读取环境或发行目录。
$readers = @(
    'plugins/d5a/plugin.json','plugins/d5a/rayweft-d5a.exe',
    'plugins/d5m/plugin.json','plugins/d5m/rayweft-d5m.exe'
)
function New-Package([int]$serial) {
    $name = "rayweft-view-v0.1.0-alpha.$serial-windows-x64"
    $pkg = Join-Path $build $name
    $files = @('rayweft-view.exe','plugins/rhino/rayweft-3dm.exe','presets/cinematic.json') + $readers
    foreach ($file in $files) {
        $path = Join-Path $pkg $file
        [void][IO.Directory]::CreateDirectory((Split-Path $path))
        [IO.File]::WriteAllText($path, "Installer test build $serial")
    }
    & "$PSScriptRoot/../installer.ps1" -WixBin $WixBin -PackageDir $pkg -OutputDir $build | Out-Host
    Join-Path $build "$name.msi"
}
function Invoke-Setup([string]$step, [string]$options) {
    $log = Join-Path $build "$step.log"
    $result = Start-Process msiexec.exe -ArgumentList ('/qn /norestart /l*v "'+$log+'" '+$options) -Wait -PassThru
    if ($result.ExitCode) {
        # 部分系统服务以本地代码页写日志，失败时保留具体动作、版本和错误上下文。
        $lines = Get-Content -LiteralPath $log
        $lines | Select-String -Pattern 'eturn value 3|Error [0-9]{4}|WindowsBuild =|VersionNT64 =|LaunchConditions|Product:|错误|返回值 3|MainEngineThread' -Context 4,0 | Select-Object -Last 16 | Out-Host
        $lines | Select-Object -Last 10 | Write-Host
        throw "$step 失败：$($result.ExitCode)"
    }
    Write-Host "$step 成功"
}
function Assert-Installed([string]$version) {
    $exe = Join-Path $install "rayweft-view.exe"
    if (!(Test-Path $menu) -or !(Test-Path $exe) -or !(Test-Path "$install/plugins/rhino/rayweft-3dm.exe")) {
        throw '未安装当前用户入口或读取插件'
    }
    if (Test-Path "$install/plugins/sketchup") { throw 'SKP 已内置，不应安装旧桥' }
    if ([IO.File]::ReadAllText($exe) -ne "Installer test build $version") { throw "安装内容版本不符" }
    foreach ($reader in $readers) {
        if ([IO.File]::ReadAllText((Join-Path $install $reader)) -ne "Installer test build $version") {
            throw "读取器缺失或未随主程序升级：$reader"
        }
    }
}
function Assert-Associations([string[]]$selected) {
    $capabilities = (Get-Item $apps).GetValue("RayweftView")
    if ($selected.Count -eq 0 -and $capabilities) { throw "无选择时不应注册默认应用" }
    if ($selected.Count -and $capabilities -ne 'Software\Rayweft\View\Capabilities') { throw '未注册当前用户能力表' }
    foreach ($ext in 'glb','usdz','obj','d5a','d5m') {
        $id = "RayweftView.$ext"
        $key = "$types\$id"
        $open = "$types\.$ext\OpenWithProgids"
        $listed = (Test-Path $open) -and ((Get-Item $open).GetValueNames() -contains $id)
        if ($ext -notin $selected) {
            if ((Test-Path $key) -or $listed) { throw "不应注册 $ext" }
            continue
        }
        $cmd = (Get-Item "$key\shell\open\command").GetValue("")
        $mapping = (Get-Item "HKCU:\$capabilities\FileAssociations").GetValue(".$ext")
        if (!$listed -or $mapping -ne $id -or $cmd -ne ('"'+$install+'\rayweft-view.exe" "%1"')) {
            throw "打开方式错误：$ext / $cmd / $mapping"
        }
    }
}

$one = New-Package 1
$two = New-Package 2
Invoke-Setup 'default' ('/i "'+$one+'"')
Assert-Installed 1
Assert-Associations @()
Invoke-Setup 'remove-default' ('/x "'+$one+'"')
Invoke-Setup 'selected' ('/i "'+$one+'" OPEN_GLB=1 OPEN_USDZ=1 OPEN_D5A=1')
Assert-Associations @('glb','usdz','d5a')
$userFile = Join-Path $install '用户自存.txt'
[IO.File]::WriteAllText($userFile, 'must survive')
Invoke-Setup 'upgrade' ('/i "'+$two+'"')
Assert-Installed 2
Assert-Associations @('glb','usdz','d5a')
Invoke-Setup 'remove-upgraded' ('/x "'+$two+'"')
Assert-Associations @()
foreach ($reader in $readers) {
    if (Test-Path -LiteralPath (Join-Path $install $reader)) { throw "卸载残留读取器：$reader" }
}
if ((Test-Path "$install/rayweft-view.exe") -or (Test-Path $menu) -or !(Test-Path $userFile)) {
    throw '卸载残留启动项或误删用户文件'
}
