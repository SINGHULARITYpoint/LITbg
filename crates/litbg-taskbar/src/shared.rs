//! What the engine (owner) and the DLL inside Explorer share: a few named events and one small memory block.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};
use windows::core::{PCWSTR, Result, w};

pub const MAP: PCWSTR = w!("Local\\LITbgTapSettings");
/// Exists while the engine wants the DLL to do anything. The DLL does nothing in Explorer without it.
pub const EVT_ENABLE: PCWSTR = w!("Local\\LITbgTapEnable");
pub const EVT_CHANGED: PCWSTR = w!("Local\\LITbgTapChanged");
pub const EVT_READY: PCWSTR = w!("Local\\LITbgTapReady");

pub const MODE_OFF: u32 = 0;
/// A flat color. Alpha 0 is fully clear.
pub const MODE_SOLID: u32 = 1;
pub const MODE_ACRYLIC: u32 = 2;

/// Hide the thin line along the taskbar's edge.
pub const FLAG_HIDE_LINE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Settings {
    pub version: u32,
    pub mode: u32,
    /// `0xAARRGGBB`
    pub tint: u32,
    pub flags: u32,
    /// The DLL puts the taskbar back to normal when this process ends.
    pub owner_pid: u32,
}

pub const VERSION: u32 = 1;

pub struct Owner {
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    pub enable: HANDLE,
    pub changed: HANDLE,
    pub ready: HANDLE,
}

impl Owner {
    pub fn create() -> Result<Owner> {
        unsafe {
            let map = CreateFileMappingW(
                windows::Win32::Foundation::INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                4096,
                MAP,
            )?;
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 4096);
            if view.Value.is_null() {
                return Err(windows::core::Error::from_win32());
            }
            Ok(Owner {
                map,
                view,
                enable: CreateEventW(None, true, true, EVT_ENABLE)?,
                changed: CreateEventW(None, false, false, EVT_CHANGED)?,
                ready: CreateEventW(None, true, false, EVT_READY)?,
            })
        }
    }

    pub fn write(&self, mut s: Settings) {
        s.version = VERSION;
        s.owner_pid = std::process::id();
        unsafe {
            std::ptr::write_volatile(self.view.Value as *mut Settings, s);
            let _ = SetEvent(self.changed);
        }
    }
}

impl Owner {
    /// Forget that the DLL is in Explorer (after Explorer restarted, it isn't any more).
    pub fn reset_ready(&self) {
        unsafe {
            let _ = ResetEvent(self.ready);
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // Put the taskbar back before the handles go (the DLL also does it when this process ends).
        self.write(Settings::default());
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            for h in [self.map, self.enable, self.changed, self.ready] {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Read by the DLL.
pub fn read() -> Option<Settings> {
    unsafe {
        let map = OpenFileMappingW(FILE_MAP_READ.0, false, MAP).ok()?;
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, std::mem::size_of::<Settings>());
        let out = if view.Value.is_null() {
            None
        } else {
            let s = std::ptr::read_volatile(view.Value as *const c_void as *const Settings);
            let _ = UnmapViewOfFile(view);
            (s.version == VERSION).then_some(s)
        };
        let _ = CloseHandle(map);
        out
    }
}
