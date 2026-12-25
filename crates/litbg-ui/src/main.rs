//! LITbg control panel. A thin Tauri shell over the engine's named-pipe API: it holds no
//! playback state, so closing the window ends the process and frees all of its memory
//! (including WebView2) while the engine keeps the wallpaper running.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use litbg_ipc::{Request, Response, Status};
use serde::Serialize;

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
    // The same places as `default_path` in the engine's config.rs.
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        return litbg_ipc::autostart::config_dir().join("litbg").join("library");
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
    /// "video", "web page" or "picture"
    kind: String,
    size_mb: f64,
    thumb: Option<String>,
}

fn library_dir() -> PathBuf {
    status().map(|s| s.library_path).unwrap_or_else(|_| default_library())
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

fn data_url(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok().filter(|b| b.len() < 2 * 1024 * 1024)?;
    let mime = match p.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "png" | "apng" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    };
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn library() -> Vec<LibItem> {
    let dir = library_dir();
    litbg_ipc::library_items(&dir)
        .iter()
        .filter_map(|p| {
            let kind = litbg_ipc::kind_of(p)?;
            let size = if p.is_dir() { dir_size(p) } else { std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) };
            let thumb = data_url(&p.with_extension("jpg")).or_else(|| (kind == litbg_ipc::Kind::Image).then(|| data_url(p)).flatten());
            Some(LibItem {
                name: p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                path: p.clone(),
                kind: litbg_ipc::label(kind).into(),
                size_mb: size as f64 / 1048576.0,
                thumb,
            })
        })
        .collect()
}

// Commands run off the UI thread so pipe calls never freeze the window.
/// Copies videos, pictures, `.html` pages and folders (with `index.html`) into the library.
#[tauri::command(async)]
fn add_wallpapers(paths: Vec<PathBuf>) -> Result<usize, String> {
    let dir = library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut added = 0;
    for p in &paths {
        let Some(name) = p.file_name() else { continue };
        let dest = dir.join(name);
        if dest.exists() {
            continue;
        }
        if p.is_dir() {
            if litbg_ipc::kind_of(p).is_none() {
                return Err(format!("{} has no index.html, so it isn't a web wallpaper", p.display()));
            }
            copy_dir(p, &dest).map_err(|e| format!("{}: {e}", p.display()))?;
            added += 1;
        } else if litbg_ipc::kind_of(p).is_some() {
            // A lone .html file is copied alone; pages with scripts or images should be added as a folder.
            std::fs::copy(p, &dest).map_err(|e| format!("{}: {e}", p.display()))?;
            added += 1;
        }
    }
    Ok(added)
}

// Commands run off the UI thread so pipe calls never freeze the window.
/// Saves a web address in the library as a `.url` shortcut.
#[tauri::command(async)]
fn add_web_address(name: String, url: String) -> Result<(), String> {
    let url = url.trim().to_string();
    let url = if litbg_ipc::is_url(&url) { url } else { format!("https://{url}") };
    if !litbg_ipc::is_url(&url) || url.contains(['\r', '\n']) {
        return Err("that doesn't look like a web address".into());
    }
    let host = url.split("//").nth(1).unwrap_or("web page").split('/').next().unwrap_or("web page").to_string();
    let name = if name.trim().is_empty() { host } else { name.trim().to_string() };
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || " ._-".contains(c) { c } else { '_' }).collect();
    let dir = library_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(format!("{name}.url"));
    if dest.exists() {
        return Err(format!("\"{name}\" is already in the library"));
    }
    std::fs::write(&dest, format!("[InternetShortcut]\r\nURL={url}\r\n")).map_err(|e| e.to_string())
}

// Commands run off the UI thread so pipe calls never freeze the window.
#[tauri::command(async)]
fn remove_wallpaper(path: PathBuf) -> Result<(), String> {
    let dir = library_dir();
    if path.parent() != Some(dir.as_path()) {
        return Err("only items inside the LITbg library can be removed".into());
    }
    if path.is_dir() {
        std::fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
    } else {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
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

#[tauri::command(async)]
fn step_wallpaper(monitor: String, forward: bool) -> Result<Vec<String>, String> {
    call(if forward { Request::Next { monitor } } else { Request::Prev { monitor } }).map(|r| r.messages)
}

/// Starts a playlist on a screen, or stops the one that is running there.
#[tauri::command(async)]
fn use_playlist(monitor: String, name: Option<String>) -> Result<(), String> {
    call(Request::UsePlaylist { monitor, name }).map(|_| ())
}

#[tauri::command(async)]
fn save_setup(name: String) -> Result<(), String> {
    call(Request::SaveSetup { name }).map(|_| ())
}

#[tauri::command(async)]
fn load_setup(name: String) -> Result<(), String> {
    call(Request::LoadSetup { name }).map(|_| ())
}

/// Replaces playlists, setups, schedule, app rules and hotkeys.
#[tauri::command(async)]
fn set_auto(auto: litbg_ipc::Auto) -> Result<(), String> {
    call(Request::SetAuto { auto }).map(|_| ())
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

#[tauri::command(async)]
fn set_taskbar(mode: Option<String>, tint: Option<String>, hide_line: Option<bool>, maximized: Option<String>) -> Result<(), String> {
    call(Request::SetTaskbar { mode, tint, hide_line, maximized }).map(|_| ())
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
    #[cfg(target_os = "linux")]
    {
        litbg_ipc::autostart::file().exists()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
#[tauri::command(async)]
fn set_autostart(enable: bool) -> Result<(), String> {
    litbg_ipc::autostart::set(enable.then(|| sibling(litbg_ipc::ENGINE_EXE)).as_deref())
}

#[cfg(not(any(windows, target_os = "linux")))]
#[tauri::command(async)]
fn set_autostart(_enable: bool) -> Result<(), String> {
    Err("Starting when you sign in does not work on this system yet".into())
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
            add_wallpapers,
            add_web_address,
            remove_wallpaper,
            set_wallpaper,
            clear_wallpaper,
            step_wallpaper,
            use_playlist,
            save_setup,
            load_setup,
            set_auto,
            set_paused,
            set_settings,
            set_taskbar,
            import_lively,
            quit_engine,
            autostart,
            set_autostart
        ])
        .run(tauri::generate_context!())
        .expect("LITbg app failed to start");
}
