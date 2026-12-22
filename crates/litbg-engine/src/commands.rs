//! Applies control requests (from the CLI or the Tauri app) to the engine's state.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use litbg_ipc::{MonitorStatus, Request, Response, Status};

use crate::config::{Assignment, Config};
use crate::shared::MonitorInfo as Monitor;
use crate::shared;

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

fn save(ctx: &Ctx) -> Result<(), String> {
    ctx.cfg.save(ctx.cfg_path).map_err(|e| format!("saving {}: {e}", ctx.cfg_path.display()))
}

pub fn status(ctx: &Ctx) -> Status {
    let plan = shared::plan(ctx.cfg, ctx.video_override.as_ref(), ctx.monitors);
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
        config_path: ctx.cfg_path.to_path_buf(),
        library_path: library_dir(ctx.cfg_path),
        pause_on_maximized: ctx.cfg.pause_on_maximized,
        pause_on_battery: ctx.cfg.pause_on_battery,
        release_after_secs: ctx.cfg.release_after_secs,
    }
}

/// Returns the response and whether playback must be rebuilt.
pub fn handle(req: Request, ctx: &mut Ctx) -> (Response, bool) {
    match req {
        Request::Status => (Response { status: Some(status(ctx)), ..Response::ok() }, false),
        Request::SetWallpaper { monitor, path } => {
            // A web address is kept as typed; anything else must be a real file or folder.
            let path = if litbg_ipc::is_url(&path.to_string_lossy()) {
                PathBuf::from(path.to_string_lossy().trim())
            } else {
                match std::fs::canonicalize(&path) {
                    Ok(p) => PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string()),
                    Err(e) => return (Response::err(format!("{}: {e}", path.display())), false),
                }
            };
            if litbg_ipc::kind_of(&path).is_none() {
                return (
                    Response::err(format!(
                        "not something LITbg can show: {} (use a video, a picture or GIF, an .html file, a folder with index.html, or a web address)",
                        path.display()
                    )),
                    false,
                );
            }
            #[cfg(not(windows))]
            if litbg_ipc::kind_of(&path) != Some(litbg_ipc::Kind::Video) {
                return (Response::err("web pages and pictures can only be shown on Windows so far; use a video here"), false);
            }
            let devices = match resolve(ctx.monitors, &monitor) {
                Ok(d) => d,
                Err(e) => return (Response::err(e), false),
            };
            *ctx.video_override = None;
            let all = monitor == "*" || monitor == "-1" || monitor.eq_ignore_ascii_case("all");
            if all {
                ctx.cfg.wallpapers = vec![Assignment { monitor: "*".into(), path }];
            } else {
                expand_wildcard(ctx.cfg, ctx.monitors);
                ctx.cfg.wallpapers.retain(|a| !devices.iter().any(|d| d.eq_ignore_ascii_case(&a.monitor)));
                for d in devices {
                    ctx.cfg.wallpapers.push(Assignment { monitor: d, path: path.clone() });
                }
            }
            match save(ctx) {
                Ok(()) => (Response::ok(), true),
                Err(e) => (Response::err(e), true),
            }
        }
        Request::ClearWallpaper { monitor } => {
            let devices = match resolve(ctx.monitors, &monitor) {
                Ok(d) => d,
                Err(e) => return (Response::err(e), false),
            };
            *ctx.video_override = None;
            expand_wildcard(ctx.cfg, ctx.monitors);
            ctx.cfg.wallpapers.retain(|a| !devices.iter().any(|d| d.eq_ignore_ascii_case(&a.monitor)));
            match save(ctx) {
                Ok(()) => (Response::ok(), true),
                Err(e) => (Response::err(e), true),
            }
        }
        Request::Pause => {
            crate::state::USER_PAUSED.store(true, Ordering::SeqCst);
            (Response::ok(), false)
        }
        Request::Resume => {
            crate::state::USER_PAUSED.store(false, Ordering::SeqCst);
            (Response::ok(), false)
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
                Ok(()) => (Response::ok(), false),
                Err(e) => (Response::err(e), false),
            }
        }
        Request::SetTaskbar { mode, tint, hide_line, maximized } => {
            #[cfg(not(windows))]
            {
                let _ = (mode, tint, hide_line, maximized);
                return (Response::err("the translucent taskbar is Windows only"), false);
            }
            #[cfg(windows)]
            {
                if let Some(m) = mode {
                    let m = m.to_ascii_lowercase();
                    if !["off", "clear", "solid", "acrylic"].contains(&m.as_str()) {
                        return (Response::err("mode must be off, clear, solid or acrylic"), false);
                    }
                    ctx.cfg.taskbar.mode = m;
                }
                if let Some(t) = tint {
                    if t.len() != 8 || u32::from_str_radix(&t, 16).is_err() {
                        return (Response::err("tint must be 8 hex digits, AARRGGBB (for example 80000000)"), false);
                    }
                    ctx.cfg.taskbar.tint = t.to_ascii_uppercase();
                }
                if let Some(m) = maximized {
                    let m = m.to_ascii_lowercase();
                    if !["same", "off", "clear", "solid", "acrylic"].contains(&m.as_str()) {
                        return (Response::err("maximized must be same, off, clear, solid or acrylic"), false);
                    }
                    ctx.cfg.taskbar.maximized = m;
                }
                if let Some(h) = hide_line {
                    ctx.cfg.taskbar.hide_line = h;
                }
                crate::state::TASKBAR_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
                match save(ctx) {
                    Ok(()) => (Response::ok(), false),
                    Err(e) => (Response::err(e), false),
                }
            }
        }
        Request::ImportLively => match import_lively(ctx.cfg_path) {
            Ok((imported, report)) => {
                *ctx.video_override = None;
                ctx.cfg.wallpapers = imported.wallpapers;
                let saved = save(ctx);
                let mut r = match saved {
                    Ok(()) => Response::ok(),
                    Err(e) => Response::err(e),
                };
                r.messages = report;
                (r, true)
            }
            Err(e) => (Response::err(e), false),
        },
        Request::Reload => match Config::load(ctx.cfg_path) {
            Some(c) => {
                *ctx.cfg = c;
                #[cfg(windows)]
                crate::state::TASKBAR_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
                (Response::ok(), true)
            }
            None => (Response::err(format!("could not read {}", ctx.cfg_path.display())), false),
        },
        Request::Quit => {
            crate::state::QUIT.store(true, Ordering::SeqCst);
            (Response::ok(), false)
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
