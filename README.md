# newBG

4K motion wallpapers for Windows that barely touch your RAM.

newBG is a Rust rewrite of the ideas behind [Lively Wallpaper](https://github.com/rocksdanister/lively).
It has one goal: the smallest memory footprint of any animated wallpaper engine, without dropping frames at 4K.

> Status: pre-alpha. Phase 1 (engine core) works. See [docs/PLAN.md](docs/PLAN.md),
> [docs/PHASE0-RESULTS.md](docs/PHASE0-RESULTS.md) and [docs/PHASE1-RESULTS.md](docs/PHASE1-RESULTS.md).

## Try it

```powershell
cargo build --release
.\target\release\newbg-engine.exe --import-lively     # copy your Lively video wallpapers and layout
.\target\release\newbg-engine.exe --list              # monitors and what each will play
.\target\release\newbg-engine.exe                     # run (tray icon: right-click to pause or exit)
.\target\release\newbg-engine.exe --autostart on      # start with Windows
```

Or play one file on every monitor: `newbg-engine.exe --video path\to\clip.mp4`.
Settings live in `%APPDATA%\newBG\config.json` (imported videos are copied to `%APPDATA%\newBG\library`).
Debug flags: `--config PATH`, `--no-pause`, `--no-trim`, `--no-tray`, `--duration SECS`.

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
