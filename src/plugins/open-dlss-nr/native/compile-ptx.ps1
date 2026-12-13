# 只在开发机预编译可选模块。键与上游 Windows 文本读取、结尾 NUL 一致。
param([Parameter(Mandatory)][string]$Build,[Parameter(Mandatory)][string]$Ptxas)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$dest=[IO.Directory]::CreateDirectory((Join-Path (Resolve-Path $Build).Path 'sm_89')).FullName
$modules=@(Get-ChildItem -LiteralPath "$Build/ptx" -Filter '*.ptx' -File)
if (!$modules.Count) {throw '缺少 PTX'}
foreach($src in $modules){
    $code=[IO.File]::ReadAllText($src.FullName).Replace("`r`n","`n")+ [char]0
    $key=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::ASCII.GetBytes($code)))
    $tmp=[IO.Directory]::CreateDirectory((Join-Path $dest ([guid]::NewGuid().ToString()))).FullName
    try {
        & $Ptxas '-arch=sm_89' $src.FullName -o "$tmp/module.cubin"
        if($LASTEXITCODE -ne 0){throw "ptxas 失败: $src"}
        $data=[IO.File]::ReadAllBytes("$tmp/module.cubin")
        if($data.Length -lt 4 -or [Convert]::ToHexString($data[0..3]) -ne '7F454C46'){throw '非法模块'}
        $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data))
        [IO.File]::WriteAllBytes("$tmp/module.bin",[Text.Encoding]::ASCII.GetBytes($hash)+$data)
        [IO.File]::Move("$tmp/module.bin","$dest/$key.bin",$true)
    } finally { [IO.Directory]::Delete($tmp,$true) }
}
Write-Output "compiled=$($modules.Count)"
