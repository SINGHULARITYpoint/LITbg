//! What the engine (owner) and the DLL inside Explorer share: a few named events and one small memory block.

use std::ffi::c_void;
use std::sync::atomic::{Ordering, fence};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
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

/// Stays 1 while the start of the block keeps its meaning, so that a DLL that has been in Explorer
/// since before an update still understands a newer engine. The line and the report below came later
/// and have their own places in the block.
pub const VERSION: u32 = 1;

const BLOCK: usize = 4096;
/// Where the words next to the clock are: a sequence number (odd while they are being written),
/// their length, and the words as UTF-16.
const LINE_AT: usize = 64;
/// The longest line, in UTF-16 units.
pub const LINE_MAX: usize = 200;
/// Where the DLL says what became of the line.
const REPORT_AT: usize = 1024;

/// The DLL has not said anything (none there, or one from before v0.4).
pub const REPORT_NOTHING: u32 = 0;
/// The DLL did not find a clock it knows, and left everything alone.
pub const REPORT_NO_CLOCK: u32 = 1;
pub const REPORT_SHOWN: u32 = 2;

/// Writes the line into a block of `BLOCK` bytes.
///
/// # Safety
/// `block` must point to that many writable bytes, aligned for `u32`. Only one writer at a time.
unsafe fn put_line(block: *mut u8, text: &str) {
    let mut units: Vec<u16> = Vec::with_capacity(LINE_MAX);
    for c in text.chars() {
        if units.len() + c.len_utf16() > LINE_MAX {
            break;
        }
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    unsafe {
        let head = block.add(LINE_AT) as *mut u32;
        let words = head.add(2) as *mut u16;
        let seq = head.read_volatile() | 1;
        head.write_volatile(seq);
        fence(Ordering::SeqCst);
        head.add(1).write_volatile(units.len() as u32);
        for (i, u) in units.iter().enumerate() {
            words.add(i).write_volatile(*u);
        }
        fence(Ordering::SeqCst);
        head.write_volatile(seq.wrapping_add(1));
    }
}

/// Reads the line, or nothing if it is just being written (a change event follows).
///
/// # Safety
/// `block` must point to `BLOCK` readable bytes, aligned for `u32`.
unsafe fn get_line(block: *const u8) -> Option<String> {
    unsafe {
        let head = block.add(LINE_AT) as *const u32;
        let words = head.add(2) as *const u16;
        let seq = head.read_volatile();
        fence(Ordering::SeqCst);
        let len = (head.add(1).read_volatile() as usize).min(LINE_MAX);
        let units: Vec<u16> = (0..len).map(|i| words.add(i).read_volatile()).collect();
        fence(Ordering::SeqCst);
        (seq & 1 == 0 && head.read_volatile() == seq).then(|| String::from_utf16_lossy(&units))
    }
}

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
                BLOCK as u32,
                MAP,
            )?;
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, BLOCK);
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
    /// The words next to the clock; empty takes them away. At most two lines.
    pub fn write_line(&self, text: &str) {
        unsafe {
            put_line(self.view.Value as *mut u8, text);
            let _ = SetEvent(self.changed);
        }
    }

    /// One of the `REPORT_` values.
    pub fn report(&self) -> u32 {
        unsafe { ((self.view.Value as *const u8).add(REPORT_AT) as *const u32).read_volatile() }
    }

    /// Forget that the DLL is in Explorer (after Explorer restarted, it isn't any more).
    pub fn reset_ready(&self) {
        unsafe {
            let _ = ResetEvent(self.ready);
            ((self.view.Value as *mut u8).add(REPORT_AT) as *mut u32).write_volatile(REPORT_NOTHING);
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // Put the taskbar back before the handles go (the DLL also does it when this process ends).
        self.write_line("");
        self.write(Settings::default());
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            for h in [self.map, self.enable, self.changed, self.ready] {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Opens the block for as long as `f` runs.
fn with_block<T>(access: FILE_MAP, f: impl FnOnce(*mut u8) -> T) -> Option<T> {
    unsafe {
        let map = OpenFileMappingW(access.0, false, MAP).ok()?;
        let view = MapViewOfFile(map, access, 0, 0, BLOCK);
        let out = (!view.Value.is_null()).then(|| {
            let out = f(view.Value as *mut u8);
            let _ = UnmapViewOfFile(view);
            out
        });
        let _ = CloseHandle(map);
        out
    }
}

/// Read by the DLL: the look, and the line if it is not just being written.
pub fn read() -> Option<(Settings, Option<String>)> {
    with_block(FILE_MAP_READ, |b| unsafe {
        let s = std::ptr::read_volatile(b as *const c_void as *const Settings);
        (s.version == VERSION).then(|| (s, get_line(b)))
    })?
}

/// Written by the DLL: one of the `REPORT_` values.
pub fn write_report(report: u32) {
    with_block(FILE_MAP_WRITE, |b| unsafe { (b.add(REPORT_AT) as *mut u32).write_volatile(report) });
}

#[cfg(test)]
mod tests {
    use super::*;

    // The real block is not used here: a LITbg that runs on this PC would react to it.
    fn block() -> Vec<u32> {
        vec![0; BLOCK / 4]
    }

    fn round_trip(b: &mut [u32], text: &str) -> Option<String> {
        unsafe {
            put_line(b.as_mut_ptr() as *mut u8, text);
            get_line(b.as_ptr() as *const u8)
        }
    }

    #[test]
    fn the_line_comes_back_as_written() {
        let mut b = block();
        assert_eq!(unsafe { get_line(b.as_ptr() as *const u8) }.as_deref(), Some(""), "a block from an older engine");
        for text in ["CPU 12%\n♪ Señorita 🎵", "", "short"] {
            assert_eq!(round_trip(&mut b, text).as_deref(), Some(text));
        }
    }

    #[test]
    fn a_long_line_is_cut_between_characters_and_stays_in_its_place() {
        let mut b = block();
        let got = round_trip(&mut b, &"🎵".repeat(LINE_MAX)).unwrap();
        assert_eq!(got, "🎵".repeat(LINE_MAX / 2));
        assert!(LINE_AT >= size_of::<Settings>());
        const { assert!(LINE_AT + 8 + LINE_MAX * 2 <= REPORT_AT) };
        assert_eq!(b[REPORT_AT / 4], REPORT_NOTHING);
    }

    #[test]
    fn a_half_written_line_is_not_used() {
        let mut b = block();
        round_trip(&mut b, "one");
        b[LINE_AT / 4] |= 1;
        assert_eq!(unsafe { get_line(b.as_ptr() as *const u8) }, None);
        assert_eq!(round_trip(&mut b, "two").as_deref(), Some("two"));
    }
}
