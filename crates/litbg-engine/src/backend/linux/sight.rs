//! Which screens have their wallpaper covered by a window, and which nobody can see at all.
//!
//! Wayland itself does not tell a program this, so it asks the compositor: Hyprland and Sway each
//! have a control socket. On other desktops wallpapers just keep playing.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::wayland::NAMESPACE;
use crate::backend::Sight;

/// A compositor that does not answer in this time must not hold up playback.
const PATIENCE: Duration = Duration::from_millis(250);

/// Another program's wallpaper on a screen that also has ours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rival {
    pub device: String,
    /// The compositor's name for that wallpaper's surface.
    pub address: String,
    pub on_top: bool,
}

pub enum Compositor {
    Hyprland(PathBuf),
    Sway(PathBuf),
    Unknown,
}

impl Compositor {
    pub fn find() -> Self {
        let var = |name| std::env::var_os(name).map(PathBuf::from);
        if let (Some(run), Some(id)) = (var("XDG_RUNTIME_DIR"), var("HYPRLAND_INSTANCE_SIGNATURE")) {
            let socket = run.join("hypr").join(id).join(".socket.sock");
            if socket.exists() {
                return Self::Hyprland(socket);
            }
        }
        match var("SWAYSOCK").filter(|s| s.exists()) {
            Some(socket) => Self::Sway(socket),
            None => Self::Unknown,
        }
    }

    /// `None` when the compositor cannot say, or did not answer. Sway does not tell the order of
    /// wallpapers, so there the second list is always empty.
    pub fn look(&self, count_maximized: bool) -> Option<(Sight, Vec<Rival>)> {
        match self {
            Self::Hyprland(socket) => {
                let ask = |what: &str| hyprland(socket, what);
                let (monitors, workspaces) = (ask("j/monitors")?, ask("j/workspaces")?);
                // Only needed to tell full screen from maximized, and only when a window is either.
                let some = workspaces.as_array()?.iter().any(|w| w["hasfullscreen"] == true);
                let clients = if some && !count_maximized { ask("j/clients")? } else { Value::Null };
                let locked = ask("j/locked").is_some_and(|l| l["locked"] == true);
                let layers = ask("j/layers").unwrap_or_default();
                Some((from_hyprland(&monitors, &workspaces, &clients, &layers, locked, count_maximized), rivals(&layers)))
            }
            Self::Sway(socket) => Some((from_sway(&sway(socket, 3)?, &sway(socket, 4)?), Vec::new())),
            Self::Unknown => None,
        }
    }
}

fn connect(socket: &PathBuf) -> Option<UnixStream> {
    let s = UnixStream::connect(socket).ok()?;
    s.set_read_timeout(Some(PATIENCE)).ok()?;
    s.set_write_timeout(Some(PATIENCE)).ok()?;
    Some(s)
}

fn hyprland(socket: &PathBuf, what: &str) -> Option<Value> {
    let mut s = connect(socket)?;
    s.write_all(what.as_bytes()).ok()?;
    let mut answer = Vec::new();
    s.read_to_end(&mut answer).ok()?;
    serde_json::from_slice(&answer).ok()
}

/// The i3 protocol: a name, the length and the kind of message, then JSON.
fn sway(socket: &PathBuf, kind: u32) -> Option<Value> {
    let mut s = connect(socket)?;
    s.write_all(&[b"i3-ipc".as_slice(), &0u32.to_ne_bytes(), &kind.to_ne_bytes()].concat()).ok()?;
    let mut head = [0u8; 14];
    s.read_exact(&mut head).ok()?;
    let mut answer = Vec::new();
    let length = u32::from_ne_bytes([head[6], head[7], head[8], head[9]]);
    s.take(length.into()).read_to_end(&mut answer).ok()?;
    serde_json::from_slice(&answer).ok()
}

fn from_hyprland(monitors: &Value, workspaces: &Value, clients: &Value, layers: &Value, locked: bool, count_maximized: bool) -> Sight {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let filled = |workspace: &Value| {
        let name = workspace["name"].as_str().filter(|n| !n.is_empty());
        name.is_some_and(|name| {
            list(workspaces).iter().any(|w| w["name"] == name && w["hasfullscreen"] == true)
                // 1 is maximized, 2 is full screen, 3 is both.
                && (count_maximized || list(clients).iter().any(|c| c["workspace"]["name"] == name && c["fullscreen"].as_i64().unwrap_or(0) >= 2))
        })
    };
    // Omarchy's screensaver is not a window but a layer above them all.
    let screensaver = |screen: &str| {
        let levels = layers[screen]["levels"].as_object();
        let mut names = levels.into_iter().flat_map(|l| l.values()).flat_map(&list).filter_map(|l| l["namespace"].as_str().map(str::to_owned));
        names.any(|n| n.contains("screensaver"))
    };
    let mut sight = Sight::default();
    for m in list(monitors) {
        let Some(name) = m["name"].as_str() else { continue };
        if locked || m["dpmsStatus"] == false {
            sight.unseen.push(name.into());
        } else if filled(&m["activeWorkspace"]) || filled(&m["specialWorkspace"]) || screensaver(name) {
            sight.covered.push(name.into());
        }
    }
    sight
}

