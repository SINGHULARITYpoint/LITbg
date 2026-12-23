//! The taskbar (Windows). The engine owns the settings; its look and the line next to the clock are
//! the work of `litbg_tap.dll`, which this module loads into Explorer (see `litbg-tap`). Nothing is
//! injected unless one of those is on. Hiding needs nothing in Explorer (see `autohide`).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use litbg_taskbar::inject::inject_raw;
use litbg_taskbar::shared::{self, Owner, Settings};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClassNameW, GetForegroundWindow, IsZoomed};
use windows::core::{PCWSTR, w};

use crate::autohide::Watch;
use crate::colour::{self, Ease, Rgb};
use crate::config::TaskbarConfig;
use crate::info::Info;

/// How often the colour moves while it eases from one wallpaper to the next.
const EASE_STEP: Duration = Duration::from_millis(30);
const THEME_EVERY: Duration = Duration::from_secs(5);
/// A video that starts black is looked at again this often, this many times.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
const LOOKS: u32 = 4;

/// The wallpaper's colour.
#[derive(Default)]
struct Match {
    /// Which look at the wallpaper this is, as numbered by the engine.
    look: u64,
    path: PathBuf,
    pixels: Vec<Rgb>,
    looks: u32,
    again: Option<Instant>,
    ease: Option<Ease>,
    written: Option<Rgb>,
    last_step: Option<Instant>,
    white_text: bool,
    theme_at: Option<Instant>,
    /// The main screen shows something the engine can't see.
    unseen: bool,
}

pub struct Host {
    owner: Option<Owner>,
    /// The taskbar window the DLL is known to be inside of (a new window means Explorer restarted).
    injected_hwnd: isize,
    /// When the current taskbar window was first seen (we wait a few seconds after that).
    seen: Option<(isize, Instant)>,
    pending: Option<(mpsc::Receiver<Result<(), String>>, isize)>,
    last_try: Option<Instant>,
    last_tick: Instant,
    mode: String,
    cfg: TaskbarConfig,
    zoomed: bool,
    error: Option<String>,
    start: Instant,
    hiding: Option<Watch>,
    /// `hiding` only puts back what an earlier engine left behind.
    recovering: bool,
    info: Info,
    line: String,
    line_since: Option<Instant>,
    colour: Match,
}

fn taskbar_hwnd() -> isize {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).map(|h| h.0 as isize).unwrap_or(0) }
}

/// True once the taskbar has its XAML content (a new Explorer takes a while to get there; injecting earlier
/// makes `InitializeXamlDiagnosticsEx` fail with "element not found").
fn xaml_ready(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
    unsafe {
        FindWindowExW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            None,
            w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            PCWSTR::null(),
        )
        .is_ok()
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// Finds `litbg_tap.dll` and copies it to a name that includes its content, because Explorer keeps whatever
/// copy it loaded locked until it restarts (so an updated DLL needs a new name).
fn prepare_dll() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no exe folder")?;
    // Installed: next to the engine. In a source checkout, `cargo build --profile tap` puts it in
    // target\tap (checked first: a plain `--release --workspace` build also leaves an abort-on-panic copy
    // beside the engine, which must not run inside Explorer).
    let candidates = [dir.join("..").join("tap").join("litbg_tap.dll"), dir.join("litbg_tap.dll")];
    let src = candidates.iter().find(|p| p.exists()).ok_or("litbg_tap.dll not found next to the engine")?;
    let bytes = std::fs::read(src).map_err(|e| format!("reading {}: {e}", src.display()))?;
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let out_dir = base.join("LITbg").join("tap");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let dest = out_dir.join(format!("litbg_tap-{:016x}.dll", fnv(&bytes)));
    if !dest.exists() {
        std::fs::write(&dest, &bytes).map_err(|e| format!("writing {}: {e}", dest.display()))?;
    }
    Ok(dest)
}

