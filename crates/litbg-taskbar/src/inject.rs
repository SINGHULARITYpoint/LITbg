//! Puts the DLL into Explorer (the engine side).

use std::path::Path;

use windows::Win32::Foundation::{HANDLE, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, HOOKPROC, SendNotifyMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_CALLWNDPROC, WM_NULL,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, s, w};

use crate::shared::Owner;

/// Loads `dll` into Explorer's taskbar process and waits (up to 35 s) until it is watching the XAML tree.
/// `owner` must already exist: the DLL ignores Explorer unless its events are there.
pub fn inject(dll: &Path, owner: &Owner) -> Result<()> {
    inject_raw(dll, owner.ready.0 as usize)
}

/// Same, with the owner's "ready" event passed as a number so it can be used from another thread.
pub fn inject_raw(dll: &Path, ready: usize) -> Result<()> {
    let ready = HANDLE(ready as *mut core::ffi::c_void);
    unsafe {
        if WaitForSingleObject(ready, 0) == WAIT_OBJECT_0 {
            return Ok(()); // already in Explorer from an earlier run
        }
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())?;
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(taskbar, Some(&mut pid));
        if tid == 0 {
            return Err(Error::from_win32());
        }
        let module = LoadLibraryW(&HSTRING::from(dll.as_os_str()))?;
        let proc = GetProcAddress(module, s!("litbg_tap_hook")).ok_or_else(Error::from_win32)?;
        let hook = SetWindowsHookExW(WH_CALLWNDPROC, std::mem::transmute::<unsafe extern "system" fn() -> isize, HOOKPROC>(proc), Some(module.into()), tid)?;
        let _ = SendNotifyMessageW(taskbar, WM_NULL, WPARAM(0), LPARAM(0));
        let waited = WaitForSingleObject(ready, 35_000);
        let _ = UnhookWindowsHookEx(hook);
        if waited != WAIT_OBJECT_0 {
            return Err(Error::new(windows::Win32::Foundation::E_FAIL, "the DLL did not report ready in Explorer within 35 s"));
        }
        Ok(())
    }
}
