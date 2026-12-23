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
use commands::Change;
use director::Director;
use engine::Engine;
use litbg_ipc::{Kind, is_still, kind_of};
use sense::Senses;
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
    restore_taskbar: bool,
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
            "--restore-taskbar" => a.restore_taskbar = true,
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

type Plan = Vec<(String, PathBuf)>;

/// Splits the plan into what the engine draws itself and what the web helper shows.
fn split_plan(plan: &[(String, PathBuf)]) -> (Plan, Plan) {
    plan.iter().cloned().partition(|(_, p)| kind_of(p) == Some(Kind::Video) || is_still(p))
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
    if args.restore_taskbar {
        autohide::restore_now();
        return Ok(());
    }
    if args.import_lively {
        match lively::import(&commands::library_dir(&cfg_path)) {
            Ok((found, report)) => {
                let cfg = Config::load(&cfg_path).unwrap_or_default().with_import(found);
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
    let result = main_loop(&args, cfg, &cfg_path, video, rx, control);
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
    control: HWND,
) -> Result<()> {
    let start = Instant::now();
    let mut monitors = desktop::monitors();
    let mut director = Director::new(sense::seed());
    let mut senses = Senses::new();
    let mut plan: Plan = Vec::new();
    let (mut engine_plan, mut web_plan) = split_plan(&plan);
    let mut engine = Engine::default();
    let mut web = WebHost::default();
    // Screens covered by a window, checked twice a second.
    let mut covered: Vec<String> = Vec::new();
    let mut rule_pause = false;
    let mut hotkey_notes: Vec<String> = Vec::new();
    let mut problem: Option<String> = None;
    let mut idle_since: Option<Instant> = None;
    let mut idle = false;
    // A change made by hand while paused goes up right away; then the pause goes on.
    let mut show_change = false;
    let mut trim_at: Option<Instant> = None;
    let mut loops_seen = 0u64;
    let mut last_check: Option<Instant> = None;
    let mut replan_at = Instant::now();
    let mut last_stats = Instant::now();
    let mut last_ws_check = Instant::now();
    let mut presented_at_stats = 0u64;
    let mut build_at = Instant::now();
    // Grows while starting over doesn't help, for example while the graphics driver restarts.
    let mut rebuild_pause = Duration::from_millis(300);
    let mut taskbar = crate::taskbar::Host::new();
    taskbar.apply(&cfg.taskbar);
    if cfg.wallpapers.is_empty() && cfg.auto.playing.is_empty() && video.is_none() {
        eprintln!("nothing assigned yet: use `litbg setwp`, the LITbg app, or --import-lively");
    }

    while !QUIT.load(Ordering::SeqCst) {
        pump_messages();
        if args.duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }

        if last_check.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
            last_check = Some(Instant::now());
            covered = match args.no_pause {
                true => Vec::new(),
                false => monitors.iter().filter(|m| desktop::monitor_covered(m, cfg.pause_on_maximized)).map(|m| m.device.clone()).collect(),
            };
        }
        let paused = control::USER_PAUSED.load(Ordering::SeqCst)
            || rule_pause
            || (!args.no_pause
                && (control::LOCKED.load(Ordering::SeqCst)
                    || control::DISPLAY_OFF.load(Ordering::SeqCst)
                    || (cfg.pause_on_battery && on_battery())));
        let hidden: Vec<String> = if paused { monitors.iter().map(|m| m.device.clone()).collect() } else { covered.clone() };

        // Control requests from the CLI / app, and Next and Previous from the tray and the hotkeys.
        let screens = infos(&monitors);
        let mut steps = crate::state::STEPS.swap(0, Ordering::SeqCst);
        loop {
            let incoming = if steps == 0 { rx.try_recv().ok() } else { None };
            if steps == 0 && incoming.is_none() {
                break;
            }
            let mut ctx = commands::Ctx {
                cfg: &mut cfg,
                cfg_path,
                video_override: &mut video,
                monitors: &screens,
                visible: engine.visible_devices().into_iter().chain(web.visible_devices()).collect(),
                idle,
                web_ram_mb: if web.is_empty() { 0.0 } else { web.memory_mb() },
                taskbar_note: taskbar.note(),
                director: &mut director,
                senses: &senses,
                hidden: &hidden,
                taskbar_info: taskbar.info(),
                notes: hotkey_notes.iter().chain(&problem).cloned().chain(taskbar.problems()).collect(),
            };
            let change = match incoming {
                Some(inc) => {
                    let (resp, change) = commands::handle(inc.req, &mut ctx);
                    let _ = inc.reply.send(resp);
                    change
                }
                None => {
                    let forward = steps > 0;
                    steps -= steps.signum();
                    commands::step(&mut ctx, "*", forward).1
                }
            };
            match change {
                Change::Nothing => {}
                Change::Plan => {
                    problem = None;
                    replan_at = Instant::now();
                }
                Change::Rebuild => REBUILD.store(true, Ordering::SeqCst),
            }
        }

        if crate::state::TASKBAR_DIRTY.swap(false, Ordering::SeqCst) {
            taskbar.apply(&cfg.taskbar);
        }
        taskbar.tick();
        if crate::state::HOTKEYS_DIRTY.swap(false, Ordering::SeqCst) {
            hotkey_notes = control::set_hotkeys(control, &cfg.auto.hotkeys);
        }

        if REBUILD.swap(false, Ordering::SeqCst) {
            eprintln!("rebuilding (display, Explorer or settings changed)");
            engine = Engine::default();
            web = WebHost::default();
            monitors = desktop::monitors();
            last_check = None;
            director.forgive();
            problem = None;
            build_at = Instant::now() + rebuild_pause;
            rebuild_pause = (rebuild_pause * 2).min(Duration::from_secs(5));
            replan_at = Instant::now();
            continue;
        }

        if Instant::now() >= replan_at {
            replan_at = Instant::now() + Duration::from_millis(250);
            senses.update(&cfg);
            let out = director.tick(&cfg, &senses.input(&screens, &hidden));
            rule_pause = out.pause;
            let wanted = match &video {
                Some(_) => make_plan(&cfg, video.as_ref(), &screens),
                None => out.plan,
            };
            if wanted != plan {
                plan = wanted;
                (engine_plan, web_plan) = split_plan(&plan);
                show_change = true;
                if !args.no_trim {
                    trim_at = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }

        engine.cover(&covered);
        web.cover(&hidden);
        idle = plan.iter().all(|(d, _)| hidden.contains(d));
        let mut failures = Vec::new();
        show_change &= !(engine_plan.iter().all(|(d, p)| engine.showing(d, p)) && web_plan.iter().all(|(d, p)| web.showing(d, p)));
        if idle && show_change && idle_since.is_some() {
            idle_since = Some(Instant::now()); // the decoders are needed a little longer
        }
        if idle {
            let since = *idle_since.get_or_insert_with(|| {
                eprintln!("paused");
                Instant::now()
            });
            let release_after = Duration::from_secs(cfg.release_after_secs);
            if since.elapsed() >= release_after && (engine.has_videos() || !web.is_empty()) {
                eprintln!("paused for {}s: releasing decoders and web views", release_after.as_secs());
                engine.release_videos();
                web = WebHost::default();
                trim_at = Some(Instant::now());
            }
        } else {
            if idle_since.take().is_some() {
                eprintln!("resumed");
            }
        }
        if (!idle || show_change) && Instant::now() >= build_at {
            failures.extend(web.apply(&web_plan, &monitors));
            if let Err(e) = engine.apply(&engine_plan, &monitors) {
                eprintln!("could not start playback ({e}): rebuilding");
                REBUILD.store(true, Ordering::SeqCst);
            }
        }

        failures.extend(web.tick());
        match engine.tick(paused) {
            Ok(f) => failures.extend(f),
            Err(e) => {
                eprintln!("playback error ({e}): rebuilding");
                REBUILD.store(true, Ordering::SeqCst);
            }
        }
        for (path, message) in failures {
            eprintln!("giving up on {message}");
            if video.as_ref() == Some(&path) {
                video = None;
            }
            director.failed(&path);
            problem = Some(format!("could not show {message}"));
            replan_at = Instant::now();
        }
        // Video, picture or page: what a screen showed before goes once the new one is up.
        let on = |p: &Plan, up: &dyn Fn(&str, &std::path::Path) -> bool, d: &str| p.iter().any(|(pd, path)| pd == d && up(d, path));
        let engine_keep: Vec<&str> = screens.iter().map(|m| m.device.as_str())
            .filter(|d| plan.iter().any(|(pd, _)| pd == d) && !on(&web_plan, &|d, p| web.showing(d, p), d)).collect();
        let web_keep: Vec<&str> = screens.iter().map(|m| m.device.as_str())
            .filter(|d| plan.iter().any(|(pd, _)| pd == d) && !on(&engine_plan, &|d, p| engine.showing(d, p), d)).collect();
        engine.keep(&engine_keep);
        web.keep(&web_keep);

        // The taskbar takes its colour from the main screen, once per wallpaper.
        engine.tasting = taskbar.wants_colour();
        if engine.tasting {
            let main = screens.iter().find(|m| m.primary).map(|m| m.device.as_str()).unwrap_or_default();
            match plan.iter().find(|(d, _)| d == main) {
                Some((d, p)) if web_plan.iter().any(|(wd, _)| wd == d) => {
                    if web.showing(d, p) {
                        taskbar.see_nothing(true);
                    }
                }
                Some((d, p)) => {
                    let again = engine.taste(d, p).is_some_and(|t| taskbar.see(t.look, p, t.pixels, t.video));
                    if again {
                        engine.taste_again(d);
                    }
                }
                None => taskbar.see_nothing(false),
            }
        }

        if engine.loops() != loops_seen {
            loops_seen = engine.loops();
            if !args.no_trim {
                trim_at = Some(Instant::now() + Duration::from_millis(600));
            }
        }
        if trim_at.is_some_and(|t| Instant::now() >= t) {
            trim_working_set();
            trim_at = None;
        }
        // The GPU driver keeps adding pages for high-bitrate and long clips between loops
        // (measured 35-80 MB without this), so cap the working set once a second while playing.
        if !engine.is_empty() && last_ws_check.elapsed() >= Duration::from_secs(1) {
            last_ws_check = Instant::now();
            if !args.no_trim && memory_mb_ws().0 > TRIM_ABOVE_MB {
                trim_working_set();
            }
            if engine.check().is_err() {
                REBUILD.store(true, Ordering::SeqCst);
            } else if engine.presented() > 0 {
                rebuild_pause = Duration::from_millis(300);
            }
        }

        if last_stats.elapsed() >= Duration::from_secs(10) {
            let (ws, commit) = memory_mb_ws();
            let presented = engine.presented();
            let fps = presented.saturating_sub(presented_at_stats) as f64 / last_stats.elapsed().as_secs_f64();
            eprintln!("t={:>5.0}s presents/s={fps:>5.1} private_ws={ws:.1}MB commit={commit:.1}MB{}",
                start.elapsed().as_secs_f64(), if idle { " paused" } else { "" });
            presented_at_stats = presented;
            last_stats = Instant::now();
        }

        unsafe {
            if engine.has_videos() && !idle {
                DCompositionWaitForCompositorClock(None, 50);
            } else if web.starting() || taskbar.moving() {
                MsgWaitForMultipleObjects(None, false, 30, QS_ALLINPUT);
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
