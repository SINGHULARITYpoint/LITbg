//! Web wallpapers (HTML pages, web addresses, pictures): one `litbg-web` helper process per
//! screen, placed behind the desktop icons exactly like the video surface.
//!
//! The helper hosts a web view, which costs far more memory than the video engine, so it only
//! exists while a web wallpaper is actually showing: the engine hides it when the wallpaper is
//! covered or paused and ends it after the same "release after" delay the decoders use.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desktop::{self, Layout, Monitor};
use crate::retry::Retry;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long a page may take to load before it is shown anyway.
const LOAD_LIMIT: Duration = Duration::from_secs(8);
/// Time for a loaded page to draw itself while still underneath the old wallpaper.
const DRAW_TIME: Duration = Duration::from_millis(400);
/// How long the web view itself may take to start.
const START_LIMIT: Duration = Duration::from_secs(20);

enum Said {
    Window(isize),
    Ready,
}

struct Kid {
    monitor: Monitor,
    src: PathBuf,
    child: Child,
    stdin: ChildStdin,
    said: mpsc::Receiver<Said>,
    started: Instant,
    window: Option<HWND>,
    /// When the page goes on top of the old wallpaper.
    raise_at: Option<Instant>,
    up: bool,
    visible: bool,
}

#[derive(Default)]
pub struct WebHost {
    kids: Vec<Kid>,
    retry: Retry,
}

fn helper_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(litbg_ipc::WEB_EXE)))
        .unwrap_or_else(|| PathBuf::from(litbg_ipc::WEB_EXE))
}

/// Turns the helper's top-level window into a child of the desktop layout and covers `mon` with
/// it, underneath everything else there until the page has loaded.
fn place(hwnd: HWND, layout: Layout, mon: &Monitor) -> Result<(), String> {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let child_style = (style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0)) | WS_CHILD.0 | WS_CLIPSIBLINGS.0;
        SetWindowLongPtrW(hwnd, GWL_STYLE, child_style as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let edges = WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_DLGMODALFRAME.0 | WS_EX_STATICEDGE.0;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ((ex & !edges) | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
    }
    desktop::attach_below(hwnd, layout, mon.rect).map_err(|e| e.to_string())
}

fn start_one(src: &Path, mon: &Monitor) -> Result<Kid, String> {
    let exe = helper_exe();
    let mut child = Command::new(&exe)
        .arg("--src")
        .arg(src)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, said) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let word = match line.strip_prefix("HWND ").and_then(|n| n.trim().parse::<isize>().ok()) {
                Some(n) => Said::Window(n),
                None if line.trim() == "READY" => Said::Ready,
                None => continue,
            };
            if tx.send(word).is_err() {
                return;
            }
        }
    });
    let kid = Kid {
        monitor: mon.clone(),
        src: src.to_path_buf(),
        child,
        stdin,
        said,
        started: Instant::now(),
        window: None,
        raise_at: None,
        up: false,
        visible: true,
    };
    Ok(kid)
}

impl Kid {
    /// Moves the page along: window, loaded, on top. An error means it has to go.
    fn tick(&mut self) -> Result<(), String> {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return Err("the web view closed".into());
        }
        let now = Instant::now();
        while let Ok(word) = self.said.try_recv() {
            match word {
                Said::Window(n) => {
                    let hwnd = HWND(n as *mut _);
                    let layout = desktop::find_layout().map_err(|e| e.to_string())?;
                    place(hwnd, layout, &self.monitor).map_err(|e| format!("could not place the web wallpaper behind the desktop: {e}"))?;
                    self.window = Some(hwnd);
                    self.raise_at = Some(now + LOAD_LIMIT);
                }
                Said::Ready if !self.up => self.raise_at = Some(now + DRAW_TIME),
                Said::Ready => {}
            }
        }
        if self.window.is_none() && self.started.elapsed() > START_LIMIT {
            return Err("the web view did not start (is Microsoft Edge WebView2 installed?)".into());
        }
        if let (false, Some(hwnd), Some(at)) = (self.up, self.window, self.raise_at)
            && now >= at
        {
            let layout = desktop::find_layout().map_err(|e| e.to_string())?;
            desktop::attach(hwnd, layout, self.monitor.rect).map_err(|e| e.to_string())?;
            self.up = true;
        }
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) {
        // A page that is still loading has to draw itself first.
        if visible == self.visible || (!visible && !self.up) {
            return;
        }
        self.visible = visible;
        let _ = writeln!(self.stdin, "{}", if visible { "show" } else { "hide" });
        let _ = self.stdin.flush();
    }
}

