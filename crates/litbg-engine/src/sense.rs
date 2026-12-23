//! What the engine notices about the outside world for schedules and app rules: the local time,
//! the system's light or dark theme, and which programs run. Themes and programs are only looked
//! at while a setting needs them.

use std::path::Path;
use std::time::{Duration, Instant};

use litbg_ipc::app_key;

use crate::config::Config;
use crate::director::Input;
use crate::shared::{MonitorInfo, usable};

const THEME_EVERY: Duration = Duration::from_secs(5);
const APPS_EVERY: Duration = Duration::from_secs(2);

pub struct Senses {
    start: Instant,
    dark: bool,
    apps: Vec<String>,
    theme_at: Option<Instant>,
    apps_at: Option<Instant>,
}

fn due(last: &mut Option<Instant>, every: Duration) -> bool {
    if last.is_some_and(|t| t.elapsed() < every) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

impl Senses {
    pub fn new() -> Self {
        Self { start: Instant::now(), dark: false, apps: Vec::new(), theme_at: None, apps_at: None }
    }

    /// Cheap to call often: it looks at most every few seconds.
    pub fn update(&mut self, cfg: &Config) {
        if cfg.auto.schedule.mode != "system" {
            self.theme_at = None;
        } else if due(&mut self.theme_at, THEME_EVERY) {
            self.dark = os::dark();
        }
        if cfg.auto.rules.is_empty() {
            self.apps_at = None;
            self.apps.clear();
        } else if due(&mut self.apps_at, APPS_EVERY) {
            self.apps = os::programs().iter().map(|a| app_key(a)).collect();
            self.apps.sort_unstable();
            self.apps.dedup();
        }
    }

    pub fn input<'a>(&'a self, monitors: &'a [MonitorInfo], hidden: &'a [String]) -> Input<'a> {
        Input {
            now: self.start.elapsed(),
            minute: os::local_minute(),
            dark: self.dark,
            apps: &self.apps,
            hidden,
            monitors,
            usable: &|p: &Path| usable(p),
        }
    }
}

/// A different shuffle every time the engine starts.
pub fn seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1)
}

#[cfg(windows)]
mod os {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::core::w;

    pub fn local_minute() -> u16 {
        let t = unsafe { GetLocalTime() };
        t.wHour * 60 + t.wMinute
    }

    pub fn dark() -> bool {
        let (mut light, mut size) = (1u32, 4u32);
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut light as *mut u32 as *mut _),
                Some(&mut size),
            )
        };
        read.is_ok() && light == 0
    }

    pub fn programs() -> Vec<String> {
        let mut names = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return names };
            let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                names.push(String::from_utf16_lossy(&e.szExeFile[..n]));
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        names
    }
}

#[cfg(not(windows))]
mod os {
    use std::process::Command;

    pub fn local_minute() -> u16 {
        // SAFETY: `localtime_r` only writes to `tm`, which outlives the call.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&now, &mut tm);
            (tm.tm_hour * 60 + tm.tm_min) as u16
        }
    }

    fn output(program: &str, args: &[&str]) -> String {
        Command::new(program).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    }

    pub fn dark() -> bool {
        if cfg!(target_os = "macos") {
            output("defaults", &["read", "-g", "AppleInterfaceStyle"]).contains("Dark")
        } else {
            output("gsettings", &["get", "org.gnome.desktop.interface", "color-scheme"]).contains("prefer-dark")
        }
    }

    #[cfg(target_os = "linux")]
    pub fn programs() -> Vec<String> {
        let mut names = Vec::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            if !e.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
                continue;
            }
            // `comm` is cut at 15 characters; `exe` is the full name but only readable for our own programs.
            names.extend(std::fs::read_to_string(e.path().join("comm")).map(|c| c.trim_end().to_string()));
            names.extend(std::fs::read_link(e.path().join("exe")).map(|p| p.to_string_lossy().into_owned()));
        }
        names
    }

    #[cfg(not(target_os = "linux"))]
    pub fn programs() -> Vec<String> {
        output("ps", &["-axo", "comm="]).lines().map(str::to_string).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_its_own_program_running() {
        let me = std::env::current_exe().unwrap();
        let me = app_key(&me.to_string_lossy());
        let seen: Vec<String> = os::programs().iter().map(|a| app_key(a)).collect();
        assert!(seen.iter().any(|a| *a == me || (a.len() == 15 && me.starts_with(a.as_str()))), "{me} is not in {seen:?}");
        assert!(os::local_minute() < 24 * 60);
    }

    #[test]
    fn looks_at_programs_only_when_a_rule_needs_them() {
        let mut s = Senses::new();
        let mut cfg = Config::default();
        s.update(&cfg);
        assert!(s.apps.is_empty());
        cfg.auto.rules.push(litbg_ipc::Rule { app: "x".into(), setup: None, pause: true });
        s.update(&cfg);
        assert!(!s.apps.is_empty());
        cfg.auto.rules.clear();
        s.update(&cfg);
        assert!(s.apps.is_empty());
    }
}
