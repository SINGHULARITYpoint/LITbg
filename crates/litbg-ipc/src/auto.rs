//! Settings for wallpapers that change by themselves: playlists, setups, the day schedule, app
//! rules and hotkeys. Shared by the engine (which saves them in `config.json`), the CLI and the app.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const MIN_EVERY_SECS: u64 = 10;
pub const MAX_EVERY_SECS: u64 = 24 * 60 * 60;

fn half_hour() -> u64 {
    30 * 60
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    pub name: String,
    #[serde(default)]
    pub items: Vec<PathBuf>,
    /// Seconds each wallpaper stays, 10 s to 24 h.
    #[serde(default = "half_hour")]
    pub every_secs: u64,
    #[serde(default)]
    pub shuffle: bool,
}

/// Runs a playlist on a screen (`*` = all screens, which then change together).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PlaylistUse {
    pub monitor: String,
    pub playlist: String,
}

/// What one screen shows in a setup: a wallpaper or a playlist.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Show {
    pub monitor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist: Option<String>,
}

/// A saved arrangement of all screens. Schedules and app rules name one.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub name: String,
    #[serde(default)]
    pub shows: Vec<Show>,
}

impl Setup {
    /// What a screen shows in this setup: its own entry first, then the one for all screens.
    pub fn show_for(&self, device: &str) -> Option<&Show> {
        self.shows.iter().find(|s| s.monitor.eq_ignore_ascii_case(device)).or_else(|| self.shows.iter().find(|s| s.monitor == "*"))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Slot {
    /// Local time, `HH:MM`. The slot lasts until the next one starts.
    pub at: String,
    pub setup: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Schedule {
    /// `off`, `times` (use `slots`) or `system` (follow the system's light or dark theme).
    pub mode: String,
    pub slots: Vec<Slot>,
    pub light: String,
    pub dark: String,
}

impl Default for Schedule {
    fn default() -> Self {
        Self { mode: "off".into(), slots: Vec::new(), light: String::new(), dark: String::new() }
    }
}

/// While `app` runs: load a setup, or pause.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Rule {
    /// Program name such as `blender.exe`; case and `.exe` don't matter.
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    #[serde(default)]
    pub pause: bool,
}

/// Global hotkeys such as `Ctrl+Alt+Right` (Windows). Empty = off.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Hotkeys {
    pub pause: String,
    pub next: String,
    pub prev: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Auto {
    pub playlists: Vec<Playlist>,
    pub playing: Vec<PlaylistUse>,
    pub setups: Vec<Setup>,
    pub schedule: Schedule,
    /// The first rule whose app is running wins.
    pub rules: Vec<Rule>,
    pub hotkeys: Hotkeys,
}

impl Auto {
    pub fn playlist(&self, name: &str) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.name == name)
    }

    pub fn setup(&self, name: &str) -> Option<&Setup> {
        self.setups.iter().find(|s| s.name == name)
    }

    /// The playlist started on a screen: its own first, then the one for all screens.
    pub fn playing_on(&self, device: &str) -> Option<&PlaylistUse> {
        self.playing.iter().find(|u| u.monitor.eq_ignore_ascii_case(device)).or_else(|| self.playing.iter().find(|u| u.monitor == "*"))
    }

