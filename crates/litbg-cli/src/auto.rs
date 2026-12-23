//! `litbg playlist`, `setup`, `schedule`, `rule` and `hotkey`: reading and changing the settings
//! for wallpapers that change by themselves.

use std::path::PathBuf;

use litbg_ipc::{Auto, Playlist, Request, Rule, Schedule, Slot, app_key};

/// What a command comes down to.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // one of these exists per run of the program
pub enum Todo {
    /// Print these lines.
    Show(Vec<String>),
    Send(Request),
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// `90`, `90s`, `10m` or `2h` in seconds.
fn seconds(text: &str) -> Result<u64, String> {
    let (number, unit) = match text.char_indices().last() {
        Some((i, 's')) => (&text[..i], 1),
        Some((i, 'm')) => (&text[..i], 60),
        Some((i, 'h')) => (&text[..i], 3600),
        _ => (text, 1),
    };
    let n: Option<u64> = number.parse().ok();
    n.and_then(|n| n.checked_mul(unit)).ok_or_else(|| format!("{text} is not a time: write 30s, 10m or 2h"))
}

/// `args` without the `--flags` and their values. `--shuffle` can stand alone.
fn words(args: &[String]) -> Vec<String> {
    let mut words = Vec::new();
    let mut args = args.iter().peekable();
    while let Some(a) = args.next() {
        if !a.starts_with("--") {
            words.push(a.clone());
        } else if a != "--shuffle" || args.peek().is_some_and(|v| *v == "on" || *v == "off") {
            args.next();
        }
    }
    words
}

/// Wallpapers as the engine wants them: full paths, and web addresses as they are. A folder that
/// is not itself a web page stands for everything in it.
fn wallpapers(arg: &str) -> Result<Vec<PathBuf>, String> {
    if litbg_ipc::is_url(arg) {
        return Ok(vec![PathBuf::from(arg)]);
    }
    let p = std::fs::canonicalize(arg).map_err(|e| format!("{arg}: {e}"))?;
    let p = PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
    if p.is_dir() && litbg_ipc::kind_of(&p).is_none() {
        return Ok(litbg_ipc::library_items(&p));
    }
    Ok(vec![p])
}

/// Applies `--every` and `--shuffle [on|off]`.
fn playlist_flags(p: &mut Playlist, args: &[String]) -> Result<(), String> {
    if let Some(e) = flag(args, "--every") {
        p.every_secs = seconds(&e)?;
    }
    if args.iter().any(|a| a == "--shuffle") {
        p.shuffle = flag(args, "--shuffle").as_deref() != Some("off");
    }
    Ok(())
}

fn every(secs: u64) -> String {
    match secs {
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// Works out what `litbg <cmd> <args>` means for the current settings. `None`: not one of ours.
pub fn command(cmd: &str, args: &[String], auto: Auto) -> Option<Result<Todo, String>> {
    Some(match cmd {
        "playlist" => playlist(args, auto),
        "setup" => setup(args, auto),
        "schedule" => schedule(args, auto),
        "rule" => rule(args, auto),
        "hotkey" => hotkey(args, auto),
        _ => return None,
    })
}

fn set(auto: Auto) -> Result<Todo, String> {
    let mut checked = auto.clone();
    checked.check()?;
    Ok(Todo::Send(Request::SetAuto { auto }))
}

fn show(lines: Vec<String>, none: &str) -> Result<Todo, String> {
    Ok(Todo::Show(if lines.is_empty() { vec![none.to_string()] } else { lines }))
}

fn known_setup(auto: &Auto, name: &str) -> Result<(), String> {
    match auto.setup(name) {
        Some(_) => Ok(()),
        None => Err(format!("there is no setup called {name} (save what is on screen with: litbg setup save {name})")),
    }
}

fn playlist(args: &[String], mut auto: Auto) -> Result<Todo, String> {
    const USAGE: &str = "usage: litbg playlist [new NAME FILES... | set NAME | play NAME | stop | delete NAME] [--every 10m] [--shuffle on|off] [--monitor M]";
    let monitor = flag(args, "--monitor").unwrap_or_else(|| "*".into());
    let names = words(args);
    match (names.first().map(String::as_str), names.get(1)) {
        (None, _) => {
            let line = |p: &Playlist| {
                let on: Vec<&str> = auto.playing.iter().filter(|u| u.playlist == p.name).map(|u| if u.monitor == "*" { "all screens" } else { &u.monitor }).collect();
                let on = if on.is_empty() { String::new() } else { format!("  playing on {}", on.join(", ")) };
                format!("{}  {} wallpapers, every {}{}{on}", p.name, p.items.len(), every(p.every_secs), if p.shuffle { ", shuffled" } else { "" })
            };
            show(auto.playlists.iter().map(line).collect(), "no playlists yet (litbg playlist new NAME FILES...)")
        }
        (Some("new"), Some(name)) => {
            let items = names[2..].iter().map(|f| wallpapers(f)).collect::<Result<Vec<_>, _>>()?.concat();
            if items.is_empty() {
                return Err("a playlist needs at least one wallpaper".into());
            }
            let mut p = Playlist { name: name.clone(), items, every_secs: 30 * 60, shuffle: false };
            playlist_flags(&mut p, args)?;
            match auto.playlists.iter_mut().find(|o| o.name == *name) {
                Some(old) => *old = p,
                None => auto.playlists.push(p),
            }
            set(auto)
        }
        (Some("set"), Some(name)) => {
            let p = auto.playlists.iter_mut().find(|p| p.name == *name).ok_or_else(|| format!("there is no playlist called {name}"))?;
            playlist_flags(p, args)?;
            set(auto)
        }
        (Some("play"), Some(name)) => Ok(Todo::Send(Request::UsePlaylist { monitor, name: Some(name.clone()) })),
        (Some("stop"), Some(_)) => Err("litbg playlist stop takes no name: it stops what plays on all screens, or on one with --monitor".into()),
        (Some("stop"), None) => Ok(Todo::Send(Request::UsePlaylist { monitor, name: None })),
        (Some("delete"), Some(name)) => {
            let n = auto.playlists.len();
            auto.playlists.retain(|p| p.name != *name);
            if auto.playlists.len() == n {
                return Err(format!("there is no playlist called {name}"));
            }
            set(auto)
        }
        _ => Err(USAGE.into()),
    }
}

fn setup(args: &[String], mut auto: Auto) -> Result<Todo, String> {
    match (args.first().map(String::as_str), args.get(1)) {
        (None, _) => show(auto.setups.iter().map(|s| s.name.clone()).collect(), "no setups yet (litbg setup save NAME)"),
        (Some("save"), Some(name)) => Ok(Todo::Send(Request::SaveSetup { name: name.clone() })),
        (Some("load"), Some(name)) => Ok(Todo::Send(Request::LoadSetup { name: name.clone() })),
        (Some("delete"), Some(name)) => {
            known_setup(&auto, name)?;
            auto.setups.retain(|s| s.name != *name);
            set(auto)
        }
        _ => Err("usage: litbg setup [save NAME | load NAME | delete NAME]".into()),
    }
}

fn schedule(args: &[String], mut auto: Auto) -> Result<Todo, String> {
    match args.first().map(String::as_str) {
        None => {
            let s = &auto.schedule;
            show(
                match s.mode.as_str() {
                    "times" => s.slots.iter().map(|x| format!("{}  {}", x.at, x.setup)).collect(),
                    "system" => vec![format!("light theme  {}", s.light), format!("dark theme   {}", s.dark)],
                    _ => Vec::new(),
                },
                "the schedule is off (litbg schedule 07:00=Day 19:00=Night)",
            )
        }
        Some("off") => {
            auto.schedule.mode = "off".into();
            set(auto)
        }
        Some("system") => {
            let (light, dark) = (flag(args, "--light").unwrap_or_default(), flag(args, "--dark").unwrap_or_default());
            if light.is_empty() && dark.is_empty() {
                return Err("usage: litbg schedule system --light SETUP --dark SETUP".into());
            }
            for name in [&light, &dark].into_iter().filter(|n| !n.is_empty()) {
                known_setup(&auto, name)?;
            }
            auto.schedule = Schedule { mode: "system".into(), light, dark, ..auto.schedule };
            set(auto)
        }
        Some(_) => {
            let mut slots = Vec::new();
            for a in args {
                let (at, name) = a.split_once('=').ok_or("usage: litbg schedule 07:00=Day 19:00=Night")?;
                known_setup(&auto, name)?;
                slots.push(Slot { at: at.into(), setup: name.into() });
            }
            auto.schedule = Schedule { mode: "times".into(), slots, ..auto.schedule };
            set(auto)
        }
    }
}

fn rule(args: &[String], mut auto: Auto) -> Result<Todo, String> {
    let at = |auto: &Auto, app: &str| auto.rules.iter().position(|r| app_key(&r.app) == app_key(app));
    match (args.first().map(String::as_str), args.get(1)) {
        (None, _) => {
            let line = |r: &Rule| {
                let what: Vec<String> = r.setup.iter().map(|s| format!("load {s}")).chain(r.pause.then(|| "pause".to_string())).collect();
                format!("{}  {}", r.app, what.join(" and "))
            };
            show(auto.rules.iter().map(line).collect(), "no app rules yet (litbg rule add blender.exe --setup NAME)")
        }
        (Some("add"), Some(app)) => {
            let new = Rule { app: app.clone(), setup: flag(args, "--setup"), pause: args.iter().any(|a| a == "--pause") };
            if let Some(name) = &new.setup {
                known_setup(&auto, name)?;
            }
            match at(&auto, app) {
                Some(i) => auto.rules[i] = new,
                None => auto.rules.push(new),
            }
            set(auto)
        }
        (Some("delete"), Some(app)) => {
            let i = at(&auto, app).ok_or_else(|| format!("there is no rule for {app}"))?;
            auto.rules.remove(i);
            set(auto)
        }
        _ => Err("usage: litbg rule [add APP --setup NAME | add APP --pause | delete APP]".into()),
    }
}

fn hotkey(args: &[String], mut auto: Auto) -> Result<Todo, String> {
    let h = &mut auto.hotkeys;
    let Some(what) = args.first() else {
        let line = |name: &str, key: &str| format!("{name:<6} {}", if key.is_empty() { "off" } else { key });
        return show(vec![line("pause", &h.pause), line("next", &h.next), line("prev", &h.prev)], "");
    };
    let slot = match what.as_str() {
        "pause" => &mut h.pause,
        "next" => &mut h.next,
        "prev" => &mut h.prev,
        _ => return Err("usage: litbg hotkey pause|next|prev Ctrl+Alt+Right (or off)".into()),
    };
    let key = args.get(1).ok_or("which key? For example: litbg hotkey next Ctrl+Alt+Right")?;
    *slot = if key == "off" { String::new() } else { key.clone() };
    set(auto)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str, auto: &Auto) -> Result<Todo, String> {
        let mut words = line.split(' ').map(str::to_string);
        let cmd = words.next().unwrap();
        command(&cmd, &words.collect::<Vec<_>>(), auto.clone()).expect("a known command")
    }

    /// The settings after a command that changes them.
    fn after(line: &str, auto: &Auto) -> Auto {
        match run(line, auto) {
            Ok(Todo::Send(Request::SetAuto { auto })) => auto,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn times_can_be_written_in_minutes_and_hours() {
        assert_eq!(seconds("90"), Ok(90));
        assert_eq!(seconds("90s"), Ok(90));
        assert_eq!(seconds("10m"), Ok(600));
        assert_eq!(seconds("2h"), Ok(7200));
        for bad in ["", "m", "ten", "-5", "1d", "99999999999999999h"] {
            assert!(seconds(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn makes_and_changes_a_playlist() {
        let me = std::env::current_exe().unwrap();
        let a = after(&format!("playlist new Night {} https://example.com --every 10m --shuffle", me.display()), &Auto::default());
        let p = &a.playlists[0];
        assert_eq!((p.name.as_str(), p.items.len(), p.every_secs, p.shuffle), ("Night", 2, 600, true));
        assert!(p.items[0].is_absolute());
        assert_eq!(p.items[1], PathBuf::from("https://example.com"));
        let b = after("playlist set Night --every 1h", &a);
        assert_eq!((b.playlists[0].every_secs, b.playlists[0].shuffle, b.playlists[0].items.len()), (3600, true, 2));
        let c = after("playlist set Night --shuffle off", &b);
        assert!(!c.playlists[0].shuffle);
        assert!(after("playlist delete Night", &c).playlists.is_empty());
        assert!(run("playlist new Night /no/such/file.mp4", &a).is_err());
        assert!(run("playlist new Night", &a).is_err());
        assert!(run("playlist set Nope --every 1h", &a).is_err());
        assert!(run("playlist delete Nope", &a).is_err());
        assert!(run("playlist dance", &a).is_err());
    }

    #[test]
    fn a_folder_stands_for_the_wallpapers_in_it() {
        let dir = std::env::temp_dir().join(format!("litbg-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.mp4", "a.mp4", "notes.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let a = after(&format!("playlist new All {}", dir.display()), &Auto::default());
        let names: Vec<_> = a.playlists[0].items.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.mp4", "b.mp4"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plays_and_stops_a_playlist() {
        let play = |m: &str, n: Option<&str>| Todo::Send(Request::UsePlaylist { monitor: m.into(), name: n.map(Into::into) });
        let a = Auto::default();
        assert_eq!(run("playlist play Night", &a), Ok(play("*", Some("Night"))));
        assert_eq!(run("playlist play Night --monitor 2", &a), Ok(play("2", Some("Night"))));
        assert_eq!(run("playlist stop", &a), Ok(play("*", None)));
    }

    #[test]
    fn setups() {
        let a = Auto { setups: vec![litbg_ipc::Setup { name: "Work".into(), shows: vec![] }], ..Default::default() };
        assert_eq!(run("setup save Work", &a), Ok(Todo::Send(Request::SaveSetup { name: "Work".into() })));
        assert_eq!(run("setup load Work", &a), Ok(Todo::Send(Request::LoadSetup { name: "Work".into() })));
        assert!(after("setup delete Work", &a).setups.is_empty());
        assert_eq!(run("setup", &a), Ok(Todo::Show(vec!["Work".into()])));
        assert!(run("setup save", &a).is_err());
    }

    #[test]
    fn schedule_by_time_or_theme() {
        let setup = |n: &str| litbg_ipc::Setup { name: n.into(), shows: vec![] };
        let a = Auto { setups: vec![setup("Day"), setup("Night")], ..Default::default() };
        let b = after("schedule 07:00=Day 19:00=Night", &a);
        assert_eq!((b.schedule.mode.as_str(), b.schedule.slots.len()), ("times", 2));
        let c = after("schedule system --light Day --dark Night", &b);
        assert_eq!((c.schedule.mode.as_str(), c.schedule.dark.as_str(), c.schedule.slots.len()), ("system", "Night", 2));
        let d = after("schedule off", &c);
        assert_eq!((d.schedule.mode.as_str(), d.schedule.slots.len()), ("off", 2));
        assert!(run("schedule 07:00=Nope", &a).is_err());
        assert!(run("schedule 07:00", &a).is_err());
        assert!(run("schedule system", &a).is_err());
    }

    #[test]
    fn rules() {
        let a = Auto { setups: vec![litbg_ipc::Setup { name: "Work".into(), shows: vec![] }], ..Default::default() };
        let b = after("rule add blender.exe --setup Work", &a);
        let c = after("rule add game --pause", &b);
        assert_eq!(c.rules.len(), 2);
        assert!(c.rules[1].pause && c.rules[1].setup.is_none());
        let d = after("rule add Blender --pause", &c);
        assert_eq!(d.rules.len(), 2, "a second rule for an app replaces the first");
        assert!(d.rules[0].pause);
        assert_eq!(after("rule delete BLENDER", &d).rules.len(), 1);
        assert!(run("rule add game --setup Nope", &a).is_err());
        assert!(run("rule add game", &a).is_err());
        assert!(run("rule delete game", &a).is_err());
    }

    #[test]
    fn hotkeys() {
        let a = after("hotkey next Ctrl+Alt+Right", &Auto::default());
        assert_eq!(a.hotkeys.next, "Ctrl+Alt+Right");
        assert_eq!(after("hotkey next off", &a).hotkeys.next, "");
        assert!(run("hotkey next Right", &a).is_err());
        assert!(run("hotkey jump Ctrl+J", &a).is_err());
    }

    #[test]
    fn other_commands_are_not_ours() {
        assert!(command("status", &[], Auto::default()).is_none());
    }

    #[test]
    fn nothing_typed_is_silently_ignored() {
        let args = |t: &str| t.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(words(&args("new N a.mp4 --every 10m b.mp4 --shuffle c.mp4 --shuffle off d.mp4")), ["new", "N", "a.mp4", "b.mp4", "c.mp4", "d.mp4"]);
        assert!(playlist(&args("stop Evening"), Auto::default()).is_err());
        assert!(playlist(&args("stop --monitor 2"), Auto::default()).is_ok());
    }
}
