//! newBG's settings file (`%APPDATA%\newBG\config.json` unless `--config` is given).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Assignment {
    /// GDI device name such as `\\.\DISPLAY2`, or `*` for every monitor.
    pub monitor: String,
    pub path: PathBuf,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    #[serde(default)]
    pub wallpapers: Vec<Assignment>,
    /// Stop decoding while a maximized window covers the monitor (it can't be seen anyway).
    #[serde(default = "yes")]
    pub pause_on_maximized: bool,
    #[serde(default)]
    pub pause_on_battery: bool,
    /// Seconds paused before decoders and surfaces are released entirely.
    #[serde(default = "default_release_after")]
    pub release_after_secs: u64,
}

fn default_release_after() -> u64 {
    20
}

impl Default for Config {
    fn default() -> Self {
        Self {
            wallpapers: Vec::new(),
            pause_on_maximized: true,
            pause_on_battery: false,
            release_after_secs: default_release_after(),
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("newBG").join("config.json")
}

impl Config {
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        match serde_json::from_str(&text) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("config {}: {e}", path.display());
                None
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default())
    }

    /// The video for a monitor: an exact match first, then `*`.
    pub fn video_for(&self, device: &str) -> Option<&Path> {
        self.wallpapers
            .iter()
            .find(|a| a.monitor.eq_ignore_ascii_case(device))
            .or_else(|| self.wallpapers.iter().find(|a| a.monitor == "*"))
            .map(|a| a.path.as_path())
    }
}
