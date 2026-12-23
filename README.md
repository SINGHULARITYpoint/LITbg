<p align="center">
  <img src="docs/readme/hero.jpg" alt="A lone samurai in a straw hat on a cliff, looking at a huge orange sun over teal mountains" width="100%">
</p>

<p align="center">
  <img src="docs/readme/icon.png" alt="LITbg" width="96" height="96">
</p>

<h1 align="center">LITbg</h1>

<p align="center">
  <b>4K animated wallpapers for Windows that barely touch your RAM.</b><br>
  <b>L</b>ightweight · <b>I</b>nstant · <b>T</b>auri · <b>bg</b> (background)<br>
  A small native Rust engine plays the video on your GPU. A Tauri app controls it, and only exists while its window is open.
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>20 MB</h3>RAM for 4K video on two screens<br><sub>Lively Wallpaper: 243 MB</sub></td>
    <td align="center" width="25%"><h3>0.2%</h3>CPU while playing<br><sub>about 0.4% at worst in our tests</sub></td>
    <td align="center" width="25%"><h3>2 MB</h3>RAM while paused or covered<br><sub>and 0 MB of GPU memory</sub></td>
    <td align="center" width="25%"><h3>0</h3>dropped frames<br><sub>4K at 30, 60 and 120 presents/s</sub></td>
  </tr>
</table>

<p align="center">
  <img alt="Windows 11" src="https://img.shields.io/badge/Windows-11_(24H2_ready)-0078d4?labelColor=232326">
  <img alt="Rust 2024" src="https://img.shields.io/badge/Rust-2024-b7410e?labelColor=232326&logo=rust">
  <img alt="Tauri 2" src="https://img.shields.io/badge/UI-Tauri_2-24c8db?labelColor=232326&logo=tauri&logoColor=white">
  <a href="LICENSE"><img alt="GPL-3.0 license" src="https://img.shields.io/badge/license-GPL--3.0-3da639?labelColor=232326"></a>
  <img alt="Status: pre-alpha" src="https://img.shields.io/badge/status-pre--alpha-f59e0b?labelColor=232326">
</p>

<p align="center">
  <img src="docs/readme/app.png" alt="The LITbg app: a card for each screen, your video library and the settings" width="760">
</p>

> [!NOTE]
> LITbg is **pre-alpha**. Video wallpapers work well on the author's machine (RTX 4070 laptop, two screens, Windows 11).
> The installer isn't code-signed yet. HTML, picture and web-address wallpapers work but are new (see [Web wallpapers](#web-wallpapers-html-pictures-web-addresses)).
>
> **Windows first.** 1.0 will not ship until Windows, Linux and macOS all work. Today the code builds on all three in CI. Windows is the finished engine. Linux draws wallpapers on Sway-style (`wlr-layer-shell`) desktops, tested only in a virtual desktop so far. The macOS engine starts and takes commands but draws nothing yet. See [docs/PLATFORMS.md](docs/PLATFORMS.md).

## Why

Animated wallpaper apps are famous for eating memory: a .NET app, a watchdog, and a full video player or browser process per screen.
Lively Wallpaper used **243 MB** on the author's two 4K screens. LITbg does the same job in about **20 MB**, by keeping everything
heavy out of the way:

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/readme/feat-gpu.jpg" alt="A samurai slices a glowing video frame in half" width="100%"><br>
      <b>The GPU does the work.</b> Frames are decoded by the GPU through Media Foundation and presented straight to a
      DirectComposition swap chain behind the desktop icons. No frame copies, no player process.
    </td>
    <td width="50%" valign="top">
      <img src="docs/readme/feat-tiny.jpg" alt="A tiny feather outweighs a giant boulder on a scale" width="100%"><br>
      <b>One small process.</b> The engine is a single 0.4 MB native binary. No runtime, no garbage collector, no browser.
      It also trims its own memory once a second, because GPU drivers like to leave pages behind on long clips.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/readme/feat-sleep.jpg" alt="A samurai meditates under a cloud that covers the sun" width="100%"><br>
      <b>It sleeps when you can't see it.</b> A maximized window or game over a screen, battery power, a locked PC or a
      switched-off display all pause decoding. After 20 seconds paused, even the decoder is released and the engine drops to about 2 MB.
    </td>
    <td width="50%" valign="top">
      <img src="docs/readme/feat-control.jpg" alt="A samurai reads a scroll under a paper lantern" width="100%"><br>
      <b>The app only exists while you use it.</b> The Tauri control panel (about 80 MB while open) exits fully when you close it,
      web view and all. The engine keeps playing without it, and the <code>litbg</code> command line works either way.
    </td>
  </tr>
