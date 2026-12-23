<#
.SYNOPSIS
  Changes the wallpaper many times on the real desktop and checks from the screen itself that
  nothing but the old or the new wallpaper is ever visible.

.DESCRIPTION
  Starts its own engine with a throwaway config, so no other LITbg engine may be running. It minimizes
  all windows for about a minute (the desktop has to be visible) and brings them back afterwards.
  Leave mouse and keyboard alone while it runs. The screens must be on and unlocked: on a dark or
  locked screen there is nothing to see, so it stops at once.

  1. A red and a blue video take turns on all screens: every sample must be red or blue.
  2. The first screen keeps changing while the others play on: their frame rate must hold.
  3. Memory afterwards must be back where it was, and Next pressed ten times quickly must end right.
  4. A red and a blue picture: drawn without the web view, and the engine's memory with them.

.EXAMPLE
  .\bench\switch.ps1 -Changes 50
#>
param(
    [int]$Changes = 50,
    [string]$Bin = "$PSScriptRoot\..\target\release",
    [string]$Clips = "$PSScriptRoot\..\samples\switch"   # red.mp4, blue.mp4, red.png, blue.png; made with ffmpeg if missing
)
$ErrorActionPreference = 'Stop'
$cli = "$Bin\litbg.exe"
if (Get-Process litbg-engine -ErrorAction SilentlyContinue) { throw 'a LITbg engine is already running: exit it from its tray icon first' }
New-Item -ItemType Directory -Force $Clips | Out-Null
$Clips = (Resolve-Path $Clips).Path
foreach ($c in 'red', 'blue') {
    if (-not (Test-Path "$Clips\$c.mp4")) { ffmpeg -loglevel error -y -f lavfi -i "color=${c}:size=3840x2160:rate=60" -t 8 -pix_fmt yuv420p -c:v libx264 "$Clips\$c.mp4" }
    if (-not (Test-Path "$Clips\$c.png")) { ffmpeg -loglevel error -y -f lavfi -i "color=${c}:size=3840x2160" -frames:v 1 "$Clips\$c.png" }
}
$work = Join-Path ([IO.Path]::GetTempPath()) "litbg-switch-$PID"
New-Item -ItemType Directory -Force $work | Out-Null
'{ "wallpapers": [] }' | Set-Content "$work\config.json"

Add-Type @'
using System; using System.Collections.Generic; using System.Diagnostics; using System.Runtime.InteropServices;
public static class Eye {
    [DllImport("user32.dll")] static extern IntPtr SetProcessDpiAwarenessContext(IntPtr c);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h, IntPtr dc);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);
    [DllImport("user32.dll")] static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr r, Proc p, IntPtr d);
    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);
    // Keeps the screens on (until this program ends), or lets them turn off again.
    public static void StayAwake(bool on) { SetThreadExecutionState(on ? 0x80000003 : 0x80000000); }
    delegate bool Proc(IntPtr m, IntPtr dc, ref RECT r, IntPtr d);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public static List<RECT> Screens = new List<RECT>();
    public static void Open() {
        SetThreadDpiAwarenessContext((IntPtr)(-4)); Screens.Clear();
        EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, delegate(IntPtr m, IntPtr dc, ref RECT r, IntPtr d) { Screens.Add(r); return true; }, IntPtr.Zero);
    }
    // Looks at a few spots, because an icon or a widget may sit on one of them.
    public static string Look(IntPtr dc, RECT r) {
        int red = 0, blue = 0; string last = "";
        foreach (var f in new[] { 0.45, 0.55, 0.65 }) {
            uint c = GetPixel(dc, r.L + (int)((r.R - r.L) * f), r.T + (int)((r.B - r.T) * 0.6));
            uint R = c & 255, G = (c >> 8) & 255, B = (c >> 16) & 255; last = "rgb(" + R + "," + G + "," + B + ")";
            if (R > 170 && B < 90) red++; else if (B > 170 && R < 90) blue++;
        }
        return red >= 2 ? "red" : blue >= 2 ? "blue" : last;
    }
    // Watches every screen for some time. Returns what was seen, "screen:colour" -> samples.
    public static Dictionary<string, int> Watch(int ms) {
        SetThreadDpiAwarenessContext((IntPtr)(-4));
        var seen = new Dictionary<string, int>(); var t = Stopwatch.StartNew(); var dc = GetDC(IntPtr.Zero);
        while (t.ElapsedMilliseconds < ms) for (int i = 0; i < Screens.Count; i++) {
            var k = (i + 1) + ":" + Look(dc, Screens[i]); int n; seen.TryGetValue(k, out n); seen[k] = n + 1;
        }
        ReleaseDC(IntPtr.Zero, dc); return seen;
    }
    public static string Now(int screen) {
        SetThreadDpiAwarenessContext((IntPtr)(-4)); var dc = GetDC(IntPtr.Zero); var s = Look(dc, Screens[screen]); ReleaseDC(IntPtr.Zero, dc); return s;
    }
}
'@
[Eye]::Open()

