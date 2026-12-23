//! Assigns videos and still pictures to monitors and drives playback. Monitors that show the same
//! video on the same GPU share one decoder; each monitor gets its own surface.
//!
//! A new wallpaper is opened on a worker thread, up to its first picture. Until that is ready the
//! screen keeps its old wallpaper, still playing, so a change never shows a gap and never holds up
//! the other screens.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D11::{ID3D11DeviceContext, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Result;

use crate::colour::Rgb;
use crate::decoder::Decoder;
use crate::desktop::{self, Monitor};
use crate::gpu::{self, Gpu};
use crate::retry::Retry;
use crate::still;
use crate::surface::{self, Surface};

/// Workers that may run at once. Pressing Next quickly must not open ten decoders.
const MAX_WORKERS: usize = 2;

/// Numbers the looks at wallpapers, also across rebuilds, so that no two are mistaken for one.
fn next_look() -> u64 {
    static LOOKS: AtomicU64 = AtomicU64::new(1);
    LOOKS.fetch_add(1, Ordering::Relaxed)
}

enum Source {
    Video(Decoder),
    /// The picture and a few of its pixels.
    Still(ID3D11Texture2D, Vec<Rgb>),
}

struct Group {
    gpu: Rc<Gpu>,
    path: PathBuf,
    source: Source,
    surfaces: Vec<Surface>,
    was_idle: bool,
    /// Decoding failed: the last picture stays until something replaces it.
    broken: bool,
    /// A few of the wallpaper's pixels, and the number of the look that took them.
    taste: Option<(u64, Vec<Rgb>)>,
}

/// What the main colour of a wallpaper is made from.
pub struct Taste<'a> {
    pub look: u64,
    pub pixels: &'a [Rgb],
    pub video: bool,
}

/// A wallpaper that a worker thread is opening.
struct Opening {
    gpu: Rc<Gpu>,
    path: PathBuf,
    /// Pictures are cut to one screen's size, so they are not shared.
    still: bool,
    monitors: Vec<Monitor>,
    result: Receiver<std::result::Result<Parcel<Source>, String>>,
}

/// Carries COM objects between threads.
struct Parcel<T>(T);
// SAFETY: everything sent this way (D3D11 with multithread protection on, a Media Foundation
// source reader, textures) is free-threaded, and all threads here are in the multithreaded apartment.
unsafe impl<T> Send for Parcel<T> {}
impl<T> Parcel<T> {
    fn open(self) -> T {
        self.0
    }
}

/// Counts a worker for as long as it lives.
struct Busy(Arc<AtomicUsize>);
impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct Engine {
    groups: Vec<Group>,
    openings: Vec<Opening>,
    workers: Arc<AtomicUsize>,
    retry: Retry,
    covered: Vec<String>,
    /// Whether somebody wants to know the colours of the wallpapers.
    pub tasting: bool,
}

fn open_source(manager: &IMFDXGIDeviceManager, ctx: &ID3D11DeviceContext, path: &Path, still: Option<(u32, u32)>) -> Result<Source> {
    if let Some(size) = still {
        let (picture, pixels) = still::load(ctx, path, size)?;
        return Ok(Source::Still(picture, pixels));
    }
    let mut d = Decoder::open(manager, path)?;
    d.prime()?;
    Ok(Source::Video(d))
}

impl Engine {
    fn gpu_for(&self, mon: &Monitor) -> Result<Rc<Gpu>> {
        let adapter = gpu::adapter_for_monitor(mon.handle)?;
        let luid = gpu::adapter_luid(&adapter)?;
        let known = self.groups.iter().map(|g| &g.gpu).chain(self.openings.iter().map(|o| &o.gpu)).find(|g| g.luid == luid);
        match known {
            Some(g) => Ok(g.clone()),
            None => Ok(Rc::new(Gpu::new(&adapter)?)),
        }
    }