    /// Tidies the settings and refuses what can't work.
    pub fn check(&mut self) -> Result<(), String> {
        for p in &mut self.playlists {
            p.name = p.name.trim().to_string();
            p.every_secs = p.every_secs.clamp(MIN_EVERY_SECS, MAX_EVERY_SECS);
        }
        for s in &mut self.setups {
            s.name = s.name.trim().to_string();
        }
        check_names("playlist", self.playlists.iter().map(|p| p.name.as_str()))?;
        check_names("setup", self.setups.iter().map(|s| s.name.as_str()))?;
        let Self { playing, playlists, .. } = self;
        playing.retain(|u| playlists.iter().any(|p| p.name == u.playlist));

        let sched = &mut self.schedule;
        if !["off", "times", "system"].contains(&sched.mode.as_str()) {
            return Err("the schedule must be off, times or system".into());
        }
        let mut slots = Vec::new();
        for s in std::mem::take(&mut sched.slots) {
            let m = minute_of(&s.at).ok_or_else(|| format!("{} is not a time of day (use 07:00 to 23:59)", s.at))?;
            if slots.iter().any(|(o, _)| *o == m) {
                return Err(format!("{} is in the schedule twice", s.at));
            }
            slots.push((m, s.setup));
        }
        slots.sort_by_key(|(m, _)| *m);
        sched.slots = slots.into_iter().map(|(m, setup)| Slot { at: format!("{:02}:{:02}", m / 60, m % 60), setup }).collect();

        for r in &mut self.rules {
            r.app = r.app.trim().to_string();
            r.setup = r.setup.take().filter(|s| !s.trim().is_empty());
            if app_key(&r.app).is_empty() {
                return Err("an app rule needs the name of a program, for example blender.exe".into());
            }
            if r.setup.is_none() && !r.pause {
                return Err(format!("the rule for {} does nothing: give it a setup or make it pause", r.app));
            }
        }

        if let Some(r) = self.rules.iter().find(|r| r.setup.is_some() && r.pause) {
            return Err(format!("the rule for {} can load a setup or pause, not both", r.app));
        }

        let mut seen = Vec::new();
        for k in [&self.hotkeys.pause, &self.hotkeys.next, &self.hotkeys.prev] {
            if k.trim().is_empty() {
                continue;
            }
            let parsed = parse_hotkey(k)?;
            if seen.contains(&parsed) {
                return Err(format!("{k} is used for two things"));
            }
            seen.push(parsed);
        }
        Ok(())
    }
}

fn check_names<'a>(what: &str, names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for n in names {
        if n.is_empty() {
            return Err(format!("a {what} needs a name"));
        }
        if seen.contains(&n) {
            return Err(format!("there are two {what}s called {n}"));
        }
        seen.push(n);
    }
    Ok(())
}

/// Minutes after midnight for `HH:MM`.
pub fn minute_of(at: &str) -> Option<u16> {
    let (h, m) = at.trim().split_once(':')?;
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u16>().ok()).flatten();
    let (hour, minute) = (number(h)?, number(m)?);
    (m.len() == 2 && hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

/// The form in which program names are compared: no folder, no `.exe`, lower case.
pub fn app_key(name: &str) -> String {
    let file = name.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
    file.strip_suffix(".exe").map(str::to_string).unwrap_or(file)
}

/// `Ctrl+Alt+Right` as (Windows modifier flags, virtual key code).
pub fn parse_hotkey(text: &str) -> Result<(u32, u32), String> {
    let (mut mods, mut key) = (0u32, None);
    for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        let modifier = match part.as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            "shift" => 4,
            "win" => 8,
            _ => 0,
        };
        if modifier != 0 {
            mods |= modifier;
        } else if key.is_some() {
            return Err(format!("{text}: use one key plus Ctrl, Alt, Shift or Win"));
        } else {
            key = Some(key_code(&part).ok_or_else(|| format!("{text}: unknown key \"{part}\""))?);
        }
    }
    match key {
        Some(k) if mods != 0 => Ok((mods, k)),
        _ => Err(format!("{text}: a hotkey is one key plus Ctrl, Alt, Shift or Win, for example Ctrl+Alt+Right")),
    }
}

