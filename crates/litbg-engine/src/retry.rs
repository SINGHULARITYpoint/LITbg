//! Wallpapers that would not start: try again a few times, a little apart, then give up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TRIES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(1);
/// Failures further apart than this have nothing to do with each other. Until then a start that
/// works proves nothing: some files open well and then break a moment later.
const APART: Duration = Duration::from_secs(60);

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
        if now.saturating_duration_since(*next) > APART {
            *count = 0;
        }
        *count += 1;
        *next = now + PAUSE;
        let last = *count >= TRIES;
        if last {
            self.0.remove(path);
        }
        last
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
    }

    #[test]
    fn failures_far_apart_are_not_added_up() {
        let (mut r, p, t) = (Retry::default(), Path::new("a"), Instant::now());
        for minutes in 0..10 {
            assert!(!r.failed(p, t + Duration::from_secs(minutes * 120)));
        }
    }
}
