//! Starting the engine when somebody signs in to a Linux desktop. (On Windows this is a registry
//! value, which the app and the engine set themselves.)

use std::path::{Path, PathBuf};

/// Where programs keep their settings on Linux.
pub fn config_dir() -> PathBuf {
    let home = || std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"));
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(home).unwrap_or_default()
}

/// The file that makes a Linux desktop start the engine when somebody signs in.
pub fn file() -> PathBuf {
    config_dir().join("autostart").join("litbg.desktop")
}

/// What is in that file, for the engine at `exe`.
fn entry(exe: &str) -> String {
    // The path is quoted, and these characters mean something even then.
    let mut path = String::new();
    for c in exe.chars() {
        match c {
            '"' | '`' | '$' => path.extend(['\\', '\\', c]),
            '\\' => path.push_str(r"\\\\"),
            '%' => path.push_str("%%"),
            c => path.push(c),
        }
    }
    format!("[Desktop Entry]\nType=Application\nName=LITbg\nComment=Live wallpaper\nExec=\"{path}\"\nNoDisplay=true\n")
}

/// Starts the engine at `exe` at every sign-in, or with `None` no longer starts one.
pub fn set(exe: Option<&Path>) -> Result<(), String> {
    let file = file();
    let done = match exe {
        Some(exe) => file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, entry(&exe.to_string_lossy()))),
        None => std::fs::remove_file(&file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
    };
    done.map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_the_path() {
        let line = |exe: &str| entry(exe).lines().find_map(|l| l.strip_prefix("Exec=").map(str::to_owned)).unwrap();
        assert_eq!(line("/home/me/my apps/litbg-engine"), r#""/home/me/my apps/litbg-engine""#);
        assert_eq!(line("/a$b/100%/e"), r#""/a\\$b/100%%/e""#);
    }
}