impl Drop for Kid {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.stdin.flush();
        for _ in 0..15 {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl WebHost {
    /// Starts the pages in `plan` that aren't there yet. Pages for a screen in the plan that show
    /// something else go once the new one is up.
    pub fn apply(&mut self, plan: &[(String, PathBuf)], monitors: &[Monitor]) -> Vec<(PathBuf, String)> {
        let mut failed = Vec::new();
        // One that was replaced before it came up is not needed for anything.
        self.kids.retain(|k| k.up || plan.iter().any(|(d, p)| *d == k.monitor.device && *p == k.src));
        for (device, src) in plan {
            let there = self.kids.iter().any(|k| k.monitor.device == *device && k.src == *src);
            if there || !self.retry.may(src, Instant::now()) {
                continue;
            }
            let Some(mon) = monitors.iter().find(|m| &m.device == device) else { continue };
            match start_one(src, mon) {
                Ok(k) => self.kids.push(k),
                Err(e) if self.retry.failed(src, Instant::now()) => failed.push((src.clone(), e)),
                Err(e) => eprintln!("{e}; trying again"),
            }
        }
        failed
    }

    /// Returns the pages that can't be shown.
    pub fn tick(&mut self) -> Vec<(PathBuf, String)> {
        let mut failed = Vec::new();
        let mut i = 0;
        while i < self.kids.len() {
            let was_up = self.kids[i].up;
            match self.kids[i].tick() {
                Ok(()) => {
                    if self.kids[i].up && !was_up {
                        let (device, src) = (self.kids[i].monitor.device.clone(), self.kids[i].src.clone());
                        self.retry.worked(&src);
                        self.kids.retain(|k| k.monitor.device != device || k.src == src);
                        i = 0; // earlier ones may be gone; ticking twice does no harm
                        continue;
                    }
                    i += 1;
                }
                Err(e) => {
                    let k = self.kids.remove(i);
                    let e = format!("{}: {e}", k.src.display());
                    if self.retry.failed(&k.src, Instant::now()) {
                        failed.push((k.src.clone(), e));
                    } else {
                        eprintln!("{e}; starting it again");
                    }
                }
            }
        }
        failed
    }

    /// True once the page is on the screen.
    pub fn showing(&self, device: &str, src: &Path) -> bool {
        self.kids.iter().any(|k| k.up && k.monitor.device == device && k.src == src)
    }

    /// Whether a page is on its way, so the main loop should look often.
    pub fn starting(&self) -> bool {
        self.kids.iter().any(|k| !k.up)
    }

    /// Ends the pages on every screen that is not in `devices`.
    pub fn keep(&mut self, devices: &[&str]) {
        self.kids.retain(|k| devices.contains(&k.monitor.device.as_str()));
    }

    pub fn is_empty(&self) -> bool {
        self.kids.is_empty()
    }

    /// Hidden web views stop drawing and running animations; they are ended later by the engine.
    pub fn cover(&mut self, devices: &[String]) {
        for k in &mut self.kids {
            k.set_visible(!devices.contains(&k.monitor.device));
        }
    }

    /// Screens with a page that somebody can see.
    pub fn visible_devices(&self) -> Vec<String> {
        self.kids.iter().filter(|k| k.up && k.visible).map(|k| k.monitor.device.clone()).collect()
    }

    /// Private working set, in MB, of the helpers and every browser process they started.
    pub fn memory_mb(&self) -> f64 {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::*;
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

        let mut pids: Vec<u32> = self.kids.iter().map(|k| k.child.id()).collect();
        if pids.is_empty() {
            return 0.0;
        }
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return 0.0 };
            let mut all: Vec<(u32, u32)> = Vec::new();
            let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                all.push((e.th32ProcessID, e.th32ParentProcessID));
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
            loop {
                let before = pids.len();
                for &(pid, ppid) in &all {
                    if pids.contains(&ppid) && !pids.contains(&pid) {
                        pids.push(pid);
                    }
                }
                if pids.len() == before {
                    break;
                }
            }
            let mut total = 0u64;
            for pid in pids {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut c = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
                    if GetProcessMemoryInfo(h, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).is_ok() {
                        total += c.PrivateWorkingSetSize as u64;
                    }
                    let _ = CloseHandle(h);
                }
            }
            total as f64 / 1048576.0
        }
    }
}
