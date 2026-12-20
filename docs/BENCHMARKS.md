# Benchmarks

Everything we measured, in one place: how LITbg compares with Lively Wallpaper and frame-rust, how it behaves on nine
real 4K wallpapers, and what it costs at each moment (playing, app open, paused). The raw numbers behind every chart are in
[`data/benchmarks.json`](data/benchmarks.json), and `bench/make-charts.ps1` redraws the charts from that file.

**Test PC:** AMD Ryzen 9 7940HX, 15 GB RAM, NVIDIA GeForce RTX 4070 Laptop GPU (plus the Radeon iGPU), Windows 11 build 26300,
one 3840x2160 screen and one 2560x1440 screen.
**RAM** is private working set, the number in Task Manager's Memory column. **CPU** is a share of the whole machine.

## 1. Head to head

![RAM to play 4K video on two screens: LITbg 14.2 MB, Lively Wallpaper 243 MB, frame-rust 314 to 332 MB](charts/ram-comparison.svg)

| | RAM average | RAM peak | CPU | Source |
|---|---|---|---|---|
| **LITbg** | **14.2 MB** | 131 MB (about 1 s, at each loop, before the memory cap was added) | 0.16% | [Phase 1](PHASE1-RESULTS.md) |
| Lively Wallpaper 2026.2.8 | 243 MB | 328 MB | 0.22% | Phase 0 and Phase 1 |
| frame-rust 2.3.1 (`frame-tools run-video`) | 314 to 332 MB | 388 to 406 MB | 0.05 to 0.13% | Phase 1 |

Same 4K30 H.264 clip on both screens, 45 s each. LITbg uses about **17 times less RAM than Lively** and about **23 times less
than frame-rust**. CPU is low for all three, so the difference is memory, not speed.

How fair is this? Honest limits:

- Lively and frame-rust were each measured **once** on one PC. The gaps are large, but we haven't repeated them on other hardware.
- All three play the video at full frame rate. We did not measure image quality differences, and don't expect any.
- This compares **RAM**. LITbg's decoder surfaces live in GPU memory (about 250 to 460 MB of VRAM, see the table below).
  We did not measure the other two programs' VRAM, so we make no claim about it.
- frame-rust advertises 20 to 45 MB. We could not reproduce that with the build we downloaded. It may be tuned for other setups.

## 2. Nine real 4K wallpapers

![LITbg average RAM for nine 4K wallpapers and a two-video test, all between 9.6 and 24.5 MB](charts/ram-by-video.svg)

Cars, Marvel/DC and PS5 games; H.264 and HEVC; 30 and 60 fps; 7 to 20 Mb/s; 14 to 102 seconds long. The engine ran with
"pause when covered" **off**, so it decoded the whole 30 seconds, the worst case. Every average is under the 50 MB budget.
Full table, GPU memory and frame rates: [BENCH-E2E.md](BENCH-E2E.md).

The white ticks are short peaks. Two are above the budget for a moment (167 MB once, about 60 MB twice), when a video opens or loops.

## 3. What it costs at each moment

![LITbg RAM when playing, with the app open, paused, and released, against Lively](charts/ram-by-state.svg)

| State | Engine | Control app | Total |
|---|---|---|---|
| Playing two videos, app closed | 22.3 MB | none (0 processes) | **22.3 MB** |
| Playing, app window open | 20.0 MB | 79.9 MB (Tauri and its web view, 7 processes) | 99.9 MB |
| Paused | 3.4 MB | none | 3.4 MB |
| Paused for 20 s, memory released | 1.9 MB | none | 1.9 MB |
| Nothing assigned | 1.6 MB | none | 1.6 MB |
| Lively Wallpaper playing (for scale) | | | 243 MB |

The app window is the only thing that goes above 50 MB, and only while you have it open. Closing it frees everything.

## Why LITbg uses so much less

These are the design choices that account for the difference. The first four we measured on this PC in [Phase 0](PHASE0-RESULTS.md).

1. **One small native process.** The engine is a single 0.4 MB Rust binary with no runtime, no garbage collector and no browser.
   Lively keeps its main app, a watchdog and a separate mpv player process **per screen** running. Each of those has its own
   libraries, heap and decoder.
2. **The GPU does the work and the video never visits system RAM.** Media Foundation decodes on the GPU with D3D11, and a D3D11 video
   processor writes the frame straight into a DirectComposition swap chain behind the desktop icons. There is no copy of the
   frame in system memory and no rendering window of a web view or media player.
3. **Video only.** The source reader selects just the video stream, so no audio decoder is created. The Media Engine backend, which
   plays like a browser does, averaged 120 MB on the same clip.
4. **Trim what the driver leaves behind.** GPU drivers touch 100 to 150 MB of pages while a decoder starts or loops, then never use
   them again. LITbg trims its working set a moment after those events and once a second while playing (anything above 20 MB),
   and marks its memory as low priority. That took the average from 58 to 118 MB down to 14 to 21 MB with no dropped frames.
5. **Looping by seeking.** The decoder stays alive across loops, so there is no teardown and rebuild every 20 seconds.
6. **It stops when nobody can see it.** A maximized window or game over a screen, battery power, a locked PC or a switched-off display
   pause decoding. After 20 seconds paused, the decoder and surfaces are released and the engine falls to about 2 MB.
7. **The control app isn't resident.** It is a separate Tauri program that exits fully when you close the window.

For frame-rust we measured the numbers above but did not study its internals, so we don't claim to know why it uses more.

## Repeat it yourself

```powershell
.\bench\e2e.ps1 -Videos (Get-ChildItem .\clips\*.mp4)   # the nine-video test and the app/paused states
.\bench\make-charts.ps1                                  # redraw the charts from docs/data/benchmarks.json
```

## All results files

| File | What it has |
|---|---|
| [PHASE0-RESULTS.md](PHASE0-RESULTS.md) | First measurements: LITbg vs Lively on one monitor, by codec, and what each trick saved |
| [PHASE1-RESULTS.md](PHASE1-RESULTS.md) | Two screens, shared decoder, pause rules, and the Lively and frame-rust comparison |
| [BENCH-E2E.md](BENCH-E2E.md) | Nine videos, app open and closed, paused, resumed, and the numbers from before the memory cap |
| [data/benchmarks.json](data/benchmarks.json) | The numbers used for the charts above |