/// A maximized app window is in front (not the desktop or the taskbar itself).
fn foreground_zoomed() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsZoomed(fg).as_bool() {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(fg, &mut buf) as usize;
        !matches!(String::from_utf16_lossy(&buf[..n.min(64)]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd")
    }
}

/// Windows writes white on the taskbar in dark mode and black in light mode.
fn white_text() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let (mut light, mut size) = (0u32, 4u32);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut light as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    read.is_err() || light == 0
}

/// The colour with the tint's strength. A tint that is fully clear would hide the colour, so then
/// each look has a strength of its own.
fn matched(tint: u32, colour: Rgb, clear: u32) -> u32 {
    let alpha = if tint >> 24 == 0 { clear } else { tint >> 24 };
    alpha << 24 | (colour[0] as u32) << 16 | (colour[1] as u32) << 8 | colour[2] as u32
}

fn settings_from(cfg: &TaskbarConfig, zoomed: bool, colour: Option<Rgb>) -> Settings {
    let tint = u32::from_str_radix(&cfg.tint, 16).unwrap_or(0);
    let which = if zoomed && cfg.maximized != "same" { cfg.maximized.as_str() } else { cfg.mode.as_str() };
    let (mode, tint) = match which {
        "clear" => (shared::MODE_SOLID, 0),
        "solid" => (shared::MODE_SOLID, colour.map_or(tint, |c| matched(tint, c, 0xE6))),
        "acrylic" => (shared::MODE_ACRYLIC, colour.map_or(tint, |c| matched(tint, c, 0x99))),
        _ => (shared::MODE_OFF, 0),
    };
    Settings { mode, tint, flags: if cfg.hide_line { shared::FLAG_HIDE_LINE } else { 0 }, ..Default::default() }
}

impl Host {
    pub fn new() -> Host {
        Host {
            owner: None,
            injected_hwnd: 0,
            seen: None,
            pending: None,
            last_try: None,
            last_tick: Instant::now(),
            mode: "off".into(),
            cfg: TaskbarConfig::default(),
            zoomed: false,
            error: None,
            start: Instant::now(),
            hiding: None,
            recovering: false,
            info: Info::default(),
            line: String::new(),
            line_since: None,
            colour: Match::default(),
        }
    }

    /// For `litbg status`.
    pub fn note(&self) -> String {
        if !self.wants_dll() {
            return "off".into();
        }
        let mode = if self.mode == "off" { "clock only" } else { &self.mode };
        if std::env::var_os("LITBG_NO_TAP").is_some() {
            return format!("{}, disabled by LITBG_NO_TAP", mode);
        }
        match (&self.error, self.injected_hwnd != 0, self.pending.is_some()) {
            (Some(e), _, _) => format!("{}, problem: {e}", mode),
            (None, true, _) => format!("{}, active", mode),
            (None, false, true) => format!("{}, starting in Explorer", mode),
            _ => format!("{}, waiting for Explorer", mode),
        }
    }

