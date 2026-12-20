//! Reads Lively Wallpaper's library and current layout so existing users keep their setup.
//!
//! Lively from the Microsoft Store stores its data under the package's virtualized
//! `LocalCache\Local\Lively Wallpaper`, while the JSON inside still says
//! `%LOCALAPPDATA%\Lively Wallpaper`. Paths are remapped to whichever exists.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::{Assignment, Config};

/// Lively's WallpaperType values that newBG can play today.
const TYPE_VIDEO: i64 = 7;
const TYPE_VIDEO_STREAM: i64 = 10;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LayoutEntry {
    lively_screen: Screen,
    lively_info_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Screen {
    device_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Info {
    title: Option<String>,
    #[serde(rename = "Type")]
    kind: i64,
    file_name: Option<String>,
    #[serde(default)]
    is_absolute_path: bool,
    thumbnail: Option<String>,
}

/// Candidate Lively data folders, packaged (Store) install first.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        if let Ok(rd) = std::fs::read_dir(local.join("Packages")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().contains("LivelyWallpaper") {
                    out.push(e.path().join("LocalCache").join("Local").join("Lively Wallpaper"));
                }
            }
        }
        out.push(local.join("Lively Wallpaper"));
    }
    out.retain(|p| p.join("WallpaperLayout.json").exists());
    out
}

fn remap(data_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.exists() {
        return p;
    }
    // Rewrite "...\Lively Wallpaper\<rest>" onto the real data folder.
    let lower = raw.to_ascii_lowercase();
    if let Some(i) = lower.find("\\lively wallpaper\\") {
        let rest = &raw[i + "\\lively wallpaper\\".len()..];
        return data_dir.join(rest);
    }
    p
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Builds a newBG config from Lively's current per-monitor layout.
/// Returns the config plus a human-readable report of what was imported or skipped.
/// Videos are copied into `library`, so the setup keeps working after Lively is uninstalled
/// (uninstalling a Store app deletes its data folder).
pub fn import(library: &Path) -> Result<(Config, Vec<String>), String> {
    let dir = data_dirs().into_iter().next().ok_or("Lively data folder not found")?;
    let layout: Vec<LayoutEntry> =
        read_json(&dir.join("WallpaperLayout.json")).ok_or("could not read WallpaperLayout.json")?;
    let mut cfg = Config::default();
    let mut report = vec![format!("Lively data: {}", dir.display())];
    for entry in layout {
        let folder = remap(&dir, &entry.lively_info_path);
        let device = entry.lively_screen.device_name;
        let Some(info) = read_json::<Info>(&folder.join("LivelyInfo.json")) else {
            report.push(format!("{device}: skipped, no LivelyInfo.json in {}", folder.display()));
            continue;
        };
        let title = info.title.clone().unwrap_or_default();
        if info.kind != TYPE_VIDEO && info.kind != TYPE_VIDEO_STREAM {
            report.push(format!("{device}: skipped \"{title}\" (Lively type {}; only video is supported so far)", info.kind));
            continue;
        }
        let Some(file) = info.file_name else { continue };
        let path = if info.is_absolute_path { PathBuf::from(&file) } else { folder.join(&file) };
        if !path.exists() {
            report.push(format!("{device}: skipped \"{title}\", file missing: {}", path.display()));
            continue;
        }
        let dest = library.join(path.file_name().unwrap_or_default());
        if !dest.exists() {
            std::fs::create_dir_all(library).map_err(|e| format!("{}: {e}", library.display()))?;
            std::fs::copy(&path, &dest).map_err(|e| format!("copy {}: {e}", path.display()))?;
        }
        // Keep Lively's preview image next to the video (<stem>.jpg) for the app's library view.
        if let (Some(thumb), Some(stem)) = (info.thumbnail.as_ref(), dest.file_stem()) {
            let src = folder.join(thumb);
            let to = library.join(format!("{}.jpg", stem.to_string_lossy()));
            if src.exists() && !to.exists() {
                let _ = std::fs::copy(&src, &to);
            }
        }
        report.push(format!("{device}: \"{title}\" -> {}", dest.display()));
        cfg.wallpapers.push(Assignment { monitor: device, path: dest });
    }
    Ok((cfg, report))
}
