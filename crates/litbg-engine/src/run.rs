// The Windows engine proper, included by main.rs. Other platforms are not supported yet.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, SetConsoleCtrlHandler};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

use config::Config;
use shared::{MonitorInfo, plan as make_plan};

fn infos(monitors: &[desktop::Monitor]) -> Vec<MonitorInfo> {
    monitors.iter().map(|m| m.info()).collect()
}
use engine::Engine;
use litbg_ipc::{Kind, kind_of};
use web::WebHost;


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

fn counters() -> PROCESS_MEMORY_COUNTERS_EX2 {
    let mut c = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
    }
    c
}

/// (private working set MB, as in Task Manager; commit MB)
/// Private working set above which the playing engine trims itself (checked once a second).
const TRIM_ABOVE_MB: f64 = 20.0;

pub(crate) fn memory_mb_ws() -> (f64, f64) {
    let c = counters();
    (c.PrivateWorkingSetSize as f64 / 1048576.0, c.PrivateUsage as f64 / 1048576.0)
}

pub(crate) fn stage(name: &str) {
    if std::env::var_os("LITBG_TRACE_MEM").is_some() {
        let (ws, commit) = memory_mb_ws();
        eprintln!("[mem] {name:<16} private_ws={ws:.1}MB commit={commit:.1}MB");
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

/// Splits the plan into what the video engine plays and what the web helper shows.
type Plan = Vec<(String, PathBuf)>;

fn split_plan(plan: &[(String, PathBuf)]) -> (Plan, Plan) {
    plan.iter().cloned().partition(|(_, p)| kind_of(p) == Some(Kind::Video))
}

fn clean_path(p: PathBuf) -> PathBuf {
    PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string())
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
        match lively::import(&commands::library_dir(&cfg_path)) {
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
        Some(v) => Some(clean_path(std::fs::canonicalize(v).map_err(|e| windows::core::Error::new(E_INVALIDARG, format!("{}: {e}", v.display())))?)),
        None => None,
    };

    if args.list {
        let mons = desktop::monitors();
        let plan = make_plan(&cfg, video.as_ref(), &mons.iter().map(|m| m.info()).collect::<Vec<_>>());
        println!("config: {}", cfg_path.display());
        for (i, m) in mons.iter().enumerate() {
            let (w, h) = m.size();
            let assigned = plan.iter().find(|(pd, _)| *pd == m.device).map(|(_, p)| p.display().to_string());
            println!("{} {} {w}x{h} at ({},{}){} -> {}", i + 1, m.device, m.rect.left, m.rect.top,
                if m.primary { " primary" } else { "" }, assigned.unwrap_or_else(|| "(nothing)".into()));
        }
        return Ok(());
    }

    // One engine per user session.
    let _mutex = unsafe { CreateMutexW(None, true, w!("Local\\LITbg.engine"))? };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        eprintln!("LITbg is already running");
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
    let (tx, rx) = mpsc::channel();
    ipc_server::spawn(tx, control);
    let result = main_loop(&args, cfg, &cfg_path, video, rx);
    control::remove_tray(control);
    unsafe {
        let _ = DestroyWindow(control);
        let _ = MFShutdown();
    }
    desktop::refresh_static_wallpaper();
    eprintln!("stopped, desktop restored");
    result
}

fn main_loop(
    args: &Args,
    mut cfg: Config,
    cfg_path: &std::path::Path,
    mut video: Option<PathBuf>,
    rx: mpsc::Receiver<ipc_server::Incoming>,
) -> Result<()> {
    let start = Instant::now();
    let mut monitors = desktop::monitors();
    let mut plan = make_plan(&cfg, video.as_ref(), &infos(&monitors));
    let (mut video_plan, mut web_plan) = split_plan(&plan);
    if plan.is_empty() {
        eprintln!("nothing assigned yet: use `litbg setwp`, the LITbg app, or --import-lively");
    }
    let mut engine: Option<Engine> = None;
    let mut web: Option<WebHost> = None;
    let mut web_covered = false;
    let mut idle_since: Option<Instant> = None;
    let mut idle = false;
    let mut trim_at: Option<Instant> = None;
    let mut loops_seen = 0u64;
    let mut last_check = Instant::now() - Duration::from_secs(1);
    let mut last_stats = Instant::now();
    let mut last_ws_check = Instant::now();
    let mut presented_at_stats = 0u64;
    let mut build_failures = 0u32;
    let mut web_failures = 0u32;
    let mut retry_at = Instant::now();
    let mut taskbar = crate::taskbar::Host::new();
    taskbar.apply(&cfg.taskbar);

    while !QUIT.load(Ordering::SeqCst) {
        pump_messages();
        if args.duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }

        // Control requests from the CLI / app.
        while let Ok(inc) = rx.try_recv() {
            let mut ctx = commands::Ctx {
                cfg: &mut cfg,
                cfg_path,
                video_override: &mut video,
                monitors: &infos(&monitors),
                visible: engine
                    .as_ref()
                    .map(|e| e.visible_devices())
                    .unwrap_or_default()
                    .into_iter()
                    .chain(web.as_ref().map(|w| w.devices()).unwrap_or_default())
                    .collect(),
                idle,
                web_ram_mb: web.as_ref().map(|w| w.memory_mb()).unwrap_or(0.0),
                taskbar_note: taskbar.note(),
            };
            let (resp, rebuild) = commands::handle(inc.req, &mut ctx);
            if rebuild {
                REBUILD.store(true, Ordering::SeqCst);
                build_failures = 0;
                web_failures = 0;
            }
            let _ = inc.reply.send(resp);
        }

        if crate::state::TASKBAR_DIRTY.swap(false, Ordering::SeqCst) {
            taskbar.apply(&cfg.taskbar);
        }
        taskbar.tick();

        if REBUILD.swap(false, Ordering::SeqCst) {
            eprintln!("rebuilding (display, Explorer or settings changed)");
            engine = None;
            web = None;
            monitors = desktop::monitors();
            plan = make_plan(&cfg, video.as_ref(), &infos(&monitors));
            (video_plan, web_plan) = split_plan(&plan);
            retry_at = Instant::now() + Duration::from_millis(300);
        }

        let covered_by_plan = |p: &[(String, PathBuf)]| {
            monitors
                .iter()
                .filter(|m| p.iter().any(|(d, _)| *d == m.device))
                .all(|m| desktop::monitor_covered(m, HWND::default(), cfg.pause_on_maximized))
        };
        let mut video_covered = video_plan.is_empty() || (idle_since.is_some() && engine.is_none());
        if last_check.elapsed() >= Duration::from_millis(500) {
            last_check = Instant::now();
            video_covered = video_plan.is_empty()
                || (!args.no_pause
                    && match engine.as_mut() {
                        Some(e) => e.update_coverage(cfg.pause_on_maximized),
                        None => covered_by_plan(&video_plan),
                    });
            web_covered = web_plan.is_empty() || (!args.no_pause && covered_by_plan(&web_plan));
        } else if let Some(e) = engine.as_ref() {
            video_covered = !args.no_pause && e.groups.iter().all(|g| g.surfaces.iter().all(|s| s.covered));
        }
        let all_covered = video_covered && (web_plan.is_empty() || web_covered);
        let paused = control::USER_PAUSED.load(Ordering::SeqCst)
            || (!args.no_pause
                && (control::LOCKED.load(Ordering::SeqCst)
                    || control::DISPLAY_OFF.load(Ordering::SeqCst)
                    || (cfg.pause_on_battery && on_battery())));
        idle = plan.is_empty() || paused || all_covered;

        if idle {
            let since = *idle_since.get_or_insert_with(|| {
                eprintln!("paused");
                Instant::now()
            });
            let release_after = Duration::from_secs(cfg.release_after_secs);
            if engine.is_some() && (plan.is_empty() || since.elapsed() >= release_after) {
                eprintln!("paused for {}s: releasing decoders", release_after.as_secs());
                engine = None;
                trim_at = Some(Instant::now());
            }
            if let Some(w) = web.as_mut() {
                w.set_visible(false);
                if plan.is_empty() || since.elapsed() >= release_after {
                    eprintln!("paused for {}s: closing the web view", release_after.as_secs());
                    web = None;
                }
            }
        } else {
            if idle_since.take().is_some() {
                eprintln!("resumed");
            }
            if let Some(w) = web.as_mut() {
                w.set_visible(true);
                if w.any_exited() {
                    eprintln!("the web view closed: restarting it");
                    web = None;
                    retry_at = Instant::now() + Duration::from_secs(2);
                }
            }
            if web.is_none() && !web_plan.is_empty() && Instant::now() >= retry_at && web_failures < 5 {
                match WebHost::build(&web_plan, &monitors) {
                    Ok(w) => {
                        web = Some(w);
                        web_failures = 0;
                    }
                    Err(e) => {
                        web_failures += 1;
                        eprintln!("could not start the web wallpaper ({e}); attempt {web_failures} of 5");
                        retry_at = Instant::now() + Duration::from_secs(3);
                    }
                }
            }
            if engine.is_none() && !video_plan.is_empty() && Instant::now() >= retry_at && build_failures < 5 {
                match Engine::build(&video_plan, &monitors) {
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
                        eprintln!("could not start playback ({e}); attempt {build_failures} of 5");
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
                    trim_at = Some(Instant::now() + Duration::from_millis(600));
                }
            }
        }
        if trim_at.is_some_and(|t| Instant::now() >= t) {
            trim_working_set();
            trim_at = None;
        }
        // The GPU driver keeps adding pages for high-bitrate and long clips between loops
        // (measured 35-80 MB without this), so cap the working set once a second while playing.
        if !args.no_trim && engine.is_some() && last_ws_check.elapsed() >= Duration::from_secs(1) {
            last_ws_check = Instant::now();
            if memory_mb_ws().0 > TRIM_ABOVE_MB {
                trim_working_set();
            }
        }

        if last_stats.elapsed() >= Duration::from_secs(10) {
            let (ws, commit) = memory_mb_ws();
            let presented = engine.as_ref().map(|e| e.presented()).unwrap_or(0);
            let fps = presented.saturating_sub(presented_at_stats) as f64 / last_stats.elapsed().as_secs_f64();
            eprintln!("t={:>5.0}s presents/s={fps:>5.1} private_ws={ws:.1}MB commit={commit:.1}MB{}",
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
    drop(web);
    drop(taskbar);
    Ok(())
}
