# 两个进程采用相同模型与 1100×720 输出。测量完整 PNG 可读取的时间，
# 排除进程后续析构时间。此项为端到端导出对比，不能当作窗口首帧延迟。
param(
    [Parameter(Mandatory)][string]$Model,
    [Parameter(Mandatory)][string]$F3D,
    [int]$Rounds=5,
    [string]$Rayweft='target/release/rayweft-view.exe'
)
$ErrorActionPreference='Stop'
$inputPath=(Resolve-Path -LiteralPath $Model).Path
$run=New-Item -ItemType Directory -Path (Join-Path 'target' ('compare-'+[guid]::NewGuid().ToString('N')))
function Measure-Export([string]$viewer,[int]$round){
    $png=Join-Path $run.FullName "$viewer-$round.png"
    $info=[Diagnostics.ProcessStartInfo]::new()
    $info.UseShellExecute=$false
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    if($viewer -eq 'f3d'){
        $info.FileName=(Resolve-Path -LiteralPath $F3D).Path
        $options=@('--no-config','--resolution=1100,720',"--output=$png",$inputPath)
    }else{
        $info.FileName=(Resolve-Path -LiteralPath $Rayweft).Path
        $options=@('--export-preview',$inputPath,$png)
    }
    foreach($option in $options){$info.ArgumentList.Add($option)}
    $timer=[Diagnostics.Stopwatch]::StartNew()
    $proc=[Diagnostics.Process]::Start($info)
    $stdout=$proc.StandardOutput.ReadToEndAsync()
    $stderr=$proc.StandardError.ReadToEndAsync()
    $done=$false
    do{
        if([IO.File]::Exists($png)){
            try{
                $file=[IO.File]::OpenRead($png)
                try{
                    if($file.Length -ge 24){
                        $file.Seek(-8,'End') | Out-Null
                        $tail=[byte[]]::new(8)
                        $done=($file.Read($tail,0,8) -eq 8 -and [Convert]::ToHexString($tail) -eq '49454E44AE426082')
                    }
                }finally{$file.Dispose()}
            }catch [IO.IOException]{ $done=$false }
        }
        if($done){ break }
        if($timer.Elapsed.TotalSeconds -gt 90){throw "导出超时 $viewer"}
    }while(!$proc.WaitForExit(4))
    $ms=$timer.Elapsed.TotalMilliseconds
    if(!$proc.WaitForExit(90000)){throw "退出超时 $viewer"}
    if($proc.ExitCode -ne 0 -or ![IO.File]::Exists($png)){throw $stderr.Result}
    $data=[IO.File]::ReadAllBytes($png)
    if([Convert]::ToHexString($data[16..23]) -ne '0000044C000002D0' -or [Convert]::ToHexString($data[-8..-1]) -ne '49454E44AE426082'){throw "输出尺寸或文件错误 $png"}
    $proc.Dispose()
    [pscustomobject]@{viewer=$viewer;round=$round;png_ms=[Math]::Round($ms,2);file=$png;trace=$stdout.Result.Trim()}
}
$results=foreach($round in 0..$Rounds){
    $order=if($round%2){'rayweft','f3d'}else{'f3d','rayweft'}
    foreach($viewer in $order){Measure-Export $viewer $round}
}
$results | Export-Csv (Join-Path $run.FullName 'samples.csv') -NoTypeInformation
$results | Where-Object round -gt 0 | Group-Object viewer | ForEach-Object {
    $values=@($_.Group.png_ms | Sort-Object)
    [pscustomobject]@{viewer=$_.Name;count=$values.Count;median_ms=$values[[Math]::Ceiling($values.Count/2)-1];values=$values -join ','}
}
$run.FullName
