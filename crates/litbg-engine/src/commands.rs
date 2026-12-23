//! Applies control requests (from the CLI or the Tauri app) to the engine's state.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use litbg_ipc::{MonitorStatus, PlaylistUse, Request, Response, Setup, Show, Status};

use crate::config::{Assignment, Config};
use crate::director::Director;
use crate::sense::Senses;
use crate::shared::{self, MonitorInfo as Monitor};

pub struct Ctx<'a> {
    pub cfg: &'a mut Config,
    pub cfg_path: &'a Path,
    pub video_override: &'a mut Option<PathBuf>,
    pub monitors: &'a [Monitor],
    /// Device names of monitors currently showing frames.
    pub visible: Vec<String>,
    pub idle: bool,
    /// Memory used by the web view helper right now, in MB (0 when none is running).
    pub web_ram_mb: f64,
    /// What the translucent taskbar is doing ("off", "acrylic, active", ...).
    pub taskbar_note: String,
    /// The words next to the taskbar clock, and the place the weather is for.
    pub taskbar_info: (String, String),
    pub director: &'a mut Director,
    pub senses: &'a Senses,
    /// Screens nobody can see right now.
    pub hidden: &'a [String],
    pub notes: Vec<String>,
}

/// What the main loop has to do after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    /// Ask the director again and switch the screens that changed.
    Plan,
    /// Tear everything down and start over.
    Rebuild,
}

pub fn library_dir(cfg_path: &Path) -> PathBuf {
    cfg_path.parent().map(|d| d.join("library")).unwrap_or_else(|| PathBuf::from("library"))
}

/// Resolves "*", a 1-based index, or a device name to device names.
fn resolve(monitors: &[Monitor], spec: &str) -> Result<Vec<String>, String> {
    if spec == "*" || spec == "-1" || spec.eq_ignore_ascii_case("all") {
        return Ok(monitors.iter().map(|m| m.device.clone()).collect());
    }
    if let Ok(i) = spec.parse::<usize>() {
        return monitors
            .get(i.wrapping_sub(1))
            .map(|m| vec![m.device.clone()])
            .ok_or_else(|| format!("no monitor {i} (there are {})", monitors.len()));
    }
    monitors
        .iter()
        .find(|m| m.device.eq_ignore_ascii_case(spec))
        .map(|m| vec![m.device.clone()])
        .ok_or_else(|| format!("no monitor named {spec}"))
}

/// Replaces a `*` entry with one entry per monitor so single monitors can be changed.
fn expand_wildcard(cfg: &mut Config, monitors: &[Monitor]) {
    if let Some(i) = cfg.wallpapers.iter().position(|a| a.monitor == "*") {
        let path = cfg.wallpapers.remove(i).path;
        for m in monitors {
            if !cfg.wallpapers.iter().any(|a| a.monitor.eq_ignore_ascii_case(&m.device)) {
                cfg.wallpapers.push(Assignment { monitor: m.device.clone(), path: path.clone() });
            }
        }
    }
}

/// Makes `path` the plain wallpaper of some screens.
fn assign(cfg: &mut Config, monitors: &[Monitor], devices: &[String], path: &Path) {
    // A screen's own entry goes before the one for all screens, which stays for the others.
    cfg.wallpapers.retain(|a| !devices.iter().any(|d| d.eq_ignore_ascii_case(&a.monitor)));
    cfg.wallpapers.extend(devices.iter().map(|d| Assignment { monitor: d.clone(), path: path.to_path_buf() }));
    // The same on every screen: say so, and new screens get it too. Screens that are unplugged
    // right now keep what they had.
    if monitors.iter().all(|m| cfg.video_for(&m.device) == Some(path)) {
        cfg.wallpapers.retain(|a| a.monitor != "*" && !connected(monitors, &a.monitor));
        cfg.wallpapers.push(Assignment { monitor: "*".into(), path: path.to_path_buf() });
    }
}

fn connected(monitors: &[Monitor], device: &str) -> bool {
    monitors.iter().any(|m| m.device.eq_ignore_ascii_case(device))
}

