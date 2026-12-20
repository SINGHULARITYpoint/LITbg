# Phase 1 results: engine core

Budget: under 50 MB RAM (private working set, Task Manager's "Memory" column).

## What's in

- **Multi-monitor with a shared decoder.** Monitors that show the same video on the same GPU share one decoder.
  Each monitor gets its own DirectComposition surface and video processor, sized to that monitor.
- **Lively import.** `--import-lively` reads Lively's `WallpaperLayout.json` and `LivelyInfo.json` (including the
  Microsoft Store's virtualized data folder) and copies the video files into `%APPDATA%\newBG\library`, so the
  setup survives uninstalling Lively. HTML wallpapers are skipped for now (Phase 4).
- **Pause rules.** Per monitor: a fullscreen or maximized window on that monitor stops presenting there, and a
  decoder stops when all its monitors are hidden. Global: session lock, display off, battery (opt-in), tray pause.
  After 20 s paused (`release_after_secs`) decoders and surfaces are released entirely.
- **Recovery.** Explorer restarts (TaskbarCreated / surface destroyed) and display changes rebuild every surface.
  Errors during playback trigger a rebuild, and a failed build is retried up to 5 times.
- **Tray and autostart.** Tray icon with Pause/Resume and Exit. `--autostart on|off` writes the HKCU Run key.
  Single instance per session. No console window in release builds.

## Numbers (RTX 4070 Laptop, 3840x2160 + 2560x1440, Kame House 4K30 H.264 imported from Lively)

| Scenario | RAM avg | RAM peak | CPU |
|---|---|---|---|
| Both monitors playing, one shared decoder | **14.2 MB** | 131 MB (1 s, at each loop) | 0.16% |
| Primary covered by a maximized window, second monitor playing | **12.3 MB** | 131 MB (1 s, at each loop) | 0.01% |
| All assigned monitors covered | **1.6 MB** | 1.6 MB | 0% |
| Lively on the same two monitors (for reference) | 243 MB | 328 MB | 0.22% |
| frame-rust v2.3.1 on the same two monitors (for reference) | 314-332 MB | 388-406 MB | 0.05-0.13% |

## Not yet verified

- An actual Explorer restart and a display hot-plug (the code paths exist but weren't triggered in testing).
- Resuming after the pause release (the 20 s release ran only in the "never started" case).
- Visual placement on the desktop still needs a person to look.
- The loop-time RAM peak (about 1 s before the trim runs) could be shortened by trimming sooner.
