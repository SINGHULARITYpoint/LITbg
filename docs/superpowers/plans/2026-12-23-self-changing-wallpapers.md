# Self-changing wallpapers (v0.3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** LITbg changes wallpapers by itself (playlists, time of day, light/dark, running apps), on hotkeys and on Next/Previous, without a flash.

**Architecture:** One pure chooser, `Director`, decides what every screen shows from time, settings, running apps and theme; it draws nothing and is tested on every OS. The Windows engine and the Linux backend only apply the plan it returns, changing one screen at a time and keeping the old picture until the new one has a frame. Settings types live in `litbg-ipc` so the engine, the CLI and the app share them.

**Tech Stack:** Rust 2024, `windows` 0.61 (Media Foundation, D3D11, DirectComposition, WIC), GStreamer on Linux, Tauri 2 app.

**Spec:** "LITbg build plan: v0.3 to v0.6", section v0.3 (https://claude.ai/artifact/23EejdRJVKaX9XFRqxvc2w).

## Global Constraints

- Everything new is off by default, except Next in the tray and the CLI.
- Engine under 30 MB while playing 4K. No web view in a resident process.
- Playlist timer: 10 s to 24 h (10 to 86400 seconds).
- Order: your pick > app rule > schedule > playlist > plain wallpaper.
- Old `config.json` files load unchanged.
- `cargo clippy --release --workspace` clean and `cargo test --workspace` green on Windows, Linux and macOS.
- Merging and releasing are the owner's decision.

## Definitions

- **Setup:** a named list of what each screen shows (a wallpaper or a playlist). Schedules and app rules point at setups by name.
- **Pick:** choosing a wallpaper by hand. It becomes the plain wallpaper. If a rule, schedule or playlist is in charge of that screen, the pick also sits on top until a rule starts or ends, the schedule changes, or Next is pressed on a playlist.
- **Hidden screen:** covered by a window, or everything while paused, locked or off. Automatic changes wait until it is visible; picks and Next apply at once.

## Review Focus

- A playlist whose files were all deleted shows the plain wallpaper, not black. (Task 2)
- A PC that slept through three playlist changes moves on at most once, not three times. (Task 2)
- A schedule or rule that names a deleted setup is ignored instead of clearing the screen. (Task 2)
- A video that cannot be decoded is skipped in a playlist and does not stop the other screen. (Tasks 2, 4)
- Pressing Next quickly ten times ends on the tenth wallpaper with one decoder per video left. (Task 4)

---

### Task 1: Settings types, checks and the library list

**Files:** Create `crates/litbg-ipc/src/auto.rs`, `crates/litbg-ipc/src/library.rs`; modify `crates/litbg-ipc/src/{lib,kind}.rs`, `crates/litbg-engine/src/config.rs`, `crates/litbg-ui/src/main.rs`.

**Interfaces (produces):**
- `Auto { playlists: Vec<Playlist>, playing: Vec<PlaylistUse>, setups: Vec<Setup>, schedule: Schedule, rules: Vec<Rule>, hotkeys: Hotkeys }`, flattened into `Config` as `auto`.
- `Playlist { name, items: Vec<PathBuf>, every_secs: u64, shuffle: bool }`, `PlaylistUse { monitor, playlist }`, `Show { monitor, path: Option<PathBuf>, playlist: Option<String> }`, `Setup { name, shows: Vec<Show> }`, `Schedule { mode: "off"|"times"|"system", slots: Vec<Slot { at: "HH:MM", setup }>, light, dark }`, `Rule { app, setup: Option<String>, pause: bool }`, `Hotkeys { pause, next, prev }`.
- `Auto::check(&mut self) -> Result<(), String>`, `minute_of(&str) -> Option<u16>`, `app_key(&str) -> String`, `parse_hotkey(&str) -> Result<(u32, u32), String>`, `library_items(&Path) -> Vec<PathBuf>`, `is_still(&Path) -> bool`.

- [ ] Tests: `old_config_loads_and_round_trips`, `check_clamps_the_timer_and_rejects_bad_input` (5 s becomes 10, 100000 becomes 86400, duplicate or empty names, `25:00`), `hotkeys_parse` (`Ctrl+Alt+Right` = (3, 0x27); `N` alone is refused), `app_names_compare_without_case_or_exe`, `library_leaves_out_previews`, `stills` (png/jpg/bmp yes; gif/webp/animated png no).
- [ ] Watch them fail, implement, watch them pass: `cargo test -p litbg-ipc -p litbg-engine`. Commit.

### Task 2: The chooser

**Files:** Create `crates/litbg-engine/src/director.rs` (tests inside).

**Interfaces (produces):**
- `Input<'a> { now: Duration, minute: u16, dark: bool, apps: &'a [String], hidden: &'a [String], monitors: &'a [MonitorInfo], usable: &'a dyn Fn(&Path) -> bool }`, `Output { plan: Vec<(String, PathBuf)>, pause: bool }`.
- `Director::new(seed: u64)`, `tick(&mut self, &Config, &Input) -> Output`, `step(&mut self, &Config, &Input, devices: &[String], forward: bool, library: &[PathBuf]) -> Vec<(String, PathBuf)>` (picks the caller must store), `pick(&mut self, devices, path)`, `release(&mut self, devices)`, `refresh(&mut self)`, `failed(&mut self, path)`, `forgive(&mut self)`, `why(&self, device) -> String`, `snapshot(&self, &Config, monitors) -> Vec<Show>`.

- [ ] Tests, one behaviour each: priority order; shuffle plays each once before repeating and never the same twice in a row; previous returns to the last one; schedule across midnight; clock set back; missing file skipped; all files missing falls back; hidden screens wait; one step after a long sleep; a rule's app restarting within 5 s changes nothing; after a rule ends the playlist continues with the same item; first matching rule wins; pause rule; pick lasts until the schedule changes; Next on a plain wallpaper walks the library; all screens on one playlist stay together; deleted setup ignored; failed video skipped.
- [ ] Watch them fail, implement, watch them pass. Commit.

### Task 3: Commands, CLI and the Linux engine

**Files:** Modify `crates/litbg-ipc/src/lib.rs`, `crates/litbg-engine/src/{commands,unix,shared,state,backend}.rs`, `backend/wayland_outputs.rs`, `crates/litbg-cli/src/main.rs`, `bench/test-linux-wayland.sh`; create `crates/litbg-engine/src/sense.rs` (local time, light/dark, running apps, per OS), `crates/litbg-cli/src/auto.rs`.

**Interfaces (produces):** requests `Next { monitor }`, `Prev { monitor }`, `UsePlaylist { monitor, name: Option<String> }`, `SaveSetup { name }`, `LoadSetup { name }`, `SetAuto { auto }`; `Status.auto`, `Status.notes: Vec<String>`, `MonitorStatus.why: String`. CLI: `next`, `prev`, `playlist`, `setup`, `schedule`, `rule`, `hotkey`.

- [ ] Unit tests on `commands::handle` for each request, and on the CLI argument parsing.
- [ ] Extend the headless Sway test: a two-item playlist changes the picture on its own, `next` changes it, no screenshot during the change is black. Run it. Commit.

### Task 4: Windows engine: change one screen without a flash

**Files:** Modify `engine.rs`, `decoder.rs`, `surface.rs`, `web.rs`, `run.rs`, `control.rs`; create `still.rs`.

**Interfaces (produces):** `Engine::new()`, `Engine::apply(&mut self, plan, monitors) -> Result<()>` (safe to call every loop), `Engine::tick(paused) -> Result<Vec<(PathBuf, String)>>` (videos that failed), `Engine::showing(device) -> bool`, `Engine::release_videos()`, `Engine::animating() -> bool`; `WebHost::apply(plan, monitors)`, `WebHost::keep(devices)`.

- [ ] Decoders open and decode their first frame on a worker thread; the old picture keeps playing until then.
- [ ] Still pictures decode through WIC on the same worker thread, are drawn once, and the engine sleeps.
- [ ] A web page replaces a video, or the other way round, only once the new one is up.
- [ ] Tray: Next wallpaper, Previous wallpaper. Hotkeys through `RegisterHotKey`, conflicts reported in `Status.notes`.
- [ ] `cargo check` and `clippy` for Windows here; `bench/switch.ps1` on the PC: 50 changes with no black frame, second screen keeps its frame rate, memory returns to where it was. Commit.

### Task 5: App pages

**Files:** Modify `crates/litbg-ui/ui/{index.html,app.js,style.css}`, `crates/litbg-ui/src/main.rs`; create `ui/auto.js`.

- [ ] Playlists (add from the library, drag to reorder, also with the keyboard), Schedule, App rules (drag to reorder), Setups, Hotkeys. Conflicts are shown next to the hotkey.
- [ ] Driven in a browser with a stand-in engine: create, reorder, save, delete; no script errors; no sideways scroll at 640 px. Commit.

### Task 6: Finish

- [ ] README and CLI help. Version 0.3.0.
- [ ] Full checks, a fresh review of the whole branch, test on the owner's PC, pull request.
