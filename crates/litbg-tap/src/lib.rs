//! LITbg's translucent taskbar, Explorer side.
//!
//! On Windows 11 the taskbar draws its background in XAML inside Explorer, where a plain window call can't
//! reach it. Windows has a debugging door for that (`InitializeXamlDiagnosticsEx`, what Visual Studio's live
//! visual tree uses): it loads a DLL of ours into Explorer and tells it about every XAML element. We watch
//! for the taskbar's background rectangle and swap its brush, and for its clock, to put a line of
//! our own beside it.
//!
//! Everything here must be careful: it runs inside Explorer. No panic may cross into it and nothing may block
//! its UI thread. The DLL does nothing at all unless the engine's `EVT_ENABLE` event exists.

#![cfg(windows)]
#![allow(clippy::missing_safety_doc)]

mod clock;
mod site;
mod xaml;
mod xamlom;

use core::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, HINSTANCE, HMODULE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows::Win32::UI::WindowsAndMessaging::CallNextHookEx;
use windows::core::{GUID, HRESULT};

/// Class id Windows uses to ask our DLL for the TAP site object.
pub const CLSID_TAP_SITE: GUID = GUID::from_u128(0x7b1d8a3e_2f5c_4e0b_9d6a_4c7f1e2b5a90);

static MODULE: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn module() -> HMODULE {
    HMODULE(MODULE.load(Ordering::SeqCst) as *mut c_void)
}

/// Appends a line to `%TEMP%\litbg-tap.log` (the DLL has nowhere else to talk).
pub(crate) fn log(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("litbg-tap.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{}] [{}:{:02}:{:02} UTC] {msg}", std::process::id(), t / 3600 % 24, t / 60 % 60, t % 60);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HINSTANCE, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module.0 as isize, Ordering::SeqCst);
        unsafe {
            let _ = DisableThreadLibraryCalls(HMODULE(module.0));
        }
        // Only inside Explorer, and only when the engine asked for it.
        if site::in_explorer() && site::enabled() {
            std::thread::Builder::new().name("litbg-tap-install".into()).spawn(site::install).ok();
        }
    }
    1
}

/// A do-nothing hook: setting it on Explorer's taskbar thread is what makes Windows load this DLL there.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn litbg_tap_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    std::panic::catch_unwind(|| unsafe {
        if clsid.is_null() || *clsid != CLSID_TAP_SITE {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        site::class_factory(iid, out)
    })
    .unwrap_or(windows::Win32::Foundation::E_FAIL)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    // Once XAML diagnostics holds us we stay for the life of Explorer.
    windows::Win32::Foundation::S_FALSE
}
