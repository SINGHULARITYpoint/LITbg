//! Hides the taskbar while a window is maximized, with Windows' own auto-hide setting. The user's
//! setting is written to a file before the first change, so it can be put back even after a crash.

use std::time::Duration;

/// A maximized window has to be there, or gone, this long before the taskbar follows.
const SETTLE: Duration = Duration::from_millis(300);

/// Decides when to switch, and remembers what to go back to.
#[derive(Default)]
pub struct Hider {
    /// The user's own setting.
    pub original: Option<bool>,
    /// What we last left the setting at.
    ours: Option<bool>,
    seen: Option<(bool, Duration)>,
}

impl Hider {
    /// `original`: the setting saved by an engine that did not get to put it back.
    pub fn new(original: Option<bool>) -> Self {
        Self { original, ..Default::default() }
    }

    /// Whether to switch now, and to what.
    pub fn look(&mut self, maximized: bool, now: Duration) -> Option<bool> {
        let since = match self.seen {
            Some((m, since)) if m == maximized => since,
            _ => {
                self.seen = Some((maximized, now));
                now
            }
        };
        (now.saturating_sub(since) >= SETTLE && self.ours != Some(maximized)).then_some(maximized)
    }

    /// Call with the current setting just before switching. Returns the user's setting to save.
    pub fn before(&mut self, current: bool) -> bool {
        // Somebody else changed it since: that is what the user wants now.
        if self.ours.is_some_and(|o| o != current) {
            self.original = Some(current);
        }
        *self.original.get_or_insert(current)
    }

    /// Call with the setting as it is after switching.
    pub fn after(&mut self, current: bool) {
        self.ours = Some(current);
    }

    /// Call with the current setting before putting the user's back. Returns what that is, if
    /// anything was changed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn finish(&mut self, current: bool) -> Option<bool> {
        self.ours?;
        Some(self.before(current))
    }

    /// Explorer started again: its setting says nothing about what the user wants.
    pub fn forget(&mut self) {
        self.ours = None;
    }
}

#[cfg(windows)]
pub use os::{Watch, restore_now, session_ends};

