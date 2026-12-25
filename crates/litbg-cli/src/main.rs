//! `litbg`: control the running LITbg engine. Command names follow Lively's CLI where they overlap.

mod auto;

use std::path::PathBuf;
use std::process::ExitCode;

use litbg_ipc::{ClientError, Request, Response, send};

const HELP: &str = "\
litbg - control the LITbg wallpaper engine

  litbg status                              show monitors, wallpapers and RAM
  litbg setwp --file <what> [--monitor M]   set a wallpaper: a video, picture/GIF, .html file, folder with
                                            index.html, or https:// address (M: 1, 2, \\\\.\\DISPLAY2 or * = all, default *)
  litbg closewp [--monitor M]               remove the wallpaper (default: all monitors)
  litbg pause | play                        pause or resume playback
  litbg next | prev [--monitor M]           the next or previous wallpaper of the playlist (or of the library)
  litbg playlist                            list the playlists
  litbg playlist new NAME FILES... [--every 10m] [--shuffle]      (or a folder; 30s, 10m, 2h; 10s to 24h)
  litbg playlist set NAME [--every 10m] [--shuffle on|off]
  litbg playlist play NAME [--monitor M] | stop [--monitor M] | delete NAME
  litbg setup [save NAME | load NAME | delete NAME]               what is on all screens, under a name
  litbg schedule 07:00=NAME 19:00=NAME | system --light NAME --dark NAME | off
                                            load setups by time of day, or with the light and dark theme
  litbg rule [add APP --setup NAME | add APP --pause | delete APP]
                                            load a setup, or pause, while a program runs
  litbg hotkey [pause|next|prev Ctrl+Alt+Right|off]               Windows
  litbg settings [--pause-on-maximized true|false] [--pause-on-battery true|false] [--release-after SECS]
  litbg taskbar off|clear|solid|acrylic [--tint AARRGGBB] [--line show|hide] [--maximized same|off|clear|solid|acrylic]
                                            Windows: make the taskbar see-through (needs litbg_tap.dll next to the engine)
  litbg import-lively                       copy Lively's current wallpapers into LITbg
  litbg reload                              re-read config.json
  litbg start                               start the engine if it isn't running
  litbg quit                                stop the engine and restore the normal wallpaper";

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn parse_bool(v: Option<String>) -> Result<Option<bool>, String> {
    match v.as_deref() {
        None => Ok(None),
        Some("true" | "on" | "yes" | "1") => Ok(Some(true)),
        Some("false" | "off" | "no" | "0") => Ok(Some(false)),
        Some(o) => Err(format!("expected true or false, got {o}")),
    }
}

fn engine_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(litbg_ipc::ENGINE_EXE)))
        .unwrap_or_else(|| PathBuf::from(litbg_ipc::ENGINE_EXE))
}

fn start_engine() -> Result<(), String> {
    if litbg_ipc::is_running() {
        println!("LITbg is already running");
        return Ok(());
    }
    let exe = engine_exe();
    std::process::Command::new(&exe).spawn().map_err(|e| format!("starting {}: {e}", exe.display()))?;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if litbg_ipc::is_running() {
            println!("LITbg started");
            return Ok(());
        }
    }
    Err("engine did not answer after 5 s".into())
}

fn ask(req: &Request) -> Result<Response, String> {
    match send(req) {
        Err(ClientError::NotRunning) => Err("LITbg is not running (try: litbg start)".into()),
        Err(e) => Err(e.to_string()),
        Ok(r) => Ok(r),
    }
}

