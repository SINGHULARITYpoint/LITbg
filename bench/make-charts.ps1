<#
.SYNOPSIS
  Draws the benchmark charts (SVG) from docs/data/benchmarks.json into docs/charts/.
  No dependencies: the SVGs are written by hand-rolled templates so they render on GitHub as they are.

.EXAMPLE
  .\bench\make-charts.ps1
#>
$root = Resolve-Path "$PSScriptRoot\.."
$data = Get-Content "$root\docs\data\benchmarks.json" -Raw | ConvertFrom-Json
$outDir = "$root\docs\charts"
New-Item -ItemType Directory -Force $outDir | Out-Null
$inv = [Globalization.CultureInfo]::InvariantCulture

# Palette from the brand art. The dark panel keeps the charts readable on GitHub's light and dark themes.
$bg = '#14102e'; $panel = '#1c1740'; $grid = '#322c63'; $text = '#f1eefc'; $muted = '#a39fc4'
$orange = '#e8571b'; $teal = '#19b3b8'; $lav = '#8a85b8'; $lav2 = '#5f5a96'; $yellow = '#f5b942'

function N($v, $d = 1) { [string]::Format($inv, "{0:N$d}", [double]$v) }
function F($v) { [string]::Format($inv, '{0:0.##}', [double]$v) }
function Esc($s) { [Security.SecurityElement]::Escape($s) }

function Svg-Open($w, $h, $title, $subtitle, $desc) {
    @"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 $w $h" width="$w" height="$h" role="img" aria-labelledby="t d" font-family="Segoe UI, system-ui, -apple-system, Helvetica, Arial, sans-serif">
<title id="t">$(Esc $title)</title><desc id="d">$(Esc $desc)</desc>
<rect width="$w" height="$h" rx="16" fill="$bg"/>
<rect x="1" y="1" width="$($w - 2)" height="$($h - 2)" rx="15" fill="none" stroke="$grid" stroke-width="2"/>
<text x="32" y="46" fill="$text" font-size="22" font-weight="700">$(Esc $title)</text>
<text x="32" y="70" fill="$muted" font-size="14">$(Esc $subtitle)</text>
"@
}

# Horizontal bar chart with an axis, optional budget line, peak markers and a clipped-bar marker.
function Bar-Chart($file, $title, $subtitle, $desc, $rows, $axisMax, $unit, $budget, $labelWidth, $legend) {
    $w = 1000; $rowH = 50; $top = 104; $left = 32 + $labelWidth; $right = 150
    $plot = $w - $left - $right
    $h = $top + $rows.Count * $rowH + 74
    $s = New-Object System.Text.StringBuilder
    [void]$s.AppendLine((Svg-Open $w $h $title $subtitle $desc))
    $ticks = 5
    for ($i = 0; $i -le $ticks; $i++) {
        $v = $axisMax * $i / $ticks; $x = $left + $plot * $i / $ticks
        [void]$s.AppendLine("<line x1=""$(F $x)"" y1=""$($top - 14)"" x2=""$(F $x)"" y2=""$($top + $rows.Count * $rowH)"" stroke=""$grid"" stroke-width=""1""/>")
        [void]$s.AppendLine("<text x=""$(F $x)"" y=""$($top + $rows.Count * $rowH + 22)"" fill=""$muted"" font-size=""12"" text-anchor=""middle"">$(F $v) $unit</text>")
    }
    if ($budget) {
        $bx = $left + $plot * $budget / $axisMax
        [void]$s.AppendLine("<line x1=""$(F $bx)"" y1=""$($top - 14)"" x2=""$(F $bx)"" y2=""$($top + $rows.Count * $rowH)"" stroke=""$yellow"" stroke-width=""2"" stroke-dasharray=""6 5""/>")
        [void]$s.AppendLine("<text x=""$(F ($bx + 6))"" y=""$($top - 18)"" fill=""$yellow"" font-size=""12"" font-weight=""600"">$budget $unit budget</text>")
    }
    $y = $top
    foreach ($r in $rows) {
        $color = if ($r.color) { $r.color } else { $lav }
        $clip = $r.avg -gt $axisMax
        $bw = $plot * [math]::Min($r.avg, $axisMax) / $axisMax
        $by = $y + 8
        [void]$s.AppendLine("<text x=""$($left - 14)"" y=""$($y + 22)"" fill=""$text"" font-size=""14"" font-weight=""600"" text-anchor=""end"">$(Esc $r.name)</text>")
        if ($r.sub) { [void]$s.AppendLine("<text x=""$($left - 14)"" y=""$($y + 39)"" fill=""$muted"" font-size=""11"" text-anchor=""end"">$(Esc $r.sub)</text>") }
        [void]$s.AppendLine("<rect x=""$left"" y=""$by"" width=""$(F $bw)"" height=""26"" rx=""5"" fill=""$color""/>")
        if ($r.app) {  # stacked second segment
            $aw = $plot * [math]::Min($r.app, $axisMax - $r.avg) / $axisMax
            [void]$s.AppendLine("<rect x=""$(F ($left + $bw))"" y=""$by"" width=""$(F $aw)"" height=""26"" rx=""5"" fill=""$lav""/>")
            $bw += $aw
        }
        if ($clip) {
            $cx = $left + $bw - 16
            [void]$s.AppendLine("<path d=""M$(F $cx),$($by) l8,13 l-8,13 l8,0 l8,-13 l-8,-13 z"" fill=""$bg""/>")
        }
        if ($null -ne $r.peak -and -not $r.app) {
            $px = $left + $plot * [math]::Min($r.peak, $axisMax) / $axisMax
            if ($r.peak -gt $axisMax) {
                [void]$s.AppendLine("<path d=""M$(F ($px - 10)),$($by + 2) l10,11 l-10,11"" fill=""none"" stroke=""$text"" stroke-width=""2.5"" stroke-linecap=""round"" stroke-linejoin=""round""/>")
            } else {
                [void]$s.AppendLine("<line x1=""$(F $px)"" y1=""$($by - 2)"" x2=""$(F $px)"" y2=""$($by + 28)"" stroke=""$text"" stroke-width=""3"" stroke-linecap=""round""/>")
            }
        }
        $lx = $left + $bw + 12
        if ($r.peak -and -not $r.app -and ($left + $plot * [math]::Min($r.peak, $axisMax) / $axisMax) + 12 -gt $lx) { $lx = $left + $plot * [math]::Min($r.peak, $axisMax) / $axisMax + 12 }
        [void]$s.AppendLine("<text x=""$(F $lx)"" y=""$($by + 19)"" fill=""$text"" font-size=""14"" font-weight=""700"">$(Esc $r.label)</text>")
        $y += $rowH
    }
    if ($legend) { [void]$s.AppendLine("<text x=""32"" y=""$($h - 18)"" fill=""$muted"" font-size=""12"">$(Esc $legend)</text>") }
    [void]$s.AppendLine('</svg>')
    $s.ToString() | Set-Content "$outDir\$file" -Encoding utf8
    "wrote $file"
}

