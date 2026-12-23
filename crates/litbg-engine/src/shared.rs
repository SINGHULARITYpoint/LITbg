//! Types every platform backend speaks: a monitor as the control protocol sees it, and the
//! plan of which video goes on which monitor.

use std::path::{Path, PathBuf};

use crate::config::Config;

#[derive(Clone, Debug)]
pub struct MonitorInfo {
    /// The platform's stable name for the screen: `\\.\DISPLAY2` on Windows, `DP-1` on Linux.
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Which video each current monitor should show, as (device name, video).
pub fn plan(cfg: &Config, override_video: Option<&PathBuf>, monitors: &[MonitorInfo]) -> Vec<(String, PathBuf)> {
    monitors
        .iter()
        .filter_map(|m| {
            let path = override_video.cloned().or_else(|| cfg.video_for(&m.device).map(PathBuf::from))?;
            Some((m.device.clone(), path))
        })
        .collect()
}

/// Whether this system can show `path`, and it is there. Web addresses are taken on trust.
pub fn usable(path: &Path) -> bool {
    match litbg_ipc::kind_of(path) {
        Some(litbg_ipc::Kind::Video) => path.exists(),
        Some(_) => cfg!(windows) && (litbg_ipc::is_url(&path.to_string_lossy()) || path.exists()),
        None => false,
    }
}
