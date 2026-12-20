# newBG end-to-end benchmark

Run 2026-12-20 10:33, AMD Ryzen 9 7940HX with Radeon Graphics, NVIDIA GeForce RTX 4070 Laptop GPU, 2 screens. 30 s per scenario after 6 s warm-up.
Engine started with `--no-pause` (covered screens keep decoding: worst case).
RAM is private working set (Task Manager's Memory column). CPU is % of the whole machine. GPU load is the process's share of the video decode engine.

## Test videos

| Category | Video | Resolution | Codec | FPS | Bitrate | Length | File |
|---|---|---|---|---|---|---|---|
| Cars | audi-rs6-hazard | 3840x2160 | H.264 | 60 | 12.9 Mb/s | 20.7 s | 33.1 MB |
| Cars | toyota-supra-at-neon-night-under-the-rain | 3840x2160 | H.264 | 30 | 16.2 Mb/s | 14.1 s | 27 MB |
| Cars | midnight-inferno-lamborghini | 3840x2160 | H.264 | 30 | 3.4 Mb/s | 102 s | 41.2 MB |
| Marvel-DC | batman-rain | 3840x2160 | HEVC | 60 | 7.6 Mb/s | 32.1 s | 29.1 MB |
| Marvel-DC | spider-man-black-logo | 3840x2160 | H.264 | 30 | 16.3 Mb/s | 19.3 s | 36.8 MB |
| Marvel-DC | batman-in-night-city | 3840x2160 | H.264 | 59.94 | 14.9 Mb/s | 20.8 s | 37.3 MB |
| PS5-Games | hunt-showdown-death-roots | 3840x2160 | H.264 | 30 | 20 Mb/s | 15 s | 35.7 MB |
| PS5-Games | gta-vi-welcome-to-vice-city | 3840x2160 | H.264 | 30 | 7 Mb/s | 77.6 s | 64.7 MB |
| PS5-Games | surviving-the-last-of-us | 3840x2160 | H.264 | 59.94 | 10.6 Mb/s | 25.1 s | 32.5 MB |

## Engine

| Scenario | What | RAM avg | RAM peak | CPU | GPU mem | Decode load | Frames/s (all screens) |
|---|---|---|---|---|---|---|---|
| Idle, nothing assigned | engine running, no wallpaper | 1.6 MB | 1.6 MB | 0.00% | 0 MB | 0% | 0.0 |
| Cars: audi-rs6-hazard | same video on all screens (1 decoder) | 16.0 MB | 42.4 MB | 0.30% | 325 MB | 52% | 119.6 |
| Cars: toyota-supra-at-neon-night-under-the-rain | same video on all screens (1 decoder) | 24.5 MB | 167.2 MB | 0.11% | 318 MB | 24% | 59.9 |
| Cars: midnight-inferno-lamborghini | same video on all screens (1 decoder) | 9.6 MB | 11.2 MB | 0.02% | 287 MB | 23% | 60.0 |
| Marvel-DC: batman-rain | same video on all screens (1 decoder) | 11.9 MB | 27.0 MB | 0.15% | 255 MB | 21% | 120.1 |
| Marvel-DC: spider-man-black-logo | same video on all screens (1 decoder) | 9.7 MB | 23.2 MB | 0.18% | 313 MB | 23% | 59.9 |
| Marvel-DC: batman-in-night-city | same video on all screens (1 decoder) | 10.4 MB | 20.8 MB | 0.02% | 287 MB | 49% | 119.8 |
| PS5-Games: hunt-showdown-death-roots | same video on all screens (1 decoder) | 18.8 MB | 32.0 MB | 0.17% | 321 MB | 22% | 59.9 |
| PS5-Games: gta-vi-welcome-to-vice-city | same video on all screens (1 decoder) | 16.3 MB | 34.9 MB | 0.10% | 323 MB | 25% | 60.0 |
| PS5-Games: surviving-the-last-of-us | same video on all screens (1 decoder) | 15.5 MB | 19.3 MB | 0.02% | 263 MB | 47% | 119.9 |
| Two videos, two screens | audi-rs6-hazard + surviving-the-last-of-us (2 decoders) | 19.5 MB | 43.9 MB | 0.44% | 462 MB | 61% | 119.9 |
| App open | control panel window open, two videos playing | 20.0 MB | 47.4 MB | 0.19% | 464 MB | 59% | 119.9 |
| App closed again | window closed, engine keeps playing | 22.3 MB | 58.3 MB | 0.17% | 462 MB | 58% | 119.9 |
| Paused (tray / newbg pause) | paused, video memory still held | 3.4 MB | 11.1 MB | 0.00% | 90 MB | 0% | 0.0 |
| Paused 20 s+ | decoders and swapchains released | 1.9 MB | 1.9 MB | 0.00% | 0 MB | 0% | 0.0 |
| Resumed | rebuilt after release | 19.2 MB | 59.5 MB | 0.23% | 462 MB | 60% | 120.0 |

## Control app (newbg-app + its WebView2 processes)

| State | Processes | RAM avg | RAM peak | CPU | GPU mem |
|---|---|---|---|---|---|
| Window open | 7 | 79.9 MB | 81.0 MB | 0.01% | 56 MB |
| Window closed | 0 | 0 MB | 0 MB | 0% | 0 MB |

## Before the once-a-second memory cap (same videos, first run)

Without the cap, the GPU driver kept adding pages to the engine until the next loop, so long and
high-bitrate clips sat well above the budget:

| Scenario | RAM avg before | RAM avg after |
|---|---|---|
| Cars: audi-rs6-hazard | 42.4 MB | 16.0 MB |
| PS5-Games: gta-vi-welcome-to-vice-city | 49.3 MB | 16.3 MB |
| PS5-Games: hunt-showdown-death-roots | 35.1 MB | 18.8 MB |
| Two videos, two screens | 63.3 MB | 19.5 MB |
| App closed again (two videos) | 79.3 MB | 22.3 MB |

Frame rate and CPU did not change (both runs show the full 60/120 presents per second).

## Compared with Lively Wallpaper (same PC, two screens, measured in Phase 1)

| | Lively 2.x | newBG engine | newBG engine + app open |
|---|---|---|---|
| RAM playing 4K on two screens | 243 MB | 10-24 MB | about 100 MB (20 + 80) |
| RAM paused | not measured | 2-3 MB | |
| Background processes when no window is open | Lively, its watchdog and one player per screen | 1 | |

Short peaks (up to about 60 MB, once up to 167 MB for under a second) happen while a video is
opened or loops, before the trim runs.