/// The other surfaces as large as our wallpaper on Hyprland's lowest level. Surfaces there are
/// listed from the bottom up, and a new one goes on top of the others.
fn rivals(layers: &Value) -> Vec<Rival> {
    let mut found = Vec::new();
    for (device, screen) in layers.as_object().into_iter().flatten() {
        let Some(level) = screen["levels"]["0"].as_array() else { continue };
        let Some(ours) = level.iter().rposition(|l| l["namespace"] == NAMESPACE) else { continue };
        // Something smaller is a widget, which may stay.
        let same_place = |l: &Value| ["x", "y", "w", "h"].iter().all(|k| l[k] == level[ours][k]);
        for (i, l) in level.iter().enumerate().filter(|(_, l)| l["namespace"] != NAMESPACE && same_place(l)) {
            found.push(Rival { device: device.clone(), address: l["address"].as_str().unwrap_or_default().into(), on_top: i > ours });
        }
    }
    found
}

fn from_sway(outputs: &Value, tree: &Value) -> Sight {
    fn filled(node: &Value) -> bool {
        // Workspaces themselves always say 1 here.
        (node["type"] != "workspace" && node["fullscreen_mode"].as_i64().unwrap_or(0) > 0 && node["visible"] == true)
            || ["nodes", "floating_nodes"].iter().any(|k| node[k].as_array().is_some_and(|n| n.iter().any(filled)))
    }
    let mut sight = Sight::default();
    for o in outputs.as_array().into_iter().flatten().filter(|o| o["active"] == true) {
        let Some(name) = o["name"].as_str() else { continue };
        let shown = tree["nodes"].as_array().into_iter().flatten().filter(|n| n["name"] == name);
        if o["power"] == false || o["dpms"] == false {
            sight.unseen.push(name.into());
        } else if shown.flat_map(|n| n["nodes"].as_array().into_iter().flatten()).any(filled) {
            sight.covered.push(name.into());
        }
    }
    sight
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sight(covered: &[&str], unseen: &[&str]) -> Sight {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        Sight { covered: own(covered), unseen: own(unseen) }
    }

    #[test]
    fn hyprland_windows_and_sleeping_screens() {
        let monitors = json!([
            {"name": "A", "dpmsStatus": true, "activeWorkspace": {"name": "1"}, "specialWorkspace": {"name": ""}},
            {"name": "B", "dpmsStatus": true, "activeWorkspace": {"name": "2"}, "specialWorkspace": {"name": "special:x"}},
            {"name": "C", "dpmsStatus": false, "activeWorkspace": {"name": "3"}, "specialWorkspace": {"name": ""}},
        ]);
        let spaces = json!([
            {"name": "1", "hasfullscreen": true}, {"name": "2", "hasfullscreen": false}, {"name": "special:x", "hasfullscreen": true},
            {"name": "9", "hasfullscreen": true},
        ]);
        // On 1 a window is maximized, on special:x one is full screen.
        let clients = json!([{"workspace": {"name": "1"}, "fullscreen": 1}, {"workspace": {"name": "special:x"}, "fullscreen": 2}]);
        let bar = json!({"A": {"levels": {"0": [], "2": [{"namespace": "bar"}]}}});
        assert_eq!(from_hyprland(&monitors, &spaces, &clients, &bar, false, true), sight(&["A", "B"], &["C"]));
        assert_eq!(from_hyprland(&monitors, &spaces, &clients, &bar, false, false), sight(&["B"], &["C"]));
        assert_eq!(from_hyprland(&monitors, &spaces, &clients, &bar, true, true), sight(&[], &["A", "B", "C"]));
        let saver = json!({"A": {"levels": {"3": [{"namespace": "org.omarchy.screensaver"}]}}});
        assert_eq!(from_hyprland(&monitors, &json!([]), &clients, &saver, false, true), sight(&["A"], &["C"]));
    }

    #[test]
    fn wallpapers_over_ours() {
        let layer = |name: &str, address: &str, h: u32| json!({"namespace": name, "address": address, "x": 0, "y": 0, "w": 100, "h": h});
        let on = |level: Value| rivals(&json!({"A": {"levels": {"0": level, "2": [layer("bar", "0x9", 50)]}}}));
        let (ours, other, widget) = (layer(NAMESPACE, "0x1", 50), layer("other", "0x2", 50), layer("widget", "0x3", 10));
        let rival = |on_top| Rival { device: "A".into(), address: "0x2".into(), on_top };
        assert_eq!(on(json!([ours, other])), [rival(true)]);
        assert_eq!(on(json!([other, ours])), [rival(false)]);
        assert_eq!(on(json!([ours, other, ours])), [rival(false)]);
        assert_eq!(on(json!([ours, widget])), []);
        assert_eq!(on(json!([other])), []);
    }

    #[test]
    fn sway_full_screen_windows() {
        let outputs = json!([{"name": "A", "active": true, "power": true}, {"name": "B", "active": true, "power": true}, {"name": "C", "active": true, "power": false}]);
        let space = |window: Value| json!({"type": "workspace", "fullscreen_mode": 1, "visible": null, "nodes": [{"type": "con", "nodes": [window]}]});
        let tree = json!({"nodes": [
            {"name": "A", "type": "output", "nodes": [space(json!({"type": "con", "fullscreen_mode": 1, "visible": true}))]},
            {"name": "B", "type": "output", "nodes": [space(json!({"type": "con", "fullscreen_mode": 1, "visible": false}))]},
        ]});
        assert_eq!(from_sway(&outputs, &tree), sight(&["A"], &["C"]));
    }
}
