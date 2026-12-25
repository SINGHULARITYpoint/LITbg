//! What a Linux or macOS backend has to provide. The Windows engine predates this interface
//! and is wired in directly; `unix.rs` drives everything else through it.

use crate::shared::MonitorInfo;

/// Something that went wrong, and the video it happened with if it was one video's fault.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Failure {
    pub path: Option<std::path::PathBuf>,
    pub message: String,
}

/// Screens where playing would be wasted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sight {
    /// A window covers these, but it may be see-through, so the wallpaper freezes and stays.
    pub covered: Vec<String>,
    /// Nobody can see these, because they are off or locked, so the wallpaper may be put away.
    pub unseen: Vec<String>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl Sight {
    pub fn has(&self, device: &String) -> bool {
        self.covered.contains(device) || self.unseen.contains(device)
    }
}

/// What should not be playing right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Pause {
    /// Freeze every screen: the user, an app rule or the battery setting says so.
    pub all: bool,
    pub sight: Sight,
    /// How long a wallpaper has to be unseen before that happens.
    pub release_after: std::time::Duration,
}

pub trait Backend {
    fn name(&self) -> &'static str;
    /// Why playback is missing or reduced on this backend, if it is.
    fn limitation(&self) -> Option<String> {
        None
    }
    /// Looks at the windows on the screens. `count_maximized`: maximized ones cover a screen too.
    fn look(&mut self, _count_maximized: bool) -> Sight {
        Sight::default()
    }
    /// Screens as they are right now.
    fn monitors(&self) -> Vec<MonitorInfo>;
    /// Starts, changes or stops playback so the screens show `plan` (device name, video). A screen
    /// keeps its old video until the new one has a picture.
    fn apply(&mut self, plan: &[(String, std::path::PathBuf)]) -> Vec<Failure>;
    /// Called every 100 ms.
    fn tick(&mut self, pause: &Pause) -> Vec<Failure>;
    /// Memory used by web wallpapers, which run in programs of their own.
    fn web_memory_mb(&self) -> f64 {
        0.0
    }
    /// Device names of screens that are showing frames.
    fn visible_devices(&self) -> Vec<String>;
}

#[cfg(target_os = "linux")]
mod linux;

/// Picks the backend for this system.
pub fn start() -> Box<dyn Backend> {
    #[cfg(target_os = "linux")]
    {
        Box::new(linux::Linux::new())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Box::new(NoBackend)
    }
}

/// macOS for now: the engine runs and takes commands but cannot draw yet.
#[cfg(not(target_os = "linux"))]
pub struct NoBackend;

#[cfg(not(target_os = "linux"))]
impl Backend for NoBackend {
    fn name(&self) -> &'static str {
        "none"
    }
    fn limitation(&self) -> Option<String> {
        Some("macOS playback is not written yet, so wallpapers are stored but nothing is drawn".into())
    }
    fn monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }
    fn apply(&mut self, _plan: &[(String, std::path::PathBuf)]) -> Vec<Failure> {
        Vec::new()
    }
    fn tick(&mut self, _pause: &Pause) -> Vec<Failure> {
        Vec::new()
    }
    fn visible_devices(&self) -> Vec<String> {
        Vec::new()
    }
}
