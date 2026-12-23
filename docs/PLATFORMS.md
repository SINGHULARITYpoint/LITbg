# Platform support

LITbg 1.0 will not ship until it works on Windows, Linux and macOS. This is where each stands.

| | Windows 10/11 | Linux | macOS |
|---|---|---|---|
| Control app (Tauri) | works | builds in CI, untested | builds in CI, untested |
| `litbg` command line | works | drives a real engine in CI | drives a real engine in CI |
| Control socket (engine side) | named pipe, works | Unix socket, works (tested in CI) | Unix socket, works (tested in CI) |
| Engine starts, stores settings, answers commands | works | works | works |
| Finds screens | works | works on Wayland (tested in headless Sway) | not written |
| HTML, picture and web-address wallpapers | **works** (separate `litbg-web` helper with WebView2) | not written | not written |
| Draws video behind the desktop | **works** | **works on Sway and other `wlr-layer-shell` desktops (tested in headless Sway in CI, software decoding)**; GNOME, X11 and real-GPU decoding untested | **not written** |
| Playlists, setups, schedule, app rules | works | works (playlists and rules tested in headless Sway) | decides, but nothing is drawn |
| Hotkeys | works | bind the `litbg` commands in your desktop | bind the `litbg` commands |
| Memory and speed measured | yes ([BENCHMARKS.md](BENCHMARKS.md)) | no | no |

"Builds in CI" means every push compiles that platform and runs the tests, so we find out as soon as something breaks.
The engine and CLI test in CI runs headless, so it proves the control channel and settings, not drawing. Linux drawing is additionally tested in CI inside a headless Sway desktop ([bench/test-linux-wayland.sh](../bench/test-linux-wayland.sh)): it checks from screenshots that the video plays behind the desktop, pauses, resumes, loops and quits cleanly. That test uses software decoding on a machine with no GPU, so it proves the surface and the controls, not GPU decoding, memory use or behavior on a real desktop (KDE, Hyprland). Nobody has run LITbg on a real Linux or macOS desktop yet.
On Linux the engine draws on compositors that offer `wlr-layer-shell` (Sway, Hyprland, KDE) and says so when it cannot (for example GNOME). On macOS the engine starts, keeps your settings and answers commands, but cannot draw yet, so no wallpaper appears. It says so when it starts.

## What the Windows engine uses, and what each platform needs instead

| Job | Windows (done) | Linux (plan) | macOS (plan) |
|---|---|---|---|
| Draw behind the desktop icons | window parented to Progman / WorkerW | Wayland: `wlr-layer-shell` background layer (KDE, Sway, Hyprland, and others). X11: a desktop-type window. GNOME on Wayland has no layer-shell and needs another route | borderless `NSWindow` at the desktop-icon window level, one per screen |
| Decode video on the GPU | Media Foundation + D3D11 | VA-API (Intel, AMD) and NVDEC (NVIDIA) through GStreamer or ffmpeg | VideoToolbox |
| Show frames without a CPU copy | D3D11 video processor into a DirectComposition swap chain | DMA-BUF into a Vulkan or GL surface | `CVPixelBuffer` into a Metal layer |
| Find screens and react to changes | `EnumDisplayMonitors`, `WM_DISPLAYCHANGE` | `wl_output` / RandR | `NSScreen` notifications |
| Pause rules (covered, battery, lock, display off) | window enumeration, power and session notifications | compositor and logind signals, UPower | `NSWorkspace` and IOKit notifications |
| Control channel | named pipe | Unix socket at `$XDG_RUNTIME_DIR/litbg.sock` (client already written) | Unix socket (client already written) |
| Autostart | `HKCU\...\Run` | XDG autostart `.desktop` file | a LaunchAgent plist |
| Tray | Shell notify icon | StatusNotifierItem | `NSStatusItem` |

## Order of work

1. **Done:** everything compiles on all three systems and CI runs on all three. The engine is split into shared parts (config, commands, pause state, the `Backend` interface) and platform parts, and on Linux and macOS it already serves the control socket.
2. **Done (Linux, first version):** the Wayland backend draws behind the desktop with `wlr-layer-shell` and GStreamer. **Next:** run it on real Linux desktops with a GPU, check VA-API/NVDEC decoding and the memory budget, and add a pause rule for covered windows.
3. After Wayland on KDE or Sway: X11, then GNOME.
4. macOS after Linux.
5. **Release gate for 1.0:** each platform needs the same nine-video benchmark from [BENCHMARKS.md](BENCHMARKS.md) on real
   hardware, a person confirming the wallpaper really sits behind the icons, and the pause rules checked by hand.

Want to help on Linux or macOS? See [CONTRIBUTING.md](../CONTRIBUTING.md) and open an issue first so we can agree on the approach.

## Open for contributors: macOS verification

The macOS engine builds and passes the control-channel test in CI, but nobody has run it on a Mac, and it cannot draw yet. This needs a real Mac (macOS runners and virtual machines on other hardware can't show a wallpaper). If you have one, a good first contribution is:

1. Write the macOS `Backend` (see `crates/litbg-engine/src/backend.rs`): a borderless `NSWindow` at the desktop-icon level per screen, playing video with AVFoundation / VideoToolbox.
2. Run the engine on your Mac and confirm the wallpaper sits behind the icons, pauses when covered, and survives sleep and a screen being unplugged.
3. Measure memory and frame rate with the benchmark in [BENCHMARKS.md](BENCHMARKS.md), and commit the result.

Open an issue first so we can agree on the approach, then send a pull request.
