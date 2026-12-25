//! The Wayland side: which screens there are, and a wallpaper surface on each of them.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1};

use crate::shared::MonitorInfo;

const OUTPUT_VERSION: u32 = 4;
/// What our wallpaper surfaces are called. `litbg-web` uses the same name.
pub const NAMESPACE: &str = "litbg";

struct Output {
    /// The compositor's number for it, which it names when the screen goes away.
    global: u32,
    proxy: wl_output::WlOutput,
    name: Option<String>,
    width: i32,
    height: i32,
    x: i32,
    y: i32,
}

impl Output {
    fn new(global: u32, proxy: wl_output::WlOutput) -> Self {
        Self { global, proxy, name: None, width: 0, height: 0, x: 0, y: 0 }
    }
    fn device(&self) -> String {
        self.name.clone().unwrap_or_else(|| format!("output-{}", self.global))
    }
}

/// What the compositor said about one wallpaper surface.
#[derive(Default)]
struct LayerInfo {
    width: AtomicU32,
    height: AtomicU32,
    configured: AtomicBool,
    closed: AtomicBool,
}

#[derive(Default)]
struct State {
    outputs: Vec<Output>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(state: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &GlobalListContents, _: &Connection, qh: &QueueHandle<Self>) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                state.outputs.push(Output::new(name, registry.bind(name, version.min(OUTPUT_VERSION), qh, ())));
            }
            wl_registry::Event::GlobalRemove { name } => state.outputs.retain(|o| {
                if o.global == name && o.proxy.version() >= 3 {
                    o.proxy.release();
                }
                o.global != name
            }),
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(state: &mut Self, proxy: &wl_output::WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(o) = state.outputs.iter_mut().find(|o| o.proxy == *proxy) else { return };
        match event {
            wl_output::Event::Geometry { x, y, .. } => (o.x, o.y) = (x, y),
            wl_output::Event::Mode { flags: WEnum::Value(f), width, height, .. } if f.contains(wl_output::Mode::Current) => {
                (o.width, o.height) = (width, height);
            }
            wl_output::Event::Name { name } => o.name = Some(name),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, Arc<LayerInfo>> for State {
    fn event(_: &mut Self, proxy: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, info: &Arc<LayerInfo>, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                proxy.ack_configure(serial);
                info.width.store(width, SeqCst);
                info.height.store(height, SeqCst);
                info.configured.store(true, SeqCst);
            }
            zwlr_layer_surface_v1::Event::Closed => info.closed.store(true, SeqCst),
            _ => {}
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(_: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_surface::WlSurface,
    ZwlrLayerShellV1,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wp_viewporter::WpViewporter,
    wp_viewport::WpViewport,
);

/// A wallpaper surface that covers one screen, under everything else.
pub struct Screen {
    pub device: String,
    pub surface: wl_surface::WlSurface,
    /// In the compositor's units, which is what surfaces are measured in.
    pub size: (u32, u32),
    /// The screen's own pixels, the same way up as `size`.
    pub pixels: (u32, u32),
    viewport: wp_viewport::WpViewport,
    layer: ZwlrLayerSurfaceV1,
    info: Arc<LayerInfo>,
}

impl Screen {
    /// Address of the C library's `wl_surface`.
    pub fn surface_ptr(&self) -> usize {
        self.surface.id().as_ptr() as usize
    }

    /// Shows whatever is drawn from now on over the whole screen, however large it is drawn.
    pub fn stretch(&self) {
        self.viewport.set_destination(self.size.0 as i32, self.size.1 as i32);
    }

    pub fn closed(&self) -> bool {
        self.info.closed.load(SeqCst)
    }

    /// The screen got another size, scale or direction since this surface was made.
    pub fn outdated(&self) -> bool {
        (self.info.width.load(SeqCst), self.info.height.load(SeqCst)) != self.size
    }

    pub fn destroy(self) {
        self.viewport.destroy();
        self.layer.destroy();
        self.surface.destroy();
    }
}

pub struct Wayland {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    compositor: wl_compositor::WlCompositor,
    layer_shell: ZwlrLayerShellV1,
    viewporter: wp_viewporter::WpViewporter,
    /// What a surface for `waylandsink` shows before its first picture: black, or nothing while the
    /// wallpaper it replaces is still underneath.
    black: wl_buffer::WlBuffer,
    clear: wl_buffer::WlBuffer,
}

impl Wayland {
    pub fn connect() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display ({e})"))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let mut state = State::default();
        for g in globals.contents().clone_list() {
            if g.interface == "wl_output" {
                state.outputs.push(Output::new(g.name, globals.registry().bind(g.name, g.version.min(OUTPUT_VERSION), &qh, ())));
            }
        }
        let compositor = globals.bind(&qh, 4..=6, ()).map_err(|e| format!("no wl_compositor ({e})"))?;
        let layer_shell = globals
            .bind(&qh, 1..=4, ())
            .map_err(|_| "this compositor has no wlr-layer-shell (GNOME needs a different approach)".to_string())?;
        let viewporter = globals.bind(&qh, 1..=1, ()).map_err(|_| "this compositor has no wp_viewporter".to_string())?;
        let shm = globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()).map_err(|e| format!("no wl_shm ({e})"))?;
        let black = pixel(&shm, [0, 0, 0, 0xFF], &qh)?; // little-endian ARGB8888
        let clear = pixel(&shm, [0; 4], &qh)?;
        // One round trip binds the outputs, a second delivers their properties.
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        Ok(Self { conn, queue, state, compositor, layer_shell, viewporter, black, clear })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Address of the C library's `wl_display`.
    pub fn display_ptr(&self) -> usize {
        self.conn.backend().display_ptr() as usize
    }

    /// Hears what is new: screens that came, went or changed.
    pub fn update(&mut self) -> Result<(), String> {
        self.queue.roundtrip(&mut self.state).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Where a screen's top left corner is on the desktop.
    pub fn corner(&self, device: &str) -> Option<(i32, i32)> {
        self.state.outputs.iter().find(|o| o.device() == device).map(|o| (o.x, o.y))
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        // A screen that was just plugged in has no size until the compositor described it.
        let known: Vec<&Output> = self.state.outputs.iter().filter(|o| o.width > 0 && o.height > 0).collect();
        let primary = known.iter().position(|o| o.x == 0 && o.y == 0).unwrap_or(0);
        known
            .iter()
            .enumerate()
            .map(|(i, o)| MonitorInfo { device: o.device(), width: o.width as u32, height: o.height as u32, primary: i == primary })
            .collect()
    }

    /// A new wallpaper surface on `device`. Nothing shows until something is drawn into it.
    pub fn screen(&mut self, device: &str) -> Result<Screen, String> {
        let qh = self.queue.handle();
        let output = self.state.outputs.iter().find(|o| o.device() == device).ok_or_else(|| format!("screen {device} is gone"))?;
        let mode = (output.width.max(1) as u32, output.height.max(1) as u32);
        let surface = self.compositor.create_surface(&qh, ());
        let info = Arc::new(LayerInfo::default());
        let layer =
            self.layer_shell.get_layer_surface(&surface, Some(&output.proxy), zwlr_layer_shell_v1::Layer::Background, NAMESPACE.into(), &qh, Arc::clone(&info));
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        // Clicks go to whatever is underneath, such as the desktop's own wallpaper with its menu.
        let nothing = self.compositor.create_region(&qh, ());
        surface.set_input_region(Some(&nothing));
        nothing.destroy();
        surface.commit();
        let mut result = Ok(());
        for _ in 0..20 {
            result = self.update();
            if result.is_err() || info.configured.load(SeqCst) {
                break;
            }
        }
        if result.is_ok() && !info.configured.load(SeqCst) {
            result = Err("the compositor never configured the wallpaper surface".into());
        }
        if let Err(e) = result {
            layer.destroy();
            surface.destroy();
            return Err(e);
        }
        let size = (info.width.load(SeqCst), info.height.load(SeqCst));
        // A screen on its side reports its mode the way the panel was built.
        let turned = (size.0 > size.1) != (mode.0 > mode.1);
        let pixels = if turned { (mode.1, mode.0) } else { mode };
        let viewport = self.viewporter.get_viewport(&surface, &qh, ());
        Ok(Screen { device: device.into(), surface, size, pixels, viewport, layer, info })
    }

    /// Makes the surface see-through.
    pub fn empty(&self, screen: &Screen) {
        screen.surface.attach(Some(&self.clear), 0, 0);
        screen.surface.damage_buffer(0, 0, 1, 1);
        screen.surface.commit();
        let _ = self.conn.flush();
    }

    /// Puts one stretched pixel on the surface, which lets the sub-surface of `waylandsink` show.
    pub fn map_for_subsurface(&mut self, screen: &Screen, over_another: bool) -> Result<(), String> {
        screen.stretch();
        screen.surface.attach(Some(if over_another { &self.clear } else { &self.black }), 0, 0);
        screen.surface.commit();
        self.update()
    }
}

/// One pixel in shared memory. Stretched to the screen with wp_viewporter it makes
/// the wallpaper surface "mapped", at no memory cost.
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
