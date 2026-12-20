# LITbg plan

Goal: 4K motion wallpapers on Windows with the smallest possible RAM footprint and no dropped frames.
Open source (GPL-3.0) on GitHub once the engine is solid.

Baseline measured on the dev machine (RTX 4070 Laptop + Radeon 610M, 2560x1440, Windows 11):
Lively 2026.2.8 uses Lively.exe ~183 MB + Lively.Watchdog ~16 MB + mpv ~178 MB working set.

## What we learned from existing projects

| Project | What it is | Lesson for LITbg |
|---|---|---|
| [rocksdanister/lively](https://github.com/rocksdanister/lively) (C#, GPL-3.0) | The app we're replacing | Feature map, LivelyInfo.json library format, pause rules (AppRules.json). Its RAM goes to .NET runtimes plus a full mpv/WebView2 process per screen. |
| [frame-rust](https://sourceforge.net/projects/frame-rust/) (Rust, Windows) | Live wallpaper engine | Claims ~20-45 MB RAM. We measured v2.3.1 (`frame-tools run-video`) at 314-332 MB on two 4K screens, more than Lively, so the claim did not hold up on our hardware. |
| [VidPaper](https://raw.githubusercontent.com/Baraa-Melhem/vidpaper/main/README.md) (Rust + windows-rs) | Video wallpaper | Handles the Windows 11 24H2 change to the Progman/WorkerW layout. We need the same detection logic. |
| [ownself/wewa](https://github.com/ownself/wewa) (Rust) | Web page as wallpaper via WebView2 + WorkerW | Reference for the HTML path. |
| [hmerritt/aura](https://github.com/hmerritt/aura) (Rust) | Lightweight wallpaper manager | ~3 MB in image mode. Shows the floor for a resident Rust process. |
| [bowarc/lumin](https://awesome.ecosyste.ms/projects/github.com%2Fbowarc%2Flumin) (Rust) | Animated wallpaper manager | A separate `workerw_fetcher.exe` got flagged by antivirus. Keep WorkerW logic in-process and sign releases. |
| [Seelen UI](https://seelen.io/apps/seelen-ui) (Rust + Tauri) | Desktop shell with video wallpapers | Proves Tauri works for a Windows desktop customization UI. |
| [yangyus8/lwe](https://awesome.ecosyste.ms/projects/github.com%2Fyangyus8%2Flwe) (Tauri v2) | Wallpaper Engine browser for Linux | UI and library patterns for Tauri. |

Trend: the low-RAM projects share one design. A small native engine owns the desktop surface and decodes on the GPU,
and the heavy UI is a separate, on-demand process. Nobody wins on RAM by putting video inside a webview.

## Architecture

```
litbg-engine.exe   (always on, target < 30 MB)
  ├─ desktop host    WorkerW / Progman embedding incl. 24H2 layout, per-monitor surfaces
  ├─ video renderer  Media Foundation source reader → D3D11VA hardware decode →
  │                  DirectComposition swap chain (zero-copy, NV12/P010, HDR later)
  ├─ scheduler       pause on fullscreen/maximized, battery, lock, idle; AppRules.json compatible
  ├─ library         reads Lively's LivelyInfo.json folders, Settings.json, WallpaperLayout.json
  ├─ ipc             named pipe (JSON lines), used by the UI and CLI
  └─ tray            tiny Win32 tray icon (no webview)

litbg-web.exe      (optional, only when an HTML wallpaper is active) WebView2 host
litbg-ui           Tauri 2 control panel, launched on demand and exits when closed
litbg-cli          Lively-compatible commands (setwp, closewp, ...)
```

Crates: `windows` (Win32, D3D11, DXGI, DirectComposition, Media Foundation), `serde`/`serde_json`, `tracing`, Tauri 2 for the UI.
No ffmpeg or libmpv in the default build: the OS decoder is already on every Windows install and supports H.264/HEVC/VP9/AV1
where the GPU and codec extensions do. libmpv stays a possible fallback for odd formats.

## Phases

### Phase 0: prove the RAM claim (done, see PHASE0-RESULTS.md: 14-21 MB avg at 4K, 0% CPU)
One Rust binary that plays one 4K video behind the desktop icons on one monitor, decoding on the GPU,
plus a benchmark script that compares it against Lively on the same clips. Details in the Phase 0 proposal below.

### Phase 1: engine core (done, see PHASE1-RESULTS.md: 14 MB avg for two monitors)
Multi-monitor (span, duplicate, per-screen), DPI and hot-plug handling, the pause scheduler, tray icon,
Lively library and settings import, crash-safe restore of the original wallpaper, auto-start.

### Phase 2: IPC and CLI (done: named pipe + `litbg` CLI)
Named-pipe protocol, `litbg-cli` with Lively's command names so existing scripts keep working.

### Phase 3: Tauri control panel (done: `litbg-app`, exits fully on close; thumbnails for non-Lively videos still to do)
Library grid with thumbnails, per-monitor assignment, playback settings, import (drag and drop, zip, URL).
Must exit cleanly when closed so it costs 0 MB in the background.

### Phase 4: web and extras
WebView2 host for Lively's HTML wallpapers (property panel, audio-reactive data via WASAPI),
images and GIFs through the same GPU path, screensaver mode.

### Phase 5: open-source launch
Installer (MSIX or WiX) with signed binaries, CI on GitHub Actions, published benchmarks, docs, make the repo public.

Out of scope for now: Lively's ONNX depth effect, CefSharp/VLC/WMF players, the online gallery.

## Phase 0 proposal

**Deliverable:** `litbg-engine.exe --video <file> [--monitor N]` plus `bench/compare.ps1`.

1. Find the WorkerW/Progman target window, including the Windows 11 24H2 layout, and create a child window behind the icons.
2. Create a D3D11 device with video support and a DirectComposition flip-model swap chain sized to the monitor.
3. Decode with the Media Foundation source reader using the D3D11 device manager (hardware decode, frames stay in VRAM),
   loop the clip, and present frames on the video's timestamps.
4. Pause decoding when a fullscreen window covers the monitor, so we can measure idle cost from day one.
5. Restore the original wallpaper on exit or crash.
6. Benchmark: 4K60 HEVC, 4K60 AV1 and 4K H.264 clips. Record private working set, commit size, CPU %, GPU %, and dropped frames
   over 5 minutes for LITbg and for Lively on the same clip.

**Pass criteria:** under 30 MB private working set, under 1% CPU, no dropped frames at 4K60 on the RTX 4070.
If Media Foundation can't hit that for a codec, try a libmpv build in the same harness and pick the leaner one.
