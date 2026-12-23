//! What is in the wallpaper library folder.

use std::path::{Path, PathBuf};

/// The wallpapers in `dir`, sorted by name. `name.jpg` next to `name.mp4`, `name/` or `name.url`
/// is that wallpaper's preview and is left out.
pub fn library_items(dir: &Path) -> Vec<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    let is_preview = |p: &PathBuf| {
        let jpg = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg"));
        jpg && entries.iter().any(|o| o != p && o.file_stem() == p.file_stem() && o.extension() != p.extension())
    };
    let mut items: Vec<PathBuf> = entries.iter().filter(|p| !is_preview(p) && crate::kind_of(p).is_some()).cloned().collect();
    items.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_and_without_previews() {
        let dir = std::env::temp_dir().join(format!("litbg-library-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.mp4", "b.jpg", "Alone.jpg", "c.txt", "a.mp4"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let names: Vec<_> = library_items(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.mp4", "Alone.jpg", "b.mp4"]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(library_items(&dir).is_empty());
    }
}
