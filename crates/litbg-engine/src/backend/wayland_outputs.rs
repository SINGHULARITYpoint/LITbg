//! Linux backend for Wayland compositors that offer `wlr-layer-shell` (Sway, Hyprland, KDE,
//! and others; not GNOME). Each screen gets a layer surface on the background layer, and a
//! GStreamer `playbin` with a `waylandsink` draws the video into it: the GPU decodes when
//! the driver supports it, and the frames reach the compositor as shared buffers or dmabufs.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1};

use super::{Backend, Failure};
use crate::shared::MonitorInfo;

#[link(name = "gstwayland-1.0")]
unsafe extern "C" {
    /// From gst-plugins-bad's libgstwayland: wraps a `wl_display` so `waylandsink` can share it.
    fn gst_wl_display_handle_context_new(display: *mut c_void) -> *mut gst::ffi::GstContext;
}

#[derive(Default, Debug)]
struct Out {
    name: Option<String>,
    width: i32,
    height: i32,
    x: i32,
    y: i32,
}

#[derive(Default)]
struct LayerInfo {
    width: u32,
    height: u32,
    configured: bool,
    closed: bool,
}

#[derive(Default)]
struct State {
    outs: Vec<(wl_output::WlOutput, Out)>,
    layers: Vec<LayerInfo>,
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

impl Dispatch<wl_compositor::WlCompositor, ()> for State {
    fn event(_: &mut Self, _: &wl_compositor::WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(_: &mut Self, _: &wl_surface::WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrLayerShellV1, ()> for State {
    fn event(_: &mut Self, _: &ZwlrLayerShellV1, _: zwlr_layer_shell_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for State {
    fn event(state: &mut Self, proxy: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, idx: &usize, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                proxy.ack_configure(serial);
                let l = &mut state.layers[*idx];
                l.width = width;
                l.height = height;
                l.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => state.layers[*idx].closed = true,
            _ => {}
        }
    }
}

/// One playing screen.
struct Player {
    device: String,
    path: PathBuf,
    layer: ZwlrLayerSurfaceV1,
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
    idx: usize,
    pipeline: gst::Element,
    playing: bool,
    /// Its first picture is on the screen.
    ready: bool,
}

/// A player that was replaced keeps playing at most this long while the new one starts.
const HANDOVER_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);
/// Time for the compositor to show the new player's first picture before the old one goes.
const HANDOVER_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

impl Player {
    fn stop(self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        self.viewport.destroy();
        self.layer.destroy();
        self.surface.destroy();
    }
}

struct Wayland {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    compositor: wl_compositor::WlCompositor,
    layer_shell: ZwlrLayerShellV1,
    viewporter: wp_viewporter::WpViewporter,
    /// What a wallpaper surface shows before its first picture: black, or nothing while the
    /// wallpaper it replaces is still underneath.
    black: wl_buffer::WlBuffer,
    clear: wl_buffer::WlBuffer,
}

fn connect() -> Result<Wayland, String> {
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
    let compositor = globals.bind::<wl_compositor::WlCompositor, _, _>(&qh, 4..=6, ()).map_err(|e| format!("no wl_compositor ({e})"))?;
    let layer_shell = globals
        .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
        .map_err(|_| "this compositor has no wlr-layer-shell (GNOME needs a different approach)".to_string())?;
    let viewporter = globals
        .bind::<wp_viewporter::WpViewporter, _, _>(&qh, 1..=1, ())
        .map_err(|_| "this compositor has no wp_viewporter".to_string())?;
    let shm = globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()).map_err(|e| format!("no wl_shm ({e})"))?;
    let black = pixel(&shm, [0, 0, 0, 0xFF], &qh)?; // little-endian ARGB8888
    let clear = pixel(&shm, [0; 4], &qh)?;
    // One round trip binds the outputs, a second delivers their properties.
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
    Ok(Wayland { conn, queue, state, compositor, layer_shell, viewporter, black, clear })
}

pub struct Linux {
    wl: Option<Wayland>,
    monitors: Vec<MonitorInfo>,
    problem: Option<String>,
    players: Vec<Player>,
    /// Replaced players, still on screen until their successor is ready, and when they must go.
    leaving: Vec<(Player, std::time::Instant)>,
    last_report: std::time::Instant,
    /// Surfaces the pacer thread commits. See `spawn_pacer`.
    paced: std::sync::Arc<std::sync::Mutex<Vec<wl_surface::WlSurface>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// waylandsink attaches its video as a *synchronized* sub-surface, so each new frame only becomes
/// visible when the parent surface (ours) is committed. A thread commits the playing wallpaper
/// surfaces about 60 times a second; an empty commit costs next to nothing.
fn spawn_pacer(conn: Connection, paced: std::sync::Arc<std::sync::Mutex<Vec<wl_surface::WlSurface>>>, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    std::thread::Builder::new()
        .name("pacer".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_micros(16_667));
                let list = paced.lock().map(|l| l.clone()).unwrap_or_default();
                if list.is_empty() {
                    continue;
                }
                for s in &list {
                    s.commit();
                }
                let _ = conn.flush();
            }
        })
        .expect("spawn pacer thread");
}

fn infos(state: &State) -> Vec<MonitorInfo> {
    let primary = state.outs.iter().position(|(_, o)| o.x == 0 && o.y == 0).unwrap_or(0);
    state
        .outs
        .iter()
        .enumerate()
        .map(|(i, (_, o))| MonitorInfo {
            device: o.name.clone().unwrap_or_else(|| format!("output-{}", i + 1)),
            width: o.width.max(0) as u32,
            height: o.height.max(0) as u32,
            primary: i == primary,
        })
        .collect()
}

impl Linux {
    pub fn new() -> Self {
        let mut problem = gst::init().err().map(|e| format!("GStreamer failed to start ({e})"));
        match connect() {
            Ok(wl) => {
                let monitors = infos(&wl.state);
                if problem.is_none() && gst::ElementFactory::find("waylandsink").is_none() {
                    problem = Some("the GStreamer waylandsink plugin is missing (install gstreamer1.0-plugins-bad)".into());
                }
                let (paced, stop) = (Default::default(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
                spawn_pacer(wl.conn.clone(), std::sync::Arc::clone(&paced), std::sync::Arc::clone(&stop));
                Self { wl: Some(wl), monitors, problem, players: Vec::new(), leaving: Vec::new(), last_report: std::time::Instant::now(), paced, stop }
            }
            Err(e) => Self {
                wl: None,
                monitors: Vec::new(),
                problem: Some(problem.unwrap_or(e)),
                players: Vec::new(), leaving: Vec::new(),
                last_report: std::time::Instant::now(),
                paced: Default::default(),
                stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            },
        }
    }

    fn drop_leaving(&mut self, device: &str) {
        let (stop, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.leaving).into_iter().partition(|(p, _)| p.device == device);
        self.leaving = keep;
        stop.into_iter().for_each(|(p, _)| p.stop());
    }

    /// Points the pacer thread at the wallpapers that are currently playing.
    fn sync_pacer(&self) {
        if let Ok(mut l) = self.paced.lock() {
            *l = self.players.iter().chain(self.leaving.iter().map(|(p, _)| p)).filter(|p| p.playing).map(|p| p.surface.clone()).collect();
        }
    }

    fn display_ptr(&self) -> Option<usize> {
        self.wl.as_ref().map(|w| w.conn.backend().display_ptr() as usize)
    }

    fn start_player(&mut self, device: &str, path: &Path, over_another: bool) -> Result<Player, String> {
        let display = self.display_ptr().ok_or("no Wayland connection")?;
        let wl = self.wl.as_mut().ok_or("no Wayland connection")?;
        let qh = wl.queue.handle();
        let output = wl
            .state
            .outs
            .iter()
            .enumerate()
            .find(|(i, (_, o))| o.name.clone().unwrap_or_else(|| format!("output-{}", i + 1)) == device)
            .map(|(_, (out, _))| out.clone())
            .ok_or_else(|| format!("screen {device} is gone"))?;

        let surface = wl.compositor.create_surface(&qh, ());
        let idx = wl.state.layers.len();
        wl.state.layers.push(LayerInfo::default());
        let layer = wl.layer_shell.get_layer_surface(&surface, Some(&output), zwlr_layer_shell_v1::Layer::Background, "litbg".into(), &qh, idx);
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        surface.commit();
        for _ in 0..20 {
            wl.queue.roundtrip(&mut wl.state).map_err(|e| e.to_string())?;
            if wl.state.layers[idx].configured {
                break;
            }
        }
        let (w, h) = (wl.state.layers[idx].width as i32, wl.state.layers[idx].height as i32);
        if !wl.state.layers[idx].configured {
            return Err("the compositor never configured the wallpaper surface".into());
        }
        // Map the wallpaper surface: one pixel stretched over the screen.
        let viewport = wl.viewporter.get_viewport(&surface, &qh, ());
        viewport.set_destination(w, h);
        surface.attach(Some(if over_another { &wl.clear } else { &wl.black }), 0, 0);
        surface.commit();
        wl.queue.roundtrip(&mut wl.state).map_err(|e| e.to_string())?;
        eprintln!("surface: {device} {w}x{h} (layer-shell, background)");

        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| format!("{}: {e}", path.display()))?;
        let sink = gst::ElementFactory::make("waylandsink").build().map_err(|e| e.to_string())?;
        let audio = gst::ElementFactory::make("fakesink").build().map_err(|e| e.to_string())?;
        let pipeline = gst::ElementFactory::make("playbin")
            .property("uri", uri.as_str())
            .property("video-sink", &sink)
            .property("audio-sink", &audio)
            .build()
            .map_err(|e| e.to_string())?;
        // Video only: no audio decoder, which is a good part of the memory saving.
        pipeline.set_property_from_str("flags", "video");

        let surface_ptr = surface.id().as_ptr() as usize;
        let bus = pipeline.bus().ok_or("no GStreamer bus")?;
        bus.set_sync_handler(move |_, msg| {
            use gst::MessageView;
            match msg.view() {
                MessageView::NeedContext(nc) if nc.context_type() == "GstWlDisplayHandleContextType" => {
                    if let Some(el) = msg.src().and_then(|s| s.downcast_ref::<gst::Element>()) {
                        // SAFETY: the display outlives the pipeline; the context takes its own reference.
                        let ctx = unsafe {
                            let raw = gst_wl_display_handle_context_new(display as *mut c_void);
                            <gst::Context as gst::glib::translate::FromGlibPtrFull<_>>::from_glib_full(raw)
                        };
                        el.set_context(&ctx);
                    }
                    gst::BusSyncReply::Drop
                }
                _ if gst_video::is_video_overlay_prepare_window_handle_message(msg) => {
                    if let Some(ov) = msg.src().and_then(|s| s.clone().dynamic_cast::<gst_video::VideoOverlay>().ok()) {
                        // SAFETY: `surface_ptr` is the live wl_surface of this wallpaper.
                        unsafe { ov.set_window_handle(surface_ptr) };
                        let _ = ov.set_render_rectangle(0, 0, w, h);
                    }
                    gst::BusSyncReply::Drop
                }
                _ => gst::BusSyncReply::Pass,
            }
        });
        pipeline.set_state(gst::State::Playing).map_err(|e| format!("could not play {}: {e}", path.display()))?;
        Ok(Player { device: device.to_string(), path: path.to_path_buf(), layer, surface, viewport, idx, pipeline, playing: true, ready: false })
    }
}

impl Backend for Linux {
    fn name(&self) -> &'static str {
        "linux-wayland"
    }
    fn limitation(&self) -> Option<String> {
        self.problem.as_ref().map(|p| format!("{p}. Wallpapers are stored, but nothing can be drawn"))
    }
    fn monitors(&self) -> Vec<MonitorInfo> {
        self.wl.as_ref().map(|w| infos(&w.state)).unwrap_or_else(|| self.monitors.clone())
    }
    fn apply(&mut self, plan: &[(String, PathBuf)]) -> Vec<Failure> {
        if self.problem.is_some() || self.wl.is_none() {
            return Vec::new();
        }
        let mut failures = Vec::new();
        for p in std::mem::take(&mut self.players) {
            match plan.iter().find(|(d, _)| *d == p.device) {
                Some((_, path)) if *path == p.path => self.players.push(p),
                // It has a picture: keep it until its successor has one too. An older one that was
                // still waiting is hidden underneath by now.
                Some(_) if p.ready => {
                    self.drop_leaving(&p.device);
                    self.leaving.push((p, std::time::Instant::now() + HANDOVER_LIMIT));
                }
                // Replaced before it showed anything: whatever is underneath stays.
                Some(_) => p.stop(),
                None => {
                    self.drop_leaving(&p.device);
                    p.stop();
                }
            }
        }
        for (device, path) in plan {
            if self.players.iter().any(|p| &p.device == device) {
                continue;
            }
            let over_another = self.leaving.iter().any(|(p, _)| &p.device == device);
            match self.start_player(device, path, over_another) {
                Ok(p) => self.players.push(p),
                Err(e) => failures.push(Failure { path: Some(path.clone()), message: format!("{device}: {e}") }),
            }
        }
        self.sync_pacer();
        failures
    }
    fn tick(&mut self, paused: bool) -> Vec<Failure> {
        let mut failures = Vec::new();
        let Some(wl) = self.wl.as_mut() else { return failures };
        if self.last_report.elapsed() >= std::time::Duration::from_secs(5) {
            self.last_report = std::time::Instant::now();
            for p in &self.players {
                let pos = p.pipeline.query_position::<gst::ClockTime>().map(|t| t.mseconds()).unwrap_or(0);
                let (_, cur, _) = p.pipeline.state(gst::ClockTime::ZERO);
                eprintln!("{}: {:?} position {} ms", p.device, cur, pos);
            }
        }
        if let Err(e) = wl.queue.roundtrip(&mut wl.state) {
            failures.push(Failure { path: None, message: e.to_string() });
            return failures;
        }
        let mut changed = false;
        let mut gone = Vec::new();
        let mut handovers = Vec::new();
        for p in self.players.iter_mut().chain(self.leaving.iter_mut().map(|(p, _)| p)) {
            if wl.state.layers[p.idx].closed {
                gone.push(p.idx);
                failures.push(Failure { path: None, message: format!("{}: the compositor removed the wallpaper surface (screen unplugged?)", p.device) });
                continue;
            }
            let want = !paused;
            if want != p.playing {
                let _ = p.pipeline.set_state(if want { gst::State::Playing } else { gst::State::Paused });
                p.playing = want;
                changed = true;
            }
            if let Some(bus) = p.pipeline.bus() {
                while let Some(msg) = bus.pop() {
                    match msg.view() {
                        gst::MessageView::Eos(_) => {
                            // Loop by seeking: the decoder stays alive.
                            let _ = p.pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, gst::ClockTime::ZERO);
                        }
                        gst::MessageView::Error(e) => failures.push(Failure {
                            path: Some(p.path.clone()),
                            message: format!("{}: {} ({:?})", p.path.display(), e.error(), e.debug()),
                        }),
                        _ => {}
                    }
                }
            }
            if !p.ready {
                let position = p.pipeline.query_position::<gst::ClockTime>().unwrap_or_default();
                p.ready = p.pipeline.current_state() == gst::State::Playing && !position.is_zero();
                if p.ready {
                    let soon = std::time::Instant::now() + HANDOVER_GRACE;
                    handovers.push((p.device.clone(), soon));
                }
            }
        }
        for (device, soon) in handovers {
            self.leaving.iter_mut().filter(|(p, _)| p.device == device).for_each(|(_, until)| *until = soon.min(*until));
        }
        let now = std::time::Instant::now();
        if paused {
            // The new video can't show a picture while paused, so the old one stays.
            self.leaving.iter_mut().for_each(|(_, until)| *until = now + HANDOVER_LIMIT);
        }
        let (stop, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.leaving).into_iter().partition(|(p, until)| now >= *until || gone.contains(&p.idx));
        self.leaving = keep;
        changed |= !stop.is_empty() || !gone.is_empty();
        stop.into_iter().for_each(|(p, _)| p.stop());
        let (stop, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.players).into_iter().partition(|p| gone.contains(&p.idx));
        self.players = keep;
        stop.into_iter().for_each(Player::stop);
        if changed {
            self.sync_pacer();
        }
        failures
    }
    fn visible_devices(&self) -> Vec<String> {
        self.players.iter().filter(|p| p.playing).map(|p| p.device.clone()).collect()
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(_: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, wp_viewporter::WpViewporter, wp_viewport::WpViewport);

/// One pixel in shared memory. Stretched to the screen with wp_viewporter it makes
/// the wallpaper surface "mapped", which is what lets the video's sub-surface show, at no memory cost.
fn pixel(shm: &wl_shm::WlShm, argb: [u8; 4], qh: &QueueHandle<State>) -> Result<wl_buffer::WlBuffer, String> {
    use std::io::Write;
    use std::os::fd::AsFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("litbg-pixel-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    file.write_all(&argb).map_err(|e| e.to_string())?;
    let pool = shm.create_pool(file.as_fd(), 4, qh, ());
    let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    Ok(buffer)
}

impl Drop for Linux {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut l) = self.paced.lock() {
            l.clear();
        }
        for p in std::mem::take(&mut self.players).into_iter().chain(std::mem::take(&mut self.leaving).into_iter().map(|(p, _)| p)) {
            p.stop();
        }
    }
}
