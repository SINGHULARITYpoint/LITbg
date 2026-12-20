# newBG

4K motion wallpapers for Windows that barely touch your RAM.

newBG is a Rust rewrite of the ideas behind [Lively Wallpaper](https://github.com/rocksdanister/lively).
It has one goal: the smallest memory footprint of any animated wallpaper engine, without dropping frames at 4K.

> Status: pre-alpha. Phase 1 (engine core) works. See [docs/PLAN.md](docs/PLAN.md),
> [docs/PHASE0-RESULTS.md](docs/PHASE0-RESULTS.md) and [docs/PHASE1-RESULTS.md](docs/PHASE1-RESULTS.md).

## Try it

```powershell
cargo build --release
.\target\release\newbg-app.exe        # the app: starts the engine, pick videos per screen, settings
```

Three programs, all in `target\release`:

| Program | What it is | RAM |
|---|---|---|
| `newbg-engine.exe` (0.4 MB) | Always-on engine. Tray icon: right-click to pause or exit. | ~14 MB playing 4K on two screens, ~2 MB paused |
| `newbg-app.exe` (4.5 MB) | Tauri control panel. Only runs while its window is open. | ~85 MB while open (WebView2), 0 MB once closed |
| `newbg.exe` (0.3 MB) | Command line, same command names as Lively's CLI | runs and exits |

```powershell
newbg start                                        # start the engine
newbg import-lively                                # copy Lively's current video wallpapers and layout
newbg setwp --file C:\clips\rain.mp4 --monitor 2   # one screen (1, 2, \\.\DISPLAY2) or * for all
newbg closewp --monitor 2
newbg pause | newbg play | newbg status | newbg quit
newbg settings --pause-on-battery true --release-after 30
```

Settings live in `%APPDATA%\newBG\config.json`, videos added through the app or imported from Lively in
`%APPDATA%\newBG\library`. Engine debug flags: `--config PATH`, `--video FILE`, `--no-pause`, `--no-trim`,
`--no-tray`, `--duration SECS`, `--list`, `--autostart on|off`.

## How it stays light

- **Video never touches system RAM.** Frames are decoded by the GPU (Media Foundation + D3D11VA / NVDEC / AMD VCN / Intel QSV)
  and presented straight to a DirectComposition swap chain behind the desktop icons. There is no CPU copy and no full player process.
- **One small resident process.** The always-on engine is a single native Rust binary with no runtime, no GC, and no browser.
- **The UI is not resident.** The Tauri control panel only runs while you have it open, and the engine keeps running when you close it.
- **Pausing frees resources.** When a fullscreen app or game is running, or on battery, or when the wallpaper is hidden, the engine stops decoding.
  Long pauses release the decoder.
- **Web wallpapers are opt-in.** HTML wallpapers run in WebView2 and cost more RAM by nature. Lively's HTML library still works, but video is the fast path.

## Phase 0 numbers (RTX 4070 Laptop, 4K monitor)

| Metric | Lively 2026.2.8 | newBG |
|---|---|---|
| RAM, private working set (Task Manager "Memory") | 243 MB avg for 2 screens (~120 MB per screen) | 14-21 MB avg per screen (H.264, HEVC, AV1, 4K60) |
| CPU while playing 4K | 0.22% | 0.00% |
| RAM / CPU while covered by a fullscreen or maximized app | keeps decoding | 1.4 MB / 0% |
| Dropped frames | n/a | 0 |

## License

GPL-3.0-or-later. newBG is derived from Lively Wallpaper, which is GPL-3.0. See [LICENSE](LICENSE).
