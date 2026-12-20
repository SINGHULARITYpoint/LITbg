<#
.SYNOPSIS
  End-to-end benchmark: drives a fresh newBG engine through real scenarios with the CLI and the app,
  and measures RAM, CPU, GPU memory, GPU engine load and frame rate for each one.

.DESCRIPTION
  Needs no other newBG engine running (the script starts its own with a throwaway config).
  Scenarios: idle, each test video on all screens, two different videos (two decoders), paused,
  paused long enough to release video memory, the control app open, and the app closed again.

.EXAMPLE
  .\bench\e2e.ps1 -Videos (Get-ChildItem C:\Users\me\Videos\newBG-4K -Recurse -Filter *.mp4) -Seconds 30
#>
param(
    [Parameter(Mandatory)][System.IO.FileInfo[]]$Videos,
    [int]$Seconds = 30,
    [int]$Warmup = 6,
    [string]$Report = "$PSScriptRoot\..\docs\BENCH-E2E.md",
    [switch]$AllowPause   # default: --no-pause, so covered screens keep decoding (worst case)
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path "$PSScriptRoot\.."
$bin = "$repo\target\release"
$cli = "$bin\newbg.exe"
$work = Join-Path $repo 'samples\bench-e2e'
New-Item -ItemType Directory -Force $work | Out-Null
$cfg = Join-Path $work 'config.json'
'{ "wallpapers": [] }' | Set-Content $cfg
$log = Join-Path $work 'engine-stderr.txt'
$cores = [Environment]::ProcessorCount

if (Get-Process newbg-engine -ErrorAction SilentlyContinue) { throw 'a newBG engine is already running: exit it from its tray icon first' }

function Invoke-Cli { $out = & $cli @args 2>&1; if ($LASTEXITCODE) { throw "newbg $($args -join ' '): $out" } }

function Get-AppPids {
    $app = Get-Process newbg-app -ErrorAction SilentlyContinue
    if (-not $app) { return @() }
    $wv = Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -match 'dev\.newbg\.app' }
    @($app.Id) + @($wv.ProcessId)
}

# Samples a set of process ids once a second.
function Measure-Pids([int[]]$ids, [int]$secs) {
    $cores = [Environment]::ProcessorCount   # also runs inside a background job
    $cpu0 = 0; foreach ($id in $ids) { $p = Get-Process -Id $id -ErrorAction SilentlyContinue; if ($p) { $cpu0 += $p.CPU } }
    $t0 = Get-Date
    $rows = for ($i = 0; $i -lt $secs; $i++) {
        Start-Sleep -Milliseconds 1000
        $ws = 0
        foreach ($id in $ids) {
            $c = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$id" -ErrorAction SilentlyContinue
            if ($c) { $ws += [int64]$c.WorkingSetPrivate }
        }
        $ded = 0; $sh = 0
        foreach ($g in (Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory -ErrorAction SilentlyContinue)) {
            foreach ($id in $ids) { if ($g.Name -like "pid_$($id)_*") { $ded += [int64]$g.DedicatedUsage; $sh += [int64]$g.SharedUsage } }
        }
        $dec = 0; $d3 = 0
        foreach ($e in (Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -ErrorAction SilentlyContinue)) {
            foreach ($id in $ids) {
                if ($e.Name -like "pid_$($id)_*") {
                    if ($e.Name -like '*engtype_VideoDecode') { $dec += $e.UtilizationPercentage }
                    elseif ($e.Name -like '*engtype_3D' -or $e.Name -like '*engtype_VideoProcessing') { $d3 += $e.UtilizationPercentage }
                }
            }
        }
        [pscustomobject]@{ Ws = $ws / 1MB; Ded = $ded / 1MB; Sh = $sh / 1MB; Dec = $dec; D3 = $d3 }
    }
    $cpu1 = 0; foreach ($id in $ids) { $p = Get-Process -Id $id -ErrorAction SilentlyContinue; if ($p) { $cpu1 += $p.CPU } }
    $el = ((Get-Date) - $t0).TotalSeconds
    $m = { param($p) $rows | Measure-Object -Property $p -Average -Maximum }
    [pscustomobject]@{
        RamAvg = (& $m Ws).Average; RamPeak = (& $m Ws).Maximum
        GpuDed = (& $m Ded).Average; GpuShared = (& $m Sh).Average
        Decode = (& $m Dec).Average; Render = (& $m D3).Average
        Cpu = ($cpu1 - $cpu0) / $el / $cores * 100
    }
}

