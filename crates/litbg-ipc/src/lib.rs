//! LITbg control protocol: one JSON request line, one JSON response line, per connection,
//! over the named pipe `\\.\pipe\LITbg.engine.<user>`.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!(r"\\.\pipe\LITbg.engine.{user}")
}

#[derive(Serialize, Deserialize, Debug, Clone)]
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
    ImportLively,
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
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Status {
    pub version: String,
    pub user_paused: bool,
    pub paused: bool,
    pub monitors: Vec<MonitorStatus>,
    pub ram_mb: f64,
    pub config_path: PathBuf,
    pub library_path: PathBuf,
    pub pause_on_maximized: bool,
    pub pause_on_battery: bool,
    pub release_after_secs: u64,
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

/// Sends one request to the running engine and waits for its answer.
pub fn send(req: &Request) -> Result<Response, ClientError> {
    let name = pipe_name();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut pipe = loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(&name) {
            Ok(p) => break p,
            // ERROR_PIPE_BUSY (231): every instance is serving someone; retry briefly.
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ClientError::NotRunning),
            Err(e) => return Err(ClientError::Io(e)),
        }
    };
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
