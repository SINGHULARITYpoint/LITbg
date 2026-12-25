//! The Linux window: a GTK window on the wallpaper layer of one screen, with WebKitGTK in it.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use litbg_ipc::WebSource;
use webkit2gtk::WebViewExt;
use wry::{WebContext, WebViewBuilderExtUnix, WebViewExtUnix};

use crate::Msg;

/// How long a page may take to load before it is shown anyway.
const LOAD_LIMIT: Duration = Duration::from_secs(8);
/// Time for a loaded page to draw itself before it covers the old wallpaper.
const DRAW_TIME: Duration = Duration::from_millis(400);

type Window = *mut gtk::ffi::GtkWindow;

/// The part of gtk-layer-shell this needs. Loaded while running, so that the program can say what is
/// missing instead of not starting at all.
struct LayerShell {
    supported: unsafe extern "C" fn() -> c_int,
    init: unsafe extern "C" fn(Window),
    layer: unsafe extern "C" fn(Window, c_int),
    monitor: unsafe extern "C" fn(Window, *mut gtk::gdk::ffi::GdkMonitor),
    anchor: unsafe extern "C" fn(Window, c_int, c_int),
    zone: unsafe extern "C" fn(Window, c_int),
    namespace: unsafe extern "C" fn(Window, *const c_char),
}

impl LayerShell {
    fn load() -> Option<Self> {
        // SAFETY: names and signatures are from gtk-layer-shell.h, whose interface is stable.
        unsafe {
            let lib = libc::dlopen(c"libgtk-layer-shell.so.0".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return None;
            }
            let find = |name: &CStr| Some(libc::dlsym(lib, name.as_ptr())).filter(|f| !f.is_null());
            Some(Self {
                supported: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> c_int>(find(c"gtk_layer_is_supported")?),
                init: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window)>(find(c"gtk_layer_init_for_window")?),
                layer: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window, c_int)>(find(c"gtk_layer_set_layer")?),
                monitor: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window, *mut gtk::gdk::ffi::GdkMonitor)>(find(c"gtk_layer_set_monitor")?),
                anchor: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window, c_int, c_int)>(find(c"gtk_layer_set_anchor")?),
                zone: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window, c_int)>(find(c"gtk_layer_set_exclusive_zone")?),
                namespace: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Window, *const c_char)>(find(c"gtk_layer_set_namespace")?),
            })
        }
    }

    /// Makes `window`, which is not on the screen yet, the wallpaper of `monitor`.
    fn place(&self, window: &gtk::Window, monitor: &gtk::gdk::Monitor) {
        const BACKGROUND: c_int = 0;
        let w: Window = window.as_ptr();
        // SAFETY: both objects are alive, and this is GTK's thread.
        unsafe {
            (self.init)(w);
            (self.layer)(w, BACKGROUND);
            (self.namespace)(w, c"litbg".as_ptr());
            (self.monitor)(w, monitor.as_ptr());
            (self.zone)(w, -1);
            (0..4).for_each(|edge| (self.anchor)(w, edge, 1));
        }
    }
}

/// The screen whose top left corner is at `at` ("x,y").
fn monitor(at: Option<&str>) -> Option<gtk::gdk::Monitor> {
    let display = gtk::gdk::Display::default()?;
    let corner = at.and_then(|a| a.split_once(',')).and_then(|(x, y)| Some((x.parse::<i32>().ok()?, y.parse::<i32>().ok()?)));
    let all: Vec<_> = (0..display.n_monitors()).filter_map(|i| display.monitor(i)).collect();
    all.iter().find(|m| Some((m.geometry().x(), m.geometry().y())) == corner).or(all.first()).cloned()
}

/// Stops or continues the processes that run the page, so it costs nothing while nobody can see it.
/// The window keeps its last picture, which hiding the web view would not do.
fn freeze(stop: bool) {
    let me = std::process::id().to_string();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        // "pid (name) state parent ...", where the name is cut at 15 characters.
        let stat = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
        let Some((name, rest)) = stat.rsplit_once(')') else { continue };
        if name.contains("(WebKitWebProces") && rest.split_whitespace().nth(1) == Some(&me) {
            // SAFETY: a signal to our own child.
            unsafe { libc::kill(pid, if stop { libc::SIGSTOP } else { libc::SIGCONT }) };
        }
    }
}

fn fail(why: &str) -> ! {
    eprintln!("litbg-web: {why}");
    std::process::exit(1);
}

pub fn run(source: &WebSource, at: Option<&str>) {
    if let Err(e) = gtk::init() {
        fail(&format!("GTK did not start: {e}"));
    }
    let Some(shell) = LayerShell::load() else { fail("web wallpapers need gtk-layer-shell, which is not installed") };
    // SAFETY: GTK is running.
    if unsafe { (shell.supported)() } == 0 {
        fail("this desktop has no wallpaper layer (wlr-layer-shell)");
    }
    let Some(monitor) = monitor(at) else { fail("there is no screen") };

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    // See-through until the page has drawn itself, so the old wallpaper stays visible.
    window.set_app_paintable(true);
    if let Some(visual) = gtk::prelude::WidgetExt::screen(&window).and_then(|s| s.rgba_visual()) {
        window.set_visual(Some(&visual));
    }
    shell.place(&window, &monitor);
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.set_opacity(0.0);
    window.add(&frame);

    let shown = Rc::new(Cell::new(false));
    let show = {
        let (frame, shown) = (frame.clone(), Rc::clone(&shown));
        move || {
            if !shown.replace(true) {
                frame.set_opacity(1.0);
                println!("READY");
                let _ = std::io::stdout().flush();
            }
        }
    };
    let late = show.clone();
    glib::timeout_add_local_once(LOAD_LIMIT, late);
    let mut context = WebContext::new(Some(crate::data_dir()));
    let loaded = move || {
        glib::timeout_add_local_once(DRAW_TIME, show.clone());
    };
    let webview = match crate::page(&mut context, source, loaded).build_gtk(&frame) {
        Ok(w) => w,
        Err(e) => fail(&format!("could not start the web view: {e}")),
    };
    webview.webview().set_is_muted(true);
    window.show_all();
    // Clicks go to whatever is underneath, as with a normal wallpaper.
    window.input_shape_combine_region(Some(&gtk::cairo::Region::create()));

    let frame = glib::SendWeakRef::from(frame.downgrade());
    crate::listen(move |m| {
        let frame = frame.clone();
        glib::idle_add_once(move || match m {
            Msg::Hide => freeze(true),
            Msg::Show => freeze(false),
            Msg::Quit => {
                freeze(false); // a stopped process would stay behind
                // Some desktops let a closed window fade out over the new wallpaper, so it goes empty.
                if let Some(f) = frame.upgrade() {
                    f.set_opacity(0.0);
                }
                glib::timeout_add_local_once(Duration::from_millis(100), gtk::main_quit);
            }
        });
        true
    });
    gtk::main();
}
