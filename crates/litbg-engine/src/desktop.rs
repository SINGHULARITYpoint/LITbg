//! Finding the window behind the desktop icons and placing our surface there.
//!
//! Two Explorer layouts exist:
//! - Legacy (Windows 10, Windows 11 before 24H2): after message 0x052C, Progman spawns a
//!   top-level `WorkerW` that sits behind the top-level window hosting `SHELLDLL_DefView`.
//!   We become a child of that `WorkerW`.
//! - 24H2+: `SHELLDLL_DefView` and a `WorkerW` are both children of `Progman`.
//!   We become a child of `Progman`, ordered directly below `SHELLDLL_DefView`.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MapWindowPoints,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

#[derive(Clone, Copy, Debug)]
pub enum Layout {
    /// Child of the legacy top-level WorkerW.
    Legacy { workerw: HWND },
    /// Child of Progman, below SHELLDLL_DefView (Windows 11 24H2+).
    Raised { progman: HWND, defview: HWND },
}

impl Layout {
    pub fn parent(&self) -> HWND {
        match *self {
            Layout::Legacy { workerw } => workerw,
            Layout::Raised { progman, .. } => progman,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// GDI device name, e.g. `\\.\DISPLAY2` (what Lively's WallpaperLayout.json stores).
    pub device: String,
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
}

impl Monitor {
    pub fn size(&self) -> (u32, u32) {
        ((self.rect.right - self.rect.left) as u32, (self.rect.bottom - self.rect.top) as u32)
    }
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
            let n = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            out.push(Monitor {
                handle: m,
                device: String::from_utf16_lossy(&info.szDevice[..n]),
                rect: info.monitorInfo.rcMonitor,
                work: info.monitorInfo.rcWork,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        true.into()
    }
    let mut v: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn find_child(parent: Option<HWND>, after: Option<HWND>, class: windows::core::PCWSTR) -> Option<HWND> {
    unsafe { FindWindowExW(parent, after, class, windows::core::PCWSTR::null()) }.ok()
}

pub fn find_layout() -> Result<Layout> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), windows::core::PCWSTR::null())?;
        // Ask Explorer to create the WorkerW behind the icons.
        let mut res = 0usize;
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(0x1), SMTO_NORMAL, 1000, Some(&mut res));
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0), LPARAM(0), SMTO_NORMAL, 1000, Some(&mut res));

        // 24H2+: DefView is a direct child of Progman.
        if let Some(defview) = find_child(Some(progman), None, w!("SHELLDLL_DefView"))
            && find_child(Some(progman), None, w!("WorkerW")).is_some()
        {
            return Ok(Layout::Raised { progman, defview });
        }

        // Legacy: find the top-level window that hosts DefView, then the WorkerW after it.
        let mut found: Option<HWND> = None;
        unsafe extern "system" fn enum_cb(hwnd: HWND, data: LPARAM) -> BOOL {
            let found = unsafe { &mut *(data.0 as *mut Option<HWND>) };
            if find_child(Some(hwnd), None, w!("SHELLDLL_DefView")).is_some()
                && let Some(ww) = find_child(None, Some(hwnd), w!("WorkerW"))
            {
                *found = Some(ww);
                return false.into();
            }
            true.into()
        }
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut found as *mut _ as isize));
        if let Some(workerw) = found {
            return Ok(Layout::Legacy { workerw });
        }
        // Last resort: draw into Progman itself.
        Ok(Layout::Legacy { workerw: progman })
    }
}

/// Converts a screen rectangle into the parent's client coordinates.
pub fn screen_to_parent(parent: HWND, r: RECT) -> RECT {
    let mut pts = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
    unsafe {
        MapWindowPoints(None, Some(parent), &mut pts);
    }
    RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y }
}

/// Places `hwnd` inside the desktop layout, covering `screen_rect`, on top of other wallpapers and
/// behind the icons.
pub fn attach(hwnd: HWND, layout: Layout, screen_rect: RECT) -> Result<()> {
    let insert_after = match layout {
        Layout::Raised { defview, .. } => defview,
        Layout::Legacy { .. } => HWND_TOP,
    };
    attach_after(hwnd, layout, screen_rect, insert_after)
}

/// Like `attach`, but underneath everything else on the desktop.
pub fn attach_below(hwnd: HWND, layout: Layout, screen_rect: RECT) -> Result<()> {
    attach_after(hwnd, layout, screen_rect, HWND_BOTTOM)
}

fn attach_after(hwnd: HWND, layout: Layout, screen_rect: RECT, insert_after: HWND) -> Result<()> {
    unsafe {
        let parent = layout.parent();
        SetParent(hwnd, Some(parent))?;
        let r = screen_to_parent(parent, screen_rect);
        SetWindowPos(
            hwnd,
            Some(insert_after),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )?;
    }
    Ok(())
}

/// Forces Explorer to repaint the static wallpaper (used on exit so no stale frame stays behind).
pub fn refresh_static_wallpaper() {
    unsafe {
        let mut buf = [0u16; 520];
        let ok = SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if ok.is_ok() {
            let _ = SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(buf.as_mut_ptr() as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
    }
}

const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The desktop or a taskbar, not a program's window.
pub fn is_shell(hwnd: HWND) -> bool {
    SHELL_CLASSES.contains(&class_name(hwnd).as_str())
}

/// The part of the screen windows can use right now. It grows while the taskbar hides itself.
fn work_area(mon: &Monitor) -> RECT {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetMonitorInfoW(mon.handle, &mut info) }.as_bool() { info.rcWork } else { mon.work }
}

/// True when the foreground window hides the given monitor (fullscreen, or maximized on it).
pub fn monitor_covered(mon: &Monitor, count_maximized: bool) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }
        if is_shell(fg) {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let covers = |t: &RECT| r.left <= t.left && r.top <= t.top && r.right >= t.right && r.bottom >= t.bottom;
        // While the taskbar hides itself, a maximized window is as large as a fullscreen one, but it
        // still has its title bar.
        let maximized = IsZoomed(fg).as_bool();
        let titled = GetWindowLongPtrW(fg, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        (covers(&mon.rect) && !(maximized && titled)) || (count_maximized && maximized && covers(&work_area(mon)))
    }
}

impl Monitor {
    pub fn info(&self) -> crate::shared::MonitorInfo {
        let (width, height) = self.size();
        crate::shared::MonitorInfo { device: self.device.clone(), width, height, primary: self.primary }
    }
}
