//! Linux backend for Wayland compositors that offer `wlr-layer-shell` (Hyprland, Sway, KDE and
//! others; not GNOME). Each screen gets a surface on the background layer.
//!
//! There are three ways to fill it:
//! - **Card**, wherever the graphics card can decode the video through Vulkan. Frames stay on the
//!   card from the decoder to the screen.
//! - **Copied**, for pictures and for videos without such a decoder: any GStreamer decoder, then each
//!   frame is copied to the card once.
//! - **Plain**, on computers without usable Vulkan: a GStreamer `playbin` with a `waylandsink` per
//!   screen. It may have to convert and copy every frame on the CPU, for every screen.
//!
//! Web pages are drawn by a helper program, `litbg-web`, one for each screen.
//!
//! In the first two, screens that show the same video share one decoder. What fails one way is
//! started again the next way before it counts as broken.

mod gpu;
mod page;
mod picture;
mod sight;
mod wayland;

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use wayland_client::Connection;
use wayland_client::protocol::wl_surface::WlSurface;

use super::{Backend, Failure, Pause, Sight};
use crate::shared::MonitorInfo;
use gpu::{Gpu, Painter, Place, Vulkan};
use page::Page;
use sight::{Compositor, Rival};
use wayland::{Screen, Wayland};

#[link(name = "gstwayland-1.0")]
unsafe extern "C" {
    /// From gst-plugins-bad's libgstwayland: wraps a `wl_display` so `waylandsink` can share it.
    fn gst_wl_display_handle_context_new(display: *mut c_void) -> *mut gst::ffi::GstContext;
}

/// A player that was replaced keeps playing at most this long while the new one starts.
const HANDOVER_LIMIT: Duration = Duration::from_secs(5);
/// Time for the compositor to show the new player's first picture before the old one goes. Hyprland
/// fades new surfaces in, which would show what is underneath if the old one left sooner.
const HANDOVER_GRACE: Duration = Duration::from_millis(500);
/// Time for the compositor to notice that a surface became empty.
const CLEAR_TIME: Duration = Duration::from_millis(100);
/// A player without a picture after this long is not going to get one.
const START_LIMIT: Duration = Duration::from_secs(6);
/// The same for a web page. The helper shows one that loads slowly after eight seconds anyway.
const PAGE_LIMIT: Duration = Duration::from_secs(20);
const REPORT_EVERY: Duration = Duration::from_secs(10);
/// Posted on a pipeline's bus when the video does not play this way.
const NOT_THIS_WAY: &str = "litbg-not-this-way";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Card,
    Copied,
    Plain,
    Web,
}

impl How {
    /// One player can draw on all the screens that show the same thing.
    fn shares(self) -> bool {
        matches!(self, How::Card | How::Copied)
    }
    /// What to try when this way does not work.
    fn next(self) -> Option<Self> {
        match self {
            How::Card => Some(How::Copied),
            How::Copied => Some(How::Plain),
            How::Plain | How::Web => None,
        }
    }
}

/// Draws a player's pictures. Emptied when the player stops, before its surfaces go.
type Easel = Arc<Mutex<Option<Painter>>>;

/// Counts the pictures that reach the screens, and holds them back until playback is where it should start.
#[derive(Default)]
struct Gate {
    frames: AtomicU64,
    /// Hold pictures back: the player still has to jump to its starting point.
    hold: AtomicBool,
    /// The first picture arrived, so the player can jump now.
    arrived: AtomicBool,
}

impl Gate {
    /// Whether to throw this picture away, because the player still has to jump.
    fn holds(&self) -> bool {
        let hold = self.hold.load(SeqCst);
        if hold {
            self.arrived.store(true, SeqCst);
        }
        hold
    }
    fn shown(&self) {
        self.frames.fetch_add(1, SeqCst);
    }
}

/// What makes the pictures of a player.
enum Source {
    Stream(gst::Element),
    /// Draws on its screen by itself, so the player has no surfaces.
    Page(Page),
}

/// The running part of a player.
struct Live {
    source: Source,
    screens: Vec<Screen>,
    easel: Easel,
    gate: Arc<Gate>,
    /// Screens that get no new pictures, because a window covers them.
    skipped: Vec<bool>,
    playing: bool,
    /// How long it has been trying to show its first picture.
    waiting: Duration,
    ticked: Instant,
}

