//! litbg-web: shows one HTML page, web address or picture in a borderless window and tells the
//! engine its window handle, so the engine can place it behind the desktop icons.
//!
//! The engine starts this program only while a web wallpaper is on screen and ends it when the
//! wallpaper is paused for a while, because a web view needs far more memory than the video
//! engine. Protocol with the engine, one line each:
//!   stdout:  `HWND <number>` once the window exists, `READY` once the page has loaded
//!   stdin:   `hide` | `show` | `quit` (stdin closing also quits, so a crashed engine leaves nothing behind)
//!
//! On Linux the program puts its window on the wallpaper layer itself (`linux.rs`), so there is no
//! `HWND`, and `READY` means that the page is on the screen.
//!
//! Usage: litbg-web --src <html file | folder | image | address | .url file>

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::io::BufRead;
#[cfg(not(target_os = "linux"))]
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use litbg_ipc::WebSource;
#[cfg(not(target_os = "linux"))]
use tao::event::{Event, WindowEvent};
#[cfg(not(target_os = "linux"))]
use tao::event_loop::{ControlFlow, EventLoopBuilder};
#[cfg(not(target_os = "linux"))]
use tao::window::WindowBuilder;
use wry::http::{Request, Response, StatusCode};
use wry::{WebContext, WebViewBuilder};

#[cfg(target_os = "linux")]
mod linux;

enum Msg {
    Hide,
    Show,
    Quit,
}

fn mime(path: &Path) -> &'static str {
    match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("txt" | "glsl" | "frag" | "vert") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Maps a request path onto a file under `root`, refusing anything that climbs out of it.
fn resolve(root: &Path, url_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode(url_path.trim_start_matches('/'));
    let rel = Path::new(&decoded);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let full = root.join(rel);
    let (canon, root_canon) = (full.canonicalize().ok()?, root.canonicalize().ok()?);
    canon.starts_with(&root_canon).then_some(canon)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn picture_page(file: &str) -> String {
    let escaped = file.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=utf-8><style>html,body{{margin:0;height:100%;background:#000;overflow:hidden}}\
         img{{width:100%;height:100%;object-fit:cover;display:block}}</style><img src=\"{escaped}\">"
    )
}

fn respond(status: StatusCode, mime: &str, body: Vec<u8>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Cache-Control", "no-store")
        .body(Cow::Owned(body))
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
}

fn serve(root: &Path, picture: Option<&str>, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path();
    if let Some(file) = picture
        && (path == "/" || path == "/__litbg_picture.html")
    {
        return respond(StatusCode::OK, "text/html; charset=utf-8", picture_page(file).into_bytes());
    }
    match resolve(root, path).and_then(|p| std::fs::read(&p).ok().map(|b| (p, b))) {
        Some((p, bytes)) => respond(StatusCode::OK, mime(&p), bytes),
        None => respond(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec()),
    }
}

fn data_dir() -> PathBuf {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    if cfg!(target_os = "linux") {
        let cache = var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")));
        return cache.unwrap_or_else(std::env::temp_dir).join("litbg").join("webview");
    }
    var("LOCALAPPDATA").unwrap_or_else(std::env::temp_dir).join("LITbg").join("webview")
}

/// Passes on what the engine says. Its silence means that it is gone.
fn listen(say: impl Fn(Msg) -> bool + Send + 'static) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            let m = match line.trim() {
                "hide" => Msg::Hide,
                "show" => Msg::Show,
                "quit" => Msg::Quit,
                _ => continue,
            };
            if !say(m) {
                return;
            }
        }
        say(Msg::Quit);
    });
}

