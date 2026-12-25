//! Linux and macOS entry point: the same control channel, config and commands as Windows,
//! over a Unix socket. Screen discovery and playback come from the platform backend in
//! `backend`; where there is none yet the engine still runs and reports why nothing plays.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use litbg_ipc::{Request, Response};

use crate::backend;
use crate::commands;
use crate::config::{self, Config};
use crate::commands::Change;
use crate::director::Director;
use crate::sense::{self, Senses};
use crate::shared::{self, MonitorInfo};
use crate::state::{HOTKEYS_DIRTY, QUIT, REBUILD, USER_PAUSED};

pub struct Incoming {
    pub req: Request,
    pub reply: Sender<Response>,
}

#[derive(Default)]
struct Args {
    video: Option<PathBuf>,
    config: Option<PathBuf>,
    list: bool,
    no_pause: bool,
    autostart: Option<String>,
    duration: Option<Duration>,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--video" => a.video = it.next().map(PathBuf::from),
            "--config" => a.config = it.next().map(PathBuf::from),
            "--no-pause" => a.no_pause = true,
            "--list" => a.list = true,
            "--duration" => a.duration = it.next().and_then(|s| s.parse().ok()).map(Duration::from_secs),
            // Windows-only switches are accepted and ignored so one command line works everywhere.
            "--no-trim" | "--no-tray" | "--import-lively" => {}
            "--autostart" => a.autostart = it.next(),
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    a
}

/// Resident memory that belongs to this process alone, in MB (Linux: anonymous pages).
pub(crate) fn memory_mb_ws() -> (f64, f64) {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let kb = |key: &str| {
            status
                .lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        (kb("RssAnon:") / 1024.0, kb("VmSize:") / 1024.0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (0.0, 0.0)
    }
}


#[cfg(target_os = "linux")]
fn set_autostart(wish: &str) -> Result<(), String> {
    match wish {
        "on" => litbg_ipc::autostart::set(Some(&std::env::current_exe().map_err(|e| e.to_string())?)),
        "off" => litbg_ipc::autostart::set(None),
        _ => Err("use --autostart on or --autostart off".into()),
    }
}

#[cfg(not(target_os = "linux"))]
fn set_autostart(_wish: &str) -> Result<(), String> {
    Err("starting at sign-in does not work on this system yet".into())
}

/// Whether the computer itself runs on its battery (a mouse has one too, but its scope is "Device").
fn on_battery() -> bool {
    let read = |dir: &std::path::Path, name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().trim().to_string();
    std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten().map(|e| e.path()).any(|p| {
        read(&p, "type") == "Battery" && read(&p, "scope") != "Device" && read(&p, "status") == "Discharging"
    })
}

fn serve(stream: UnixStream, tx: &Sender<Incoming>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let resp = match BufReader::new(&stream).read_line(&mut line) {
        Ok(0) | Err(_) => return,
        Ok(_) => match serde_json::from_str::<Request>(line.trim()) {
            Err(e) => Response::err(format!("bad request: {e}")),
            Ok(req) => {
                let (rtx, rrx) = mpsc::channel();
                if tx.send(Incoming { req, reply: rtx }).is_err() {
                    Response::err("engine is shutting down")
                } else {
                    rrx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Response::err("engine timed out"))
                }
            }
        },
    };
    let mut out = serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".into());
    out.push('\n');
    let mut s = &stream;
    let _ = s.write_all(out.as_bytes());
}

/// Binds the control socket, or returns `None` when another engine already owns it.
fn bind_socket() -> std::io::Result<Option<UnixListener>> {
    let path = litbg_ipc::socket_path();
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Ok(None);
        }
        let _ = std::fs::remove_file(&path); // left behind by a crashed engine
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Some(listener))
}

fn spawn_server(listener: UnixListener, tx: Sender<Incoming>) {
    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &tx);
            }
        })
        .expect("spawn ipc thread");
}