impl Live {
    fn new(source: Source, screens: Vec<Screen>, easel: Easel, gate: Arc<Gate>) -> Self {
        let skipped = vec![false; screens.len()];
        Self { source, screens, easel, gate, skipped, playing: true, waiting: Duration::ZERO, ticked: Instant::now() }
    }
    /// Ends playback. The surfaces are left for `Desk::clear_away`.
    fn stop(self) -> Vec<Screen> {
        if let Source::Stream(pipeline) = &self.source {
            let _ = pipeline.set_state(gst::State::Null);
            if let Some(bus) = pipeline.bus() {
                bus.unset_sync_handler();
            }
        }
        drop(self.easel.lock().unwrap_or_else(|e| e.into_inner()).take());
        self.screens
    }
    fn position(&self) -> Option<gst::ClockTime> {
        match &self.source {
            Source::Stream(pipeline) => pipeline.query_position::<gst::ClockTime>(),
            Source::Page(_) => None,
        }
    }
    fn set_playing(&mut self, playing: bool) {
        match &mut self.source {
            Source::Stream(pipeline) => drop(pipeline.set_state(if playing { gst::State::Playing } else { gst::State::Paused })),
            Source::Page(page) => page.set_playing(playing),
        }
        self.playing = playing;
    }
}

/// One video, on one or more screens.
struct Player {
    path: PathBuf,
    devices: Vec<String>,
    how: How,
    /// `None` while the wallpaper is put away because nobody can see it.
    live: Option<Live>,
    /// Where to go on, for a player that takes over from another or was put away.
    start_at: Option<gst::ClockTime>,
    unseen_since: Option<Instant>,
}

impl Player {
    fn ready(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.gate.frames.load(SeqCst) > 0)
    }
    fn stop(self) -> Vec<Screen> {
        self.live.map(Live::stop).unwrap_or_default()
    }
    fn closed(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.screens.iter().any(Screen::closed))
    }
    fn outdated(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.screens.iter().any(Screen::outdated))
    }
}

/// waylandsink attaches its video as a *synchronized* sub-surface, so each new frame only becomes
/// visible when the parent surface (ours) is committed. A thread commits the playing wallpaper
/// surfaces about 60 times a second; an empty commit costs next to nothing. Runs only while there
/// is something to commit.
struct Pacer {
    conn: Connection,
    surfaces: Arc<Mutex<Vec<WlSurface>>>,
    running: bool,
}

impl Pacer {
    fn set(&mut self, list: Vec<WlSurface>) {
        let Ok(mut now) = self.surfaces.lock() else { return };
        let needed = !list.is_empty();
        *now = list;
        drop(now);
        if needed && !self.running {
            // The old thread, if any, holds the old list, which stays empty: it ends by itself.
            let current = self.surfaces.lock().map(|l| l.clone()).unwrap_or_default();
            self.surfaces = Arc::new(Mutex::new(current));
            let (conn, surfaces) = (self.conn.clone(), Arc::clone(&self.surfaces));
            let spawned = std::thread::Builder::new().name("pacer".into()).stack_size(64 * 1024).spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_micros(16_667));
                    {
                        // Held while committing, so a surface is never destroyed in the middle of it.
                        let Ok(list) = surfaces.lock() else { return };
                        if list.is_empty() {
                            return;
                        }
                        list.iter().for_each(WlSurface::commit);
                    }
                    let _ = conn.flush();
                }
            });
            if let Err(e) = spawned {
                eprintln!("cannot start the pacer thread: {e}");
                return;
            }
        }
        self.running = needed;
    }
}

struct Desk {
    wl: Wayland,
    /// `None` when this computer cannot do Vulkan at all.
    vulkan: Option<Arc<Vulkan>>,
    pacer: Pacer,
    /// Surfaces that show nothing any more, and when to remove them.
    cleared: Vec<(Screen, Instant)>,
}

pub struct Linux {
    desk: Option<Desk>,
    compositor: Compositor,
    problem: Option<String>,
    plan: Vec<(String, PathBuf)>,
    players: Vec<Player>,
    /// Replaced players, still on screen until their successor is ready, and when they must go.
    leaving: Vec<(Player, Instant)>,
    /// Files that did not play the best way, and the way to play them instead.
    lesser: HashMap<PathBuf, How>,
    /// Wallpapers of other programs that ours went over already. That happens once for each, so two
    /// programs that both want to be on top don't take turns for ever.
    beaten: Vec<String>,
    /// Screens that need a new surface, because only a new one goes on top of the others.
    buried: Vec<String>,
    last_report: Instant,
    retry_at: Option<Instant>,
}

fn element(name: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(name).build().map_err(|_| format!("the GStreamer element {name} is missing"))
}

/// Starts the video over the moment it ends, from GStreamer's own thread pool. The decoder stays alive.
fn loop_on_end(pipeline: &gst::Element) {
    pipeline.call_async(|p| {
        let _ = p.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, gst::ClockTime::ZERO);
    });
}

