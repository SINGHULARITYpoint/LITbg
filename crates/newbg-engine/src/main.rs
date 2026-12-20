//! newbg-engine: low-RAM GPU video wallpaper engine for Windows.
//!
//! Usage:
//!   newbg-engine                       play what config.json assigns to each monitor
//!   newbg-engine --video <file>        play one video on every monitor
//!   newbg-engine --import-lively       copy Lively's current wallpapers into config.json
//!   newbg-engine --autostart on|off    start with Windows
//!   newbg-engine --list                show monitors and the current plan
//! Options: --config <path> --no-pause --no-trim --no-tray --duration <secs>

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod control;
mod decoder;
mod desktop;
mod engine;
mod gpu;
mod lively;
mod surface;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, SetConsoleCtrlHandler};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

use config::Config;
use engine::Engine;

pub static QUIT: AtomicBool = AtomicBool::new(false);
pub static REBUILD: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn ctrl_handler(_: u32) -> BOOL {
    QUIT.store(true, Ordering::SeqCst);
    true.into()
}

#[derive(Default)]
struct Args {
    video: Option<PathBuf>,
    config: Option<PathBuf>,
    import_lively: bool,
    autostart: Option<bool>,
    list: bool,
    no_pause: bool,
    no_trim: bool,
    no_tray: bool,
    duration: Option<Duration>,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--video" => a.video = it.next().map(PathBuf::from),
            "--config" => a.config = it.next().map(PathBuf::from),
            "--import-lively" => a.import_lively = true,
            "--autostart" => a.autostart = it.next().map(|v| v == "on"),
            "--list" => a.list = true,
            "--no-pause" => a.no_pause = true,
            "--no-trim" => a.no_trim = true,
            "--no-tray" => a.no_tray = true,
            "--duration" => a.duration = it.next().and_then(|s| s.parse().ok()).map(Duration::from_secs),
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    a
}

pub(crate) fn stage(name: &str) {
    if std::env::var_os("NEWBG_TRACE_MEM").is_some() {
        let (p, w) = memory_mb();
        eprintln!("[mem] {name:<16} private={p:.1}MB ws={w:.1}MB");
    }
}

fn memory_mb() -> (f64, f64) {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
        (c.PrivateUsage as f64 / 1048576.0, c.WorkingSetSize as f64 / 1048576.0)
    }
}

/// Marks the process as low memory priority, so Windows trims it before foreground apps.
fn set_low_memory_priority() {
    use windows::Win32::System::Threading::{MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_LOW, ProcessMemoryPriority, SetProcessInformation};
    let info = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY_LOW };
    unsafe {
        let _ = SetProcessInformation(GetCurrentProcess(), ProcessMemoryPriority, &info as *const _ as *const _, size_of::<MEMORY_PRIORITY_INFORMATION>() as u32);
    }
}

/// Drops pages the driver touched once during decoder setup or a seek and never again.
fn trim_working_set() {
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::EmptyWorkingSet(GetCurrentProcess());
    }
}

fn on_battery() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.ACLineStatus == 0
}

fn pump_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                QUIT.store(true, Ordering::SeqCst);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn main() {
    // Release builds have no console window; reuse the parent's console when started from one.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Err(e) = run() {
        eprintln!("error: {e}");
        desktop::refresh_static_wallpaper();
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = parse_args();
    let cfg_path = args.config.clone().unwrap_or_else(config::default_path);

    if let Some(on) = args.autostart {
        let extra = args.config.as_ref().map(|p| format!("--config \"{}\"", p.display())).unwrap_or_default();
        control::set_autostart(on, &extra)?;
        println!("start with Windows: {}", if on { "on" } else { "off" });
        return Ok(());
    }
    if args.import_lively {
        let library = cfg_path.parent().map(|d| d.join("library")).unwrap_or_else(|| PathBuf::from("library"));
        match lively::import(&library) {
            Ok((mut cfg, report)) => {
                if let Some(old) = Config::load(&cfg_path) {
                    cfg.pause_on_battery = old.pause_on_battery;
                    cfg.pause_on_maximized = old.pause_on_maximized;
                    cfg.release_after_secs = old.release_after_secs;
                }
                report.iter().for_each(|l| println!("{l}"));
                cfg.save(&cfg_path).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
                println!("saved {} wallpaper(s) to {}", cfg.wallpapers.len(), cfg_path.display());
            }
            Err(e) => println!("Lively import failed: {e}"),
        }
        return Ok(());
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let cfg = Config::load(&cfg_path).unwrap_or_default();
    let video = match &args.video {
        Some(v) => Some(std::fs::canonicalize(v).map_err(|e| windows::core::Error::new(E_INVALIDARG, format!("{}: {e}", v.display())))?),
        None => None,
    };
    let video = video.map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string()));

    if args.list {
        let mons = desktop::monitors();
        let plan = engine::plan(&cfg, video.as_ref(), &mons);
        println!("config: {}", cfg_path.display());
        for m in &mons {
            let (w, h) = m.size();
            let assigned = plan.iter().find(|(pm, _)| pm.device == m.device).map(|(_, p)| p.display().to_string());
            println!("{} {w}x{h} at ({},{}){} -> {}", m.device, m.rect.left, m.rect.top,
                if m.primary { " primary" } else { "" }, assigned.unwrap_or_else(|| "(nothing)".into()));
        }
        return Ok(());
    }

    // One engine per user session.
    let _mutex = unsafe { CreateMutexW(None, true, w!("Local\\newBG.engine"))? };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        eprintln!("newBG is already running");
        return Ok(());
    }

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }
    std::panic::set_hook(Box::new(|info| {
        eprintln!("panic: {info}");
        desktop::refresh_static_wallpaper();
    }));
    set_low_memory_priority();
    stage("startup");

    let control = control::create(!args.no_tray)?;
    let result = main_loop(&args, &cfg, video.as_ref());
    control::remove_tray(control);
    unsafe {
        let _ = DestroyWindow(control);
        let _ = MFShutdown();
    }
    desktop::refresh_static_wallpaper();
    eprintln!("stopped, desktop restored");
    result
}

