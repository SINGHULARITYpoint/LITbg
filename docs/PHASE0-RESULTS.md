# Phase 0 results

Machine: RTX 4070 Laptop GPU (driver 32.0.16.2101) + Radeon 610M, Windows 11 build 26300 (24H2+ desktop layout).
Wallpaper on the 3840x2160 primary monitor, which is driven by the RTX 4070. Each run is 45 s, sampled once a second
with `bench/trace.ps1`. "RAM" is the private working set, the number Task Manager shows in its Memory column.

## newBG vs Lively

| | RAM avg | RAM peak | CPU | Dropped frames |
|---|---|---|---|---|
| **Lively 2026.2.8** (Lively + 2× mpv + watchdog, 4K H.264 wallpaper) | 243 MB | 328 MB | 0.22% | n/a |
| **newBG**, 4K30 H.264 (same clip Lively plays) | 20.6 MB | 167 MB (startup) | 0.00% | 0 |
| **newBG**, 4K30 HEVC | 14.2 MB | 71 MB | 0.00% | 0 |
| **newBG**, 4K60 HEVC | 17.9 MB | 76 MB | 0.00% | 0 |
| **newBG**, 4K30 AV1 | 14.2 MB | 120 MB (startup) | 0.00% | 0 |
| **newBG**, paused (fullscreen/maximized app covers the monitor) | 1.4 MB | 1.6 MB | 0.00% | n/a |

Lively ran two mpv instances because it had the wallpaper on both monitors. newBG covered one monitor in this test,
so per monitor Lively costs about 120 MB against newBG's 14-21 MB.

## What made the difference

1. **Video-only source reader.** Media Foundation's source reader with only the video stream selected, hardware
   transforms on, and the D3D11 device manager attached. No audio decoder is created. The Media Engine backend
   (`--backend engine`) averaged 120 MB on the same clip.
2. **Zero-copy present.** The decoder's NV12 surface goes through `ID3D11VideoProcessor` straight into the
   DirectComposition swap chain back buffer. No RGB intermediate, no CPU readback.
3. **Loop by seeking.** The decoder stays alive across loops instead of being re-created.
4. **Working-set trim plus low memory priority.** The NVIDIA driver touches about 100-150 MB of pages while the decoder
   starts or after a seek, and never touches them again. Trimming 1-2 s after those events cuts the average from 58-118 MB
   down to 14-21 MB with no frame drops. `--no-trim` turns it off for comparison.
5. **Stop decoding when covered.** While a maximized or fullscreen window covers the monitor, nothing is decoded.

## Known limits / next steps

- Commit charge (reserved, not resident) stays at about 170-350 MB. That is the NVIDIA driver's backing for the decoder
  surface pool, which sits in VRAM (about 200 MB dedicated). Phase 1 can test a smaller decoder pool and the Radeon iGPU
  for monitors it drives.
- RAM peaks come from the first 1-2 s after start and after each seek, before the trim runs.
- Visual check of the 24H2 placement still needs a person to look at the desktop (see the README run command).
- Phase 0 handles one monitor, one video, and no resize. Multi-monitor, hot-plug and DPI changes come in Phase 1.
