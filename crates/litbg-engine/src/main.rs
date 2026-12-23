//! litbg-engine: low-RAM GPU video wallpaper engine for Windows.
//!
//! Usage:
//!   litbg-engine                       play what config.json assigns to each monitor
//!   litbg-engine --video <file>        play one video on every monitor (not saved)
//!   litbg-engine --import-lively       copy Lively's current wallpapers into config.json
//!   litbg-engine --autostart on|off    start with Windows
//!   litbg-engine --restore-taskbar     put back Windows' auto-hide setting after a crash
//!   litbg-engine --list                show monitors and the current plan
//! Options: --config <path> --no-pause --no-trim --no-tray --duration <secs>
//! While running, it is controlled with the `litbg` CLI or the LITbg app (named pipe).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod autohide;
#[cfg_attr(not(windows), allow(dead_code))]
mod colour;
mod commands;
mod config;
mod director;
#[cfg_attr(not(windows), allow(dead_code))]
mod retry;
mod sense;
mod shared;
mod state;
#[cfg_attr(not(windows), allow(dead_code))]
mod weather;

pub use state::{QUIT, REBUILD};

#[cfg(windows)]
mod control;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod info;
#[cfg(windows)]
mod ipc_server;
#[cfg(windows)]
mod lively;
#[cfg(windows)]
mod still;
#[cfg(windows)]
mod surface;
#[cfg(windows)]
mod taskbar;
#[cfg(windows)]
mod web;

#[cfg(windows)]
include!("run.rs");

#[cfg(not(windows))]
mod backend;
#[cfg(not(windows))]
mod unix;
#[cfg(not(windows))]
use unix::memory_mb_ws;

#[cfg(not(windows))]
fn main() {
    unix::main();
}