/// Connects a compressed video stream to its Vulkan decoder and on to `next`.
fn link_decoder(pipeline: &gst::Pipeline, pad: &gst::Pad, next: &gst::Element) -> Result<(), String> {
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    let Some(s) = caps.structure(0) else { return Ok(()) };
    if !s.name().starts_with("video/") || next.static_pad("sink").is_none_or(|p| p.is_linked()) {
        return Ok(()); // sound, subtitles, or a second video stream
    }
    let (parser, decoder) = gpu::decoder_for(s).ok_or("no Vulkan decoder")?;
    let (parser, decoder) = (element(parser)?, element(decoder)?);
    pipeline.add_many([&parser, &decoder]).map_err(|e| e.to_string())?;
    gst::Element::link_many([&parser, &decoder, next]).map_err(|e| e.to_string())?;
    for e in [&decoder, &parser] {
        e.sync_state_with_parent().map_err(|e| e.to_string())?;
    }
    pad.link(&parser.static_pad("sink").ok_or("no parser pad")?).map(|_| ()).map_err(|e| e.to_string())
}

/// Connects decoded pictures to `next`.
fn link_picture(pad: &gst::Pad, next: &gst::Element) -> Result<(), String> {
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    let to = next.static_pad("sink").ok_or("no pad")?;
    if to.is_linked() || !caps.structure(0).is_some_and(|s| s.name() == "video/x-raw") {
        return Ok(());
    }
    pad.link(&to).map(|_| ()).map_err(|e| e.to_string())
}

/// Pictures and animations are read by `picture`, not by GStreamer.
fn is_picture(path: &Path) -> bool {
    litbg_ipc::kind_of(path) == Some(litbg_ipc::Kind::Image)
}

/// The size in pixels that covers each of these screens.
fn largest(screens: &[Screen]) -> (u32, u32) {
    screens.iter().fold((1, 1), |(w, h), s| (w.max(s.pixels.0), h.max(s.pixels.1)))
}

/// file → decoder → `Painter`, which draws every picture on all the screens.
fn gpu_pipeline(gpu: &Arc<Gpu>, how: How, path: &Path, screens: &[Screen], easel: &Easel, gate: &Arc<Gate>) -> Result<gst::Element, String> {
    let still = is_picture(path);
    let pipeline = gst::Pipeline::new();
    gpu.give_to(&pipeline);
    let sink = element("fakesink")?;
    sink.set_property("sync", true);
    // The decoder takes its images from a fixed set, so the sink must not hold on to them.
    sink.set_property("enable-last-sample", false);
    sink.set_property("signal-handoffs", true);
    // A picture that comes too late is skipped, and the decoder hears about it.
    sink.set_property("qos", true);
    sink.set_property("max-lateness", 40_000_000i64);
    let mut chain = Vec::new();
    if still {
        chain.push(picture::source(path, largest(screens))?.upcast());
    } else if how == How::Copied {
        chain.push(element("videoconvert")?);
    }
    if how == How::Copied {
        let format = element("capsfilter")?;
        let caps = gst::Caps::builder("video/x-raw").features(["memory:VulkanImage"]).field("format", if still { "RGBA" } else { "NV12" }).build();
        format.set_property("caps", caps);
        chain.extend([element("vulkanupload")?, format]);
    }
    chain.push(sink.clone());
    pipeline.add_many(&chain).map_err(|e| e.to_string())?;
    gst::Element::link_many(&chain).map_err(|e| e.to_string())?;
    if !still {
        let source = element("filesrc")?;
        source.set_property("location", path);
        let opener = element(if how == How::Card { "parsebin" } else { "decodebin" })?;
        pipeline.add_many([&source, &opener]).map_err(|e| e.to_string())?;
        source.link(&opener).map_err(|e| e.to_string())?;
        let (weak, next) = (pipeline.downgrade(), chain[0].downgrade());
        opener.connect_pad_added(move |_, pad| {
            let (Some(pipeline), Some(next)) = (weak.upgrade(), next.upgrade()) else { return };
            let linked = if how == How::Card { link_decoder(&pipeline, pad, &next) } else { link_picture(pad, &next) };
            if let Err(why) = linked {
                tell(&pipeline.downgrade(), why);
            }
        });
    }

    let pad = sink.static_pad("sink").ok_or("a GStreamer element has no pad")?;
    let answers = Arc::downgrade(gpu);
    pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, move |_, info| {
        let answered = answers.upgrade().is_some_and(|g| info.query_mut().is_some_and(|q| g.answer(q)));
        if answered { gst::PadProbeReturn::Handled } else { gst::PadProbeReturn::Ok }
    });
    let held = Arc::clone(gate);
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| if held.holds() { gst::PadProbeReturn::Drop } else { gst::PadProbeReturn::Ok });
    let (easel, gate, weak) = (Arc::clone(easel), Arc::clone(gate), pipeline.downgrade());
    let known: Mutex<Option<(gst::Caps, gst_video::VideoInfo)>> = Mutex::new(None);
    let failed = AtomicBool::new(false);
    sink.connect("handoff", false, move |args| {
        let buffer = args.get(1)?.get::<&gst::BufferRef>().ok()?;
        let pad = args.get(2)?.get::<gst::Pad>().ok()?;
        let drawn = (|| {
            let caps = pad.current_caps().ok_or("a picture without a description")?;
            let mut known = known.lock().map_err(|e| e.to_string())?;
            if known.as_ref().is_none_or(|(c, _)| *c != caps) {
                let info = gst_video::VideoInfo::from_caps(&caps).map_err(|e| e.to_string())?;
                *known = Some((caps, info));
            }
            let (Some((_, info)), Some(painter)) = (known.as_ref(), &mut *easel.lock().map_err(|e| e.to_string())?) else { return Ok(false) };
            painter.draw(buffer, info)
        })();
        match drawn {
            Ok(true) => gate.shown(),
            Ok(false) => {}
            Err(why) if !failed.swap(true, SeqCst) => tell(&weak, why),
            Err(_) => {}
        }
        None
    });

    let weak = pipeline.downgrade();
    pipeline.bus().ok_or("no GStreamer bus")?.set_sync_handler(move |_, msg| {
        if matches!(msg.view(), gst::MessageView::Eos(_)) {
            if let Some(p) = weak.upgrade().filter(|_| !still) {
                loop_on_end(p.upcast_ref());
            }
            return gst::BusSyncReply::Drop;
        }
        gst::BusSyncReply::Pass
    });
    Ok(pipeline.upcast())
}

