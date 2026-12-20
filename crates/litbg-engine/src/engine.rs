//! Assigns videos to monitors and drives playback. Monitors that show the same video on
//! the same GPU share one decoder; each monitor gets its own surface.

use std::path::PathBuf;
use std::rc::Rc;

use windows::core::Result;

use crate::config::Config;
use crate::decoder::Decoder;
use crate::desktop::{self, Monitor};
use crate::gpu::{self, Gpu};
use crate::surface::Surface;

pub struct Group {
    gpu: Rc<Gpu>,
    luid: u64,
    pub path: PathBuf,
    decoder: Decoder,
    pub surfaces: Vec<Surface>,
    was_idle: bool,
}

pub struct Engine {
    pub groups: Vec<Group>,
}

/// Which video each current monitor should show.
pub fn plan(cfg: &Config, override_video: Option<&PathBuf>, monitors: &[Monitor]) -> Vec<(Monitor, PathBuf)> {
    monitors
        .iter()
        .filter_map(|m| {
            let path = override_video.cloned().or_else(|| cfg.video_for(&m.device).map(PathBuf::from))?;
            Some((m.clone(), path))
        })
        .collect()
}

impl Engine {
    pub fn build(plan: &[(Monitor, PathBuf)]) -> Result<Self> {
        let layout = desktop::find_layout()?;
        let mut gpus: Vec<Rc<Gpu>> = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        for (mon, path) in plan {
            let adapter = gpu::adapter_for_monitor(mon.handle)?;
            let luid = gpu::adapter_luid(&adapter)?;
            let gpu = match gpus.iter().find(|g| g.luid == luid) {
                Some(g) => g.clone(),
                None => {
                    let g = Rc::new(Gpu::new(&adapter)?);
                    gpus.push(g.clone());
                    g
                }
            };
            let idx = match groups.iter().position(|g| g.luid == luid && &g.path == path) {
                Some(i) => i,
                None => {
                    let decoder = Decoder::open(&gpu, path)?;
                    eprintln!(
                        "decoder: {} {}x{} @ {:.2} fps on {}",
                        path.display(),
                        decoder.width,
                        decoder.height,
                        decoder.fps.0 as f64 / decoder.fps.1 as f64,
                        gpu.name
                    );
                    groups.push(Group { gpu: gpu.clone(), luid, path: path.clone(), decoder, surfaces: Vec::new(), was_idle: false });
                    groups.len() - 1
                }
            };
            let g = &mut groups[idx];
            let mut s = Surface::new(&gpu, layout, mon.clone())?;
            s.configure(&gpu, g.decoder.width, g.decoder.height, g.decoder.fps)?;
            let (w, h) = mon.size();
            eprintln!("surface: {} {w}x{h} ({:?})", mon.device, layout);
            g.surfaces.push(s);
        }
        Ok(Self { groups })
    }

    /// Device names of monitors currently showing frames.
    pub fn visible_devices(&self) -> Vec<String> {
        self.groups
            .iter()
            .flat_map(|g| g.surfaces.iter())
            .filter(|s| !s.covered)
            .map(|s| s.monitor.device.clone())
            .collect()
    }

    pub fn loops(&self) -> u64 {
        self.groups.iter().map(|g| g.decoder.loops).sum()
    }

    pub fn presented(&self) -> u64 {
        self.groups.iter().flat_map(|g| g.surfaces.iter()).map(|s| s.presented).sum()
    }

    /// Marks surfaces whose monitor is hidden. Returns true if every surface is hidden.
    pub fn update_coverage(&mut self, count_maximized: bool) -> bool {
        let mut all = true;
        for g in &mut self.groups {
            for s in &mut g.surfaces {
                s.covered = desktop::monitor_covered(&s.monitor, s.hwnd, count_maximized);
                all &= s.covered;
            }
        }
        all
    }

    /// Advances playback. Covered surfaces are skipped; a group whose surfaces are all
    /// covered stops decoding.
    pub fn tick(&mut self, paused: bool) -> Result<()> {
        for g in &mut self.groups {
            let idle = paused || g.surfaces.iter().all(|s| s.covered);
            if idle {
                g.was_idle = true;
                continue;
            }
            if g.was_idle {
                g.decoder.reset_clock();
                g.was_idle = false;
            }
            if let Some(sample) = g.decoder.poll()? {
                for s in g.surfaces.iter_mut().filter(|s| !s.covered) {
                    s.present(&g.gpu, &sample)?;
                }
            }
        }
        Ok(())
    }
}