    /// Works towards `plan` (device name, video or picture). Cheap when there is nothing to do;
    /// call it every time around the main loop. Screens that are not in the plan are left alone,
    /// see `keep`.
    pub fn apply(&mut self, plan: &[(String, PathBuf)], monitors: &[Monitor]) -> Result<()> {
        // Forget openings nobody waits for any more.
        for o in &mut self.openings {
            o.monitors.retain(|m| plan.iter().any(|(d, p)| *d == m.device && *p == o.path));
        }
        self.openings.retain(|o| !o.monitors.is_empty());

        for (device, path) in plan {
            let shown = |g: &Group| !g.broken && g.path == *path && g.surfaces.iter().any(|s| s.monitor.device == *device);
            let coming = |o: &Opening| o.path == *path && o.monitors.iter().any(|m| m.device == *device);
            if self.groups.iter().any(shown) || self.openings.iter().any(coming) || !self.retry.may(path, Instant::now()) {
                continue;
            }
            let Some(mon) = monitors.iter().find(|m| m.device == *device) else { continue };
            let gpu = self.gpu_for(mon)?;
            let still = litbg_ipc::is_still(path);
            if !still {
                // Another screen already plays or opens it: join in.
                let playing = |g: &Group| !g.broken && g.path == *path && Rc::ptr_eq(&g.gpu, &gpu) && matches!(g.source, Source::Video(_));
                if let Some(i) = self.groups.iter().position(playing) {
                    let surface = self.take_surface(mon, &gpu)?;
                    let g = &mut self.groups[i];
                    g.add(surface)?;
                    self.sweep();
                    continue;
                }
                if let Some(o) = self.openings.iter_mut().find(|o| !o.still && o.path == *path && Rc::ptr_eq(&o.gpu, &gpu)) {
                    o.monitors.push(mon.clone());
                    continue;
                }
            }
            if self.workers.load(Ordering::SeqCst) >= MAX_WORKERS {
                continue; // comes around again
            }
            self.workers.fetch_add(1, Ordering::SeqCst);
            let busy = Busy(self.workers.clone());
            let (tx, result) = mpsc::channel();
            let parcel = Parcel((gpu.manager.clone(), gpu.ctx.clone()));
            let (file, size) = (path.clone(), still.then(|| mon.size()));
            let spawned = std::thread::Builder::new().name("open".into()).spawn(move || {
                let _busy = busy;
                let (manager, ctx) = parcel.open();
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let opened = open_source(&manager, &ctx, &file, size);
                let _ = tx.send(opened.map(Parcel).map_err(|e| format!("{}: {}", file.display(), e.message())));
            });
            if let Err(e) = spawned {
                eprintln!("could not start a thread: {e}");
                continue;
            }
            self.openings.push(Opening { gpu, path: path.clone(), still, monitors: vec![mon.clone()], result });
        }
        Ok(())
    }

    /// The screen's surface, taken from whatever it shows now, or a new one on top.
    fn take_surface(&mut self, mon: &Monitor, gpu: &Rc<Gpu>) -> Result<Surface> {
        for g in &mut self.groups {
            if let Some(i) = g.surfaces.iter().position(|s| s.monitor.device == mon.device) {
                let same_gpu = Rc::ptr_eq(&g.gpu, gpu);
                let s = g.surfaces.swap_remove(i);
                if same_gpu {
                    return Ok(s);
                }
            }
        }
        let layout = desktop::find_layout()?;
        let mut s = Surface::new(gpu, layout, mon.clone())?;
        s.covered = self.covered.contains(&mon.device);
        let (w, h) = mon.size();
        eprintln!("surface: {} {w}x{h} ({layout:?})", mon.device);
        Ok(s)
    }

    /// Drops groups without a screen.
    fn sweep(&mut self) {
        self.groups.retain(|g| !g.surfaces.is_empty());
    }

    /// Puts wallpapers that have finished opening on their screens. Returns those that failed for good.
    fn collect(&mut self) -> Result<Vec<(PathBuf, String)>> {
        let mut failed = Vec::new();
        let mut i = 0;
        while i < self.openings.len() {
            let result = match self.openings[i].result.try_recv() {
                Err(TryRecvError::Empty) => {
                    i += 1;
                    continue;
                }
                Err(TryRecvError::Disconnected) => Err(format!("{}: the decoder crashed", self.openings[i].path.display())),
                Ok(r) => r,
            };
            let o = self.openings.remove(i);
            match result {
                Ok(source) => {
                    let source = source.open();
                    if let Source::Video(d) = &source {
                        let fps = d.fps.0 as f64 / d.fps.1 as f64;
                        eprintln!("decoder: {} {}x{} @ {fps:.2} fps on {}", o.path.display(), d.width, d.height, o.gpu.name);
                    }
                    let mut g = Group { gpu: o.gpu.clone(), path: o.path, source, surfaces: Vec::new(), was_idle: false, broken: false, taste: None };
                    for mon in &o.monitors {
                        let s = self.take_surface(mon, &o.gpu)?;
                        g.surfaces.push(s);
                    }
                    self.sweep();
                    // The first picture goes up right away, even while paused.
                    if let Err(e) = g.start() {
                        g.gpu.check()?;
                        // The surfaces go on showing the old picture until something replaces it.
                        g.broken = true;
                        failed.extend(self.note_failure(&g.path, format!("{}: {}", g.path.display(), e.message())));
                    }
                    self.groups.push(g);
                }
                Err(e) => {
                    o.gpu.check()?;
                    failed.extend(self.note_failure(&o.path, e));
                }
            }
        }
        Ok(failed)
    }

    /// Returns the wallpaper if it has failed too often.
    fn note_failure(&mut self, path: &Path, message: String) -> Option<(PathBuf, String)> {
        if self.retry.failed(path, Instant::now()) {
            return Some((path.to_path_buf(), message));
        }
        eprintln!("could not play {message}; trying again");
        None
    }

    /// Ends playback on every screen that is not in `devices`.
    pub fn keep(&mut self, devices: &[&str]) {
        for g in &mut self.groups {
            g.surfaces.retain(|s| devices.contains(&s.monitor.device.as_str()));
        }
        self.sweep();
        self.openings.retain(|o| o.monitors.iter().any(|m| devices.contains(&m.device.as_str())));
    }