function Lit { $out = & $cli @args 2>&1; if ($LASTEXITCODE) { throw "litbg $($args -join ' '): $out" }; $out }
function Ram { [math]::Round((Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($engine.Id)").WorkingSetPrivate / 1MB, 1) }
$fails = 0
function Check([bool]$ok, [string]$what) { if ($ok) { "ok:   $what" } else { "FAIL: $what"; $script:fails++ } }

$engine = Start-Process "$Bin\litbg-engine.exe" "--config `"$work\config.json`" --no-pause --no-tray" -PassThru -RedirectStandardError "$work\engine.log" -WindowStyle Hidden
$shell = New-Object -ComObject Shell.Application
try {
    [Eye]::StayAwake($true)
    foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; & $cli status *> $null; if (-not $LASTEXITCODE) { break } }
    $shell.MinimizeAll(); Start-Sleep 1
    $screens = [Eye]::Screens.Count

    Lit setwp --file "$Clips\red.mp4" | Out-Null; Start-Sleep 4
    foreach ($s in 0..($screens - 1)) {
        $see = [Eye]::Now($s)
        if ($see -ne 'red') { throw "screen $($s + 1) shows $see instead of the red test video: it is off, locked or covered, or the engine draws nothing. Nothing was tested." }
    }
    $before = Ram
    Lit playlist new Two "$Clips\red.mp4" "$Clips\blue.mp4" --every 1h | Out-Null
    Lit playlist play Two | Out-Null; Start-Sleep 1

    $odd = @{}; $samples = 0; $late = 0; $peak = 0; $want = 'red'
    foreach ($i in 1..$Changes) {
        $want = if ($want -eq 'red') { 'blue' } else { 'red' }
        Lit next | Out-Null
        foreach ($e in [Eye]::Watch(450).GetEnumerator()) {
            $samples += $e.Value
            if ($e.Key -notmatch ':(red|blue)$') { $odd[$e.Key] += $e.Value }
        }
        foreach ($s in 0..($screens - 1)) { if ([Eye]::Now($s) -ne $want) { $late++ } }
        $peak = [math]::Max($peak, (Ram))
    }
    Check ($odd.Count -eq 0) "$Changes changes on $screens screens, $samples samples, only the old or the new wallpaper$(if ($odd.Count) { ': ' + (($odd.GetEnumerator() | ForEach-Object { "$($_.Key) x$($_.Value)" }) -join ', ') })"
    Check ($late -eq 0) "the new wallpaper was up within half a second ($late late)"

    1..9 | ForEach-Object { Lit next | Out-Null }
    $want = if ($want -eq 'red') { 'blue' } else { 'red' }
    Start-Sleep 2
    Check ([Eye]::Now(0) -eq $want) "nine quick presses end on $want"
    Start-Sleep 4
    $after = Ram
    Check ($after -lt $before + 8) "memory: $before MB before, $peak MB at most while changing, $after MB after"

    if ($screens -gt 1) {
        Lit playlist stop | Out-Null
        Lit setwp --file "$Clips\red.mp4" --monitor 1 | Out-Null
        Lit setwp --file "$Clips\blue.mp4" --monitor 2 | Out-Null
        Lit playlist play Two --monitor 1 | Out-Null
        $n = 0; $until = (Get-Date).AddSeconds(21)
        while ((Get-Date) -lt $until) { Lit next --monitor 1 | Out-Null; $n++; Start-Sleep -Milliseconds 900 }
        $rate = Get-Content "$work\engine.log" | Select-String 'presents/s=\s*([\d.]+)' | Select-Object -Last 1 | ForEach-Object { [double]$_.Matches[0].Groups[1].Value }
        Check ($rate -ge 60 * $screens * 0.93) "$n changes on screen 1 while screen 2 plays: $rate of $(60 * $screens) frames a second"
    }

    Lit playlist stop | Out-Null
    Lit playlist new Pictures "$Clips\red.png" "$Clips\blue.png" --every 1h | Out-Null
    Lit setwp --file "$Clips\red.png" | Out-Null; Lit playlist play Pictures | Out-Null; Start-Sleep 2
    $odd = @{}; $want = 'red'
    foreach ($i in 1..10) {
        $want = if ($want -eq 'red') { 'blue' } else { 'red' }
        Lit next | Out-Null
        foreach ($e in [Eye]::Watch(500).GetEnumerator()) { if ($e.Key -notmatch ':(red|blue)$') { $odd[$e.Key] += $e.Value } }
    }
    Check ($odd.Count -eq 0 -and [Eye]::Now(0) -eq $want) "10 changes between pictures$(if ($odd.Count) { ': saw ' + ($odd.Keys -join ', ') })"
    Start-Sleep 5
    Check (-not (Get-Process litbg-web -ErrorAction SilentlyContinue)) "pictures use no web view; the engine is at $(Ram) MB with them"
}
finally {
    [Eye]::StayAwake($false)
    $shell.UndoMinimizeALL()
    & $cli quit *> $null
    if (-not $engine.WaitForExit(5000)) { $engine.Kill() }
    Select-String -Path "$work\engine.log" -Pattern 'error|giving up|panic|could not' | Select-Object -First 10 | ForEach-Object { "engine: $($_.Line)" }
    Remove-Item -Recurse -Force $work
}
if ($fails) { "$fails check(s) failed"; exit 1 } else { 'all checks passed' }