fn print_status(r: &Response) {
    let Some(s) = &r.status else { return };
    let web = if s.web_ram_mb > 0.0 { format!(" + {:.0} MB web view", s.web_ram_mb) } else { String::new() };
    println!("LITbg {}  |  RAM {:.1} MB{web}  |  {}", s.version, s.ram_mb,
        if s.user_paused { "paused by you" } else if s.paused { "paused (hidden)" } else { "playing" });
    for m in &s.monitors {
        let what = m.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(nothing)".into());
        let why = if m.why.is_empty() { String::new() } else { format!("  ({})", m.why) };
        println!("  {} {} {}x{}{}  {}  {}{why}", m.index, m.device, m.width, m.height, if m.primary { " primary" } else { "" },
            if m.playing { "playing" } else { "idle   " }, what);
    }
    println!("  pause on maximized: {}  pause on battery: {}  release after: {}s",
        s.pause_on_maximized, s.pause_on_battery, s.release_after_secs);
    if !s.taskbar.is_empty() && s.taskbar != "off" {
        println!("  translucent taskbar: {}", s.taskbar);
    }
    s.notes.iter().for_each(|n| println!("  note: {n}"));
    println!("  config: {}", s.config_path.display());
}

fn run(args: Vec<String>) -> Result<(), String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{HELP}");
        return Ok(());
    };
    let rest = &args[1..];
    let monitor = || flag(rest, "--monitor").unwrap_or_else(|| "*".into());
    let req = match cmd {
        "next" => Request::Next { monitor: monitor() },
        "prev" | "previous" => Request::Prev { monitor: monitor() },
        "playlist" | "setup" | "schedule" | "rule" | "hotkey" => {
            let auto = ask(&Request::Status)?.status.map(|s| s.auto).unwrap_or_default();
            match auto::command(cmd, rest, auto).ok_or("unknown command")?? {
                auto::Todo::Send(req) => req,
                auto::Todo::Show(lines) => {
                    lines.iter().for_each(|l| println!("{l}"));
                    return Ok(());
                }
            }
        }
        "status" => Request::Status,
        "setwp" => {
            let file = flag(rest, "--file").ok_or("setwp needs --file <video, picture, .html file, folder or https:// address>")?;
            Request::SetWallpaper { monitor: flag(rest, "--monitor").unwrap_or_else(|| "*".into()), path: PathBuf::from(file) }
        }
        "closewp" => Request::ClearWallpaper { monitor: flag(rest, "--monitor").unwrap_or_else(|| "*".into()) },
        "pause" => Request::Pause,
        "play" | "resume" => Request::Resume,
        "settings" => Request::SetSettings {
            pause_on_maximized: parse_bool(flag(rest, "--pause-on-maximized"))?,
            pause_on_battery: parse_bool(flag(rest, "--pause-on-battery"))?,
            release_after_secs: flag(rest, "--release-after").map(|v| v.parse().map_err(|_| "bad --release-after")).transpose()?,
        },
        "taskbar" => {
            let mode = rest.first().filter(|a| !a.starts_with("--")).cloned();
            let hide_line = match flag(rest, "--line").as_deref() {
                None => None,
                Some("hide") => Some(true),
                Some("show") => Some(false),
                Some(o) => return Err(format!("--line takes show or hide, not {o}")),
            };
            let maximized = flag(rest, "--maximized");
            if mode.is_none() && hide_line.is_none() && maximized.is_none() && flag(rest, "--tint").is_none() {
                return Err("usage: litbg taskbar off|clear|solid|acrylic [--tint AARRGGBB] [--line show|hide] [--maximized ...]".into());
            }
            Request::SetTaskbar { mode, tint: flag(rest, "--tint"), hide_line, maximized }
        }
        "import-lively" => Request::ImportLively,
        "reload" => Request::Reload,
        "quit" | "exit" => Request::Quit,
        "start" => return start_engine(),
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        other => return Err(format!("unknown command {other}\n\n{HELP}")),
    };
    let resp = ask(&req)?;
    resp.messages.iter().for_each(|m| println!("{m}"));
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "failed".into()));
    }
    if matches!(req, Request::Quit) {
        // Wait until it is really gone, so that `litbg quit && litbg start` works.
        for _ in 0..50 {
            if !litbg_ipc::is_running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if matches!(req, Request::Status) {
        print_status(&resp);
    } else {
        println!("ok");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
