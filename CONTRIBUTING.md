# Contributing to LITbg

Thanks for helping. LITbg has one goal that everything else bends to: **the smallest memory footprint of any animated
wallpaper engine, with no dropped frames at 4K.** A change that adds features but costs resident RAM needs a good reason.

## Setup

You need Windows 10 or 11, [Rust](https://rustup.rs) stable, and the Visual Studio C++ build tools.

```powershell
git clone https://github.com/SINGHULARITYpoint/LITbg
cd LITbg
cargo build --release
cargo clippy --release --workspace
```

Run the engine against a throwaway config so you don't touch your real settings:

```powershell
.\target\release\litbg-engine.exe --config .\samples\config.json --no-pause
.\target\release\litbg.exe setwp --file C:\path\to\clip.mp4 --monitor '*'
.\target\release\litbg.exe quit
```

`samples/` is git-ignored: put your own test videos there. Please don't commit videos.

## Before you open a pull request

- `cargo build --release` and `cargo clippy --release --workspace` pass with no new warnings.
- **If you touched the engine, run the benchmark** and paste the table rows that changed into the pull request:

  ```powershell
  .\bench\e2e.ps1 -Videos (Get-ChildItem .\samples\*.mp4)
  ```

  It needs a few 4K clips and no other LITbg engine running. Look at RAM average and peak, CPU, and frames per second.
  A regression in any of them should be explained or fixed.
- Keep the resident engine free of heavy dependencies. UI code belongs in `litbg-ui` (Tauri), which exits when its window closes.
- Small, focused pull requests are easier to review than big ones. One idea per PR.

## Layout

| Path | What |
|---|---|
| `crates/litbg-engine` | The always-on engine: desktop host, video, scheduler, tray, pipe server |
| `crates/litbg-ipc` | The pipe protocol and client, shared by the CLI and the app |
| `crates/litbg-cli` | `litbg.exe` |
| `crates/litbg-web` | `litbg-web.exe`, the web view helper for HTML, picture and web-address wallpapers |
| `crates/litbg-ui` | `litbg-app.exe`, the Tauri 2 control panel (plain HTML/JS in `ui/`) |
| `bench/` | PowerShell benchmarks and a window capture helper |
| `docs/` | Plan, phase results and the end-to-end benchmark |

## Reporting bugs

Use the bug template. The most useful details: your GPU and driver, Windows version, how many screens and their sizes,
the video's codec and resolution, and the output of `litbg status`. For memory problems, include the engine's log
(run it from a terminal: it prints a line every 10 seconds).

## Licence

By contributing you agree your work is released under GPL-3.0-or-later, the licence of this project.