</table>

## Install

LITbg currently needs Windows 10 or 11 (Linux and macOS are planned, see [docs/PLATFORMS.md](docs/PLATFORMS.md)) with a GPU that decodes your video's codec (any recent NVIDIA, AMD or Intel GPU for H.264 and HEVC).
The control panel uses WebView2, which ships with Windows 11.

**Installer:** download `LITbg-<version>-windows-x64-setup.exe` from the [latest release](https://github.com/SINGHULARITYpoint/LITbg/releases/latest) and run it. It installs just for you (no administrator rights), adds a Start menu entry, can add the `litbg` command to your PATH, and uninstalls cleanly from Windows Settings. Each release also lists a SHA-256 checksum, and there is a plain zip if you prefer. Windows may show a "Windows protected your PC" warning because the installer isn't code-signed yet; choose *More info*, then *Run anyway*, after checking the checksum.

Or build from source with [Rust](https://rustup.rs) (stable, 2024 edition):

```powershell
git clone https://github.com/SINGHULARITYpoint/LITbg
cd LITbg
cargo build --release
.\target\release\litbg-app.exe
```

That gives you four programs in `target\release`:

| Program | What it is | RAM |
|---|---|---|
| `litbg-engine.exe` (0.4 MB) | The always-on engine. Tray icon: right-click for the next wallpaper, to pause or to exit. | about 20 MB playing 4K on two screens, 2 MB paused |
| `litbg-app.exe` (4.5 MB) | The Tauri control panel. Starts the engine for you. | about 80 MB while open, 0 MB when closed |
| `litbg-web.exe` (0.6 MB) | Draws HTML, GIF, WebP and web-address wallpapers. The engine starts it only while one is on screen. | about 50 MB per screen (a web view), 0 MB when none is showing |
| `litbg.exe` (0.3 MB) | The command line, for scripts and hotkeys. | runs and exits |

Coming from Lively? Click **Import from Lively** in the app, or run `litbg import-lively`. It copies the video wallpapers
from your current Lively layout into LITbg's library. Lively stays installed and untouched.

## Use it

In the app: pick a screen (or **All screens**), then click a wallpaper. **Add files**, **Add HTML folder** and **Add web address** put things into the library.
mp4 (H.264 and HEVC) is what's been tested. mkv, webm and mov are accepted too if Windows has a decoder for them.

From the command line, with the same command names as Lively's CLI where they overlap:

```powershell
litbg start                                         # start the engine
litbg setwp --file C:\clips\rain.mp4 --monitor 2    # one screen: 1, 2, \\.\DISPLAY2, or * for all
litbg setwp --file C:\sites\aurora                    # a folder with index.html, an .html file, a picture/GIF,
litbg setwp --file https://example.com               # ...or a web address
litbg closewp --monitor 2                           # clear one screen
litbg pause                                         # and: litbg play
litbg status                                        # screens, what plays where, engine RAM
litbg next                                          # and: litbg prev
litbg settings --pause-on-battery true --release-after 30
litbg import-lively
litbg quit                                          # stop the engine, restore your normal wallpaper
```

Settings live in `%APPDATA%\LITbg\config.json` and the library in `%APPDATA%\LITbg\library`.
Start with Windows is a checkbox in the app (or `litbg-engine --autostart on`).

## Wallpapers that change themselves

Everything here is off until you set it up, in the app or from the command line:

```powershell
litbg playlist new Evening C:\clips --every 10m --shuffle         # files or a folder; 10 seconds to 24 hours
litbg playlist play Evening --monitor 2                          # without --monitor: all screens, changing together
litbg setup save Night                                           # remember what every screen shows now
litbg schedule 07:00=Day 19:00=Night                             # or: litbg schedule system --light Day --dark Night
litbg rule add blender.exe --setup Work                          # or: litbg rule add game.exe --pause
litbg hotkey next Ctrl+Alt+Right                                 # also: prev, pause (Windows)
```

If several of these want a screen, this is the order: a wallpaper you just picked, then the first app rule whose program is running, then the schedule, then the screen's playlist, then its plain wallpaper.
A pick stays until you press Next, the schedule moves on, or a rule starts or ends. Changes on a covered screen wait until you can see it.
On Linux, bind `litbg next` and the others to keys in your desktop's settings.

## Web wallpapers (HTML, pictures, web addresses)

LITbg also shows **HTML wallpapers** (an `.html` file, or a folder with `index.html` and its scripts and images), **pictures and GIFs**, and **web addresses**.
JPEG, PNG and BMP pictures are drawn once by the engine itself. Everything else here runs in Microsoft Edge WebView2 inside a separate helper, `litbg-web.exe`, so the video engine keeps its small footprint.

- **Memory:** a web view costs far more than video. Measured here: about 100 MB for two screens (about 50 MB per screen) on top of the engine. It exists only while one of these wallpapers is on screen, and goes away after the "release after" delay when the screens are covered or paused. Video wallpapers are unaffected.
- **Sound is muted**, and pages can't see your files outside their own folder.
- **Lively import** brings over web, URL, GIF and picture wallpapers too (the whole page folder is copied). Lively's customize sliders and audio-reactive data aren't supported yet, so pages that depend on them show their default look.
- Windows only for now. WebView2 ships with Windows 11 and recent Windows 10.

An example lives in [examples/html/aurora](examples/html/aurora): `litbg setwp --file examples\html\aurora`.

## Translucent taskbar (Windows)

```
litbg taskbar clear                      # see-through
litbg taskbar acrylic --tint 80000000    # frosted, half-black (AARRGGBB)
litbg taskbar solid --tint CC101018
litbg taskbar acrylic --line hide        # also hide the taskbar's top line
litbg taskbar off
```

It is also in the app's settings. On Windows 11 the taskbar is drawn inside Explorer, so the engine loads a small DLL there (the same technique as TranslucentTB). It does nothing until you turn it on, restores the taskbar when the engine exits, and costs no extra process. Details and limits: [docs/TASKBAR.md](docs/TASKBAR.md).

### A smarter taskbar

All of this is off until you turn it on, in the app's settings or here:

```
litbg taskbar --hide-when-maximized on             # out of the way while a window is maximized, there otherwise
litbg taskbar acrylic --match-wallpaper on         # takes its colour from the wallpaper on the main screen
litbg taskbar --clock cpu,memory,gpu,song          # next to the clock; also: battery, network. Or: off
litbg taskbar --city Paris --unit c                # the weather, next to the clock. Or: --city off
```

- **Hiding** switches Windows' own auto-hide setting, which covers all screens together. Your own setting comes back when LITbg exits, when you sign out and when it is uninstalled, and at the next start after a crash.
- **The colour** comes from one frame per wallpaper and is kept dark or light enough to read the taskbar. Web pages, GIFs and WebP pictures don't have one.
- **Next to the clock** needs Windows 11. The clock itself is not changed. If a Windows update changes it, LITbg leaves it alone and says so in `litbg status`.
- **Weather data by [Open-Meteo.com](https://open-meteo.com/)** ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)). LITbg sends the city's name once each time it starts, then the place's coordinates every 30 minutes. Without a city it sends nothing.

## How fast

<p align="center">
  <img src="docs/charts/ram-comparison.svg" alt="RAM to play 4K video on two screens: LITbg 14.2 MB, Lively Wallpaper 243 MB, frame-rust 314 to 332 MB" width="100%">
</p>

LITbg uses about **17 times less RAM than Lively Wallpaper** and **23 times less than frame-rust** on the same 4K clip, with
the same frame rate and similar CPU. Why: one small native process, GPU decoding with no copy through system RAM, a video-only
decoder, and a memory trim for what the GPU driver leaves behind. The full explanation, the limits of the comparison and
every chart are in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

<p align="center">
  <img src="docs/charts/ram-by-video.svg" alt="LITbg average RAM across nine real 4K wallpapers, all under the 50 MB budget" width="100%">
</p>

<p align="center">
  <img src="docs/charts/ram-by-state.svg" alt="LITbg RAM when playing, with the app open, paused and released, against Lively at 243 MB" width="100%">
</p>

The numbers behind the charts:

Measured with [`bench/e2e.ps1`](bench/e2e.ps1) on a Ryzen 9 7940HX, RTX 4070 Laptop GPU, one 4K and one 1440p screen,
Windows 11. Nine real 4K wallpapers (H.264 and HEVC, 30 and 60 fps, 7 to 20 Mb/s), 30 seconds each, with "pause when covered"
switched off so the engine decodes the whole time. Memory is private working set, the number in Task Manager's Memory column.

| Scenario | RAM (average) | CPU | Frames shown per second, both screens added up |
|---|---|---|---|
| One video on both screens, 9 different videos | 9.6 to 24.5 MB | 0.02 to 0.30% | 60 to 120: exactly the video's own rate, twice |
| Two different videos, one per screen | 19.5 MB | 0.44% | 120 |
| Same, with the control app open | 20.0 MB engine + 79.9 MB app | 0.19% | 120 |
| Control app closed again | 22.3 MB, no app processes left | 0.17% | 120 |
| Paused | 3.4 MB | 0% | 0 |
| Paused 20 s (video memory released) | 1.9 MB, 0 MB GPU | 0% | 0 |
| Lively Wallpaper 2026.2.8, two screens, one video | 243 MB | 0.22% | n/a |

Short peaks to 40 or 60 MB happen for a moment when a video opens or loops, and once to 167 MB for under a second.
The full table, the videos used and the numbers from before the self-trimming fix are in
[docs/BENCH-E2E.md](docs/BENCH-E2E.md). Earlier phase results: [Phase 0](docs/PHASE0-RESULTS.md), [Phase 1](docs/PHASE1-RESULTS.md).
Run the same test on your PC with `.\bench\e2e.ps1 -Videos (Get-ChildItem .\clips\*.mp4)`.

## Under the hood

```
litbg-engine.exe   always on
  ├─ desktop host    parents a window to Progman / WorkerW, including the Windows 11 24H2+ layout, one surface per monitor
  ├─ video           Media Foundation source reader, hardware decode (D3D11VA), NV12 frames stay in VRAM
  ├─ presenter       D3D11 video processor into a DirectComposition flip-model swap chain, loops by seeking
  ├─ scheduler       pauses when covered, on battery, locked or display off; releases the decoder after a while
  ├─ ipc server      named pipe, one JSON line each way
  └─ tray            plain Win32 tray icon, no web view

litbg.exe          command line, talks to the engine over the pipe
litbg-app.exe      Tauri 2 control panel, same pipe, exits fully when closed
```

Crates: [`litbg-engine`](crates/litbg-engine), [`litbg-ipc`](crates/litbg-ipc) (protocol and client),
[`litbg-cli`](crates/litbg-cli), [`litbg-ui`](crates/litbg-ui). Built on the [`windows`](https://crates.io/crates/windows) crate,
`serde`, and [Tauri 2](https://tauri.app). No ffmpeg or libmpv. The design and the reasoning behind each choice are in
[docs/PLAN.md](docs/PLAN.md).

## Status

LITbg is young and moving fast. What works today: GPU video wallpapers on any number of screens, HTML, picture and web-address wallpapers (new), per-screen assignment,
the pause rules above, Lively import, the CLI, the control panel and start with Windows. Explorer restarts and display
changes are handled in the code but only lightly tested.

Not done yet:

- Lively's customize sliders and audio-reactive data for HTML wallpapers, previews for HTML wallpapers you add yourself, and drawing static pictures without a web view.
- Thumbnails for videos you add yourself (Lively imports already have them).
- A signed installer and a winget package.
- Machines other than the author's: AMD and Intel GPUs, 4K60 on older cards, mixed-DPI setups and monitor hot-plug are only lightly tested. Bug reports with `litbg status` output are very welcome.

The roadmap is in [docs/PLAN.md](docs/PLAN.md).

## Contributing

Issues and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first; the short version is
`cargo clippy` clean, and run `bench/e2e.ps1` if you touch the engine so memory doesn't creep back up.
Security reports: see [SECURITY.md](SECURITY.md).

## Thanks

- [Lively Wallpaper](https://github.com/rocksdanister/lively) by rocksdanister, the app this started from and a great piece of work.
  LITbg reads its library format and uses its CLI command names.
- Projects LITbg learned from: [VidPaper](https://github.com/Baraa-Melhem/vidpaper) (the Windows 11 24H2 desktop layout),
  [wewa](https://github.com/ownself/wewa), [aura](https://github.com/hmerritt/aura).
- [Tauri](https://tauri.app) and the Rust-on-Windows team behind the `windows` crate.

Wallpaper videos used for testing came from [motionbgs.com](https://motionbgs.com) and belong to their creators; none are included in this repository.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Lively Wallpaper is also GPL-3.0.
