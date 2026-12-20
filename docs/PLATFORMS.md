# Platform support

LITbg 1.0 will not ship until it works on Windows, Linux and macOS. This is where each stands.

| | Windows 10/11 | Linux | macOS |
|---|---|---|---|
| Control app (Tauri) | works | builds in CI, untested | builds in CI, untested |
| `litbg` command line | works | builds in CI, untested against an engine | builds in CI, untested against an engine |
| Control socket (engine side) | named pipe, works | not written | not written |
| Wallpaper engine | **works** | **not written** | **not written** |
| Memory and speed measured | yes ([BENCHMARKS.md](BENCHMARKS.md)) | no | no |

"Builds in CI" means every push compiles that platform and runs the tests, so we find out as soon as something breaks.
It does not mean it runs correctly there, because nobody has run it on a real Linux or macOS desktop yet.
On those systems `litbg-engine` currently prints that it is unsupported and exits with code 2.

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

1. **Done:** the engine, CLI, IPC and app crates compile on all three systems; CI runs on all three; the IPC client speaks Unix sockets.
2. **Next:** split the Windows engine into a small `platform` interface (surface, decoder, power and window events) so another
   backend can be added without touching the pause rules, config and IPC server, which are already platform-neutral in spirit.
3. **Linux first** (easiest to test, widest range of hardware), starting with Wayland on KDE or Sway, then X11, then GNOME.
4. **macOS second.**
5. **Release gate for 1.0:** each platform needs the same nine-video benchmark from [BENCHMARKS.md](BENCHMARKS.md) on real
   hardware, a person confirming the wallpaper really sits behind the icons, and the pause rules checked by hand.

Want to help on Linux or macOS? See [CONTRIBUTING.md](../CONTRIBUTING.md) and open an issue first so we can agree on the approach.
