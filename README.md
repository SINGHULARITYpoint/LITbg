# newBG

4K motion wallpapers for Windows that barely touch your RAM.

newBG is a Rust rewrite of the ideas behind [Lively Wallpaper](https://github.com/rocksdanister/lively).
It has one goal: the smallest memory footprint of any animated wallpaper engine, without dropping frames at 4K.

> Status: pre-alpha. Phase 0 (measurement spike) is in progress. See [docs/PLAN.md](docs/PLAN.md).

## How it stays light

- **Video never touches system RAM.** Frames are decoded by the GPU (Media Foundation + D3D11VA / NVDEC / AMD VCN / Intel QSV)
  and presented straight to a DirectComposition swap chain behind the desktop icons. There is no CPU copy and no full player process.
- **One small resident process.** The always-on engine is a single native Rust binary with no runtime, no GC, and no browser.
- **The UI is not resident.** The Tauri control panel only runs while you have it open, and the engine keeps running when you close it.
- **Pausing frees resources.** When a fullscreen app or game is running, or on battery, or when the wallpaper is hidden, the engine stops decoding.
  Long pauses release the decoder.
- **Web wallpapers are opt-in.** HTML wallpapers run in WebView2 and cost more RAM by nature. Lively's HTML library still works, but video is the fast path.

## Targets (to be verified in Phase 0)

| Metric | Lively 2026.2.8 (measured) | newBG target |
|---|---|---|
| Resident engine RAM (private working set) | ~183 MB core + 16 MB watchdog + ~178 MB mpv | < 30 MB total for a 4K video wallpaper |
| CPU while playing 4K60 HEVC/AV1 | TBD | < 1% (hardware decode) |
| CPU/GPU while paused | TBD | ~0% |

## License

GPL-3.0-or-later. newBG is derived from Lively Wallpaper, which is GPL-3.0. See [LICENSE](LICENSE).
