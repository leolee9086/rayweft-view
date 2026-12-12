# 用独立根目录验证两次进程间复用。不清理或改写用户的现有缓存。
param(
    [Parameter(Mandatory)][string]$Model,
    [string]$Exe = 'target/release/rayweft-view.exe'
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root = New-Item -ItemType Directory -Path (Join-Path 'target' ('cache-test-' + [guid]::NewGuid().ToString('N')))
$old = @{}
foreach($name in 'RAYWEFT_CACHE','THREERT_CACHE_LOG','THREERT_PIPELINE_CACHE','RAYWEFT_NO_SKP_CACHE') {
    $old[$name]=[Environment]::GetEnvironmentVariable($name)
}
try {
    $env:RAYWEFT_CACHE=$root.FullName
    $env:THREERT_CACHE_LOG='1'
    $env:THREERT_PIPELINE_CACHE=$null
    $env:RAYWEFT_NO_SKP_CACHE=$null
    foreach($phase in 'first','repeat') {
        $log = & $Exe --smoke-rt $Model (Join-Path $root.FullName "$phase.png") 2>&1 | ForEach-Object { Write-Host $_; $_.ToString() }
        Write-Host "$phase : $($root.FullName)"
        $verified = $log -match '^pipeline_cache_verified_bytes='
        if ($phase -eq 'first') {
            $writes = @($log -match '^pipeline_cache_written_bytes=')
            if ($writes.Count -ne 1) { throw "首帧管线缓存应当只发布一次，实际 $($writes.Count) 次" }
            $lastSize = $writes[-1] -replace '^pipeline_cache_written_bytes=', ''
        } elseif ($verified -notcontains "pipeline_cache_verified_bytes=$lastSize") {
            throw '第二进程未读回第一进程最后发布的管线缓存'
        }
        $expected = if($phase -eq 'first') { 'skp_cache=stored','pipeline_cache_verified_bytes=0$','pipeline_cache_written_bytes=[1-9]' } else { 'skp_cache=hit','pipeline_cache_verified_bytes=[1-9]' }
        foreach($metric in ($expected + @('albedo_present_submitted=','rt_present_submitted='))) {
            if(-not ($log -match $metric)) {throw "未观察到 $metric ：$($log -join [Environment]::NewLine)"}
        }
    }
} finally {
    # PowerShell 的 .NET 方法绑定会把 $null 转成空字符串；两个禁用开关区分未定义和空值。
    foreach($entry in $old.GetEnumerator()) {
        $item = "Env:$($entry.Key)"
        if ($null -eq $entry.Value) {
            if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item }
        } else {
            [Environment]::SetEnvironmentVariable($entry.Key,$entry.Value)
        }
    }
}
