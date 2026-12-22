//! The translucent taskbar (Windows). The engine owns the settings; the work happens in `litbg_tap.dll`,
//! which this module loads into Explorer (see `litbg-tap`). Nothing is injected unless the mode is not `off`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use litbg_taskbar::inject::inject_raw;
use litbg_taskbar::shared::{self, Owner, Settings};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClassNameW, IsZoomed};
use windows::core::{PCWSTR, w};

use crate::config::TaskbarConfig;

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

/// Whether a visible, maximized app window is on the same screen as the taskbar.
fn foreground_zoomed() -> Option<bool> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::core::BOOL;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsIconic, IsWindowVisible};

    struct Ctx {
        mon: isize,
        found: bool,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if cloaked != 0 {
                return BOOL(1);
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut buf) as usize;
            let class = String::from_utf16_lossy(&buf[..n.min(64)]);
            if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow") {
                return BOOL(1);
            }
            if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).0 as isize == ctx.mon {
                ctx.found = true;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let tray = taskbar_hwnd();
    if tray == 0 {
        return None;
    }
    unsafe {
        let mon = MonitorFromWindow(HWND(tray as *mut core::ffi::c_void), MONITOR_DEFAULTTONULL).0 as isize;
        let mut ctx = Ctx { mon, found: false };
        let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut Ctx as isize));
        Some(ctx.found)
    }
}

fn settings_from(cfg: &TaskbarConfig, zoomed: bool) -> Settings {
    let tint = u32::from_str_radix(&cfg.tint, 16).unwrap_or(0);
    let which = if zoomed && cfg.maximized != "same" { cfg.maximized.as_str() } else { cfg.mode.as_str() };
    let (mode, tint) = match which {
        "clear" => (shared::MODE_SOLID, 0),
        "solid" => (shared::MODE_SOLID, tint),
        "acrylic" => (shared::MODE_ACRYLIC, tint),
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
        }
    }

    /// For `litbg status`.
    pub fn note(&self) -> String {
        if self.mode == "off" {
            return "off".into();
        }
        let _ = self.zoomed;
        if std::env::var_os("LITBG_NO_TAP").is_some() {
            return format!("{}, disabled by LITBG_NO_TAP", self.mode);
        }
        match (&self.error, self.injected_hwnd != 0, self.pending.is_some()) {
            (Some(e), _, _) => format!("{}, problem: {e}", self.mode),
            (None, true, _) => format!("{}, active", self.mode),
            (None, false, true) => format!("{}, starting in Explorer", self.mode),
            _ => format!("{}, waiting for Explorer", self.mode),
        }
    }

    /// Call when the settings changed (and once at start).
    pub fn apply(&mut self, cfg: &TaskbarConfig) {
        self.mode = cfg.mode.clone();
        self.cfg = cfg.clone();
        self.zoomed = foreground_zoomed().unwrap_or(false);
        let settings = settings_from(cfg, self.zoomed);
        if settings.mode == shared::MODE_OFF {
            self.error = None;
            if let Some(o) = &self.owner {
                o.write(settings); // puts the taskbar back; the DLL stays asleep in Explorer
            }
            return;
        }
        if std::env::var_os("LITBG_NO_TAP").is_some() {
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
        if let Some(o) = &self.owner {
            o.write(settings);
        }
        self.last_try = None;
        self.ensure_injected();
    }

    fn ensure_injected(&mut self) {
        if self.pending.is_some() || self.mode == "off" || std::env::var_os("LITBG_NO_TAP").is_some() {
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
        if self.last_tick.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_tick = Instant::now();
        if self.mode != "off" && self.cfg.maximized != "same" {
            let z = foreground_zoomed().unwrap_or(self.zoomed);
            if z != self.zoomed {
                self.zoomed = z;
                eprintln!("translucent taskbar: maximized window {}", if z { "in front" } else { "gone" });
                if let Some(o) = &self.owner {
                    o.write(settings_from(&self.cfg, z));
                }
            }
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
