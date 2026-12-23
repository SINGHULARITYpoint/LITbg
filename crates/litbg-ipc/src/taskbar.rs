//! Settings of the smarter taskbar (Windows): hiding, the wallpaper's colour, and the line of
//! information next to the clock. Everything is off by default.

use serde::{Deserialize, Serialize};

/// What the taskbar clock can show besides the time, in the order it is shown.
pub const CLOCK_ITEMS: [&str; 6] = ["cpu", "memory", "gpu", "battery", "network", "song"];

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct TaskbarExtras {
    /// Hide the taskbar while a window is maximized, and only then.
    pub hide_when_maximized: bool,
    /// Tint the taskbar with the main colour of the wallpaper (with the acrylic and solid looks).
    pub match_wallpaper: bool,
    /// Which of `CLOCK_ITEMS` to show next to the clock.
    pub clock: Vec<String>,
    /// City for the weather next to the clock. Empty: no weather, and nothing is sent anywhere.
    pub city: String,
    pub fahrenheit: bool,
}

impl TaskbarExtras {
    /// Tidies the settings, or says what is wrong with them.
    pub fn check(&mut self) -> Result<(), String> {
        let asked: Vec<String> = self.clock.iter().map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty()).collect();
        self.clock = CLOCK_ITEMS.iter().filter(|c| asked.iter().any(|a| a == *c)).map(|c| c.to_string()).collect();
        self.city = self.city.trim().chars().take(100).collect();
        match asked.iter().find(|a| !CLOCK_ITEMS.contains(&a.as_str())) {
            Some(a) => Err(format!("the clock can't show {a} (it can show {})", CLOCK_ITEMS.join(", "))),
            None => Ok(()),
        }
    }

    pub fn shows(&self, item: &str) -> bool {
        self.clock.iter().any(|c| c == item)
    }

    /// Whether anything goes next to the clock.
    pub fn has_line(&self) -> bool {
        !self.clock.is_empty() || !self.city.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_off_until_asked_for() {
        let e: TaskbarExtras = serde_json::from_str("{}").unwrap();
        assert_eq!(e, TaskbarExtras::default());
        assert!(!e.has_line() && !e.hide_when_maximized && !e.match_wallpaper);
    }

    #[test]
    fn clock_items_are_sorted_and_deduplicated() {
        let mut e = TaskbarExtras { clock: ["Song", "cpu", " CPU ", ""].map(String::from).to_vec(), city: "  Paris ".into(), ..Default::default() };
        e.check().unwrap();
        assert_eq!(e.clock, ["cpu", "song"]);
        assert_eq!(e.city, "Paris");
        assert!(e.shows("song") && !e.shows("gpu"));
    }

    #[test]
    fn unknown_clock_items_are_refused_by_name() {
        let mut e = TaskbarExtras { clock: vec!["cpu".into(), "horoscope".into()], ..Default::default() };
        assert!(e.check().unwrap_err().contains("horoscope"));
        assert_eq!(e.clock, ["cpu"], "a hand-edited file keeps the items that are fine");
    }
}