/// Reports from a GStreamer thread that this player does not work; `check` reads it.
fn tell(pipeline: &gst::glib::WeakRef<gst::Pipeline>, why: String) {
    if let Some(p) = pipeline.upgrade() {
        let why = gst::Structure::builder(NOT_THIS_WAY).field("why", why).build();
        let _ = p.post_message(gst::message::Element::builder(why).src(&p).build());
    }
}

fn plain_pipeline(display: usize, path: &Path, screen: &Screen, gate: &Arc<Gate>) -> Result<gst::Element, String> {
    let still = is_picture(path);
    let sink = element("waylandsink")?;
    let gate = Arc::clone(gate);
    sink.static_pad("sink").ok_or("a GStreamer element has no pad")?.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        if gate.holds() {
            return gst::PadProbeReturn::Drop;
        }
        gate.shown();
        gst::PadProbeReturn::Ok
    });
    let pipeline = if still {
        let pipeline = gst::Pipeline::new();
        let chain = [picture::source(path, screen.pixels)?.upcast(), element("videoconvert")?, sink];
        pipeline.add_many(&chain).map_err(|e| e.to_string())?;
        gst::Element::link_many(&chain).map_err(|e| e.to_string())?;
        pipeline.upcast()
    } else {
        let uri = gst::glib::filename_to_uri(path, None).map_err(|e| format!("{}: {e}", path.display()))?;
        let playbin = element("playbin")?;
        playbin.set_property("uri", uri.as_str());
        playbin.set_property("video-sink", &sink);
        playbin.set_property("audio-sink", element("fakesink")?);
        // Video only: no audio decoder, which is a good part of the memory saving.
        playbin.set_property_from_str("flags", "video");
        playbin
    };
    let (surface, size) = (screen.surface_ptr(), screen.size);
    let weak = pipeline.downgrade();
    pipeline.bus().ok_or("no GStreamer bus")?.set_sync_handler(move |_, msg| {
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
            MessageView::Eos(_) => {
                if let Some(p) = weak.upgrade().filter(|_| !still) {
                    loop_on_end(&p);
                }
                gst::BusSyncReply::Drop
            }
            _ if gst_video::is_video_overlay_prepare_window_handle_message(msg) => {
                if let Some(ov) = msg.src().and_then(|s| s.clone().dynamic_cast::<gst_video::VideoOverlay>().ok()) {
                    // SAFETY: `surface` is the live wl_surface of this wallpaper.
                    unsafe { ov.set_window_handle(surface) };
                    let _ = ov.set_render_rectangle(0, 0, size.0 as i32, size.1 as i32);
                }
                gst::BusSyncReply::Drop
            }
            _ => gst::BusSyncReply::Pass,
        }
    });
    Ok(pipeline)
}

