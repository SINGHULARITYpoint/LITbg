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
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desktop::{self, Layout, Monitor};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct Kid {
    device: String,
    child: Child,
    stdin: ChildStdin,
}

pub struct WebHost {
    kids: Vec<Kid>,
    visible: bool,
}

fn helper_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(litbg_ipc::WEB_EXE)))
        .unwrap_or_else(|| PathBuf::from(litbg_ipc::WEB_EXE))
}

/// Turns the helper's top-level window into a child of the desktop layout and covers `mon` with it.
fn place(hwnd: HWND, layout: Layout, mon: &Monitor) -> Result<(), String> {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let child_style = (style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0)) | WS_CHILD.0 | WS_CLIPSIBLINGS.0;
        SetWindowLongPtrW(hwnd, GWL_STYLE, child_style as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let edges = WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_DLGMODALFRAME.0 | WS_EX_STATICEDGE.0;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ((ex & !edges) | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
    }
    desktop::attach(hwnd, layout, mon.rect).map_err(|e| e.to_string())
}

fn start_one(src: &Path, mon: &Monitor, layout: Layout) -> Result<Kid, String> {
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
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(n) = line.strip_prefix("HWND ").and_then(|n| n.trim().parse::<isize>().ok()) {
                let _ = tx.send(n);
                return;
            }
        }
    });
    let n = match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(n) => n,
        Err(_) => {
            let _ = child.kill();
            return Err(format!("the web view for {} did not start (is Microsoft Edge WebView2 installed?)", src.display()));
        }
    };
    let hwnd = HWND(n as *mut _);
    if let Err(e) = place(hwnd, layout, mon) {
        let _ = child.kill();
        return Err(format!("could not place the web wallpaper behind the desktop: {e}"));
    }
    Ok(Kid { device: mon.device.clone(), child, stdin })
}

impl WebHost {
    pub fn build(plan: &[(String, PathBuf)], monitors: &[Monitor]) -> Result<Self, String> {
        let layout = desktop::find_layout().map_err(|e| e.to_string())?;
        let mut host = WebHost { kids: Vec::new(), visible: true };
        for (device, src) in plan {
            let Some(mon) = monitors.iter().find(|m| &m.device == device) else { continue };
            host.kids.push(start_one(src, mon, layout)?);
        }
        Ok(host)
    }

    /// Hidden web views stop drawing and running animations; they are ended later by the engine.
    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        for k in &mut self.kids {
            let _ = writeln!(k.stdin, "{}", if visible { "show" } else { "hide" });
            let _ = k.stdin.flush();
        }
    }

    pub fn devices(&self) -> Vec<String> {
        self.kids.iter().map(|k| k.device.clone()).collect()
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

    /// True if a helper died by itself (closed window, crash), so the engine can rebuild.
    pub fn any_exited(&mut self) -> bool {
        self.kids.iter_mut().any(|k| matches!(k.child.try_wait(), Ok(Some(_))))
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        for k in &mut self.kids {
            let _ = writeln!(k.stdin, "quit");
            let _ = k.stdin.flush();
        }
        std::thread::sleep(Duration::from_millis(150));
        for k in &mut self.kids {
            if k.child.try_wait().ok().flatten().is_none() {
                let _ = k.child.kill();
            }
            let _ = k.child.wait();
        }
    }
}
