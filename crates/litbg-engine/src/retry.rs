//! Wallpapers that would not start: try again a few times, a little apart, then give up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TRIES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Retry(HashMap<PathBuf, (u32, Instant)>);

impl Retry {
    /// Whether it is time to try `path` (again).
    pub fn may(&self, path: &Path, now: Instant) -> bool {
        self.0.get(path).is_none_or(|(_, next)| now >= *next)
    }

    /// Notes a failure. True when that was the last try; after that `path` starts from zero.
    pub fn failed(&mut self, path: &Path, now: Instant) -> bool {
        let (count, next) = self.0.entry(path.to_path_buf()).or_insert((0, now));
        *count += 1;
        *next = now + PAUSE;
        let last = *count >= TRIES;
        if last {
            self.0.remove(path);
        }
        last
    }

    pub fn worked(&mut self, path: &Path) {
        self.0.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_tries_a_second_apart() {
        let (mut r, p, t) = (Retry::default(), Path::new("a"), Instant::now());
        let after = |ms| t + Duration::from_millis(ms);
        assert!(r.may(p, t));
        assert!(!r.failed(p, t));
        assert!(!r.may(p, after(900)));
        assert!(r.may(Path::new("b"), t));
        assert!(r.may(p, after(1000)));
        assert!(!r.failed(p, after(1000)));
        assert!(r.failed(p, after(2000)));
        assert!(r.may(p, after(2000)));
        assert!(!r.failed(p, after(2000)));
        r.worked(p);
        assert!(r.may(p, after(2000)));
    }
}