impl Desk {
    /// Removes the surfaces of a player that stopped. Hyprland lets a removed surface fade out on
    /// top of the others, so the old wallpaper would flash up over the new one. An empty surface
    /// has nothing to fade: these are emptied now, and removed when that is on the screen.
    fn clear_away(&mut self, screens: Vec<Screen>) {
        for s in screens {
            self.wl.empty(&s);
            self.cleared.push((s, Instant::now() + CLEAR_TIME));
        }
    }

    fn remove_cleared(&mut self) {
        let now = Instant::now();
        while let Some(i) = self.cleared.iter().position(|(s, at)| now >= *at || s.closed()) {
            self.cleared.swap_remove(i).0.destroy();
        }
    }

    /// Starts `player` on its screens, with a new pipeline and new surfaces.
    fn start(&mut self, player: &mut Player, over_another: bool) -> Result<(), String> {
        if player.how == How::Web {
            let corner = self.wl.corner(&player.devices[0]).ok_or_else(|| format!("screen {} is gone", player.devices[0]))?;
            let source = Source::Page(Page::start(&player.path, corner)?);
            eprintln!("page: {}", player.devices[0]);
            player.live = Some(Live::new(source, Vec::new(), Easel::default(), Arc::default()));
            return Ok(());
        }
        let mut screens = Vec::new();
        for d in &player.devices {
            match self.wl.screen(d) {
                Ok(s) => screens.push(s),
                Err(e) => {
                    screens.into_iter().for_each(Screen::destroy);
                    return Err(e);
                }
            }
        }
        let gate = Arc::new(Gate::default());
        gate.hold.store(player.start_at.is_some(), SeqCst);
        let easel = Easel::default();
        let made = match player.how {
            How::Card | How::Copied => self.vulkan.as_ref().ok_or("no Vulkan".into()).and_then(Gpu::open).and_then(|gpu| {
                let places: Vec<Place> = screens.iter().map(|s| Place { surface: s.surface_ptr(), pixels: s.pixels }).collect();
                screens.iter().for_each(Screen::stretch);
                let painter = Painter::new(&gpu, self.wl.display_ptr(), &places)?;
                *easel.lock().map_err(|e| e.to_string())? = Some(painter);
                gpu_pipeline(&gpu, player.how, &player.path, &screens, &easel, &gate)
            }),
            How::Plain | How::Web => {
                let mut mapped = Ok(());
                for s in &screens {
                    mapped = mapped.and_then(|()| self.wl.map_for_subsurface(s, over_another));
                }
                mapped.and_then(|()| plain_pipeline(self.wl.display_ptr(), &player.path, &screens[0], &gate))
            }
        };
        let pipeline = match made {
            Ok(p) => p,
            Err(e) => {
                drop(easel.lock().unwrap_or_else(|e| e.into_inner()).take());
                screens.into_iter().for_each(Screen::destroy);
                return Err(e);
            }
        };
        let started = pipeline.set_state(gst::State::Playing);
        for s in &screens {
            eprintln!("surface: {} {}x{} ({:?})", s.device, s.size.0, s.size.1, player.how);
        }
        let live = Live::new(Source::Stream(pipeline.clone()), screens, easel, gate);
        if let Err(e) = started {
            let detail = pipeline.bus().and_then(|b| b.pop_filtered(&[gst::MessageType::Error]));
            live.stop().into_iter().for_each(Screen::destroy);
            let detail = detail.and_then(|m| if let gst::MessageView::Error(e) = m.view() { Some(e.error().to_string()) } else { None });
            return Err(format!("could not play {}: {}", player.path.display(), detail.unwrap_or_else(|| e.to_string())));
        }
        player.live = Some(live);
        Ok(())
    }
}

/// Something a player reported.
enum Report {
    /// It does not play this way, but there is another one.
    TryNext(How, String),
    Broken(String),
}

/// Reads what a player's pipeline said and whether it got its first picture in time.
fn check(p: &mut Player) -> Option<Report> {
    let how = p.how;
    let ready = p.ready();
    let bad = |message: String| Some(match how.next() {
        Some(next) => Report::TryNext(next, message),
        None => Report::Broken(message),
    });
    let live = p.live.as_mut()?;
    let since = live.ticked.elapsed();
    live.ticked = Instant::now();
    let pipeline = match &mut live.source {
        Source::Stream(pipeline) => pipeline,
        Source::Page(page) => {
            if page.came_up() {
                live.gate.shown();
            }
            if page.ended() {
                return bad("the web view closed (details are in the engine's output)".into());
            }
            live.waiting += if ready { Duration::ZERO } else { since.min(Duration::from_secs(1)) };
            return if live.waiting > PAGE_LIMIT { bad("the page did not appear".into()) } else { None };
        }
    };
    while let Some(msg) = pipeline.bus().and_then(|b| b.pop()) {
        match msg.view() {
            gst::MessageView::Error(e) => return bad(format!("{} ({})", e.error(), e.debug().unwrap_or_default())),
            gst::MessageView::Element(e) if e.structure().is_some_and(|s| s.name() == NOT_THIS_WAY) => {
                return bad(e.structure().and_then(|s| s.get::<String>("why").ok()).unwrap_or_default());
            }
            _ => {}
        }
    }
    if live.gate.arrived.swap(false, SeqCst) && live.gate.hold.load(SeqCst) {
        let at = p.start_at.take().unwrap_or_default();
        let _ = pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, at);
        live.gate.hold.store(false, SeqCst);
    }
    if !ready && live.playing {
        live.waiting += since.min(Duration::from_secs(1));
        if live.waiting > START_LIMIT {
            return bad("no picture appeared".into());
        }
    }
    None
}

