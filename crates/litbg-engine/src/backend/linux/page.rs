//! Web wallpapers: one `litbg-web` helper per screen, which puts itself on the wallpaper layer.
//! It exists only while a page is wanted, because a web view needs far more memory than a video.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub struct Page {
    /// `None` only while being dropped.
    child: Option<Child>,
    stdin: ChildStdin,
    ready: mpsc::Receiver<()>,
}

impl Page {
    /// Starts showing `src` on the screen whose top left corner is at `corner`.
    pub fn start(src: &Path, corner: (i32, i32)) -> Result<Self, String> {
        let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(litbg_ipc::WEB_EXE)));
        let exe = beside.filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from(litbg_ipc::WEB_EXE));
        let mut child = Command::new(&exe)
            .arg("--src")
            .arg(src)
            .arg("--at")
            .arg(format!("{},{}", corner.0, corner.1))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start the web helper {}: {e}", exe.display()))?;
        let (stdin, stdout) = (child.stdin.take().ok_or("no stdin")?, child.stdout.take().ok_or("no stdout")?);
        let (tell, ready) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.trim() == "READY" && tell.send(()).is_err() {
                    return;
                }
            }
        });
        Ok(Self { child: Some(child), stdin, ready })
    }

    /// True once, when the page is on the screen.
    pub fn came_up(&self) -> bool {
        self.ready.try_recv().is_ok()
    }

    pub fn ended(&mut self) -> bool {
        self.child.as_mut().is_none_or(|c| matches!(c.try_wait(), Ok(Some(_))))
    }

    /// A stopped page keeps its last picture but uses no processor time.
    pub fn set_playing(&mut self, playing: bool) {
        let _ = writeln!(self.stdin, "{}", if playing { "show" } else { "hide" });
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let Some(mut child) = self.child.take() else { return };
        // Killing it could leave a frozen page process behind, so that is only for one that hangs.
        // If the engine ends first, the helper notices and ends as well.
        std::thread::spawn(move || {
            for _ in 0..30 {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

/// Memory that belongs to these programs and everything they started, in MB.
pub fn memory_mb(roots: &[u32]) -> f64 {
    if roots.is_empty() {
        return 0.0;
    }
    // parent → its children, and each one's own memory
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut own: HashMap<u32, f64> = HashMap::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let status = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
        let number = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok());
        if let Some(parent) = number("PPid:") {
            children.entry(parent as u32).or_default().push(pid);
            own.insert(pid, number("RssAnon:").unwrap_or(0.0) / 1024.0);
        }
    }
    let mut waiting = roots.to_vec();
    let mut total = 0.0;
    while let Some(pid) = waiting.pop() {
        total += own.remove(&pid).unwrap_or(0.0); // removed, so nothing counts twice
        waiting.extend(children.remove(&pid).unwrap_or_default());
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_memory_of_a_program_once() {
        // Another program, because the other tests change how much memory this one uses.
        let mut other = Command::new("sleep").arg("30").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let (once, twice) = (memory_mb(&[other.id()]), memory_mb(&[other.id(), other.id()]));
        let _ = (other.kill(), other.wait());
        assert!(once > 0.0);
        assert_eq!(once, twice);
        assert_eq!(memory_mb(&[]), 0.0);
    }
}
