<#
.SYNOPSIS
  Samples RAM, CPU and GPU memory of running processes once a second and prints averages and peaks.

.EXAMPLE
  .\bench\measure.ps1 -Names newbg-engine -Seconds 60
  .\bench\measure.ps1 -Names Lively,mpv,Lively.Watchdog,Lively.Player.WebView2 -Seconds 60
#>
param(
    [string[]]$Names = @('newbg-engine'),
    [int]$Seconds = 60
)

$cores = [Environment]::ProcessorCount
$rows = @()
$procs = Get-Process -Name $Names -ErrorAction SilentlyContinue
if (-not $procs) { Write-Error "no process named $($Names -join ', ')"; exit 1 }
$ids = $procs.Id
$cpu0 = @{}; foreach ($p in $procs) { $cpu0[$p.Id] = $p.CPU }
$t0 = Get-Date

for ($i = 0; $i -lt $Seconds; $i++) {
    Start-Sleep -Seconds 1
    $privWs = 0; $priv = 0
    foreach ($id in $ids) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if (-not $p) { continue }
        $priv += $p.PrivateMemorySize64
        $c = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$id" -ErrorAction SilentlyContinue
        if ($c) { $privWs += [int64]$c.WorkingSetPrivate }
    }
    $gpuShared = 0; $gpuDedicated = 0
    $gpu = Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory -ErrorAction SilentlyContinue
    foreach ($g in $gpu) {
        foreach ($id in $ids) {
            if ($g.Name -like "pid_$($id)_*") { $gpuShared += [int64]$g.SharedUsage; $gpuDedicated += [int64]$g.DedicatedUsage }
        }
    }
    $rows += [pscustomobject]@{ PrivWs = $privWs / 1MB; Commit = $priv / 1MB; GpuShared = $gpuShared / 1MB; GpuDedicated = $gpuDedicated / 1MB }
}

$elapsed = ((Get-Date) - $t0).TotalSeconds
$cpu = 0
foreach ($id in $ids) {
    $p = Get-Process -Id $id -ErrorAction SilentlyContinue
    if ($p) { $cpu += $p.CPU - $cpu0[$id] }
}

function Stat($prop) {
    $m = $rows | Measure-Object -Property $prop -Average -Maximum
    '{0,8:N1} avg {1,8:N1} peak' -f $m.Average, $m.Maximum
}
"processes:            $($Names -join ', ') ($($ids.Count) running)"
"RAM private WS (MB):  $(Stat PrivWs)   <- Task Manager 'Memory' column"
"Commit (MB):          $(Stat Commit)"
"GPU shared mem (MB):  $(Stat GpuShared)"
"GPU dedicated (MB):   $(Stat GpuDedicated)"
"CPU (% of machine):   {0:N2}" -f ($cpu / $elapsed / $cores * 100)