impl Linux {
    pub fn new() -> Self {
        let mut problem = gst::init().err().map(|e| format!("GStreamer failed to start ({e})"));
        let mut desk = None;
        match Wayland::connect() {
            Ok(wl) if problem.is_none() => {
                let vulkan = if std::env::var_os("LITBG_NO_VULKAN").is_some() { Err("switched off".into()) } else { Vulkan::new() };
                if let Err(e) = &vulkan {
                    eprintln!("note: playing without Vulkan ({e}), so videos may use much more CPU");
                    if gst::ElementFactory::find("waylandsink").is_none() {
                        problem = Some("the GStreamer waylandsink plugin is missing (install gst-plugins-bad)".into());
                    }
                }
                let pacer = Pacer { conn: wl.connection().clone(), surfaces: Default::default(), running: false };
                desk = Some(Desk { wl, vulkan: vulkan.ok().map(Arc::new), pacer, cleared: Vec::new() });
            }
            Ok(_) => {}
            Err(e) => problem = problem.or(Some(e)),
        }
        // Without it no .mp4 or .mov opens, and GStreamer's own message does not say what to install.
        if problem.is_none() && gst::ElementFactory::find("qtdemux").is_none() {
            problem = Some("GStreamer cannot open mp4 files (install gst-plugins-good)".into());
        }
        Self {
            desk,
            compositor: Compositor::find(),
            problem,
            plan: Vec::new(),
            players: Vec::new(),
            leaving: Vec::new(),
            lesser: HashMap::new(),
            beaten: Vec::new(),
            buried: Vec::new(),
            last_report: Instant::now(),
            retry_at: None,
        }
    }

    fn clear_away(&mut self, screens: Vec<Screen>) {
        match self.desk.as_mut() {
            Some(desk) => desk.clear_away(screens),
            None => screens.into_iter().for_each(Screen::destroy),
        }
    }

    /// Points the pacer thread at the wallpapers that need it.
    fn sync_pacer(&mut self) {
        let Some(desk) = self.desk.as_mut() else { return };
        let playing = self.players.iter().chain(self.leaving.iter().map(|(p, _)| p)).filter(|p| p.how == How::Plain);
        desk.pacer.set(playing.filter_map(|p| p.live.as_ref()).filter(|l| l.playing).flat_map(|l| l.screens.iter().map(|s| s.surface.clone())).collect());
    }