/// Windows virtual key code of a lower-case key name.
fn key_code(name: &str) -> Option<u32> {
    if let [c] = name.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Some(c.to_ascii_uppercase() as u32);
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    Some(match name {
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "pause" => 0x13,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(name: &str, every: u64) -> Playlist {
        Playlist { name: name.into(), every_secs: every, ..Default::default() }
    }

    #[test]
    fn the_timer_is_kept_between_ten_seconds_and_a_day() {
        let mut a = Auto { playlists: vec![list("a", 5), list("b", 100_000), list("c", 60)], ..Default::default() };
        a.check().unwrap();
        assert_eq!(a.playlists.iter().map(|p| p.every_secs).collect::<Vec<_>>(), [10, 86_400, 60]);
    }

    #[test]
    fn names_must_be_there_and_differ() {
        let two = |a: &str, b: &str| Auto { playlists: vec![list(a, 60), list(b, 60)], ..Default::default() }.check();
        assert!(two("a", "b").is_ok());
        assert!(two("a", " a ").is_err());
        assert!(two("a", " ").is_err());
        let setup = |n: &str| Setup { name: n.into(), shows: Vec::new() };
        assert!(Auto { setups: vec![setup("x"), setup("x")], ..Default::default() }.check().is_err());
    }

    #[test]
    fn a_removed_playlist_stops_playing() {
        let mut a = Auto {
            playlists: vec![list("a", 60)],
            playing: vec![
                PlaylistUse { monitor: "1".into(), playlist: "a".into() },
                PlaylistUse { monitor: "2".into(), playlist: "gone".into() },
            ],
            ..Default::default()
        };
        a.check().unwrap();
        assert_eq!(a.playing.len(), 1);
    }

    #[test]
    fn times_are_checked_and_sorted() {
        assert_eq!(minute_of("07:05"), Some(425));
        assert_eq!(minute_of("7:05"), Some(425));
        assert_eq!(minute_of("00:00"), Some(0));
        for bad in ["24:00", "12:60", "noon", "12", "", "+1:00", "1:5"] {
            assert_eq!(minute_of(bad), None, "{bad}");
        }
        let slot = |at: &str| Slot { at: at.into(), setup: "s".into() };
        let sched = |slots| Auto { schedule: Schedule { mode: "times".into(), slots, ..Default::default() }, ..Default::default() };
        let mut a = sched(vec![slot("19:00"), slot("7:00")]);
        a.check().unwrap();
        assert_eq!(a.schedule.slots.iter().map(|s| s.at.as_str()).collect::<Vec<_>>(), ["07:00", "19:00"]);
        assert!(sched(vec![slot("25:00")]).check().is_err());
        assert!(sched(vec![slot("7:00"), slot("07:00")]).check().is_err());
        assert!(Auto { schedule: Schedule { mode: "sunset".into(), ..Default::default() }, ..Default::default() }.check().is_err());
    }

    #[test]
    fn a_rule_needs_an_app_and_something_to_do() {
        let rule = |app: &str, setup: Option<&str>, pause| {
            Auto { rules: vec![Rule { app: app.into(), setup: setup.map(Into::into), pause }], ..Default::default() }.check()
        };
        assert!(rule("blender.exe", Some("Work"), false).is_ok());
        assert!(rule("game", None, true).is_ok());
        assert!(rule("game", None, false).is_err());
        assert!(rule("game", Some("Work"), true).is_err());
        assert!(rule(" ", None, true).is_err());
    }

    #[test]
    fn app_names_compare_without_folder_case_or_exe() {
        assert_eq!(app_key(r"C:\Program Files\Blender\Blender.EXE"), "blender");
        assert_eq!(app_key("/usr/bin/blender"), "blender");
        assert_eq!(app_key(" blender "), "blender");
        assert_eq!(app_key("node.js"), "node.js");
    }

    #[test]
    fn hotkeys_parse() {
        assert_eq!(parse_hotkey("Ctrl+Alt+Right"), Ok((3, 0x27)));
        assert_eq!(parse_hotkey("win + shift + n"), Ok((12, 0x4E)));
        assert_eq!(parse_hotkey("Alt+F9"), Ok((1, 0x78)));
        assert_eq!(parse_hotkey("Ctrl+7"), Ok((2, 0x37)));
        for bad in ["N", "Ctrl", "Ctrl+Alt", "Ctrl+Nope", "Ctrl+N+M", "", "F9", "Ctrl+F25"] {
            assert!(parse_hotkey(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn one_hotkey_cannot_do_two_things() {
        let keys = |next: &str, prev: &str| {
            Auto { hotkeys: Hotkeys { next: next.into(), prev: prev.into(), ..Default::default() }, ..Default::default() }.check()
        };
        assert!(keys("Ctrl+Alt+Right", "Ctrl+Alt+Left").is_ok());
        assert!(keys("", "").is_ok());
        assert!(keys("Ctrl+Alt+Right", "alt+ctrl+right").is_err());
        assert!(keys("Right", "").is_err());
    }
}