function Get-Fps([int]$fromLine) {
    # Skip the first stats line: its 10 s window can reach back into the previous scenario's rebuild.
    $lines = @(Get-Content $log -ErrorAction SilentlyContinue | Select-Object -Skip $fromLine | Where-Object { $_ -match '^t=' } | Select-Object -Skip 1)
    $v = $lines | ForEach-Object { if ($_ -match 'presents/s=\s*([\d.]+)') { [double]$Matches[1] } }
    if ($v) { ($v | Measure-Object -Average).Average } else { $null }
}

$results = New-Object System.Collections.Generic.List[object]
function Run-Scenario([string]$name, [string]$detail, [scriptblock]$setup, [switch]$WithApp) {
    & $setup
    Start-Sleep -Seconds $Warmup
    $line = @(Get-Content $log -ErrorAction SilentlyContinue).Count
    $eng = (Get-Process newbg-engine).Id
    $appIds = if ($WithApp) { Get-AppPids } else { @() }
    if ($WithApp) {
        $job = Start-Job -ScriptBlock ${function:Measure-Pids} -ArgumentList $appIds, $Seconds
        $r = Measure-Pids @($eng) $Seconds
        $a = Receive-Job $job -Wait -AutoRemoveJob
    } else { $r = Measure-Pids @($eng) $Seconds; $a = $null }
    $row = [pscustomobject]@{
        Scenario = $name; Detail = $detail; Fps = Get-Fps $line
        RamAvg = $r.RamAvg; RamPeak = $r.RamPeak; Cpu = $r.Cpu; GpuDed = $r.GpuDed; GpuShared = $r.GpuShared
        Decode = $r.Decode; Render = $r.Render
        AppProcs = $appIds.Count; AppRam = if ($a) { $a.RamAvg } else { $null }; AppRamPeak = if ($a) { $a.RamPeak } else { $null }
        AppCpu = if ($a) { $a.Cpu } else { $null }; AppGpu = if ($a) { $a.GpuDed + $a.GpuShared } else { $null }
    }
    $results.Add($row)
    '{0,-28} engine {1,6:N1} MB avg {2,6:N1} peak  cpu {3,5:N2}%  dec {4,4:N0}%  fps {5}{6}' -f $name, $row.RamAvg, $row.RamPeak, $row.Cpu, $row.Decode, $row.Fps,
        $(if ($a) { '  | app {0} procs {1:N1} MB avg {2:N1} peak cpu {3:N2}%' -f $appIds.Count, $a.RamAvg, $a.RamPeak, $a.Cpu } else { '' })
}

# Video facts from Windows' own media properties.
$shell = New-Object -ComObject Shell.Application
function Get-VideoInfo([System.IO.FileInfo]$f) {
    $i = $shell.Namespace($f.DirectoryName).ParseName($f.Name)
    $fps = $i.ExtendedProperty('System.Video.FrameRate')
    $kbps = $i.ExtendedProperty('System.Video.EncodingBitrate')
    $dur = $i.ExtendedProperty('System.Media.Duration')
    $four = $i.ExtendedProperty('System.Video.FourCC')
    $codec = switch ($four) { 0x34363248 { 'H.264' } 0x31637661 { 'H.264' } 0x43564548 { 'HEVC' } 0x31766568 { 'HEVC' } 0x31307661 { 'AV1' } default { if ($four) { '0x{0:X}' -f $four } else { '?' } } }
    [pscustomobject]@{
        Category = $f.Directory.Name; Name = $f.BaseName; Res = '{0}x{1}' -f $i.ExtendedProperty('System.Video.FrameWidth'), $i.ExtendedProperty('System.Video.FrameHeight')
        Fps = if ($fps) { [math]::Round($fps / 1000, 2) } else { '?' }; Mbps = if ($kbps) { [math]::Round($kbps / 1e6, 1) } else { '?' }
        Secs = if ($dur) { [math]::Round($dur / 1e7, 1) } else { '?' }; SizeMB = [math]::Round($f.Length / 1MB, 1); Codec = $codec
    }
}
$info = $Videos | ForEach-Object { Get-VideoInfo $_ }
$info | Format-Table -AutoSize | Out-String -Width 200

# ---- run --------------------------------------------------------------------------------------
$args0 = @('--config', $cfg); if (-not $AllowPause) { $args0 += '--no-pause' }
$engine = Start-Process "$bin\newbg-engine.exe" -ArgumentList $args0 -RedirectStandardError $log -NoNewWindow -PassThru
for ($i = 0; $i -lt 50 -and -not (& $cli status 2>$null); $i++) { Start-Sleep -Milliseconds 200 }
$mons = (& $cli status | Select-String '^\s+\d \\\\').Count
"engine pid $($engine.Id), $mons screens, $Seconds s per scenario"