/// Starts a playlist on some screens, over a schedule or an app rule too. On all of them it runs
/// as one, so the screens stay together.
fn start_playlist(ctx: &mut Ctx, devices: &[String], playlist: &str) {
    let start = |monitor: &str| PlaylistUse { monitor: monitor.into(), playlist: playlist.into() };
    let playing = &mut ctx.cfg.auto.playing;
    if devices.len() == ctx.monitors.len() {
        playing.retain(|u| u.monitor != "*" && !connected(ctx.monitors, &u.monitor));
        playing.push(start("*"));
        ctx.director.pick_playlist(devices, "*", playlist);
    } else {
        playing.retain(|u| !devices.iter().any(|d| d.eq_ignore_ascii_case(&u.monitor)));
        for d in devices {
            playing.push(start(d));
            ctx.director.pick_playlist(std::slice::from_ref(d), d, playlist);
        }
    }
}

/// Stops the playlists on some screens. One that ran on all screens goes on, on each of the others.
fn stop_playlists(cfg: &mut Config, monitors: &[Monitor], devices: &[String]) {
    let playing = &mut cfg.auto.playing;
    if let Some(i) = playing.iter().position(|u| u.monitor == "*") {
        let playlist = playing.remove(i).playlist;
        for m in monitors {
            if !playing.iter().any(|u| u.monitor.eq_ignore_ascii_case(&m.device)) {
                playing.push(PlaylistUse { monitor: m.device.clone(), playlist: playlist.clone() });
            }
        }
    }
    playing.retain(|u| !devices.iter().any(|d| d.eq_ignore_ascii_case(&u.monitor)));
}

/// Saves the settings and has the main loop show the result, on hidden screens too.
fn replan(ctx: &mut Ctx) -> (Response, Change) {
    *ctx.video_override = None;
    ctx.director.forgive();
    match save(ctx) {
        Ok(()) => (Response::ok(), Change::Plan),
        Err(e) => (Response::err(e), Change::Plan),
    }
}

/// Next or previous wallpaper on some screens; also used by the tray and the hotkeys.
pub fn step(ctx: &mut Ctx, monitor: &str, forward: bool) -> (Response, Change) {
    let devices = match resolve(ctx.monitors, monitor) {
        Ok(d) => d,
        Err(e) => return (Response::err(e), Change::Nothing),
    };
    let library = litbg_ipc::library_items(&library_dir(ctx.cfg_path));
    let before = ctx.director.plan();
    let input = ctx.senses.input(ctx.monitors, ctx.hidden);
    let picks = ctx.director.step(ctx.cfg, &input, &devices, forward, &library);
    for (device, path) in &picks {
        assign(ctx.cfg, ctx.monitors, std::slice::from_ref(device), path);
    }
    ctx.director.tick(ctx.cfg, &input);
    let (mut response, change) = replan(ctx);
    if ctx.director.plan() == before {
        response.messages.push("there is nothing else to show: add wallpapers to the library or start a playlist".into());
    }
    (response, change)
}

fn save(ctx: &Ctx) -> Result<(), String> {
    ctx.cfg.save(ctx.cfg_path).map_err(|e| format!("saving {}: {e}", ctx.cfg_path.display()))
}

pub fn status(ctx: &Ctx) -> Status {
    // A video from the command line (`--video`) goes over everything.
    let plan = match ctx.video_override {
        Some(_) => shared::plan(ctx.cfg, ctx.video_override.as_ref(), ctx.monitors),
        None => ctx.director.plan(),
    };
    let visible = &ctx.visible;
    let (ram_mb, _) = crate::memory_mb_ws();
    Status {
        version: env!("CARGO_PKG_VERSION").into(),
        user_paused: crate::state::USER_PAUSED.load(Ordering::SeqCst),
        paused: ctx.idle,
        monitors: ctx
            .monitors
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let (width, height) = (m.width, m.height);
                MonitorStatus {
                    index: i + 1,
                    device: m.device.clone(),
                    width,
                    height,
                    primary: m.primary,
                    path: plan.iter().find(|(pd, _)| *pd == m.device).map(|(_, p)| p.clone()),
                    playing: !ctx.idle && visible.contains(&m.device),
                    why: if ctx.video_override.is_some() { String::new() } else { ctx.director.why(&m.device) },
                }
            })
            .collect(),
        ram_mb,
        web_ram_mb: ctx.web_ram_mb,
        taskbar: ctx.taskbar_note.clone(),
        taskbar_mode: ctx.cfg.taskbar.mode.clone(),
        taskbar_tint: ctx.cfg.taskbar.tint.clone(),
        taskbar_hide_line: ctx.cfg.taskbar.hide_line,
        taskbar_maximized: ctx.cfg.taskbar.maximized.clone(),
        taskbar_extras: ctx.cfg.taskbar.extras.clone(),
        taskbar_info: ctx.taskbar_info.0.clone(),
        weather_place: ctx.taskbar_info.1.clone(),
        config_path: ctx.cfg_path.to_path_buf(),
        library_path: library_dir(ctx.cfg_path),
        pause_on_maximized: ctx.cfg.pause_on_maximized,
        pause_on_battery: ctx.cfg.pause_on_battery,
        release_after_secs: ctx.cfg.release_after_secs,
        auto: ctx.cfg.auto.clone(),
        notes: ctx.notes.clone(),
    }
}

