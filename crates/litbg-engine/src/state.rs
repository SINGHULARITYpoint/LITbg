//! Flags shared by every platform: the control channel, the tray or signal handlers and the
//! main loop all talk to each other through these.

use std::sync::atomic::AtomicBool;

pub static QUIT: AtomicBool = AtomicBool::new(false);
/// Set when screens, the desktop shell or the settings changed and playback must be rebuilt.
pub static REBUILD: AtomicBool = AtomicBool::new(false);
pub static USER_PAUSED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
pub static LOCKED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
pub static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);

/// Set when the translucent taskbar settings changed.
pub static TASKBAR_DIRTY: AtomicBool = AtomicBool::new(false);
