# Changelog

All notable changes to LITbg. Versions follow [Semantic Versioning](https://semver.org); before 1.0, anything can change.

## [Unreleased]

### Added
- Linux: pictures and GIFs (PNG, JPEG, GIF, WebP, BMP), drawn by the engine itself, and HTML and web-address wallpapers (needs `gtk-layer-shell`).
- Linux: the wallpaper pauses while a window is maximized or full screen, while the screen is locked or off, and (if you turn that on) on battery. Hyprland and Sway only for the window, lock and screen-off rules; Sway does not say when it is locked. When nobody can see a screen for a while, its decoder and graphics memory are released.
- Linux: start when you sign in, in the app or with `litbg-engine --autostart on`.
- Linux: screens can come and go while the engine runs.

### Changed
- Linux: frames stay on the graphics card from the decoder to the screen when the card has Vulkan video decoding. The same 4K video on two screens went from about 148% of one core to about 1-2%. Anything else still plays through the old path. `LITBG_NO_VULKAN=1` forces that path.
- `litbg quit` returns when the engine has really ended.
- The app hides the settings that only exist on Windows (taskbar, hotkeys, Lively import) on other systems.

### Fixed
- Linux (Hyprland): the live wallpaper comes back on top when the desktop's own wallpaper program starts later or restarts, for example with `omarchy restart shell` or at sign-in.
- Linux: the old wallpaper no longer flashes up when a new one takes over, clicks go through to the desktop underneath, and the engine ends when the desktop session does.
- The app looked for the library in the wrong folder on Linux when the engine was not running.

## [0.3.0] - 2026-12-23

### Added
- Playlists: wallpapers that change on a timer (10 seconds to 24 hours), in order or shuffled, on one screen or all. `litbg playlist`, or the Playlists page in the app.
- Next and previous wallpaper: in the tray, in the app, `litbg next` and `litbg prev`, and as hotkeys. Without a playlist they walk through the library.
- Setups: save what every screen shows under a name and switch to it later (`litbg setup`).
- Schedule: load setups at set times of day, or with the system's light and dark theme (`litbg schedule`).
- App rules: load a setup, or pause, while a program runs; everything goes back when it closes (`litbg rule`).
- Hotkeys for pause, next and previous (Windows; off until you set them). `litbg status` and the app say when another program already uses one.
- The app has pages now: Wallpapers, Playlists, Schedule, App rules and Settings.

### Changed
- Changing a wallpaper only touches the screen it is for, and the old wallpaper stays until the new one has its first picture (Windows and Linux).
- Pictures (JPEG, PNG, BMP) are drawn by the engine itself on Windows instead of a web view. GIF, WebP and AVIF still use the web view.
- A wallpaper that can't be played is skipped after three tries, and `litbg status` says why.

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