pub fn handle(req: Request, ctx: &mut Ctx) -> (Response, Change) {
    match req {
        Request::Status => (Response { status: Some(status(ctx)), ..Response::ok() }, Change::Nothing),
        Request::SetWallpaper { monitor, path } => {
            // A web address is kept as typed; anything else must be a real file or folder.
            let path = if litbg_ipc::is_url(&path.to_string_lossy()) {
                PathBuf::from(path.to_string_lossy().trim())
            } else {
                match std::fs::canonicalize(&path) {
                    Ok(p) => PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string()),
                    Err(e) => return (Response::err(format!("{}: {e}", path.display())), Change::Nothing),
                }
            };
            if litbg_ipc::kind_of(&path).is_none() {
                return (
                    Response::err(format!(
                        "not something LITbg can show: {} (use a video, a picture or GIF, an .html file, a folder with index.html, or a web address)",
                        path.display()
                    )),
                    Change::Nothing,
                );
            }
            #[cfg(not(windows))]
            if litbg_ipc::kind_of(&path) != Some(litbg_ipc::Kind::Video) {
                return (Response::err("web pages and pictures can only be shown on Windows so far; use a video here"), Change::Nothing);
            }
            let devices = match resolve(ctx.monitors, &monitor) {
                Ok(d) => d,
                Err(e) => return (Response::err(e), Change::Nothing),
            };
            assign(ctx.cfg, ctx.monitors, &devices, &path);
            ctx.director.pick(&devices, &path);
            replan(ctx)
        }
        Request::ClearWallpaper { monitor } => {
            let devices = match resolve(ctx.monitors, &monitor) {
                Ok(d) => d,
                Err(e) => return (Response::err(e), Change::Nothing),
            };
            expand_wildcard(ctx.cfg, ctx.monitors);
            ctx.cfg.wallpapers.retain(|a| !devices.iter().any(|d| d.eq_ignore_ascii_case(&a.monitor)));
            stop_playlists(ctx.cfg, ctx.monitors, &devices);
            ctx.director.release(&devices);
            replan(ctx)
        }
        Request::Pause => {
            crate::state::USER_PAUSED.store(true, Ordering::SeqCst);
            (Response::ok(), Change::Nothing)
        }
        Request::Resume => {
            crate::state::USER_PAUSED.store(false, Ordering::SeqCst);
            (Response::ok(), Change::Nothing)
        }
        Request::SetSettings { pause_on_maximized, pause_on_battery, release_after_secs } => {
            if let Some(v) = pause_on_maximized {
                ctx.cfg.pause_on_maximized = v;
            }
            if let Some(v) = pause_on_battery {
                ctx.cfg.pause_on_battery = v;
            }
            if let Some(v) = release_after_secs {
                ctx.cfg.release_after_secs = v.clamp(5, 3600);
            }
            match save(ctx) {
                Ok(()) => (Response::ok(), Change::Nothing),
                Err(e) => (Response::err(e), Change::Nothing),
            }
        }
        Request::SetTaskbar { mode, tint, hide_line, maximized } => {
            #[cfg(not(windows))]
            {
                let _ = (mode, tint, hide_line, maximized);
                (Response::err("the translucent taskbar is Windows only"), Change::Nothing)
            }
            #[cfg(windows)]
            {
                if let Some(m) = mode {
                    let m = m.to_ascii_lowercase();
                    if !["off", "clear", "solid", "acrylic"].contains(&m.as_str()) {
                        return (Response::err("mode must be off, clear, solid or acrylic"), Change::Nothing);
                    }
                    ctx.cfg.taskbar.mode = m;
                }
                if let Some(t) = tint {
                    if t.len() != 8 || u32::from_str_radix(&t, 16).is_err() {
                        return (Response::err("tint must be 8 hex digits, AARRGGBB (for example 80000000)"), Change::Nothing);
                    }
                    ctx.cfg.taskbar.tint = t.to_ascii_uppercase();
                }
                if let Some(m) = maximized {
                    let m = m.to_ascii_lowercase();
                    if !["same", "off", "clear", "solid", "acrylic"].contains(&m.as_str()) {
                        return (Response::err("maximized must be same, off, clear, solid or acrylic"), Change::Nothing);
                    }
                    ctx.cfg.taskbar.maximized = m;
                }
                if let Some(h) = hide_line {
                    ctx.cfg.taskbar.hide_line = h;
                }
                crate::state::TASKBAR_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
                match save(ctx) {
                    Ok(()) => (Response::ok(), Change::Nothing),
                    Err(e) => (Response::err(e), Change::Nothing),
                }
            }
        }
        Request::SetTaskbarExtras { mut extras } => {
            if let Err(e) = extras.check() {
                return (Response::err(e), Change::Nothing);
            }
            #[cfg(not(windows))]
            return (Response::err("the smarter taskbar is Windows only"), Change::Nothing);
            #[cfg(windows)]
            {
                ctx.cfg.taskbar.extras = extras;
                crate::state::TASKBAR_DIRTY.store(true, Ordering::SeqCst);
                match save(ctx) {
                    Ok(()) => (Response::ok(), Change::Nothing),
                    Err(e) => (Response::err(e), Change::Nothing),
                }
            }
        }
        Request::ImportLively => match import_lively(ctx.cfg_path) {
            Ok((imported, report)) => {
                ctx.cfg.wallpapers = imported.wallpapers;
                let devices: Vec<String> = ctx.monitors.iter().map(|m| m.device.clone()).collect();
                ctx.director.release(&devices);
                let (mut r, change) = replan(ctx);
                r.messages = report;
                (r, change)
            }
            Err(e) => (Response::err(e), Change::Nothing),
        },
        Request::Next { monitor } => step(ctx, &monitor, true),
        Request::Prev { monitor } => step(ctx, &monitor, false),
        Request::UsePlaylist { monitor, name } => {
            let devices = match resolve(ctx.monitors, &monitor) {
                Ok(d) => d,
                Err(e) => return (Response::err(e), Change::Nothing),
            };
            if let Some(n) = &name
                && ctx.cfg.auto.playlist(n).is_none()
            {
                return (Response::err(format!("there is no playlist called {n}")), Change::Nothing);
            }
            match name {
                Some(playlist) => start_playlist(ctx, &devices, &playlist),
                None => {
                    stop_playlists(ctx.cfg, ctx.monitors, &devices);
                    ctx.director.release(&devices);
                }
            }
            replan(ctx)
        }
        Request::SaveSetup { name } => {
            let name = name.trim().to_string();
            let shows = ctx.director.snapshot(ctx.monitors);
            if name.is_empty() {
                return (Response::err("a setup needs a name"), Change::Nothing);
            }
            if shows.is_empty() {
                return (Response::err("nothing is on the screens, so there is nothing to save"), Change::Nothing);
            }
            match ctx.cfg.auto.setups.iter_mut().find(|s| s.name == name) {
                Some(s) => s.shows = shows,
                None => ctx.cfg.auto.setups.push(Setup { name, shows }),
            }
            replan(ctx)
        }
        Request::LoadSetup { name } => {
            let Some(setup) = ctx.cfg.auto.setup(&name).cloned() else {
                return (Response::err(format!("there is no setup called {name}")), Change::Nothing);
            };
            let devices: Vec<String> =
                ctx.monitors.iter().map(|m| m.device.clone()).filter(|d| setup.show_for(d).is_some()).collect();
            stop_playlists(ctx.cfg, ctx.monitors, &devices);
            ctx.director.release(&devices);
            if let ([Show { playlist: Some(l), .. }], true) = (&setup.shows[..], devices.len() == ctx.monitors.len()) {
                start_playlist(ctx, &devices, l);
                return replan(ctx);
            }
            for d in &devices {
                let one = std::slice::from_ref(d);
                match setup.show_for(d) {
                    Some(Show { path: Some(path), .. }) => {
                        assign(ctx.cfg, ctx.monitors, one, path);
                        ctx.director.pick(one, path);
                    }
                    Some(Show { playlist: Some(l), .. }) => start_playlist(ctx, one, l),
                    _ => {}
                }
            }
            replan(ctx)
        }
        Request::SetAuto { mut auto } => {
            if let Err(e) = auto.check() {
                return (Response::err(e), Change::Nothing);
            }
            ctx.cfg.auto = auto;
            crate::state::HOTKEYS_DIRTY.store(true, Ordering::SeqCst);
            replan(ctx)
        }
        Request::Reload => match Config::load(ctx.cfg_path) {
            Some(c) => {
                *ctx.cfg = c;
                #[cfg(windows)]
                crate::state::TASKBAR_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
                crate::state::HOTKEYS_DIRTY.store(true, Ordering::SeqCst);
                (Response::ok(), Change::Rebuild)
            }
            None => (Response::err(format!("could not read {}", ctx.cfg_path.display())), Change::Nothing),
        },
        Request::Quit => {
            crate::state::QUIT.store(true, Ordering::SeqCst);
            (Response::ok(), Change::Nothing)
        }
    }
}

