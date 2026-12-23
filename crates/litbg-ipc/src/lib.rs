//! LITbg control protocol: one JSON request line, one JSON response line, per connection,
//! over the named pipe `\\.\pipe\LITbg.engine.<user>` on Windows, or the Unix socket
//! `$XDG_RUNTIME_DIR/litbg.sock` (falling back to `/tmp/litbg-<user>.sock`) elsewhere.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

use serde::{Deserialize, Serialize};

mod auto;
mod kind;
mod library;
mod taskbar;
pub use auto::*;
pub use kind::*;
pub use library::library_items;
pub use taskbar::*;

/// File name of the engine program next to the CLI and the app.
pub const ENGINE_EXE: &str = if cfg!(windows) { "litbg-engine.exe" } else { "litbg-engine" };

#[cfg(windows)]
pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!(r"\\.\pipe\LITbg.engine.{user}")
}

/// Where the engine listens on Linux and macOS.
#[cfg(not(windows))]
pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("litbg.sock");
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    PathBuf::from(format!("/tmp/litbg-{user}.sock"))
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// `monitor` is a device name such as `\\.\DISPLAY2`, a 1-based index, or `*` for all.
    SetWallpaper { monitor: String, path: PathBuf },
    ClearWallpaper { monitor: String },
    Pause,
    Resume,
    SetSettings {
        pause_on_maximized: Option<bool>,
        pause_on_battery: Option<bool>,
        release_after_secs: Option<u64>,
    },
    /// Translucent taskbar (Windows). `mode`: off, clear, solid, acrylic. `tint`: AARRGGBB hex.
    SetTaskbar {
        mode: Option<String>,
        tint: Option<String>,
        hide_line: Option<bool>,
        /// Look while a window is maximized: same, off, clear, solid, acrylic.
        #[serde(default)]
        maximized: Option<String>,
    },
    /// Replaces the smarter taskbar's settings (Windows).
    SetTaskbarExtras { extras: TaskbarExtras },
    ImportLively,
    /// Next wallpaper: a playlist moves on, anything else walks through the library.
    Next { monitor: String },
    Prev { monitor: String },
    /// Runs a playlist on a screen, or stops the one that is running there (`None`).
    UsePlaylist { monitor: String, name: Option<String> },
    /// Saves what is on the screens now under a name (replacing a setup of that name).
    SaveSetup { name: String },
    LoadSetup { name: String },
    /// Replaces all playlists, setups, the schedule, app rules and hotkeys.
    SetAuto { auto: Auto },
    Reload,
    Quit,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct MonitorStatus {
    pub index: usize,
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    pub path: Option<PathBuf>,
    /// Playing right now (not covered, not paused).
    pub playing: bool,
    /// Why it shows this ("playlist Evening", "while blender.exe runs"); empty for a plain wallpaper.
    #[serde(default)]
    pub why: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Status {
    pub version: String,
    pub user_paused: bool,
    pub paused: bool,
    pub monitors: Vec<MonitorStatus>,
    pub ram_mb: f64,
    /// Memory of the web view helper (and its browser processes) while a web wallpaper is on screen.
    #[serde(default)]
    pub web_ram_mb: f64,
    /// What the translucent taskbar is doing, in words ("off", "acrylic, active", "acrylic, waiting for Explorer"...).
    #[serde(default)]
    pub taskbar: String,
    #[serde(default)]
    pub taskbar_mode: String,
    #[serde(default)]
    pub taskbar_tint: String,
    #[serde(default)]
    pub taskbar_hide_line: bool,
    #[serde(default)]
    pub taskbar_maximized: String,
    #[serde(default)]
    pub taskbar_extras: TaskbarExtras,
    /// What is shown next to the taskbar clock right now.
    #[serde(default)]
    pub taskbar_info: String,
    /// The place the weather is for, as the weather service names it.
    #[serde(default)]
    pub weather_place: String,
    pub config_path: PathBuf,
    pub library_path: PathBuf,
    pub pause_on_maximized: bool,
    pub pause_on_battery: bool,
    pub release_after_secs: u64,
    #[serde(default)]
    pub auto: Auto,
    /// Things the user should know: a hotkey another program owns, a video that won't play.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub messages: Vec<String>,
}

impl Response {
    pub fn ok() -> Self {
        Self { ok: true, ..Default::default() }
    }
    pub fn err(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()), ..Default::default() }
    }
}

#[derive(Debug)]
pub enum ClientError {
    NotRunning,
    Io(std::io::Error),
    Protocol(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::NotRunning => write!(f, "LITbg engine is not running"),
            ClientError::Io(e) => write!(f, "pipe error: {e}"),
            ClientError::Protocol(e) => write!(f, "bad response: {e}"),
        }
    }
}

impl std::error::Error for ClientError {}

#[cfg(windows)]
fn connect() -> Result<std::fs::File, ClientError> {
    let name = pipe_name();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(&name) {
            Ok(p) => return Ok(p),
            // ERROR_PIPE_BUSY (231): every instance is serving someone; retry briefly.
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ClientError::NotRunning),
            Err(e) => return Err(ClientError::Io(e)),
        }
    }
}

#[cfg(not(windows))]
fn connect() -> Result<std::os::unix::net::UnixStream, ClientError> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let stream = std::os::unix::net::UnixStream::connect(socket_path()).map_err(|e| match e.kind() {
        NotFound | ConnectionRefused => ClientError::NotRunning,
        _ => ClientError::Io(e),
    })?;
    // Same budget as the Windows client's busy-pipe wait.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    Ok(stream)
}

/// Sends one request to the running engine and waits for its answer.
pub fn send(req: &Request) -> Result<Response, ClientError> {
    let mut pipe = connect()?;
    let mut line = serde_json::to_string(req).map_err(|e| ClientError::Protocol(e.to_string()))?;
    line.push('\n');
    pipe.write_all(line.as_bytes()).map_err(ClientError::Io)?;
    pipe.flush().map_err(ClientError::Io)?;
    let mut reply = String::new();
    BufReader::new(pipe).read_line(&mut reply).map_err(ClientError::Io)?;
    serde_json::from_str(reply.trim()).map_err(|e| ClientError::Protocol(format!("{e}: {reply}")))
}

pub fn is_running() -> bool {
    !matches!(send(&Request::Status), Err(ClientError::NotRunning))
}
