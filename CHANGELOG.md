# Changelog

All notable changes to LITbg. Versions follow [Semantic Versioning](https://semver.org); before 1.0, anything can change.

## [Unreleased]

## [0.2.0] - 2026-12-23

### Added
- HTML, picture/GIF and web-address wallpapers (Windows), drawn by a new helper `litbg-web.exe` that the engine runs only while one is on screen (about 50 MB per screen; the video engine is unchanged). Add them from the app (Add files, Add HTML folder, Add web address) or with `litbg setwp`.
- Lively import now brings over web, URL, GIF and picture wallpapers (without Lively's customize sliders).
- The status line and the app show the web view's memory next to the engine's.
- Translucent taskbar (Windows 10 and 11): `litbg taskbar clear|solid|acrylic|off [--tint AARRGGBB] [--line show|hide]`, or the picker in the app. A small DLL (`litbg_tap.dll`) is loaded into Explorer and swaps the taskbar's background, so no separate program runs. Off by default; it puts the taskbar back on exit and re-applies itself after Explorer restarts. `--maximized same|off|clear|solid|acrylic` gives a different look while a maximized window is in front. Set `LITBG_NO_TAP=1` to disable it entirely. See docs/TASKBAR.md.

## [0.1.1] - 2026-12-21

### Added
- Windows installer (Inno Setup, per-user, no admin): Start menu entry, optional desktop shortcut, optional `litbg` on PATH, stops the engine before upgrading or uninstalling, and removes the start-with-Windows entry on uninstall. Built by the release workflow.
- Linux: wallpapers draw behind the desktop on Wayland compositors with `wlr-layer-shell` (Sway, Hyprland, KDE), tested in CI in a headless Sway.

## [0.1.0] - 2026-12-20

First pre-alpha release. Windows only; Linux and macOS are planned (docs/PLATFORMS.md).

First public version, planned as 0.1.0.

### Added
- GPU video wallpapers on any number of screens: Media Foundation hardware decode, zero-copy presentation through
  DirectComposition behind the desktop icons, including the Windows 11 24H2+ desktop layout.
- Pause rules: covered by a maximized window, battery, locked PC, display off. The decoder is released after a pause
  (20 seconds by default) and rebuilt on resume.
- `litbg` command line: `start`, `status`, `setwp`, `closewp`, `pause`, `play`, `settings`, `import-lively`, `reload`, `quit`.
- Tauri 2 control panel `litbg-app`: screens, library, add videos, Lively import, pause, settings, start with Windows.
  It exits fully when its window closes.
- Import of video wallpapers and the screen layout from Lively Wallpaper, including preview images.
- Tray icon, start with Windows, recovery after Explorer restarts and display changes.
- End-to-end benchmark `bench/e2e.ps1`; results in `docs/BENCH-E2E.md`.
- Benchmark charts (LITbg vs Lively vs frame-rust, nine 4K videos, per-state cost) in `docs/BENCHMARKS.md`; `bench/make-charts.ps1` redraws them from `docs/data/benchmarks.json`.

### Changed
- Renamed from the working title "newBG" to LITbg. Settings in `%APPDATA%\newBG` and the old startup entry are carried over.
- The engine trims its own working set once a second while playing. Long and high-bitrate videos had grown to 35-80 MB
  between loops; they now average 10-24 MB with no change in frame rate or CPU.