    /// Frees the decoders after a long pause. Still pictures cost nothing and stay.
    pub fn release_videos(&mut self) {
        self.openings.clear();
        self.groups.retain(|g| matches!(g.source, Source::Still(..)));
    }

    pub fn has_videos(&self) -> bool {
        !self.openings.is_empty() || self.groups.iter().any(|g| matches!(g.source, Source::Video(_)))
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.openings.is_empty()
    }

    /// True once the screen shows `path`.
    pub fn showing(&self, device: &str, path: &Path) -> bool {
        self.groups.iter().any(|g| !g.broken && g.path == path && g.surfaces.iter().any(|s| s.monitor.device == device && s.presented > 0))
    }

    /// The colours of what the screen shows, once a picture of it has been looked at.
    pub fn taste(&mut self, device: &str, path: &Path) -> Option<Taste<'_>> {
        let g = self.groups.iter_mut().find(|g| !g.broken && g.path == path && g.surfaces.iter().any(|s| s.monitor.device == device))?;
        let video = matches!(g.source, Source::Video(_));
        if let (None, Source::Still(_, pixels)) = (&g.taste, &g.source) {
            g.taste = Some((next_look(), pixels.clone()));
        }
        g.taste.as_ref().map(|(look, pixels)| Taste { look: *look, pixels, video })
    }

    /// Looks at the video again with its next picture.
    pub fn taste_again(&mut self, device: &str) {
        for g in self.groups.iter_mut().filter(|g| g.surfaces.iter().any(|s| s.monitor.device == device)) {
            g.taste = None;
        }
    }

    /// Device names of monitors currently showing pictures.
    pub fn visible_devices(&self) -> Vec<String> {
        self.groups.iter().flat_map(|g| &g.surfaces).filter(|s| !s.covered && s.presented > 0).map(|s| s.monitor.device.clone()).collect()
    }

    pub fn loops(&self) -> u64 {
        self.groups.iter().map(|g| if let Source::Video(d) = &g.source { d.loops } else { 0 }).sum()
    }

    pub fn presented(&self) -> u64 {
        self.groups.iter().flat_map(|g| &g.surfaces).map(|s| s.presented).sum()
    }

    /// Tells the engine which screens are hidden behind a window.
    pub fn cover(&mut self, devices: &[String]) {
        self.covered = devices.to_vec();
        for s in self.groups.iter_mut().flat_map(|g| &mut g.surfaces) {
            s.covered = devices.contains(&s.monitor.device);
        }
    }

    /// Advances playback. Covered surfaces are skipped; a group whose surfaces are all covered
    /// stops decoding. Returns the wallpapers that can't be played. An error means the GPU is gone
    /// and everything has to be built again.
    pub fn tick(&mut self, paused: bool) -> Result<Vec<(PathBuf, String)>> {
        let mut failed = self.collect()?;
        let mut errors = Vec::new();
        for g in &mut self.groups {
            let Source::Video(decoder) = &mut g.source else { continue };
            if paused || g.broken || g.surfaces.iter().all(|s| s.covered) {
                g.was_idle = true;
                continue;
            }
            if g.was_idle {
                decoder.reset_clock();
                g.was_idle = false;
            }
            let tasting = self.tasting;
            let shown = decoder.poll().and_then(|sample| match sample {
                Some(sample) => {
                    if tasting && g.taste.is_none() {
                        // Without an answer the taskbar keeps its colour; the video goes on either way.
                        g.taste = Some((next_look(), surface::shrink(&g.gpu, &sample, decoder).unwrap_or_default()));
                    }
                    g.surfaces.iter_mut().filter(|s| !s.covered).try_for_each(|s| s.present(&g.gpu, &sample))
                }
                None => Ok(()),
            });
            if let Err(e) = shown {
                g.gpu.check()?;
                g.broken = true;
                errors.push((g.path.clone(), format!("{}: {}", g.path.display(), e.message())));
            }
        }
        for (path, message) in errors {
            failed.extend(self.note_failure(&path, message));
        }
        Ok(failed)
    }

    /// An error if a GPU was reset: still pictures make no calls that would notice.
    pub fn check(&self) -> Result<()> {
        self.groups.iter().try_for_each(|g| g.gpu.check())
    }
}

impl Group {
    /// Takes over a surface. What it shows stays until the next picture arrives.
    fn add(&mut self, mut surface: Surface) -> Result<()> {
        if let Source::Video(d) = &self.source {
            surface.configure(&self.gpu, d.width, d.height, d.fps)?;
        }
        self.surfaces.push(surface);
        Ok(())
    }

    /// Readies the surfaces for this wallpaper and puts its first picture on them.
    fn start(&mut self) -> Result<()> {
        match &mut self.source {
            Source::Still(picture, _) => {
                for s in &mut self.surfaces {
                    s.present_picture(&self.gpu, picture)?;
                }
            }
            Source::Video(d) => {
                for s in &mut self.surfaces {
                    s.configure(&self.gpu, d.width, d.height, d.fps)?;
                }
                if let Some(sample) = d.poll()? {
                    for s in &mut self.surfaces {
                        s.present(&self.gpu, &sample)?;
                    }
                }
            }
        }
        Ok(())
    }
}