    fn how(&self, path: &Path) -> How {
        // AVIF is a picture that `picture` cannot read, but a web view can.
        if litbg_ipc::kind_of(path) == Some(litbg_ipc::Kind::Web) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("avif")) {
            return How::Web;
        }
        if self.desk.as_ref().is_none_or(|d| d.vulkan.is_none()) {
            return How::Plain;
        }
        let best = if is_picture(path) { How::Copied } else { How::Card };
        self.lesser.get(path).copied().unwrap_or(best)
    }

    fn step_down(&mut self, path: PathBuf, next: How, why: &str) {
        eprintln!("{}: trying another way, {next:?} ({why})", path.display());
        self.lesser.insert(path, next);
    }

    /// Makes the players match the plan, and starts what is missing.
    fn arrange(&mut self) -> Vec<Failure> {
        let mut failures = Vec::new();
        let Some(desk) = self.desk.as_ref() else { return failures };
        let present: Vec<String> = desk.wl.monitors().into_iter().map(|m| m.device).collect();
        // Every video with all the screens that show it.
        let mut wanted: Vec<(PathBuf, Vec<String>)> = Vec::new();
        for (device, path) in self.plan.iter().filter(|(d, _)| present.contains(d)) {
            match wanted.iter_mut().find(|(p, _)| p == path) {
                Some((_, devices)) if self.how(path).shares() => devices.push(device.clone()),
                _ => wanted.push((path.clone(), vec![device.clone()])),
            }
        }
        let mut positions: Vec<(PathBuf, gst::ClockTime)> = Vec::new();
        for p in std::mem::take(&mut self.players) {
            let fits = p.how == self.how(&p.path) && wanted.iter().any(|(path, devices)| *path == p.path && *devices == p.devices);
            let buried = p.devices.iter().any(|d| self.buried.contains(d));
            if fits && !buried && !p.closed() && !p.outdated() {
                self.players.push(p);
                continue;
            }
            // The same video on other screens goes on where it was.
            positions.extend(p.live.as_ref().and_then(Live::position).or(p.start_at).map(|at| (p.path.clone(), at)));
            let stays = p.devices.iter().any(|d| self.plan.iter().any(|(pd, _)| pd == d)) && !p.closed();
            if p.ready() && stays {
                // It has a picture: keep it until its successor has one too.
                self.leaving.push((p, Instant::now() + HANDOVER_LIMIT));
            } else {
                let screens = p.stop();
                self.clear_away(screens);
            }
        }
        self.buried.clear();
        for (path, devices) in wanted {
            if self.players.iter().any(|p| p.path == path && p.devices == devices) {
                continue;
            }
            let over_another = devices.iter().any(|d| self.leaving.iter().any(|(p, _)| p.devices.contains(d)));
            let start_at = positions.iter().find(|(p, _)| *p == path && !is_picture(p) && self.how(p) != How::Web).map(|(_, at)| *at);
            let mut player = Player { how: self.how(&path), path, devices, live: None, start_at, unseen_since: None };
            let Some(desk) = self.desk.as_mut() else { break };
            match desk.start(&mut player, over_another) {
                Ok(()) => self.players.push(player),
                Err(message) => match player.how.next() {
                    Some(next) => {
                        self.step_down(player.path, next, &message);
                        self.retry_at = Some(Instant::now());
                    }
                    None => failures.push(Failure { path: Some(player.path), message }),
                },
            }
        }
        self.sync_pacer();
        failures
    }

    /// Lets replaced players go once every screen they were on shows its new wallpaper.
    fn hand_over(&mut self) -> bool {
        let now = Instant::now();
        let players = &self.players;
        for (p, until) in &mut self.leaving {
            if p.devices.iter().all(|d| players.iter().find(|n| n.devices.contains(d)).is_none_or(Player::ready)) {
                *until = (*until).min(now + HANDOVER_GRACE);
            } else if players.iter().any(|n| !n.ready() && n.live.as_ref().is_none_or(|l| !l.playing) && n.devices.iter().any(|d| p.devices.contains(d))) {
                *until = now + HANDOVER_LIMIT; // the new one can't show a picture while its screen sleeps
            }
        }
        let (stop, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.leaving).into_iter().partition(|(p, until)| now >= *until || p.closed());
        self.leaving = keep;
        let any = !stop.is_empty();
        if any {
            self.sync_pacer(); // first, so the pacer no longer touches these surfaces
        }
        for (p, _) in stop {
            let screens = p.stop();
            self.clear_away(screens);
        }
        any
    }

    fn report(&mut self) {
        if self.last_report.elapsed() < REPORT_EVERY {
            return;
        }
        let secs = self.last_report.elapsed().as_secs_f64();
        self.last_report = Instant::now();
        for l in self.players.iter().filter(|p| !is_picture(&p.path) && p.how != How::Web).filter_map(|p| p.live.as_ref()).filter(|l| l.playing) {
            let names: Vec<&str> = l.screens.iter().map(|s| s.device.as_str()).collect();
            // Counted since the last line; 1 is kept so the player still counts as ready.
            let frames = l.gate.frames.fetch_min(1, SeqCst).saturating_sub(1);
            eprintln!("{}: {:.1} pictures a second, RAM {:.0} MB", names.join(" + "), frames as f64 / secs, crate::memory_mb_ws().0);
        }
    }
}

