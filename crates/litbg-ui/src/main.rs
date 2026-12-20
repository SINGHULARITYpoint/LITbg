//! LITbg control panel. A thin Tauri shell over the engine's named-pipe API: it holds no
//! playback state, so closing the window ends the process and frees all of its memory
//! (including WebView2) while the engine keeps the wallpaper running.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use litbg_ipc::{Request, Response, Status};
use serde::Serialize;

const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv"];
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn call(req: Request) -> Result<Response, String> {
    let r = litbg_ipc::send(&req).map_err(|e| e.to_string())?;
    if r.ok { Ok(r) } else { Err(r.error.unwrap_or_else(|| "failed".into())) }
}

fn sibling(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn default_library() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_default().join("LITbg").join("library")
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn ensure_engine() -> Result<bool, String> {
    if litbg_ipc::is_running() {
        return Ok(true);
    }
    let exe = sibling(litbg_ipc::ENGINE_EXE);
    std::process::Command::new(&exe).spawn().map_err(|e| format!("starting {}: {e}", exe.display()))?;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if litbg_ipc::is_running() {
            return Ok(true);
        }
    }
    Err("the engine did not start".into())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn status() -> Result<Status, String> {
    call(Request::Status)?.status.ok_or_else(|| "no status".into())
}

#[derive(Serialize)]
struct LibItem {
    name: String,
    path: PathBuf,
    size_mb: f64,
    thumb: Option<String>,
}

fn library_dir() -> PathBuf {
    status().map(|s| s.library_path).unwrap_or_else(|_| default_library())
}

fn is_video(p: &Path) -> bool {
    p.extension().map(|e| VIDEO_EXTS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str())).unwrap_or(false)
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn library() -> Vec<LibItem> {
    let dir = library_dir();
    let mut items: Vec<LibItem> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_video(p))
        .map(|p| {
            let size_mb = std::fs::metadata(&p).map(|m| m.len() as f64 / 1048576.0).unwrap_or(0.0);
            let jpg = p.with_extension("jpg");
            let thumb = std::fs::read(&jpg)
                .ok()
                .filter(|b| b.len() < 2 * 1024 * 1024)
                .map(|b| format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(b)));
            LibItem { name: p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), path: p, size_mb, thumb }
        })
        .collect();
    items.sort_by_key(|a| a.name.to_lowercase());
    items
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn add_videos(paths: Vec<PathBuf>) -> Result<usize, String> {
    let dir = library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut added = 0;
    for p in paths.iter().filter(|p| is_video(p)) {
        let Some(name) = p.file_name() else { continue };
        let dest = dir.join(name);
        if !dest.exists() {
            std::fs::copy(p, &dest).map_err(|e| format!("{}: {e}", p.display()))?;
            added += 1;
        }
    }
    Ok(added)
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn remove_video(path: PathBuf) -> Result<(), String> {
    let dir = library_dir();
    if path.parent() != Some(dir.as_path()) {
        return Err("only files inside the LITbg library can be removed".into());
    }
    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(path.with_extension("jpg"));
    Ok(())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn set_wallpaper(monitor: String, path: PathBuf) -> Result<(), String> {
    call(Request::SetWallpaper { monitor, path }).map(|_| ())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn clear_wallpaper(monitor: String) -> Result<(), String> {
    call(Request::ClearWallpaper { monitor }).map(|_| ())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn set_paused(paused: bool) -> Result<(), String> {
    call(if paused { Request::Pause } else { Request::Resume }).map(|_| ())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn set_settings(pause_on_maximized: Option<bool>, pause_on_battery: Option<bool>, release_after_secs: Option<u64>) -> Result<(), String> {
    call(Request::SetSettings { pause_on_maximized, pause_on_battery, release_after_secs }).map(|_| ())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn import_lively() -> Result<Vec<String>, String> {
    call(Request::ImportLively).map(|r| r.messages)
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn quit_engine() -> Result<(), String> {
    call(Request::Quit).map(|_| ())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn autostart() -> bool {
    #[cfg(windows)]
    {
        windows_registry::CURRENT_USER.open(RUN_KEY).and_then(|k| k.get_string("LITbg")).is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(not(windows))]
#[tauri::command(async)]
fn set_autostart(_enable: bool) -> Result<(), String> {
    Err("Start with the system is only available on Windows so far".into())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[cfg(windows)]
#[tauri::command(async)]
fn set_autostart(enable: bool) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER.create(RUN_KEY).map_err(|e| e.to_string())?;
    if enable {
        let exe = sibling(litbg_ipc::ENGINE_EXE);
        key.set_string("LITbg", format!("\"{}\"", exe.display())).map_err(|e| e.to_string())
    } else {
        match key.remove_value("LITbg") {
            Ok(()) => Ok(()),
            Err(e) if e.code().0 as u32 == 0x80070002 => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            ensure_engine,
            status,
            library,
            add_videos,
            remove_video,
            set_wallpaper,
            clear_wallpaper,
            set_paused,
            set_settings,
            import_lively,
            quit_engine,
            autostart,
            set_autostart
        ])
        .run(tauri::generate_context!())
        .expect("LITbg app failed to start");
}