/// A web view that shows `source`, still without a window. `ready` is called when it has loaded.
fn page<'a>(context: &'a mut WebContext, source: &WebSource, ready: impl Fn() + 'static) -> WebViewBuilder<'a> {
    // Where wry serves files that a page may load from the folder of the wallpaper.
    let base = if cfg!(windows) { "http://litbg.localhost" } else { "litbg://localhost" };
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_transparent(false)
        .with_background_color((0, 0, 0, 255))
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, wry::PageLoadEvent::Finished) {
                ready();
            }
        });
    match source {
        WebSource::Url(u) => builder.with_url(u),
        WebSource::Page { root, entry } => {
            let root = root.clone();
            builder.with_custom_protocol("litbg".into(), move |_id, req| serve(&root, None, &req)).with_url(format!("{base}/{entry}"))
        }
        WebSource::Picture { root, file } => {
            let (root, file) = (root.clone(), file.clone());
            builder
                .with_custom_protocol("litbg".into(), move |_id, req| serve(&root, Some(&file), &req))
                .with_url(format!("{base}/__litbg_picture.html"))
        }
    }
}

fn main() {
    let mut src = None;
    let mut at = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--src" {
            src = args.next();
        } else if a == "--at" {
            at = args.next();
        }
    }
    let Some(src) = src else {
        eprintln!("usage: litbg-web --src <html file | folder | image | address>");
        std::process::exit(2);
    };
    let Some(source) = litbg_ipc::web_source(Path::new(&src)) else {
        eprintln!("litbg-web: cannot show {src}");
        std::process::exit(2);
    };

    #[cfg(target_os = "linux")]
    linux::run(&source, at.as_deref());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = at;
        run(&source);
    }
}

#[cfg(not(target_os = "linux"))]
fn run(source: &WebSource) {
    let event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    listen(move |m| proxy.send_event(m).is_ok());

    let builder = WindowBuilder::new()
        .with_title("LITbg web wallpaper")
        .with_decorations(false)
        .with_visible(false)
        .with_inner_size(tao::dpi::LogicalSize::new(640.0, 360.0));
    // No drop shadow: it is drawn as an invisible frame around the client area, which would leave
    // a few pixels of the old wallpaper showing at the screen edges.
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder.with_undecorated_shadow(false)
    };
    let window = builder.build(&event_loop).expect("window");

    let mut context = WebContext::new(Some(data_dir()));
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut builder = page(&mut context, source, || {
        // The engine keeps the old wallpaper on top until now.
        println!("READY");
        let _ = std::io::stdout().flush();
    });
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        builder = builder.with_additional_browser_args(
            "--mute-audio --disable-background-networking --disable-extensions --disable-sync \
             --disable-features=msEdgeShopping,msSmartScreenProtection,Translate,OptimizationHints \
             --renderer-process-limit=1 --disable-breakpad",
        );
    }
    let webview = match builder.build(&window) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("litbg-web: could not start the web view: {e}");
            std::process::exit(1);
        }
    };

    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        println!("HWND {}", window.hwnd());
        let _ = std::io::stdout().flush();
    }

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Msg::Hide) => {
                let _ = webview.set_visible(false);
            }
            Event::UserEvent(Msg::Show) => {
                let _ = webview.set_visible(true);
            }
            Event::UserEvent(Msg::Quit) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("litbg-web-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("index.html"), "<html></html>").unwrap();
        std::fs::write(root.join("sub").join("a b.js"), "1").unwrap();
        std::fs::write(root.parent().unwrap().join(format!("litbg-secret-{}.txt", std::process::id())), "secret").unwrap();
        root
    }

    #[test]
    fn serves_files_inside_the_folder_only() {
        let root = temp_root();
        assert!(resolve(&root, "/index.html").is_some());
        assert!(resolve(&root, "/sub/a%20b.js").is_some());
        assert!(resolve(&root, "/missing.html").is_none());
        // Climbing out of the folder, by any spelling, is refused.
        let secret = format!("litbg-secret-{}.txt", std::process::id());
        assert!(resolve(&root, &format!("/../{secret}")).is_none());
        assert!(resolve(&root, &format!("/%2e%2e/{secret}")).is_none());
        assert!(resolve(&root, &format!("/sub/../../{secret}")).is_none());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(std::env::temp_dir().join(secret));
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn picture_page_escapes_the_name() {
        assert!(!picture_page("a\"><script>.png").contains("\"><script>"));
    }
}
