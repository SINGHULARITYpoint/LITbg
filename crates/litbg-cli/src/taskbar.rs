//! `litbg taskbar`: the look, and the smarter taskbar's settings.

use litbg_ipc::{Request, TaskbarExtras};

use crate::{flag, parse_bool};

pub const USAGE: &str = "usage: litbg taskbar off|clear|solid|acrylic [--tint AARRGGBB] [--line show|hide] [--maximized ...]
       litbg taskbar [--hide-when-maximized on|off] [--match-wallpaper on|off] [--clock cpu,memory,...|off] [--city NAME|off] [--unit c|f]";

/// What to send. `now` is what the engine has.
pub fn command(args: &[String], now: TaskbarExtras) -> Result<Vec<Request>, String> {
    let mut todo = Vec::new();
    let mut extras = now.clone();
    let mut asked = false;
    if let Some(v) = parse_bool(flag(args, "--hide-when-maximized"))? {
        extras.hide_when_maximized = v;
        asked = true;
    }
    if let Some(v) = parse_bool(flag(args, "--match-wallpaper"))? {
        extras.match_wallpaper = v;
        asked = true;
    }
    if let Some(v) = flag(args, "--clock") {
        extras.clock = if v == "off" { Vec::new() } else { v.split(',').map(str::to_string).collect() };
        asked = true;
    }
    if let Some(v) = flag(args, "--city") {
        extras.city = if v == "off" { String::new() } else { v };
        asked = true;
    }
    match flag(args, "--unit").map(|u| u.to_lowercase()).as_deref() {
        None => {}
        Some(u @ ("c" | "f")) => {
            extras.fahrenheit = u == "f";
            asked = true;
        }
        Some(o) => return Err(format!("--unit takes c or f, not {o}")),
    }
    if asked {
        extras.check()?;
        todo.push(Request::SetTaskbarExtras { extras });
    }

    let mode = args.first().filter(|a| !a.starts_with("--")).cloned();
    let hide_line = match flag(args, "--line").as_deref() {
        None => None,
        Some("hide") => Some(true),
        Some("show") => Some(false),
        Some(o) => return Err(format!("--line takes show or hide, not {o}")),
    };
    let (tint, maximized) = (flag(args, "--tint"), flag(args, "--maximized"));
    if mode.is_some() || hide_line.is_some() || tint.is_some() || maximized.is_some() {
        todo.push(Request::SetTaskbar { mode, tint, hide_line, maximized });
    }
    if todo.is_empty() { Err(USAGE.into()) } else { Ok(todo) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &[&str], now: &TaskbarExtras) -> Result<Vec<Request>, String> {
        command(&line.iter().map(|s| s.to_string()).collect::<Vec<_>>(), now.clone())
    }

    #[test]
    fn extras_change_only_what_was_named() {
        let now = TaskbarExtras { city: "Paris".into(), match_wallpaper: true, ..Default::default() };
        let got = run(&["--clock", "gpu,cpu", "--hide-when-maximized", "on"], &now).unwrap();
        let want = TaskbarExtras { hide_when_maximized: true, clock: vec!["cpu".into(), "gpu".into()], ..now.clone() };
        assert_eq!(got, [Request::SetTaskbarExtras { extras: want }]);
        let got = run(&["--clock", "off", "--city", "off"], &now).unwrap();
        assert_eq!(got, [Request::SetTaskbarExtras { extras: TaskbarExtras { match_wallpaper: true, ..Default::default() } }]);
    }

    #[test]
    fn the_look_and_the_extras_can_go_together() {
        let got = run(&["acrylic", "--match-wallpaper", "on"], &TaskbarExtras::default()).unwrap();
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[1], Request::SetTaskbar { mode: Some(m), .. } if m == "acrylic"));
        assert!(matches!(&run(&["off"], &TaskbarExtras::default()).unwrap()[..], [Request::SetTaskbar { .. }]));
    }

    #[test]
    fn mistakes_are_named() {
        let e = TaskbarExtras::default();
        assert!(run(&[], &e).is_err());
        assert!(run(&["--clock", "cpu,tea"], &e).unwrap_err().contains("tea"));
        assert!(run(&["--unit", "kelvin"], &e).is_err());
        assert!(run(&["--line", "maybe"], &e).is_err());
    }
}