    /// Things the user should know, for `litbg status` and the app.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let extras = &self.cfg.extras;
        if !self.line.is_empty() && self.injected_hwnd != 0 {
            let waited = self.line_since.map(|t| t.elapsed()).unwrap_or_default();
            match self.owner.as_ref().map(Owner::report) {
                Some(shared::REPORT_NO_CLOCK) if waited > Duration::from_secs(10) => {
                    out.push("the taskbar clock is not the one LITbg knows, so it was left alone".into());
                }
                Some(shared::REPORT_NOTHING) if waited > Duration::from_secs(10) => {
                    out.push("the text next to the clock comes with your next sign-in: Explorer still uses the part of LITbg from before the update".into());
                }
                _ => {}
            }
        }
        out.extend(self.info.problem());
        if extras.match_wallpaper && !self.can_tint() {
            out.push("the wallpaper's colour needs the acrylic or solid taskbar".into());
        } else if self.wants_colour() && self.colour.unseen {
            out.push("the taskbar can't take its colour from a web page or animated picture".into());
        }
        out
    }

    /// The words next to the clock, and the place the weather is for.
    pub fn info(&self) -> (String, String) {
        (self.line.clone(), self.info.place())
    }

    fn wants_dll(&self) -> bool {
        self.mode != "off" || self.cfg.extras.has_line()
    }

    fn can_tint(&self) -> bool {
        self.mode != "off" && [&self.mode, &self.cfg.maximized].iter().any(|m| matches!(m.as_str(), "acrylic" | "solid"))
    }

    /// Whether the engine should look at the main screen's wallpaper.
    pub fn wants_colour(&self) -> bool {
        self.cfg.extras.match_wallpaper && self.can_tint()
    }

    fn write_look(&mut self) {
        let colour = if self.wants_colour() { self.colour.ease.map(|e| e.at(self.start.elapsed())) } else { None };
        self.colour.written = colour;
        if let Some(o) = &self.owner {
            o.write(settings_from(&self.cfg, self.zoomed, colour));
        }
    }

    /// Call when the settings changed (and once at start).
    pub fn apply(&mut self, cfg: &TaskbarConfig) {
        self.mode = cfg.mode.clone();
        self.cfg = cfg.clone();
        self.zoomed = foreground_zoomed();
        if !self.wants_colour() {
            self.colour = Match::default();
        }

        let hide = cfg.extras.hide_when_maximized;
        if self.hiding.is_none() || self.recovering == hide {
            self.hiding = None; // puts the setting back before anything new starts
            self.hiding = Watch::start(hide);
            self.recovering = !hide;
        }

        let allowed = std::env::var_os("LITBG_NO_TAP").is_none();
        self.info.apply(allowed, &cfg.extras);
        if !self.wants_dll() {
            self.error = None;
            self.write_line(String::new());
            self.write_look(); // puts the taskbar back; the DLL stays asleep in Explorer
            return;
        }
        if !allowed {
            return;
        }
        if self.owner.is_none() {
            match Owner::create() {
                Ok(o) => self.owner = Some(o),
                Err(e) => {
                    self.error = Some(format!("cannot create shared state: {e}"));
                    return;
                }
            }
        }
        self.write_look();
        self.write_line(self.info.line());
        self.last_try = None;
        self.ensure_injected();
    }

    fn write_line(&mut self, line: String) {
        if line == self.line {
            return;
        }
        if self.line.is_empty() {
            self.line_since = Some(Instant::now());
        }
        if let Some(o) = &self.owner {
            o.write_line(&line);
        }
        self.line = line;
    }

    /// Takes the colour of the main screen's wallpaper. `look` numbers the engine's looks at it;
    /// `video`: another look may show something else. Returns whether to take one.
    pub fn see(&mut self, look: u64, path: &Path, pixels: &[Rgb], video: bool) -> bool {
        let m = &mut self.colour;
        m.unseen = false;
        if look != m.look {
            m.look = look;
            if m.path != path {
                m.path = path.to_path_buf();
                m.looks = 0;
            }
            m.looks += 1;
            m.again = None;
            if video && colour::is_black(pixels) && m.looks < LOOKS {
                m.again = Some(Instant::now() + LOOK_AGAIN);
            } else {
                m.pixels = pixels.to_vec();
                m.theme_at = None;
            }
        }
        if m.again.is_some_and(|t| Instant::now() >= t) {
            m.again = None;
            return true;
        }
        false
    }

    /// The main screen shows a page or nothing: back to the plain tint.
    pub fn see_nothing(&mut self, page: bool) {
        if self.colour.ease.is_some() || !self.colour.pixels.is_empty() {
            self.colour = Match::default();
            self.write_look();
        }
        self.colour.unseen = page;
    }

    /// Whether the colour is on the move, so the main loop should come around often.
    pub fn moving(&self) -> bool {
        self.colour.ease.is_some_and(|e| e.moving(self.start.elapsed()))
    }

    fn tick_colour(&mut self) {
        let now = self.start.elapsed();
        let m = &mut self.colour;
        if !m.pixels.is_empty() && m.theme_at.is_none_or(|t| t.elapsed() >= THEME_EVERY) {
            let fresh = m.theme_at.replace(Instant::now()).is_none();
            let white = white_text();
            if fresh || white != m.white_text {
                m.white_text = white;
                if let Some(c) = colour::main_colour(&m.pixels, white)
                    && m.ease.map(|e| e.target()) != Some(c)
                {
                    m.ease = Some(m.ease.map_or(Ease::still(c), |e| e.towards(c, now)));
                }
            }
        }
        let due = m.last_step.is_none_or(|t| t.elapsed() >= EASE_STEP);
        if due && m.ease.map(|e| e.at(now)) != m.written {
            m.last_step = Some(Instant::now());
            self.write_look();
        }
    }

    fn ensure_injected(&mut self) {
        if self.pending.is_some() || !self.wants_dll() || std::env::var_os("LITBG_NO_TAP").is_some() {
            return;
        }
        let Some(owner) = &self.owner else { return };
        let hwnd = taskbar_hwnd();
        if hwnd == 0 || hwnd == self.injected_hwnd {
            return;
        }
        if self.seen.map(|(h, _)| h) != Some(hwnd) {
            self.seen = Some((hwnd, Instant::now()));
        }
        let age = self.seen.map(|(_, t)| t.elapsed()).unwrap_or_default();
        if !xaml_ready(hwnd) || age < Duration::from_secs(8) {
            return;
        }
        if self.last_try.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.last_try = Some(Instant::now());
        if self.injected_hwnd != 0 {
            // A different taskbar window: Explorer restarted, so the DLL is gone.
            owner.reset_ready();
            self.injected_hwnd = 0;
        }
        let dll = match prepare_dll() {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        let ready = owner.ready.0 as usize;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("taskbar-inject".into())
            .spawn(move || {
                let _ = tx.send(inject_raw(Path::new(&dll), ready).map_err(|e| e.to_string()));
            })
            .ok();
        self.pending = Some((rx, hwnd));
    }

    /// Call often; it only does work about once a second.
    pub fn tick(&mut self) {
        if self.wants_colour() {
            self.tick_colour();
        }
        if self.last_tick.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_tick = Instant::now();
        if self.mode != "off" && self.cfg.maximized != "same" {
            let z = foreground_zoomed();
            if z != self.zoomed {
                self.zoomed = z;
                eprintln!("translucent taskbar: maximized window {}", if z { "in front" } else { "gone" });
                self.write_look();
            }
        }
        if self.cfg.extras.has_line() && self.owner.is_some() {
            self.write_line(self.info.line());
        }
        if let Some((rx, hwnd)) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.injected_hwnd = *hwnd;
                    self.error = None;
                    self.pending = None;
                    eprintln!("translucent taskbar: active ({})", self.mode);
                }
                Ok(Err(e)) => {
                    eprintln!("translucent taskbar: {e}");
                    self.error = Some(e);
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
            }
        }
        self.ensure_injected();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallpapers_colour_keeps_the_tints_strength() {
        assert_eq!(matched(0x80000000, [0x10, 0x20, 0x30], 0x99), 0x80102030);
        assert_eq!(matched(0x00FFFFFF, [0x10, 0x20, 0x30], 0x99), 0x99102030, "a clear tint would show nothing");
    }

    #[test]
    fn only_tinted_looks_take_the_colour() {
        let cfg = |mode: &str| TaskbarConfig { mode: mode.into(), tint: "80112233".into(), ..Default::default() };
        let look = |mode: &str, c| settings_from(&cfg(mode), false, c);
        assert_eq!(look("acrylic", Some([1, 2, 3])).tint, 0x80010203);
        assert_eq!(look("acrylic", None).tint, 0x80112233);
        assert_eq!(look("clear", Some([1, 2, 3])).tint, 0);
        assert_eq!(look("off", Some([1, 2, 3])).mode, shared::MODE_OFF);
    }
}
