//! Named-pipe server thread. Each connection carries one JSON request line; the request is
//! handed to the main loop (which owns all state) and the answer is written back.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use litbg_ipc::{Request, Response};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{FlushFileBuffers, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::HSTRING;

pub const WM_WAKE: u32 = WM_APP + 2;

pub struct Incoming {
    pub req: Request,
    pub reply: Sender<Response>,
}

fn serve(handle: HANDLE, tx: &Sender<Incoming>, wake: isize) {
    // Borrow the handle as a File for buffered IO; it is closed by the caller.
    let file = unsafe { File::from_raw_handle(handle.0) };
    let mut line = String::new();
    let resp = match BufReader::new(&file).read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(match serde_json::from_str::<Request>(line.trim()) {
            Err(e) => Response::err(format!("bad request: {e}")),
            Ok(req) => {
                let (rtx, rrx) = mpsc::channel();
                if tx.send(Incoming { req, reply: rtx }).is_err() {
                    Response::err("engine is shutting down")
                } else {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(wake as *mut _)), WM_WAKE, WPARAM(0), LPARAM(0));
                    }
                    rrx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Response::err("engine timed out"))
                }
            }
        }),
    };
    if let Some(resp) = resp {
        let mut out = serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".into());
        out.push('\n');
        let mut f = &file;
        let _ = f.write_all(out.as_bytes());
        unsafe {
            let _ = FlushFileBuffers(handle);
        }
    }
    std::mem::forget(file);
}

pub fn spawn(tx: Sender<Incoming>, wake_hwnd: HWND) {
    let wake = wake_hwnd.0 as isize;
    std::thread::Builder::new()
        .name("ipc".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let name = HSTRING::from(litbg_ipc::pipe_name());
            loop {
                let handle = unsafe {
                    CreateNamedPipeW(
                        &name,
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        4096,
                        4096,
                        0,
                        None,
                    )
                };
                if handle.is_invalid() {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
                    || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if connected {
                    serve(handle, &tx, wake);
                }
                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                    let _ = CloseHandle(handle);
                }
            }
        })
        .expect("spawn ipc thread");
}