#[cfg(windows)]
mod os {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowW, IsIconic, IsWindowVisible, IsZoomed};
    use windows::core::{BOOL, PCWSTR, w};

    use super::Hider;

    const LOOK_EVERY: Duration = Duration::from_millis(100);

    fn taskbar() -> Option<HWND> {
        unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok() }
    }

    fn data(hwnd: HWND) -> APPBARDATA {
        APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() }
    }

    fn auto_hide(hwnd: HWND) -> bool {
        unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data(hwnd)) as u32 & ABS_AUTOHIDE != 0 }
    }

    fn set_auto_hide(hwnd: HWND, on: bool) {
        let mut d = data(hwnd);
        d.lParam = LPARAM(if on { ABS_AUTOHIDE } else { ABS_ALWAYSONTOP } as isize);
        unsafe {
            SHAppBarMessage(ABM_SETSTATE, &mut d);
        }
    }

    fn save_file() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("LITbg").join("taskbar-autohide")
    }

    fn saved() -> Option<bool> {
        Some(std::fs::read_to_string(save_file()).ok()?.trim() == "on")
    }

    fn save(on: bool) -> std::io::Result<()> {
        if saved() == Some(on) {
            return Ok(());
        }
        let file = save_file();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(file, if on { "on" } else { "off" })
    }

    /// Puts the user's setting back, if one is saved. False if there is no taskbar to do it on.
    pub fn restore_now() -> bool {
        let Some(on) = saved() else { return true };
        let Some(hwnd) = taskbar() else { return false };
        if auto_hide(hwnd) != on {
            set_auto_hide(hwnd, on);
        }
        let done = auto_hide(hwnd) == on;
        if done {
            let _ = std::fs::remove_file(save_file());
        }
        done
    }

    /// A visible maximized window on the desktop in use, in front or not.
    fn any_maximized() -> bool {
        unsafe extern "system" fn look(hwnd: HWND, found: LPARAM) -> BOOL {
            unsafe {
                if !IsWindowVisible(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                    return true.into();
                }
                // Windows on other virtual desktops and sleeping Store apps are "cloaked".
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, size_of::<u32>() as u32);
                if cloaked != 0 || crate::desktop::is_shell(hwnd) {
                    return true.into();
                }
                *(found.0 as *mut bool) = true;
                false.into()
            }
        }
        let mut found = false;
        unsafe {
            let _ = EnumWindows(Some(look), LPARAM(&mut found as *mut bool as isize));
        }
        found
    }

    static SESSION_ENDS: AtomicBool = AtomicBool::new(false);

    /// Windows is signing out or shutting down and ends us in a moment: puts the setting back now,
    /// because Explorer keeps it for the next time.
    pub fn session_ends() {
        SESSION_ENDS.store(true, Ordering::SeqCst);
        for _ in 0..40 {
            if saved().is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Hides the taskbar from a thread of its own, because these calls wait for Explorer. Dropping
    /// it puts the user's setting back.
    pub struct Watch {
        on: Option<Sender<bool>>,
        done: Receiver<()>,
    }

    impl Watch {
        /// Nothing if there is nothing to do: not switched on, and nothing to put back from before.
        pub fn start(on: bool) -> Option<Watch> {
            if !on && saved().is_none() {
                return None;
            }
            let (tell, told) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            std::thread::Builder::new()
                .name("taskbar-hide".into())
                .spawn(move || {
                    let mut on = on;
                    while let Some(next) = if on { watch(&told) } else { rest(&told) } {
                        on = next;
                    }
                    let _ = finished.send(());
                })
                .ok()?;
            Some(Watch { on: Some(tell), done })
        }

        pub fn set(&self, on: bool) {
            if let Some(tell) = &self.on {
                let _ = tell.send(on);
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.on = None;
            // If Explorer hangs, the saved setting is still there for the next start.
            let _ = self.done.recv_timeout(Duration::from_secs(3));
        }
    }

    enum Told {
        Nothing,
        Switch(bool),
        Stop,
    }

    fn wait(told: &Receiver<bool>, time: Duration) -> Told {
        match told.recv_timeout(time) {
            _ if SESSION_ENDS.load(Ordering::SeqCst) => Told::Stop,
            Ok(on) => Told::Switch(on),
            Err(RecvTimeoutError::Timeout) => Told::Nothing,
            Err(RecvTimeoutError::Disconnected) => Told::Stop,
        }
    }

    /// Switched off: puts back what is saved, then waits. Nothing means stop.
    fn rest(told: &Receiver<bool>) -> Option<bool> {
        while !restore_now() {
            match wait(told, Duration::from_secs(1)) {
                Told::Switch(true) => return Some(true),
                Told::Stop => {
                    restore_now();
                    return None;
                }
                _ => {}
            }
        }
        told.recv().ok()
    }

    /// Switched on. Puts the user's setting back before it returns; nothing means stop.
    fn watch(told: &Receiver<bool>) -> Option<bool> {
        let start = Instant::now();
        let mut hider = Hider::new(saved());
        let mut bar = taskbar();
        let mut pause = LOOK_EVERY;
        let next = loop {
            match wait(told, pause) {
                Told::Switch(false) => break Some(false),
                Told::Stop => break None,
                _ => pause = LOOK_EVERY,
            }
            let now = taskbar();
            if now != bar {
                bar = now;
                hider.forget();
            }
            let Some(hwnd) = bar else { continue };
            let Some(hide) = hider.look(any_maximized(), start.elapsed()) else { continue };
            let current = auto_hide(hwnd);
            if let Err(e) = save(hider.before(current)) {
                eprintln!("taskbar: can't save your auto-hide setting, so it stays as it is: {e}");
                pause = Duration::from_secs(30);
                continue;
            }
            if current != hide {
                set_auto_hide(hwnd, hide);
            }
            // Explorer may take a moment. Taking the old value for the new one would look like
            // the user had changed it.
            for _ in 0..10 {
                if auto_hide(hwnd) == hide {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let after = auto_hide(hwnd);
            hider.after(after);
            if after != hide {
                pause = Duration::from_secs(2); // Windows refused, perhaps by policy
            }
        };
        if let Some(wanted) = taskbar().filter(|b| Some(*b) == bar).and_then(|b| hider.finish(auto_hide(b))) {
            let _ = save(wanted);
        }
        restore_now();
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Switches as the thread does; returns what was decided.
    fn go(h: &mut Hider, setting: &mut bool, maximized: bool, at: u64) -> Option<bool> {
        let to = h.look(maximized, ms(at))?;
        h.before(*setting);
        *setting = to;
        h.after(*setting);
        Some(to)
    }

    #[test]
    fn follows_a_maximized_window_after_300_ms() {
        let (mut h, mut s) = (Hider::new(None), false);
        assert_eq!(go(&mut h, &mut s, false, 0), None);
        assert_eq!(go(&mut h, &mut s, false, 300), Some(false));
        assert_eq!(go(&mut h, &mut s, true, 1000), None);
        assert_eq!(go(&mut h, &mut s, true, 1299), None);
        assert_eq!(go(&mut h, &mut s, true, 1300), Some(true));
        assert_eq!(go(&mut h, &mut s, true, 5000), None, "already done");
        assert_eq!(h.original, Some(false));
    }

    #[test]
    fn a_short_flicker_changes_nothing() {
        let (mut h, mut s) = (Hider::new(None), false);
        go(&mut h, &mut s, false, 0);
        go(&mut h, &mut s, false, 300);
        for at in (400..3000).step_by(200) {
            assert_eq!(go(&mut h, &mut s, true, at), None);
            assert_eq!(go(&mut h, &mut s, false, at + 100), None);
        }
    }

    #[test]
    fn a_taskbar_that_always_hid_is_remembered_that_way() {
        let (mut h, mut s) = (Hider::new(None), true);
        go(&mut h, &mut s, false, 0);
        assert_eq!(go(&mut h, &mut s, false, 300), Some(false), "shown while nothing is maximized");
        go(&mut h, &mut s, true, 400);
        go(&mut h, &mut s, true, 800);
        assert_eq!(h.original, Some(true));
    }

    #[test]
    fn a_change_made_in_windows_settings_becomes_the_one_to_go_back_to() {
        let (mut h, mut s) = (Hider::new(None), false);
        go(&mut h, &mut s, false, 0);
        go(&mut h, &mut s, false, 300);
        s = true;
        go(&mut h, &mut s, true, 400);
        go(&mut h, &mut s, true, 700);
        assert_eq!(h.original, Some(true));
    }

    #[test]
    fn a_change_made_just_before_the_end_counts_too() {
        let (mut h, mut s) = (Hider::new(None), false);
        assert_eq!(h.finish(true), None, "nothing was changed yet");
        go(&mut h, &mut s, false, 0);
        go(&mut h, &mut s, false, 300);
        assert_eq!(h.finish(false), Some(false));
        assert_eq!(h.finish(true), Some(true));
    }

    #[test]
    fn after_a_crash_or_an_explorer_restart_the_saved_setting_counts() {
        let (mut h, mut s) = (Hider::new(Some(false)), true);
        go(&mut h, &mut s, true, 0);
        go(&mut h, &mut s, true, 300);
        assert_eq!(h.original, Some(false));
        h.forget();
        s = false;
        assert_eq!(go(&mut h, &mut s, true, 400), Some(true), "set again for the new Explorer");
        assert_eq!(h.original, Some(false));
    }
}
