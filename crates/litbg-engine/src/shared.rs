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

/// The largest part of a `w` x `h` picture with the shape of an `out_w` x `out_h` screen, from the
/// middle: (left, top, width, height).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn cover((w, h): (u32, u32), (out_w, out_h): (u32, u32)) -> (u32, u32, u32, u32) {
    let scale = (out_w as f32 / w as f32).max(out_h as f32 / h as f32);
    let cut = |out: u32, full: u32| ((out as f32 / scale).round() as u32).clamp(1, full);
    let (cw, ch) = (cut(out_w, w), cut(out_h, h));
    ((w - cw) / 2, (h - ch) / 2, cw, ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_cuts_the_long_side_and_keeps_the_middle() {
        assert_eq!(cover((1920, 1080), (3840, 2160)), (0, 0, 1920, 1080));
        assert_eq!(cover((2000, 1000), (1000, 1000)), (500, 0, 1000, 1000));
        assert_eq!(cover((1000, 3000), (2000, 1000)), (0, 1250, 1000, 500));
        assert_eq!(cover((1, 1), (3840, 2160)), (0, 0, 1, 1));
    }
}