pub fn main() {
    // Every thread would otherwise keep a memory pool of its own, and players come with a dozen.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: called before any other thread exists.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    let args = parse_args();
    if let Some(wish) = &args.autostart {
        match set_autostart(wish) {
            Ok(()) => println!("start at sign-in: {wish}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let cfg_path = args.config.clone().unwrap_or_else(config::default_path);
    let cfg = Config::load(&cfg_path).unwrap_or_default();
    let video = args.video.as_ref().and_then(|v| std::fs::canonicalize(v).ok());

    let backend = backend::start();
    let mut monitors = backend.monitors();

    if args.list {
        let plan = shared::plan(&cfg, video.as_ref(), &monitors);
        println!("config: {}", cfg_path.display());
        println!("backend: {}", backend.name());
        for (i, m) in monitors.iter().enumerate() {
            let assigned = plan.iter().find(|(d, _)| *d == m.device).map(|(_, p)| p.display().to_string());
            println!("{} {} {}x{}{} -> {}", i + 1, m.device, m.width, m.height,
                if m.primary { " primary" } else { "" }, assigned.unwrap_or_else(|| "(nothing)".into()));
        }
        return;
    }

    let listener = match bind_socket() {
        Ok(Some(l)) => l,
        Ok(None) => {
            eprintln!("LITbg is already running");
            return;
        }
        Err(e) => {
            eprintln!("cannot create the control socket {}: {e}", litbg_ipc::socket_path().display());
            std::process::exit(1);
        }
    };
    let _ = ctrlc::set_handler(|| QUIT.store(true, Ordering::SeqCst));
    let (tx, rx) = mpsc::channel();
    spawn_server(listener, tx);

    eprintln!("backend: {}", backend.name());
    if let Some(note) = backend.limitation() {
        eprintln!("note: {note}");
    }
    REBUILD.store(true, Ordering::SeqCst); // start playback for what is assigned
    run(&args, cfg, &cfg_path, video, rx, &mut monitors, backend);
    let _ = std::fs::remove_file(litbg_ipc::socket_path());
    eprintln!("stopped");
}

fn run(
    args: &Args,
    mut cfg: Config,
    cfg_path: &std::path::Path,
    mut video: Option<PathBuf>,
    rx: Receiver<Incoming>,
    monitors: &mut Vec<MonitorInfo>,
    mut backend: Box<dyn backend::Backend>,
) {
    let start = Instant::now();
    let mut idle = true;
    let mut director = Director::new(sense::seed());
    let mut senses = Senses::new();
    let mut plan: Vec<(String, PathBuf)> = Vec::new();
    let mut rule_pause = false;
    let mut problem: Option<String> = None;
    let mut replan_at = Instant::now();
    let mut sight = backend::Sight::default();
    let mut battery = false;
    let mut look_at = Instant::now();
    while !QUIT.load(Ordering::SeqCst) {
        if args.duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }
        if !args.no_pause && Instant::now() >= look_at {
            look_at = Instant::now() + Duration::from_millis(500);
            sight = backend.look(cfg.pause_on_maximized);
            battery = cfg.pause_on_battery && on_battery();
        }
        // Nobody wants a playlist to move on while playback is paused, so it waits.
        let hidden: Vec<String> = match USER_PAUSED.load(Ordering::SeqCst) || rule_pause || battery {
            true => monitors.iter().map(|m| m.device.clone()).collect(),
            false => sight.covered.iter().chain(&sight.unseen).cloned().collect(),
        };
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(inc) => {
                let mut notes: Vec<String> = problem.iter().cloned().collect();
                let keys = &cfg.auto.hotkeys;
                if [&keys.pause, &keys.next, &keys.prev].iter().any(|k| !k.is_empty()) {
                    notes.push("hotkeys only work on Windows: bind `litbg next`, `litbg prev` and `litbg pause` in your desktop's settings".into());
                }
                let mut ctx = commands::Ctx {
                    cfg: &mut cfg,
                    cfg_path,
                    video_override: &mut video,
                    monitors,
                    visible: backend.visible_devices(),
                    idle,
                    web_ram_mb: backend.web_memory_mb(),
                    taskbar_note: "Windows only".into(),
                    director: &mut director,
                    senses: &senses,
                    hidden: &hidden,
                    notes,
                };
                let (resp, change) = commands::handle(inc.req, &mut ctx);
                match change {
                    Change::Nothing => {}
                    Change::Plan => {
                        problem = None;
                        replan_at = Instant::now();
                    }
                    Change::Rebuild => REBUILD.store(true, Ordering::SeqCst),
                }
                let _ = inc.reply.send(resp);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        HOTKEYS_DIRTY.store(false, Ordering::SeqCst);
        if REBUILD.swap(false, Ordering::SeqCst) {
            *monitors = backend.monitors();
            director.forgive();
            plan.clear();
            let _ = backend.apply(&plan);
            replan_at = Instant::now();
        }
        let mut failures = Vec::new();
        if Instant::now() >= replan_at {
            replan_at = Instant::now() + Duration::from_millis(250);
            let now = backend.monitors();
            if now != *monitors {
                let names: Vec<&str> = now.iter().map(|m| m.device.as_str()).collect();
                eprintln!("screens: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
                *monitors = now;
            }
            senses.update(&cfg);
            let out = director.tick(&cfg, &senses.input(monitors, &hidden));
            rule_pause = out.pause;
            let wanted = match &video {
                Some(_) => shared::plan(&cfg, video.as_ref(), monitors),
                None => out.plan,
            };
            if wanted != plan {
                plan = wanted;
                failures.extend(backend.apply(&plan));
            }
        }
        let paused = USER_PAUSED.load(Ordering::SeqCst) || rule_pause || battery;
        failures.extend(backend.tick(&backend::Pause { all: paused, sight: sight.clone(), release_after: Duration::from_secs(cfg.release_after_secs) }));
        for f in failures {
            eprintln!("playback error: {}", f.message);
            if let Some(path) = &f.path {
                director.failed(path);
                replan_at = Instant::now();
            }
            problem = Some(f.message);
        }
        idle = paused || backend.visible_devices().is_empty();
    }
    // The connection thread that answered `quit` may still be writing its reply; give it a moment.
    std::thread::sleep(Duration::from_millis(150));
}