try {
    Run-Scenario 'Idle, nothing assigned' 'engine running, no wallpaper' { }
    foreach ($v in $Videos) {
        Run-Scenario "$($v.Directory.Name): $($v.BaseName)" 'same video on all screens (1 decoder)' { Invoke-Cli setwp --file $v.FullName --monitor '*' }
    }
    if ($Videos.Count -ge 2 -and $mons -ge 2) {
        $a = $Videos[0]; $b = $Videos[-1]
        Run-Scenario 'Two videos, two screens' "$($a.BaseName) + $($b.BaseName) (2 decoders)" { Invoke-Cli setwp --file $a.FullName --monitor 1; Invoke-Cli setwp --file $b.FullName --monitor 2 }
    }
    Run-Scenario 'App open' 'control panel window open, two videos playing' {
        Start-Process "$bin\newbg-app.exe" | Out-Null
        Start-Sleep -Seconds 6
    } -WithApp
    Run-Scenario 'App closed again' 'window closed, engine keeps playing' {
        $p = Get-Process newbg-app -ErrorAction SilentlyContinue
        if ($p) { [void]$p.CloseMainWindow(); $p.WaitForExit(10000) | Out-Null }
        Start-Sleep -Seconds 3
        $left = (Get-AppPids).Count
        "  app processes left after closing: $left"
        $script:appLeft = $left
    }
    Run-Scenario 'Paused (tray / newbg pause)' 'paused, video memory still held' { Invoke-Cli settings --release-after 15; Invoke-Cli pause }
    Run-Scenario 'Paused 20 s+' 'decoders and swapchains released' { Start-Sleep -Seconds 12 }
    Run-Scenario 'Resumed' 'rebuilt after release' { Invoke-Cli play }
}
finally {
    & $cli quit 2>$null | Out-Null
    $engine.WaitForExit(8000) | Out-Null
    Get-Process newbg-app -ErrorAction SilentlyContinue | Stop-Process -Force
}

# ---- report -----------------------------------------------------------------------------------
$gpu = (Get-CimInstance Win32_VideoController | Where-Object Name -match 'NVIDIA|Radeon RX|Arc' | Select-Object -First 1).Name
$cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim()
$f = { param($x, $d = 1) if ($null -eq $x) { '-' } else { "{0:N$d}" -f [double]$x } }
$md = @()
$md += '# newBG end-to-end benchmark'
$md += ''
$md += "Run $(Get-Date -Format 'yyyy-MM-dd HH:mm'), $cpuName, $gpu, $mons screens. $Seconds s per scenario after $Warmup s warm-up."
$md += "Engine started with $(if ($AllowPause) { 'default settings' } else { '`--no-pause` (covered screens keep decoding: worst case)' })."
$md += 'RAM is private working set (Task Manager''s Memory column). CPU is % of the whole machine. GPU load is the process''s share of the video decode engine.'
$md += ''
$md += '## Test videos'
$md += ''
$md += '| Category | Video | Resolution | Codec | FPS | Bitrate | Length | File |'
$md += '|---|---|---|---|---|---|---|---|'
foreach ($i in $info) { $md += "| $($i.Category) | $($i.Name) | $($i.Res) | $($i.Codec) | $($i.Fps) | $($i.Mbps) Mb/s | $($i.Secs) s | $($i.SizeMB) MB |" }
$md += ''
$md += '## Engine'
$md += ''
$md += '| Scenario | What | RAM avg | RAM peak | CPU | GPU mem | Decode load | Frames/s (all screens) |'
$md += '|---|---|---|---|---|---|---|---|'
foreach ($r in $results) { $md += "| $($r.Scenario) | $($r.Detail) | $(& $f $r.RamAvg) MB | $(& $f $r.RamPeak) MB | $(& $f $r.Cpu 2)% | $(& $f ($r.GpuDed + $r.GpuShared) 0) MB | $(& $f $r.Decode 0)% | $(& $f $r.Fps) |" }
$md += ''
$md += '## Control app (newbg-app + its WebView2 processes)'
$md += ''
$appRow = $results | Where-Object { $_.AppProcs -gt 0 } | Select-Object -First 1
if ($appRow) {
    $md += "| State | Processes | RAM avg | RAM peak | CPU | GPU mem |"
    $md += '|---|---|---|---|---|---|'
    $md += "| Window open | $($appRow.AppProcs) | $(& $f $appRow.AppRam) MB | $(& $f $appRow.AppRamPeak) MB | $(& $f $appRow.AppCpu 2)% | $(& $f $appRow.AppGpu 0) MB |"
    $md += "| Window closed | $script:appLeft | 0 MB | 0 MB | 0% | 0 MB |"
}
$md | Set-Content $Report -Encoding utf8
$results | Export-Csv (Join-Path $work 'results.csv') -NoTypeInformation
"report: $Report"