impl Backend for Linux {
    fn name(&self) -> &'static str {
        match &self.desk {
            Some(d) if d.vulkan.is_some() => "linux-wayland (Vulkan)",
            _ => "linux-wayland",
        }
    }
    fn limitation(&self) -> Option<String> {
        self.problem.as_ref().map(|p| format!("{p}. Wallpapers are stored, but nothing can be drawn"))
    }
    fn look(&mut self, count_maximized: bool) -> Sight {
        let Some((sight, rivals)) = self.compositor.look(count_maximized) else { return Sight::default() };
        // Forgotten once they are gone, because a later surface may get the same address.
        self.beaten.retain(|b| rivals.iter().any(|r| r.address == *b));
        for Rival { device, address, .. } in rivals.into_iter().filter(|r| r.on_top) {
            if self.beaten.contains(&address) {
                continue;
            }
            eprintln!("{device}: another program's wallpaper is on top, so ours goes over it");
            self.beaten.push(address);
            self.buried.push(device);
            self.retry_at.get_or_insert_with(Instant::now);
        }
        sight
    }
    fn monitors(&self) -> Vec<MonitorInfo> {
        self.desk.as_ref().map(|d| d.wl.monitors()).unwrap_or_default()
    }
    fn apply(&mut self, plan: &[(String, PathBuf)]) -> Vec<Failure> {
        self.plan = plan.to_vec();
        if self.problem.is_some() { Vec::new() } else { self.arrange() }
    }
    fn tick(&mut self, pause: &Pause) -> Vec<Failure> {
        let mut failures = Vec::new();
        let Some(desk) = self.desk.as_mut() else { return failures };
        if let Err(message) = desk.wl.update() {
            // The desktop ended (somebody signed out, or it crashed), so there is nothing to draw on.
            eprintln!("the desktop is gone ({message})");
            crate::state::QUIT.store(true, SeqCst);
            return failures;
        }
        desk.remove_cleared();
        let mut changed = false;
        let mut broken = Vec::new();
        for p in &mut self.players {
            let unseen = p.devices.iter().all(|d| pause.sight.unseen.contains(d));
            // Even then a new wallpaper gets to show its first picture, unless its screen sleeps.
            let ready = p.ready();
            let frozen = unseen || (ready && (pause.all || p.devices.iter().all(|d| pause.sight.has(d))));
            p.unseen_since = unseen.then(|| p.unseen_since.unwrap_or_else(Instant::now));
            if p.unseen_since.is_some_and(|t| t.elapsed() >= pause.release_after)
                && let Some(l) = p.live.take()
            {
                p.start_at = l.position().filter(|_| !is_picture(&p.path));
                eprintln!("{}: put away, nobody can see it", p.path.display());
                desk.pacer.set(Vec::new());
                desk.clear_away(l.stop());
                changed = true;
            } else if !unseen && p.live.is_none() && let Err(e) = desk.start(p, false) {
                broken.push((p.path.clone(), Report::Broken(e)));
            }
            if let Some(l) = p.live.as_mut()
                && l.playing == frozen
            {
                l.set_playing(!frozen);
                changed = true;
            }
            if let Some(l) = p.live.as_mut() {
                let skipped: Vec<bool> = l.screens.iter().map(|s| ready && pause.sight.has(&s.device)).collect();
                if skipped != l.skipped {
                    if let Some(painter) = l.easel.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        painter.skip(&skipped);
                    }
                    l.skipped = skipped;
                }
            }
            broken.extend(check(p).map(|r| (p.path.clone(), r)));
        }
        for (p, _) in &mut self.leaving {
            if let Some(l) = p.live.as_mut()
                && l.playing == pause.all
            {
                l.set_playing(!pause.all);
                changed = true;
            }
        }
        let mut again = self.players.iter().any(|p| p.closed() || p.outdated());
        for (path, report) in broken {
            match report {
                Report::TryNext(next, why) => {
                    self.step_down(path, next, &why);
                    again = true;
                }
                Report::Broken(message) => failures.push(Failure { message: format!("{}: {message}", path.display()), path: Some(path) }),
            }
        }
        if again {
            self.retry_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(50));
        }
        if self.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.retry_at = None;
            failures.extend(self.arrange());
        }
        if !self.hand_over() && changed {
            self.sync_pacer();
        }
        self.report();
        failures
    }
    fn visible_devices(&self) -> Vec<String> {
        let mut devices = Vec::new();
        for (p, l) in self.players.iter().filter_map(|p| Some((p, p.live.as_ref()?))).filter(|(_, l)| l.playing) {
            // A page has no surfaces of ours, and is on its one screen for as long as it plays.
            let skipped = |d: &String| l.screens.iter().zip(&l.skipped).any(|(s, skipped)| *skipped && s.device == *d);
            devices.extend(p.devices.iter().filter(|d| !skipped(d)).cloned());
        }
        devices
    }
    fn web_memory_mb(&self) -> f64 {
        let players = self.players.iter().chain(self.leaving.iter().map(|(p, _)| p));
        let pages: Vec<u32> = players.filter_map(|p| if let Source::Page(page) = &p.live.as_ref()?.source { page.pid() } else { None }).collect();
        page::memory_mb(&pages)
    }
}

impl Drop for Linux {
    fn drop(&mut self) {
        if let Some(d) = self.desk.as_mut() {
            d.pacer.set(Vec::new());
        }
        std::mem::take(&mut self.players).into_iter().chain(std::mem::take(&mut self.leaving).into_iter().map(|(p, _)| p)).flat_map(Player::stop).for_each(Screen::destroy);
    }
}