#[cfg(windows)]
fn import_lively(cfg_path: &Path) -> Result<(Config, Vec<String>), String> {
    crate::lively::import(&library_dir(cfg_path))
}

#[cfg(not(windows))]
fn import_lively(_cfg_path: &Path) -> Result<(Config, Vec<String>), String> {
    Err("Lively Wallpaper only exists on Windows, so there is nothing to import".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use litbg_ipc::{Auto, Playlist, Schedule, Slot};

    struct Desk {
        cfg: Config,
        dir: PathBuf,
        over: Option<PathBuf>,
        monitors: Vec<Monitor>,
        director: Director,
        senses: Senses,
        hidden: Vec<String>,
    }

    impl Desk {
        /// Two screens, A and B, and a library with v1.mp4, v2.mp4 and v3.mp4.
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("litbg-cmd-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("library")).unwrap();
            for v in ["v1", "v2", "v3"] {
                std::fs::write(dir.join(format!("library/{v}.mp4")), "x").unwrap();
            }
            let dir = PathBuf::from(std::fs::canonicalize(dir).unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
            let monitors = ["A", "B"].map(|d| Monitor { device: d.into(), width: 1, height: 1, primary: d == "A" }).to_vec();
            Self { cfg: Config::default(), dir, over: None, monitors, director: Director::new(1), senses: Senses::new(), hidden: Vec::new() }
        }
        fn file(&self, v: &str) -> PathBuf {
            self.dir.join("library").join(format!("{v}.mp4"))
        }
        fn send(&mut self, req: Request) -> (Response, Change) {
            let path = self.dir.join("config.json");
            handle(req, &mut Ctx {
                cfg: &mut self.cfg,
                cfg_path: &path,
                video_override: &mut self.over,
                monitors: &self.monitors,
                visible: Vec::new(),
                idle: false,
                web_ram_mb: 0.0,
                taskbar_note: String::new(),
                taskbar_info: Default::default(),
                director: &mut self.director,
                senses: &self.senses,
                hidden: &self.hidden,
                notes: vec!["a note".into()],
            })
        }
        fn ok(&mut self, req: Request) -> Response {
            let (r, _) = self.send(req);
            assert!(r.ok, "{:?}", r.error);
            r
        }
        /// What the screens show, as file names.
        fn see(&mut self) -> String {
            let out = self.director.tick(&self.cfg, &self.senses.input(&self.monitors, &self.hidden));
            out.plan.iter().map(|(_, p)| p.file_stem().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
        }
        fn set(&mut self, monitor: &str, v: &str) {
            let path = self.file(v);
            self.ok(Request::SetWallpaper { monitor: monitor.into(), path });
        }
        fn with_list(mut self) -> Self {
            let items = vec![self.file("v2"), self.file("v3")];
            let list = Playlist { name: "list".into(), items, every_secs: 3600, shuffle: false };
            self.ok(Request::SetAuto { auto: Auto { playlists: vec![list], ..Default::default() } });
            self
        }
        fn play(&mut self, monitor: &str, name: Option<&str>) -> Response {
            self.send(Request::UsePlaylist { monitor: monitor.into(), name: name.map(Into::into) }).0
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn next_and_prev_walk_the_library_and_are_saved() {
        let mut d = Desk::new("next");
        d.set("*", "v1");
        assert_eq!(d.see(), "v1 v1");
        let (r, change) = d.send(Request::Next { monitor: "*".into() });
        assert!(r.ok);
        assert_eq!(change, Change::Plan);
        assert_eq!(d.see(), "v2 v2");
        assert_eq!(d.cfg.wallpapers.len(), 1);
        d.ok(Request::Prev { monitor: "2".into() });
        assert_eq!(d.see(), "v2 v1");
        let saved = Config::load(&d.dir.join("config.json")).unwrap();
        assert_eq!(saved.video_for("B"), Some(d.file("v1").as_path()));
    }

    #[test]
    fn next_with_nothing_else_to_show_says_so() {
        let mut d = Desk::new("alone");
        std::fs::remove_dir_all(d.dir.join("library")).unwrap();
        assert_eq!(d.ok(Request::Next { monitor: "*".into() }).messages.len(), 1);
    }

    #[test]
    fn a_playlist_starts_and_stops_per_screen() {
        let mut d = Desk::new("playlist").with_list();
        d.set("*", "v1");
        assert!(!d.play("*", Some("nope")).ok);
        assert!(d.play("*", Some("list")).ok);
        assert_eq!(d.see(), "v2 v2");
        assert!(d.play("1", None).ok);
        assert_eq!(d.see(), "v1 v2");
        d.ok(Request::Next { monitor: "*".into() });
        assert_eq!(d.see(), "v2 v3");
        assert!(d.play("*", None).ok);
        assert_eq!(d.see(), "v2 v1");
        assert!(d.cfg.auto.playing.is_empty());
    }

    #[test]
    fn starting_a_playlist_ends_a_pick() {
        let mut d = Desk::new("pick").with_list();
        d.play("*", Some("list"));
        d.see();
        d.set("*", "v1");
        assert_eq!(d.see(), "v1 v1");
        d.play("*", Some("list"));
        assert_eq!(d.see(), "v2 v2");
    }

    #[test]
    fn clearing_a_screen_also_stops_its_playlist() {
        let mut d = Desk::new("clear").with_list();
        d.set("*", "v1");
        d.play("*", Some("list"));
        d.ok(Request::ClearWallpaper { monitor: "1".into() });
        assert_eq!(d.see(), "v2");
        d.ok(Request::ClearWallpaper { monitor: "*".into() });
        assert_eq!(d.see(), "");
    }

    #[test]
    fn a_setup_is_saved_and_loaded() {
        let mut d = Desk::new("setup").with_list();
        assert!(!d.send(Request::SaveSetup { name: "empty".into() }).0.ok);
        d.set("*", "v1");
        d.play("2", Some("list"));
        assert_eq!(d.see(), "v1 v2");
        d.ok(Request::SaveSetup { name: " Mine ".into() });
        assert_eq!(d.cfg.auto.setups[0].name, "Mine");
        d.play("*", None);
        d.set("*", "v3");
        assert_eq!(d.see(), "v3 v3");
        d.ok(Request::LoadSetup { name: "Mine".into() });
        assert_eq!(d.see(), "v1 v2");
        d.ok(Request::SaveSetup { name: "Mine".into() });
        assert_eq!(d.cfg.auto.setups.len(), 1);
        assert!(!d.send(Request::LoadSetup { name: "nope".into() }).0.ok);
        assert!(!d.send(Request::SaveSetup { name: " ".into() }).0.ok);
    }

    #[test]
    fn loading_a_setup_leaves_screens_it_does_not_name() {
        let mut d = Desk::new("partial").with_list();
        d.play("*", Some("list"));
        let show = Show { monitor: "A".into(), path: Some(d.file("v1")), playlist: None };
        d.cfg.auto.setups.push(litbg_ipc::Setup { name: "s".into(), shows: vec![show] });
        d.ok(Request::LoadSetup { name: "s".into() });
        assert_eq!(d.see(), "v1 v2");
        assert_eq!(d.cfg.auto.playing, [PlaylistUse { monitor: "B".into(), playlist: "list".into() }]);
    }

    #[test]
    fn bad_settings_change_nothing() {
        let mut d = Desk::new("bad").with_list();
        let before = d.cfg.auto.clone();
        let slot = Slot { at: "26:00".into(), setup: "s".into() };
        let auto = Auto { schedule: Schedule { mode: "times".into(), slots: vec![slot], ..Default::default() }, ..Default::default() };
        let (r, change) = d.send(Request::SetAuto { auto });
        assert!(!r.ok);
        assert_eq!(change, Change::Nothing);
        assert_eq!(d.cfg.auto, before);
    }

    #[test]
    fn status_tells_what_runs_and_why() {
        let mut d = Desk::new("status").with_list();
        d.play("*", Some("list"));
        d.see();
        let s = d.ok(Request::Status).status.unwrap();
        assert_eq!(s.monitors[0].path, Some(d.file("v2")));
        assert_eq!(s.monitors[0].why, "playlist list");
        assert_eq!(s.auto, d.cfg.auto);
        assert_eq!(s.notes, ["a note"]);
    }

    #[test]
    fn a_change_while_undocked_keeps_the_other_screens_wallpaper() {
        let mut d = Desk::new("undock").with_list();
        d.set("A", "v1");
        d.set("B", "v2");
        let b = d.monitors.pop().unwrap();
        d.set("A", "v3");
        d.ok(Request::Next { monitor: "*".into() });
        d.play("*", Some("list"));
        d.play("*", None);
        d.monitors.push(b);
        assert_eq!(d.see(), "v1 v2");
    }

    #[test]
    fn a_change_while_undocked_keeps_the_other_screens_playlist() {
        let mut d = Desk::new("undock-list").with_list();
        let other = Playlist { name: "other".into(), items: vec![d.file("v1")], every_secs: 3600, shuffle: false };
        d.cfg.auto.playlists.push(other);
        d.play("B", Some("other"));
        let b = d.monitors.pop().unwrap();
        d.play("*", Some("list"));
        d.monitors.push(b);
        assert_eq!(d.see(), "v2 v1");
    }

    #[test]
    fn stopping_a_playlist_on_one_screen_leaves_a_pick_on_the_other() {
        let mut d = Desk::new("stop-one").with_list();
        d.set("*", "v3");
        d.play("*", Some("list"));
        d.see();
        d.set("B", "v1");
        assert_eq!(d.see(), "v2 v1");
        d.play("A", None);
        assert_eq!(d.see(), "v3 v1");
    }

    #[test]
    fn setups_and_playlists_started_by_hand_go_over_the_schedule() {
        let mut d = Desk::new("over").with_list();
        let one = |name: &str, path: Option<PathBuf>, playlist: Option<&str>| Setup {
            name: name.into(),
            shows: vec![Show { monitor: "*".into(), path, playlist: playlist.map(Into::into) }],
        };
        d.cfg.auto.setups = vec![one("day", Some(d.file("v1")), None), one("two", Some(d.file("v2")), None), one("list", None, Some("list"))];
        d.cfg.auto.schedule = Schedule { mode: "times".into(), slots: vec![Slot { at: "00:00".into(), setup: "day".into() }], ..Default::default() };
        assert_eq!(d.see(), "v1 v1");
        d.ok(Request::LoadSetup { name: "two".into() });
        assert_eq!(d.see(), "v2 v2");
        d.ok(Request::LoadSetup { name: "list".into() });
        d.ok(Request::Next { monitor: "*".into() });
        assert_eq!(d.see(), "v3 v3");
        d.set("*", "v1");
        d.play("*", Some("list"));
        assert_eq!(d.see(), "v3 v3");
        d.play("*", None);
        assert_eq!(d.see(), "v1 v1");
    }
}