# 1. Head-to-head
$c = $data.comparison.rows
$lit = $c | Where-Object name -eq 'LITbg'; $liv = $c | Where-Object name -like 'Lively*'; $fr = $c | Where-Object name -like 'frame-rust*'
$rows = @(
    @{ name = 'LITbg'; sub = "peak $(N $lit.peak 0) MB, CPU $(N $lit.cpu 2)%"; avg = $lit.avg; peak = $lit.peak; color = $orange; label = "$(N $lit.avg) MB" }
    @{ name = 'Lively Wallpaper'; sub = "peak $(N $liv.peak 0) MB, CPU $(N $liv.cpu 2)%"; avg = $liv.avg; peak = $liv.peak; color = $lav; label = "$(N $liv.avg 0) MB  ($(N ($liv.avg / $lit.avg) 0)x more)" }
    @{ name = 'frame-rust'; sub = "peak $($fr.peak_range[0])-$($fr.peak_range[1]) MB, CPU $($fr.cpu_range[0])-$($fr.cpu_range[1])%"; avg = $fr.avg; peak = $fr.peak; color = $lav2; label = "$($fr.avg_range[0])-$($fr.avg_range[1]) MB  ($(N ($fr.avg / $lit.avg) 0)x more)" }
)
Bar-Chart 'ram-comparison.svg' 'RAM to play 4K video on two screens' 'Private working set, lower is better. Same 4K30 H.264 clip on a 4K and a 1440p screen. White tick = peak.' 'Bar chart: LITbg uses 14 MB, Lively Wallpaper 243 MB and frame-rust about 323 MB.' $rows 450 'MB' $null 190 'Machine: Ryzen 9 7940HX, RTX 4070 Laptop, Windows 11. Each program measured once for 45 s. See docs/BENCHMARKS.md.'

# 2. LITbg across videos
$rows = foreach ($r in $data.e2e.rows) {
    $col = if ($r.name -like 'Two different*') { $teal } else { $orange }
    @{ name = $r.name; avg = $r.avg; peak = $r.peak; color = $col; label = "$(N $r.avg) MB" }
}
Bar-Chart 'ram-by-video.svg' 'LITbg RAM across nine real 4K wallpapers' 'Average private working set, both screens, with "pause when covered" off. White tick = peak (an arrow means it goes off the chart).' 'Bar chart of LITbg average RAM for ten scenarios, all between 9.6 and 24.5 MB, under a 50 MB budget.' $rows 60 'MB' $data.e2e.budget 330 'Peaks happen for about a second when a video opens or loops. Lively used 243 MB on a comparable setup.'

# 3. Cost at each moment
$rows = foreach ($r in $data.states.rows) {
    $total = $r.engine + $r.app
    $lbl = if ($r.app -gt 0) { "$(N $total 0) MB  ($(N $r.engine 0) engine + $(N $r.app 0) app)" } else { "$(N $r.engine) MB" }
    @{ name = $r.name; avg = $r.engine; app = $(if ($r.app -gt 0) { $r.app } else { $null }); color = $orange; label = $lbl }
}
$rows = @($rows) + @(@{ name = $data.states.lively.name; sub = 'for scale'; avg = $data.states.lively.total; color = $lav; label = "$($data.states.lively.total) MB" })
Bar-Chart 'ram-by-state.svg' 'What LITbg costs at each moment' 'Private working set with two different 4K videos on two screens. Orange = the engine, purple = the control app while its window is open.' 'Bar chart: LITbg engine 22 MB playing, about 100 MB with the app window open, 3 MB paused, 2 MB when memory is released, against Lively at 243 MB.' $rows 260 'MB' $null 270 'Close the app window and its web view exits completely: 7 processes, 0 MB.'
