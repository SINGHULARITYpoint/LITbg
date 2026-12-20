//! Linux backend, step one: find the screens through Wayland (`wl_output`). Drawing behind
//! the desktop and decoding video are the next steps; until then wallpapers are stored and
//! the control channel works, but nothing is drawn.

use std::path::PathBuf;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use super::Backend;
use crate::shared::MonitorInfo;

#[derive(Default, Debug)]
struct Out {
    name: Option<String>,
    width: i32,
    height: i32,
    x: i32,
    y: i32,
}

#[derive(Default)]
struct State {
    outs: Vec<(wl_output::WlOutput, Out)>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(state: &mut Self, proxy: &wl_output::WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some((_, o)) = state.outs.iter_mut().find(|(p, _)| p == proxy) else { return };
        match event {
            wl_output::Event::Geometry { x, y, .. } => {
                o.x = x;
                o.y = y;
            }
            wl_output::Event::Mode { flags, width, height, .. } => {
                if matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current)) {
                    o.width = width;
                    o.height = height;
                }
            }
            wl_output::Event::Name { name } => o.name = Some(name),
            _ => {}
        }
    }
}

fn discover() -> Result<Vec<MonitorInfo>, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display ({e})"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let mut state = State::default();
    for g in globals.contents().clone_list() {
        if g.interface == "wl_output" {
            let out = globals.registry().bind::<wl_output::WlOutput, _, _>(g.name, g.version.min(4), &qh, ());
            state.outs.push((out, Out::default()));
        }
    }
    // One round trip binds the outputs, a second delivers their properties.
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;

    let primary = state.outs.iter().position(|(_, o)| o.x == 0 && o.y == 0).unwrap_or(0);
    Ok(state
        .outs
        .iter()
        .enumerate()
        .map(|(i, (_, o))| MonitorInfo {
            device: o.name.clone().unwrap_or_else(|| format!("output-{}", i + 1)),
            width: o.width.max(0) as u32,
            height: o.height.max(0) as u32,
            primary: i == primary,
        })
        .collect())
}

pub struct Linux {
    monitors: Vec<MonitorInfo>,
    problem: Option<String>,
}

impl Linux {
    pub fn new() -> Self {
        match discover() {
            Ok(monitors) => Self { monitors, problem: None },
            Err(e) => Self { monitors: Vec::new(), problem: Some(e) },
        }
    }
}

impl Backend for Linux {
    fn name(&self) -> &'static str {
        "linux-wayland"
    }
    fn limitation(&self) -> Option<String> {
        Some(match &self.problem {
            Some(p) => format!("{p}. Wallpapers are stored, but nothing can be drawn"),
            None => "Linux playback (layer-shell surface and hardware decoding) is not written yet: \
                     screens are detected and settings are stored, but nothing is drawn"
                .into(),
        })
    }
    fn monitors(&self) -> Vec<MonitorInfo> {
        // Screens are read once at start-up for now; hot-plug comes with the drawing code.
        self.monitors.clone()
    }
    fn apply(&mut self, _plan: &[(String, PathBuf)]) -> Result<(), String> {
        Ok(())
    }
    fn tick(&mut self, _paused: bool) -> Result<(), String> {
        Ok(())
    }
    fn visible_devices(&self) -> Vec<String> {
        Vec::new()
    }
}
