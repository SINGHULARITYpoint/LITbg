//! newbg-engine: Phase 0 spike. Plays one video behind the desktop icons on one monitor,
//! decoding on the GPU, and stops decoding while the monitor is covered.
//!
//! Usage: newbg-engine --video <file> [--monitor N] [--adapter N] [--pause-on-battery]
//!                     [--duration SECS] [--list]

mod desktop;
mod reader;
mod video;

/// Two decode backends so Phase 0 can compare them on the same clip.
enum Player {
    Reader(reader::ReaderWallpaper),
    Engine(video::VideoWallpaper),
}

impl Player {
    fn loops(&self) -> u64 {
        match self {
            Player::Reader(p) => p.loops,
            Player::Engine(_) => 0,
        }
    }
    fn frames(&self) -> u64 {
        match self {
            Player::Reader(p) => p.frames,
            Player::Engine(p) => p.frames,
        }
    }
    fn error(&self) -> Option<u32> {
        match self {
            Player::Reader(p) => p.error(),
            Player::Engine(p) => p.error(),
        }
    }
    fn set_playing(&mut self, play: bool) -> Result<()> {
        match self {
            Player::Reader(p) => p.set_playing(play),
            Player::Engine(p) => p.set_playing(play),
        }
    }
    fn tick(&mut self) -> Result<bool> {
        match self {
            Player::Reader(p) => p.tick(),
            Player::Engine(p) => p.tick(),
        }
    }
}

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

static QUIT: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn ctrl_handler(_: u32) -> BOOL {
    QUIT.store(true, Ordering::SeqCst);
    true.into()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => {
            QUIT.store(true, Ordering::SeqCst);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Args {
    video: Option<String>,
    monitor: Option<usize>,
    adapter: Option<u32>,
    pause_on_battery: bool,
    list: bool,
    no_pause: bool,
    no_trim: bool,
    backend_engine: bool,
    duration: Option<Duration>,
}

fn parse_args() -> Args {
    let mut a = Args { video: None, monitor: None, adapter: None, pause_on_battery: false, list: false, no_pause: false, no_trim: false, backend_engine: false, duration: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--video" => a.video = it.next(),
            "--monitor" => a.monitor = it.next().and_then(|s| s.parse().ok()),
            "--adapter" => a.adapter = it.next().and_then(|s| s.parse().ok()),
            "--pause-on-battery" => a.pause_on_battery = true,
            "--list" => a.list = true,
            "--no-pause" => a.no_pause = true,
            "--no-trim" => a.no_trim = true,
            "--backend" => a.backend_engine = it.next().as_deref() == Some("engine"),
            "--duration" => a.duration = it.next().and_then(|s| s.parse().ok()).map(Duration::from_secs),
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    a
}

pub(crate) fn stage(name: &str) {
    if std::env::var_os("NEWBG_TRACE_MEM").is_some() {
        let (p, w) = memory_mb();
        eprintln!("[mem] {name:<24} private={p:.1}MB ws={w:.1}MB");
    }
}

pub(crate) fn memory_mb() -> (f64, f64) {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let _ = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            c.cb,
        );
        (c.PrivateUsage as f64 / 1048576.0, c.WorkingSetSize as f64 / 1048576.0)
    }
}

/// Marks the process as low memory priority, so Windows trims it before foreground apps.
fn set_low_memory_priority() {
    use windows::Win32::System::Threading::{
        MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_LOW, ProcessMemoryPriority, SetProcessInformation,
    };
    let info = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY_LOW };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessMemoryPriority,
            &info as *const _ as *const _,
            size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        );
    }
}

/// Drops pages that decoder setup touched once and never again (the driver re-faults
/// anything it still needs). Used after startup and after each loop seek.
fn trim_working_set() {
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::EmptyWorkingSet(GetCurrentProcess());
    }
}

fn on_battery() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.ACLineStatus == 0
}

