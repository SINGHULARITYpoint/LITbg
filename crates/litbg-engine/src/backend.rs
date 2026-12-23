//! What a Linux or macOS backend has to provide. The Windows engine predates this interface
//! and is wired in directly; `unix.rs` drives everything else through it.

use crate::shared::MonitorInfo;

/// Something that went wrong, and the video it happened with if it was one video's fault.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Failure {
    pub path: Option<std::path::PathBuf>,
    pub message: String,
}

pub trait Backend {
    fn name(&self) -> &'static str;
    /// Why playback is missing or reduced on this backend, if it is.
    fn limitation(&self) -> Option<String> {
        None
    }
    /// Screens as they are right now.
    fn monitors(&self) -> Vec<MonitorInfo>;
    /// Starts, changes or stops playback so the screens show `plan` (device name, video). A screen
    /// keeps its old video until the new one has a picture.
    fn apply(&mut self, plan: &[(String, std::path::PathBuf)]) -> Vec<Failure>;
    /// Called every 100 ms. `paused` is true when the user paused playback.
    fn tick(&mut self, paused: bool) -> Vec<Failure>;
    /// Device names of screens that are showing frames.
    fn visible_devices(&self) -> Vec<String>;
}

#[cfg(target_os = "linux")]
mod wayland_outputs;

/// Picks the backend for this system.
pub fn start() -> Box<dyn Backend> {
    #[cfg(target_os = "linux")]
    {
        Box::new(wayland_outputs::Linux::new())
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
    fn tick(&mut self, _paused: bool) -> Vec<Failure> {
        Vec::new()
    }
    fn visible_devices(&self) -> Vec<String> {
        Vec::new()
    }
}
