<#
.SYNOPSIS
  Runs litbg-engine on a clip and prints private working set and GPU memory every second.

.EXAMPLE
  .\bench\trace.ps1 -Video samples\kame-house-4k-hevc.mp4 -Seconds 30
#>
param(
    [Parameter(Mandatory)][string]$Video,
    [int]$Seconds = 30,
    [string[]]$Extra = @()
)
$exe = Join-Path $PSScriptRoot '..\target\release\litbg-engine.exe'
$log = Join-Path $env:TEMP 'litbg-trace.log'
$args = @('--video', $Video, '--duration', ($Seconds + 2), '--no-pause') + $Extra
$p = Start-Process -FilePath $exe -ArgumentList $args -RedirectStandardError $log -NoNewWindow -PassThru
$t0 = Get-Date
$samples = @()
for ($i = 0; $i -lt $Seconds; $i++) {
    Start-Sleep 1
    $c = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($p.Id)" -ErrorAction SilentlyContinue
    if (-not $c) { break }
    $g = Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory | Where-Object Name -like "pid_$($p.Id)_*"
    $ws = $c.WorkingSetPrivate / 1MB
    $samples += $ws
    '{0,3}s privWS={1,6:N1} shared={2,6:N1} dedicated={3,6:N1}' -f [int]((Get-Date) - $t0).TotalSeconds, $ws,
        (($g | Measure-Object SharedUsage -Sum).Sum / 1MB), (($g | Measure-Object DedicatedUsage -Sum).Sum / 1MB)
}
$p.WaitForExit()
$m = $samples | Measure-Object -Average -Maximum -Minimum
'privWS avg {0:N1} MB, min {1:N1}, peak {2:N1}' -f $m.Average, $m.Minimum, $m.Maximum
Get-Content $log | Select-String 'fps=|video |error' | Select-Object -Last 3
