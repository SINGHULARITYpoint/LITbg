//! Hidden top-level control window: tray icon, and the system events that decide when to
//! pause or rebuild (session lock, display off, display changes, Explorer restarts).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::state::STEPS;
pub use crate::state::{DISPLAY_OFF, LOCKED, USER_PAUSED};
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_ENABLED: AtomicBool = AtomicBool::new(false);

const WM_TRAY: u32 = WM_APP + 1;
const ID_TOGGLE: usize = 1;
const ID_EXIT: usize = 2;
const ID_NEXT: usize = 3;
const ID_PREV: usize = 4;
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;

/// The tray icon is a 32x32 PNG compiled into the exe (no resource file or extra dependency).
fn tray_icon() -> HICON {
    static PNG: &[u8] = include_bytes!("../assets/tray.png");
    static ICON: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let raw = *ICON.get_or_init(|| unsafe {
        CreateIconFromResourceEx(PNG, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR)
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
            .0 as isize
    });
    HICON(raw as *mut _)
}

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: tray_icon(),
        ..Default::default()
    };
    let tip: Vec<u16> = "LITbg".encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

fn add_tray(hwnd: HWND) {
    if TRAY_ENABLED.load(Ordering::SeqCst) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &tray_data(hwnd));
        }
    }
}

pub fn remove_tray(hwnd: HWND) {
    if TRAY_ENABLED.load(Ordering::SeqCst) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd));
        }
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let label = if USER_PAUSED.load(Ordering::SeqCst) { w!("Resume wallpaper") } else { w!("Pause wallpaper") };
        let _ = AppendMenuW(menu, MF_STRING, ID_NEXT, w!("Next wallpaper"));
        let _ = AppendMenuW(menu, MF_STRING, ID_PREV, w!("Previous wallpaper"));
        let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE, label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Exit LITbg"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn control_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::SeqCst) {
        // Explorer restarted: our surfaces are gone and the tray icon must be re-added.
        crate::REBUILD.store(true, Ordering::SeqCst);
        add_tray(hwnd);
        return LRESULT(0);
    }
    match msg {
        WM_TRAY => {
            match (lp.0 as u32) & 0xFFFF {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONDBLCLK => {
                    USER_PAUSED.fetch_xor(true, Ordering::SeqCst);
                }
                _ => {}
            }
            LRESULT(0)
        }
        // Hotkeys are registered under the same numbers as the menu items.
        WM_COMMAND | WM_HOTKEY => {
            match wp.0 & 0xFFFF {
                ID_TOGGLE => {
                    USER_PAUSED.fetch_xor(true, Ordering::SeqCst);
                }
                ID_NEXT => {
                    STEPS.fetch_add(1, Ordering::SeqCst);
                }
                ID_PREV => {
                    STEPS.fetch_sub(1, Ordering::SeqCst);
                }
                ID_EXIT => crate::QUIT.store(true, Ordering::SeqCst),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            crate::REBUILD.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            match wp.0 {
                WTS_SESSION_LOCK => LOCKED.store(true, Ordering::SeqCst),
                WTS_SESSION_UNLOCK => LOCKED.store(false, Ordering::SeqCst),
                _ => {}
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 {
                let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                if s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                    // 0 = off, 1 = on, 2 = dimmed
                    DISPLAY_OFF.store(s.Data[0] == 0, Ordering::SeqCst);
                }
            }
            LRESULT(1)
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                crate::autohide::session_ends();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            crate::QUIT.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Creates the hidden control window. It is a real top-level window (not message-only)
/// because WM_DISPLAYCHANGE and TaskbarCreated are only broadcast to top-level windows.
pub fn create(tray: bool) -> Result<HWND> {
    unsafe {
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::SeqCst);
        TRAY_ENABLED.store(tray, Ordering::SeqCst);
        let hinst = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(control_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("LITbg.Control"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("LITbg.Control"),
            w!("LITbg"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        add_tray(hwnd);
        Ok(hwnd)
    }
}

/// Registers the hotkeys in the settings, replacing the earlier ones. Returns what didn't work.
pub fn set_hotkeys(hwnd: HWND, keys: &litbg_ipc::Hotkeys) -> Vec<String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
    let mut problems = Vec::new();
    for (id, key) in [(ID_TOGGLE, &keys.pause), (ID_NEXT, &keys.next), (ID_PREV, &keys.prev)] {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id as i32);
        }
        if key.trim().is_empty() {
            continue;
        }
        let (mods, vk) = match litbg_ipc::parse_hotkey(key) {
            Ok(k) => k,
            Err(e) => {
                problems.push(format!("hotkey {e}"));
                continue;
            }
        };
        if unsafe { RegisterHotKey(Some(hwnd), id as i32, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk) }.is_err() {
            problems.push(format!("the hotkey {key} is already used by Windows or another program: choose a different one"));
        }
    }
    problems
}

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

/// Adds or removes LITbg from "start with Windows" (HKCU Run key).
pub fn set_autostart(enable: bool, args: &str) -> Result<()> {
    use windows::Win32::System::Registry::*;
    unsafe {
        // This project was called "newBG" before launch; drop its old startup entry either way.
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("newBG"));
        if enable {
            let exe = std::env::current_exe().map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
            let cmd = format!("\"{}\" {args}", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                w!("LITbg"),
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            )
            .ok()
        } else {
            let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("LITbg"));
            if r == ERROR_FILE_NOT_FOUND { Ok(()) } else { r.ok() }
        }
    }
}