fn main_loop(args: &Args, cfg: &Config, video: Option<&PathBuf>) -> Result<()> {
    let start = Instant::now();
    let release_after = Duration::from_secs(cfg.release_after_secs);
    let mut monitors = desktop::monitors();
    let mut plan = engine::plan(cfg, video, &monitors);
    if plan.is_empty() {
        eprintln!("nothing to play: pass --video <file>, or run --import-lively, or edit {}", config::default_path().display());
        return Ok(());
    }
    let mut engine: Option<Engine> = None;
    let mut idle_since: Option<Instant> = None;
    let mut trim_at: Option<Instant> = None;
    let mut loops_seen = 0u64;
    let mut last_check = Instant::now() - Duration::from_secs(1);
    let mut last_stats = Instant::now();
    let mut presented_at_stats = 0u64;
    let mut build_failures = 0u32;
    let mut retry_at = Instant::now();

    while !QUIT.load(Ordering::SeqCst) {
        pump_messages();
        if args.duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }

        if REBUILD.swap(false, Ordering::SeqCst) {
            eprintln!("display or Explorer changed: rebuilding");
            engine = None;
            monitors = desktop::monitors();
            plan = engine::plan(cfg, video, &monitors);
            retry_at = Instant::now() + Duration::from_millis(500);
        }

        let mut all_covered = false;
        if last_check.elapsed() >= Duration::from_millis(500) {
            last_check = Instant::now();
            all_covered = !args.no_pause
                && match engine.as_mut() {
                    Some(e) => e.update_coverage(cfg.pause_on_maximized),
                    None => plan.iter().all(|(m, _)| desktop::monitor_covered(m, HWND::default(), cfg.pause_on_maximized)),
                };
        } else if let Some(e) = engine.as_ref() {
            all_covered = !args.no_pause && e.groups.iter().all(|g| g.surfaces.iter().all(|s| s.covered));
        } else if idle_since.is_some() {
            all_covered = true;
        }
        let paused = control::USER_PAUSED.load(Ordering::SeqCst)
            || (!args.no_pause
                && (control::LOCKED.load(Ordering::SeqCst)
                    || control::DISPLAY_OFF.load(Ordering::SeqCst)
                    || (cfg.pause_on_battery && on_battery())));
        let idle = paused || all_covered;

        if idle {
            let since = *idle_since.get_or_insert_with(|| {
                eprintln!("paused");
                Instant::now()
            });
            if engine.is_some() && since.elapsed() >= release_after {
                eprintln!("paused for {}s: releasing decoders", release_after.as_secs());
                engine = None;
                trim_at = Some(Instant::now());
            }
        } else {
            if idle_since.take().is_some() {
                eprintln!("resumed");
            }
            if engine.is_none() && Instant::now() >= retry_at {
                match Engine::build(&plan) {
                    Ok(e) => {
                        loops_seen = e.loops();
                        engine = Some(e);
                        build_failures = 0;
                        if !args.no_trim {
                            trim_at = Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                    Err(e) => {
                        build_failures += 1;
                        eprintln!("could not start playback ({e}); retry {build_failures}");
                        if build_failures >= 5 {
                            return Err(e);
                        }
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
        }

        if let Some(e) = engine.as_mut() {
            if let Err(err) = e.tick(idle) {
                eprintln!("playback error ({err}): rebuilding");
                REBUILD.store(true, Ordering::SeqCst);
            }
            if e.loops() != loops_seen {
                loops_seen = e.loops();
                if !args.no_trim {
                    trim_at = Some(Instant::now() + Duration::from_secs(1));
                }
            }
        }
        if trim_at.is_some_and(|t| Instant::now() >= t) {
            trim_working_set();
            trim_at = None;
        }

        if last_stats.elapsed() >= Duration::from_secs(10) {
            let (private, ws) = memory_mb();
            let presented = engine.as_ref().map(|e| e.presented()).unwrap_or(0);
            let fps = presented.saturating_sub(presented_at_stats) as f64 / last_stats.elapsed().as_secs_f64();
            eprintln!("t={:>5.0}s presents/s={fps:>5.1} private={private:.1}MB ws={ws:.1}MB{}",
                start.elapsed().as_secs_f64(), if idle { " paused" } else { "" });
            presented_at_stats = presented;
            last_stats = Instant::now();
        }

        unsafe {
            if engine.is_some() && !idle {
                DCompositionWaitForCompositorClock(None, 50);
            } else {
                MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
            }
        }
    }
    drop(engine);
    Ok(())
}
