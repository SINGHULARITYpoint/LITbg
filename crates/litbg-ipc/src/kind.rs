//! What a wallpaper is, decided from its path alone, so the engine, the app and the CLI agree.
//!
//! - **Video**: a video file, played by the GPU engine (about 14 MB of RAM).
//! - **Web**: an HTML file, a folder that contains `index.html`, a web address, or a `.url`
//!   shortcut. Drawn by the separate `litbg-web` helper (a web view: much more RAM, only while
//!   such a wallpaper is on screen).
//! - **Image**: a picture or GIF, also drawn by the helper.

use std::path::{Path, PathBuf};

pub const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv"];
pub const IMAGE_EXTS: &[&str] = &["gif", "png", "jpg", "jpeg", "webp", "bmp", "apng", "avif"];
pub const HTML_EXTS: &[&str] = &["html", "htm"];

/// File name of the web helper next to the engine.
pub const WEB_EXE: &str = if cfg!(windows) { "litbg-web.exe" } else { "litbg-web" };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Web,
    Image,
}

/// Where a web-view wallpaper comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebSource {
    /// A web address.
    Url(String),
    /// A page inside `root`; everything under `root` can be loaded by the page.
    Page { root: PathBuf, entry: String },
    /// A picture or GIF shown full screen.
    Picture { root: PathBuf, file: String },
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_url(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Reads the address out of a Windows `.url` shortcut.
fn url_from_shortcut(p: &Path) -> Option<String> {
    let text = std::fs::read_to_string(p).ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix("URL=")).map(|u| u.trim().to_string()).filter(|u| is_url(u))
}

/// The kind of wallpaper at `p`, or `None` when LITbg can't show it.
pub fn kind_of(p: &Path) -> Option<Kind> {
    if is_url(&p.to_string_lossy()) {
        return Some(Kind::Web);
    }
    if p.is_dir() {
        return p.join("index.html").is_file().then_some(Kind::Web);
    }
    let e = ext(p);
    match e.as_str() {
        x if VIDEO_EXTS.contains(&x) => Some(Kind::Video),
        x if HTML_EXTS.contains(&x) => Some(Kind::Web),
        x if IMAGE_EXTS.contains(&x) => Some(Kind::Image),
        "url" => url_from_shortcut(p).map(|_| Kind::Web),
        _ => None,
    }
}

/// A picture that never moves and that the engine can draw itself, without the web helper.
pub fn is_still(p: &Path) -> bool {
    if is_url(&p.to_string_lossy()) {
        return false;
    }
    match ext(p).as_str() {
        "jpg" | "jpeg" | "bmp" => true,
        "png" => !is_animated_png(p),
        _ => false,
    }
}

/// An animated PNG has an `acTL` chunk before its first `IDAT`.
fn is_animated_png(p: &Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    if let Ok(f) = std::fs::File::open(p) {
        let _ = f.take(64 * 1024).read_to_end(&mut head);
    }
    let find = |name: &[u8]| head.windows(4).position(|w| w == name);
    find(b"acTL").is_some_and(|a| find(b"IDAT").is_none_or(|d| a < d))
}

/// How the web helper should load `p` (only for `Kind::Web` and `Kind::Image`).
pub fn web_source(p: &Path) -> Option<WebSource> {
    let s = p.to_string_lossy();
    if is_url(&s) {
        return Some(WebSource::Url(s.trim().to_string()));
    }
    if p.is_dir() {
        return p.join("index.html").is_file().then(|| WebSource::Page { root: p.to_path_buf(), entry: "index.html".into() });
    }
    let name = p.file_name()?.to_string_lossy().into_owned();
    let root = p.parent()?.to_path_buf();
    match ext(p).as_str() {
        x if HTML_EXTS.contains(&x) => Some(WebSource::Page { root, entry: name }),
        x if IMAGE_EXTS.contains(&x) => Some(WebSource::Picture { root, file: name }),
        "url" => url_from_shortcut(p).map(WebSource::Url),
        _ => None,
    }
}

/// Short label for the app and the CLI: "video", "web page" or "picture".
pub fn label(k: Kind) -> &'static str {
    match k {
        Kind::Video => "video",
        Kind::Web => "web page",
        Kind::Image => "picture",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_on_the_web_is_not_a_picture_file() {
        assert!(!is_still(Path::new("https://example.com/webcam.jpg")));
        assert!(is_still(Path::new("webcam.jpg")));
    }

    #[test]
    fn kinds_by_extension_and_address() {
        assert_eq!(kind_of(Path::new("a.mp4")), Some(Kind::Video));
        assert_eq!(kind_of(Path::new("a.GIF")), Some(Kind::Image));
        assert_eq!(kind_of(Path::new("a.html")), Some(Kind::Web));
        assert_eq!(kind_of(Path::new("https://example.com/x")), Some(Kind::Web));
        assert_eq!(kind_of(Path::new("a.exe")), None);
    }

    #[test]
    fn web_sources() {
        assert_eq!(web_source(Path::new("https://example.com")), Some(WebSource::Url("https://example.com".into())));
        assert_eq!(
            web_source(Path::new("some/dir/page.htm")),
            Some(WebSource::Page { root: PathBuf::from("some/dir"), entry: "page.htm".into() })
        );
        assert_eq!(
            web_source(Path::new("pics/cat.png")),
            Some(WebSource::Picture { root: PathBuf::from("pics"), file: "cat.png".into() })
        );
        assert_eq!(web_source(Path::new("clip.mp4")), None);
    }

    #[test]
    fn shortcut_files_and_folders() {
        let dir = std::env::temp_dir().join(format!("litbg-kind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = dir.join("site.url");
        std::fs::write(&url, "[InternetShortcut]\r\nURL=https://example.org/\r\n").unwrap();
        assert_eq!(kind_of(&url), Some(Kind::Web));
        assert_eq!(web_source(&url), Some(WebSource::Url("https://example.org/".into())));
        assert_eq!(kind_of(&dir), None); // no index.html yet
        std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        assert_eq!(kind_of(&dir), Some(Kind::Web));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stills() {
        let dir = std::env::temp_dir().join(format!("litbg-still-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let head = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR.................";
        assert!(is_still(&file("a.png", &[&head[..], b"IDAT acTL"].concat())));
        assert!(!is_still(&file("moving.png", &[&head[..], b"acTL........IDAT"].concat())));
        assert!(is_still(&file("a.JPG", b"x")));
        assert!(is_still(&file("a.bmp", b"x")));
        for n in ["a.gif", "a.webp", "a.avif", "a.apng", "a.mp4"] {
            assert!(!is_still(&file(n, b"x")), "{n}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
