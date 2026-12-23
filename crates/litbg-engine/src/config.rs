//! LITbg's settings file (`%APPDATA%\LITbg\config.json` unless `--config` is given).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Assignment {
    /// Screen name such as `\\.\DISPLAY2` (Windows) or `DP-1` (Linux), or `*` for every monitor.
    pub monitor: String,
    pub path: PathBuf,
}

/// The translucent taskbar (Windows 10 and 11). `off` never touches Explorer.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TaskbarConfig {
    /// off, clear, solid or acrylic
    #[serde(default = "off")]
    pub mode: String,
    /// `AARRGGBB` hex
    #[serde(default = "default_tint")]
    pub tint: String,
    #[serde(default)]
    pub hide_line: bool,
    /// Look while a window is maximized: `same` (default), or off, clear, solid, acrylic.
    #[serde(default = "same")]
    pub maximized: String,
    /// Hiding, the wallpaper's colour, and the line next to the clock.
    #[serde(flatten)]
    pub extras: litbg_ipc::TaskbarExtras,
}

fn same() -> String {
    "same".into()
}

fn off() -> String {
    "off".into()
}

fn default_tint() -> String {
    "00000000".into()
}

impl Default for TaskbarConfig {
    fn default() -> Self {
        Self { mode: off(), tint: default_tint(), hide_line: false, maximized: same(), extras: Default::default() }
    }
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
    #[serde(default)]
    pub taskbar: TaskbarConfig,
    /// Playlists, setups, schedule, app rules and hotkeys.
    #[serde(flatten)]
    pub auto: litbg_ipc::Auto,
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
            taskbar: TaskbarConfig::default(),
            auto: Default::default(),
        }
    }
}

/// Where settings live: `%APPDATA%\LITbg`, `~/Library/Application Support/LITbg` or `$XDG_CONFIG_HOME/litbg`.
pub fn default_path() -> PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("LITbg");
        // Before launch this project was called "newBG": carry its settings and library over once.
        let old = base.join("newBG");
        if !dir.exists() && old.exists() {
            let _ = std::fs::rename(&old, &dir);
        }
        dir.join("config.json")
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/LITbg/config.json")
        } else {
            let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
            base.join("litbg/config.json")
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Option<Self> {
        // Paths saved before the rename point into the old "newBG" folder (JSON-escaped backslashes).
        let text = std::fs::read_to_string(path).ok()?.replace("\\\\newBG\\\\library\\\\", "\\\\LITbg\\\\library\\\\");
        match serde_json::from_str::<Self>(&text) {
            Ok(mut c) => {
                // Someone may have edited the file by hand.
                if let Err(e) = c.auto.check() {
                    eprintln!("config {}: {e}", path.display());
                }
                if let Err(e) = c.taskbar.extras.check() {
                    eprintln!("config {}: {e}", path.display());
                }
                Some(c)
            }
            Err(e) => {
                // Saving will replace the file, so keep a copy of what could not be read.
                let copy = path.with_extension("json.bad");
                let _ = std::fs::copy(path, &copy);
                eprintln!("config {}: {e} (a copy is in {})", path.display(), copy.display());
                None
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        // Write a new file and swap it in, so a crash half-way never costs the settings.
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let new = path.with_extension("json.new");
        std::fs::write(&new, text)?;
        std::fs::rename(&new, &path)
    }

    /// These settings with the wallpapers of an import.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn with_import(self, found: Config) -> Self {
        Self { wallpapers: found.wallpapers, ..self }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_from_before_playlists_loads_with_everything_off() {
        let old = r#"{"wallpapers":[{"monitor":"*","path":"a.mp4"}],"pause_on_battery":true,"release_after_secs":30}"#;
        let c: Config = serde_json::from_str(old).unwrap();
        assert_eq!(c.wallpapers.len(), 1);
        assert!(c.pause_on_battery);
        assert_eq!(c.auto, litbg_ipc::Auto::default());
        assert_eq!(c.auto.schedule.mode, "off");
    }

    #[test]
    fn a_taskbar_from_before_v04_loads_with_the_extras_off_and_they_survive_saving() {
        let old = r#"{"taskbar":{"mode":"acrylic","tint":"00000000","hide_line":true}}"#;
        let mut c: Config = serde_json::from_str(old).unwrap();
        assert_eq!((c.taskbar.mode.as_str(), &c.taskbar.extras), ("acrylic", &litbg_ipc::TaskbarExtras::default()));
        c.taskbar.extras.clock = vec!["cpu".into()];
        c.taskbar.extras.hide_when_maximized = true;
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.taskbar.extras, c.taskbar.extras);
    }

    #[test]
    fn playlists_survive_saving() {
        let list = litbg_ipc::Playlist { name: "Night".into(), items: vec!["a.mp4".into()], every_secs: 60, shuffle: true };
        let c = Config { auto: litbg_ipc::Auto { playlists: vec![list], ..Default::default() }, ..Default::default() };
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.auto, c.auto);
    }

    #[test]
    fn an_unreadable_file_is_set_aside_and_odd_values_are_tidied() {
        let dir = std::env::temp_dir().join(format!("litbg-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ \"wallpapers\": [").unwrap();
        assert!(Config::load(&path).is_none());
        Config::default().save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("config.json.bad")).unwrap(), "{ \"wallpapers\": [");
        std::fs::write(&path, r#"{"playlists":[{"name":"a","items":["x.mp4"],"every_secs":0}]}"#).unwrap();
        assert_eq!(Config::load(&path).unwrap().auto.playlists[0].every_secs, 10);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_import_changes_only_the_wallpapers() {
        let list = litbg_ipc::Playlist { name: "Night".into(), ..Default::default() };
        let mut c = Config { auto: litbg_ipc::Auto { playlists: vec![list], ..Default::default() }, ..Default::default() };
        c.taskbar.mode = "acrylic".into();
        let found = Config { wallpapers: vec![Assignment { monitor: "*".into(), path: "a.mp4".into() }], ..Default::default() };
        let after = c.clone().with_import(found);
        assert_eq!((after.wallpapers.len(), after.auto, after.taskbar.mode.as_str()), (1, c.auto, "acrylic"));
    }
}
