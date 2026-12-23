//! Where the numbers come from on Windows.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Sessions, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{PCWSTR, w};

use crate::{Battery, Song, gpu_percent};

/// Idle, kernel and user time.
pub fn cpu_times() -> Option<[u64; 3]> {
    let mut t = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut t;
    unsafe { GetSystemTimes(Some(idle), Some(kernel), Some(user)) }.ok()?;
    Some(t.map(|t| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64))
}

pub fn memory() -> Option<u8> {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(m.dwMemoryLoad.min(100) as u8)
}

pub fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    // 255 is "unknown"; flag 128 is "no battery", 8 is "charging".
    (s.BatteryLifePercent <= 100 && s.BatteryFlag & 128 == 0)
        .then_some(Battery { percent: s.BatteryLifePercent, charging: s.BatteryFlag != 255 && s.BatteryFlag & 8 != 0 })
}

/// Bytes received and sent by the real network adapters that are connected.
pub fn network_bytes() -> Option<[u64; 2]> {
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != ERROR_SUCCESS || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let mut sum = [0u64; 2];
        for r in rows {
            let kind = r.InterfaceAndOperStatusFlags._bitfield;
            if kind & HARDWARE != 0 && kind & FILTER == 0 && r.OperStatus == IfOperStatusUp {
                sum[0] = sum[0].wrapping_add(r.InOctets);
                sum[1] = sum[1].wrapping_add(r.OutOctets);
            }
        }
        FreeMibTable(table as *const _);
        Some(sum)
    }
}

/// Windows' own counters for the graphics cards, open only while the GPU is shown.
pub struct Gpu {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    /// Holds names after the numbers, so it has to be aligned for the numbers.
    buffer: Vec<u64>,
}

impl Gpu {
    pub fn open() -> Option<Gpu> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut g = Gpu { query, counter: PDH_HCOUNTER::default(), buffer: Vec::new() };
            let name = w!("\\GPU Engine(*)\\Utilization Percentage");
            if PdhAddEnglishCounterW(g.query, name, 0, &mut g.counter) != 0 {
                return None;
            }
            PdhCollectQueryData(g.query);
            Some(g)
        }
    }

    pub fn read(&mut self) -> Option<u8> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            // Programs come and go, so the size may change between asking for it and using it.
            for _ in 0..3 {
                let mut bytes = (self.buffer.len() * 8) as u32;
                let mut count = 0u32;
                let items = self.buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                let r = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, (bytes > 0).then_some(items));
                if r == PDH_MORE_DATA {
                    self.buffer.resize(bytes as usize / 8 + 64, 0);
                    continue;
                }
                if r != 0 {
                    return None;
                }
                let items = std::slice::from_raw_parts(items as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize);
                let named: Vec<(String, f64)> = items
                    .iter()
                    .filter(|i| i.FmtValue.CStatus == PDH_CSTATUS_VALID_DATA || i.FmtValue.CStatus == PDH_CSTATUS_NEW_DATA)
                    .filter_map(|i| Some((i.szName.to_string().ok()?, i.FmtValue.Anonymous.doubleValue)))
                    .filter(|(_, v)| *v > 0.0)
                    .collect();
                return Some(gpu_percent(named.iter().map(|(n, v)| (n.as_str(), *v))).unwrap_or(0));
            }
            None
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// What the media controls of Windows show, while it plays. Waits for the player to answer.
pub fn song() -> Option<Song> {
    let session = Sessions::RequestAsync().ok()?.get().ok()?.GetCurrentSession().ok()?;
    if session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()? != Playback::Playing {
        return None;
    }
    let p = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    Some(Song { title: p.Title().ok()?.to_string(), artist: p.Artist().map(|a| a.to_string()).unwrap_or_default() })
}