fn main() -> Result<()> {
    let args = parse_args();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mons = desktop::monitors();
    if args.list || args.video.is_none() {
        for (i, m) in mons.iter().enumerate() {
            let r = m.rect;
            println!("monitor {i}: {}x{} at ({},{}){}", r.right - r.left, r.bottom - r.top, r.left, r.top,
                if m.primary { " primary" } else { "" });
        }
        if args.video.is_none() {
            eprintln!("usage: newbg-engine --video <file> [--monitor N] [--adapter N] [--pause-on-battery]");
        }
        return Ok(());
    }
    let path = std::fs::canonicalize(args.video.as_ref().unwrap())
        .map_err(|e| windows::core::Error::new(E_INVALIDARG, format!("video: {e}")))?;
    let path = path.to_string_lossy().trim_start_matches(r"\\?\").to_string();

    let mon = match args.monitor {
        Some(i) => *mons.get(i).ok_or_else(|| windows::core::Error::new(E_INVALIDARG, "no such monitor"))?,
        None => *mons.iter().find(|m| m.primary).unwrap_or(&mons[0]),
    };
    let (w, h) = ((mon.rect.right - mon.rect.left) as u32, (mon.rect.bottom - mon.rect.top) as u32);

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }
    std::panic::set_hook(Box::new(|info| {
        eprintln!("panic: {info}");
        desktop::refresh_static_wallpaper();
    }));

    stage("startup");
    let layout = desktop::find_layout()?;
    eprintln!("desktop layout: {layout:?}");

    let (adapter, adapter_name) = match args.adapter {
        Some(i) => video::adapter_by_index(i)?,
        None => video::adapter_for_monitor(mon.handle)?,
    };
    eprintln!("gpu: {adapter_name}");

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("newBG.Surface"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("newBG.Surface"),
            w!("newBG"),
            WS_POPUP,
            mon.rect.left,
            mon.rect.top,
            w as i32,
            h as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )?
    };
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_POPUP.0 as isize)) | WS_CHILD.0 as isize);
    }
    desktop::attach(hwnd, layout, mon.rect)?;

    let mut wp = if args.backend_engine {
        Player::Engine(video::VideoWallpaper::new(hwnd, &adapter, w, h, &path)?)
    } else {
        Player::Reader(reader::ReaderWallpaper::new(hwnd, &adapter, w, h, &path)?)
    };
    eprintln!("playing {path} on {w}x{h}");

    set_low_memory_priority();
    let start = Instant::now();
    let mut trim_at = (!args.no_trim).then(|| Instant::now() + Duration::from_secs(2));
    let mut loops_seen = 0u64;
    let mut last_check = Instant::now() - Duration::from_secs(1);
    let mut last_stats = Instant::now();
    let mut frames_at_stats = 0u64;
    let mut paused = false;
    let mut msg = MSG::default();

    while !QUIT.load(Ordering::SeqCst) {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    QUIT.store(true, Ordering::SeqCst);
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if args.duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }
        if let Some(e) = wp.error() {
            eprintln!("media engine error {e}");
            break;
        }
        if last_check.elapsed() >= Duration::from_millis(500) {
            last_check = Instant::now();
            let cover = !args.no_pause
                && (desktop::monitor_covered(&mon, hwnd) || (args.pause_on_battery && on_battery()));
            if cover != paused {
                paused = cover;
                wp.set_playing(!paused)?;
                eprintln!("{}", if paused { "paused (covered)" } else { "resumed" });
            }
        }
        if wp.loops() != loops_seen {
            loops_seen = wp.loops();
            if !args.no_trim {
                trim_at = Some(Instant::now() + Duration::from_secs(1));
            }
        }
        if trim_at.is_some_and(|t| Instant::now() >= t) {
            trim_working_set();
            trim_at = None;
        }
        if last_stats.elapsed() >= Duration::from_secs(10) {
            let (private, ws) = memory_mb();
            let fps = (wp.frames() - frames_at_stats) as f64 / last_stats.elapsed().as_secs_f64();
            eprintln!(
                "t={:>5.0}s fps={fps:>5.1} private={private:.1}MB ws={ws:.1}MB{}",
                start.elapsed().as_secs_f64(),
                if paused { " paused" } else { "" }
            );
            frames_at_stats = wp.frames();
            last_stats = Instant::now();
        }
        if paused {
            unsafe {
                MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
            }
        } else {
            wp.tick()?;
            unsafe {
                DCompositionWaitForCompositorClock(None, 50);
            }
        }
    }

    drop(wp);
    unsafe {
        let _ = DestroyWindow(hwnd);
        let _ = MFShutdown();
    }
    desktop::refresh_static_wallpaper();
    eprintln!("stopped, desktop restored");
    Ok(())
}
