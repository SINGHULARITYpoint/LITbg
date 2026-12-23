//! Decides which wallpaper every screen shows. It draws nothing and reads no clocks: the main loop
//! tells it the time, the theme, the running apps and which screens are hidden, so every rule can
//! be tested on any system.
//!
//! What a screen shows, most important first: a wallpaper you just picked, the first app rule whose
//! app is running, the schedule, the screen's playlist, the screen's plain wallpaper.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use litbg_ipc::{Playlist, Setup, Show, app_key, minute_of};

use crate::config::Config;
use crate::shared::MonitorInfo;

/// A rule stays in force this long after its app is gone, so restarting the app changes nothing.
const APP_GRACE: Duration = Duration::from_secs(5);
/// A playlist that was not in use for longer than this continues where it was.
const GAP: Duration = Duration::from_secs(5);

pub struct Input<'a> {
    /// Any clock that only moves forward.
    pub now: Duration,
    /// Local time in minutes after midnight.
    pub minute: u16,
    pub dark: bool,
    /// Running programs, as `app_key` gives them.
    pub apps: &'a [String],
    /// Screens nobody can see right now. Automatic changes wait for them.
    pub hidden: &'a [String],
    pub monitors: &'a [MonitorInfo],
    /// Whether this system can show the file and it is there.
    pub usable: &'a dyn Fn(&Path) -> bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Output {
    /// (device name, wallpaper)
    pub plan: Vec<(String, PathBuf)>,
    /// The app rule in force asks for a pause.
    pub pause: bool,
}

/// Who is in charge of a screen.
#[derive(Clone, Debug, PartialEq)]
enum Layer {
    /// App rule, by app.
    Rule(String),
    /// Schedule, by what the user reads: "since 19:00", "dark theme".
    Schedule(String),
    Plain,
}

/// A playlist runs once per place it was started for: `*` keeps all screens together.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RunKey {
    monitor: String,
    playlist: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Content {
    Path(PathBuf),
    Playlist(RunKey),
}

type Top = (Layer, Content);

/// Where a running playlist is.
#[derive(Clone, Default)]
struct Run {
    /// The playlist's items and order as they were when `order` was made.
    items: Vec<PathBuf>,
    shuffle: bool,
    /// Indexes into `items`: played so far, current, and (shuffled) planned.
    order: Vec<usize>,
    pos: usize,
    current: Option<PathBuf>,
    changed_at: Duration,
    last_used: Duration,
}

impl Run {
    /// Picks up edits to the playlist. The current item stays if it is still in there.
    fn sync(&mut self, list: &Playlist, rng: &mut Rng) {
        if self.items == list.items && self.shuffle == list.shuffle {
            return;
        }
        self.items = list.items.clone();
        self.shuffle = list.shuffle;
        self.order.clear();
        self.pos = 0;
        let at = self.current.as_ref().and_then(|c| self.items.iter().position(|i| i == c));
        match at {
            Some(i) if self.shuffle => {
                self.order = vec![i];
                let rest = rng.shuffled(self.items.len()).into_iter().filter(|o| *o != i);
                self.order.extend(rest);
            }
            Some(i) => {
                self.order = (0..self.items.len()).collect();
                self.pos = i;
            }
            None => {
                self.current = None;
                self.order = if self.shuffle { rng.shuffled(self.items.len()) } else { (0..self.items.len()).collect() };
            }
        }
    }

    /// Moves to the next or previous item that can be shown. Stays put if there is no other.
    fn step(&mut self, forward: bool, usable: &dyn Fn(&Path) -> bool, now: Duration, rng: &mut Rng) {
        (self.changed_at, self.last_used) = (now, now);
        let n = self.items.len();
        let mut pos = self.pos;
        // Twice around: a new shuffled round can start with items that can't be shown.
        for i in 0..n * 2 {
            let starting = i == 0 && self.current.is_none();
            if !starting {
                match (forward, self.shuffle) {
                    (true, false) => pos = (pos + 1) % n,
                    (false, false) => pos = (pos + n - 1) % n,
                    (true, true) => {
                        pos += 1;
                        if pos == self.order.len() {
                            let mut round = rng.shuffled(n);
                            if n > 1 && round.first() == self.order.last() {
                                round.swap(0, n - 1);
                            }
                            self.order.extend(round);
                        }
                    }
                    (false, true) if pos == 0 => return,
                    (false, true) => pos -= 1,
                }
            }
            let item = &self.items[self.order[pos]];
            if usable(item) && self.current.as_ref() != Some(item) {
                self.current = Some(item.clone());
                self.pos = pos;
                break;
            }
        }
        // Remember a few rounds for "previous", not all of them.
        if self.shuffle && self.pos > n * 3 {
            self.order.drain(..n);
            self.pos -= n;
        }
    }
}

/// Small random numbers for shuffling (splitmix64); nothing here needs to be unpredictable.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn shuffled(&mut self, n: usize) -> Vec<usize> {
        let mut v: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            v.swap(i, (self.next() % (i as u64 + 1)) as usize);
        }
        v
    }
}

/// A wallpaper or a playlist that the user chose by hand.
struct Pick {
    content: Content,
    /// What was in charge when the pick was made; `None` until the next tick. A pick ends when
    /// something else takes charge.
    over: Option<Top>,
}

impl Pick {
    /// Whether the pick goes on, now that `top` is in charge.
    fn goes_on(&mut self, top: Option<&Top>) -> bool {
        let Some(top) = top else { return false };
        // By now the pick is also what the screen shows without schedules and rules.
        let is_plain = matches!((&self.content, top), (Content::Playlist(_), (Layer::Plain, _)) | (_, (Layer::Plain, Content::Path(_))));
        let same = match &self.over {
            None => true,
            Some((Layer::Plain, _)) => top.0 == Layer::Plain,
            Some(over) => over == top,
        };
        self.over = Some(top.clone());
        same && !is_plain
    }
}

struct Shown {
    path: PathBuf,
    why: String,
}

pub struct Director {
    rng: Rng,
    runs: HashMap<RunKey, Run>,
    picks: HashMap<String, Pick>,
    /// What is in charge of each screen, below a pick.
    tops: HashMap<String, Top>,
    shown: HashMap<String, Shown>,
    /// When each rule's app was last seen running.
    app_seen: HashMap<String, Duration>,
    failed: HashSet<PathBuf>,
    /// Something was changed by hand: apply it to hidden screens too.
    fresh: bool,
}

fn setup_content(setup: &Setup, device: &str) -> Option<Content> {
    let show = setup.show_for(device)?;
    match (&show.path, &show.playlist) {
        (Some(p), _) => Some(Content::Path(p.clone())),
        (None, Some(l)) => Some(Content::Playlist(RunKey { monitor: show.monitor.clone(), playlist: l.clone() })),
        (None, None) => None,
    }
}

/// The setup the schedule asks for now, and why.
fn scheduled(cfg: &Config, input: &Input) -> Option<(String, String)> {
    let s = &cfg.auto.schedule;
    match s.mode.as_str() {
        "times" => {
            let started = s.slots.iter().filter(|x| minute_of(&x.at).is_some_and(|m| m <= input.minute));
            // Before the first slot of the day, last evening's slot is still on.
            let slot = started.max_by_key(|x| minute_of(&x.at)).or_else(|| s.slots.iter().max_by_key(|x| minute_of(&x.at)))?;
            Some((slot.setup.clone(), format!("since {}", slot.at)))
        }
        "system" if input.dark => Some((s.dark.clone(), "dark theme".into())),
        "system" => Some((s.light.clone(), "light theme".into())),
        _ => None,
    }
}

impl Director {
    pub fn new(seed: u64) -> Self {
        Self {
            rng: Rng(seed),
            runs: HashMap::new(),
            picks: HashMap::new(),
            tops: HashMap::new(),
            shown: HashMap::new(),
            app_seen: HashMap::new(),
            failed: HashSet::new(),
            fresh: true,
        }
    }

    /// The first rule whose app is running, or was a moment ago. Rules whose setup was deleted don't count.
    fn rule<'a>(&mut self, cfg: &'a Config, input: &Input) -> Option<&'a litbg_ipc::Rule> {
        for r in &cfg.auto.rules {
            let key = app_key(&r.app);
            if input.apps.contains(&key) {
                self.app_seen.insert(key, input.now);
            }
        }
        self.app_seen.retain(|_, seen| input.now.saturating_sub(*seen) <= APP_GRACE);
        let works = |r: &litbg_ipc::Rule| r.pause || r.setup.as_ref().is_some_and(|s| cfg.auto.setup(s).is_some());
        cfg.auto.rules.iter().find(|r| works(r) && self.app_seen.contains_key(&app_key(&r.app)))
    }

    /// Makes sure a playlist is on an item that can be shown. False if it has none.
    fn ready(&mut self, key: &RunKey, cfg: &Config, input: &Input) -> bool {
        let Some(list) = cfg.auto.playlist(&key.playlist) else { return false };
        let usable = |p: &Path| (input.usable)(p) && !self.failed.contains(p);
        if !self.runs.contains_key(key) {
            // The same playlist may have been running for other screens, or under another name: go
            // on from there.
            let renamed = |k: &RunKey, r: &Run| r.items == list.items && cfg.auto.playlist(&k.playlist).is_none();
            let same = self.runs.iter().filter(|(k, r)| k.playlist == key.playlist || renamed(k, r)).map(|(_, r)| r).max_by_key(|r| r.last_used);
            let run = same.cloned().unwrap_or_else(|| Run { last_used: input.now, ..Default::default() });
            self.runs.insert(key.clone(), run);
        }
        let Some(run) = self.runs.get_mut(key) else { return false };
        run.sync(list, &mut self.rng);
        let good = |run: &Run| run.current.as_ref().is_some_and(|c| usable(c));
        if !good(run) {
            run.step(true, &usable, input.now, &mut self.rng);
            if !good(run) {
                run.current = None;
            }
        }
        run.current.is_some()
    }

    /// What is in charge of a screen: the most important layer that has something to show.
    fn top(&mut self, cfg: &Config, input: &Input, rule: Option<&litbg_ipc::Rule>, device: &str) -> Option<Top> {
        let mut layers: Vec<Top> = Vec::new();
        if let Some(r) = rule
            && let Some(c) = r.setup.as_ref().and_then(|s| cfg.auto.setup(s)).and_then(|s| setup_content(s, device))
        {
            layers.push((Layer::Rule(r.app.clone()), c));
        }
        if let Some((name, why)) = scheduled(cfg, input)
            && let Some(c) = cfg.auto.setup(&name).and_then(|s| setup_content(s, device))
        {
            layers.push((Layer::Schedule(why), c));
        }
        if let Some(u) = cfg.auto.playing_on(device) {
            let key = RunKey { monitor: u.monitor.clone(), playlist: u.playlist.clone() };
            layers.push((Layer::Plain, Content::Playlist(key)));
        }
        if let Some(p) = cfg.video_for(device) {
            layers.push((Layer::Plain, Content::Path(p.to_path_buf())));
        }
        layers.into_iter().find(|(_, content)| match content {
            Content::Playlist(key) => self.ready(key, cfg, input),
            Content::Path(p) => {
                let on_screen = self.shown.get(device).is_some_and(|s| &s.path == p);
                !self.failed.contains(p) && (on_screen || (input.usable)(p))
            }
        })
    }

    /// Decides what every screen shows. Call it a few times a second, and after every change.
    pub fn tick(&mut self, cfg: &Config, input: &Input) -> Output {
        let rule = self.rule(cfg, input);
        self.tops.clear();
        for m in input.monitors {
            if let Some(top) = self.top(cfg, input, rule, &m.device) {
                self.tops.insert(m.device.clone(), top);
            }
        }

        // The pick of a screen that is gone for the moment waits for it.
        let there = |device: &String| input.monitors.iter().any(|m| m.device == *device);
        let mut picks = std::mem::take(&mut self.picks);
        picks.retain(|device, pick| {
            !there(device)
                || (pick.goes_on(self.tops.get(device))
                    && match &pick.content {
                        Content::Playlist(key) => self.ready(key, cfg, input),
                        Content::Path(_) => true,
                    })
        });
        self.picks = picks;

        // Run the timers of the playlists that are on a screen.
        let mut on: HashMap<&RunKey, bool> = HashMap::new();
        for m in input.monitors {
            if let Some((_, Content::Playlist(key))) = self.in_charge(&m.device) {
                *on.entry(key).or_default() |= !input.hidden.contains(&m.device);
            }
        }
        let on: Vec<(RunKey, bool)> = on.into_iter().map(|(k, v)| (k.clone(), v)).collect();
        for (key, visible) in on {
            let (Some(run), Some(list)) = (self.runs.get_mut(&key), cfg.auto.playlist(&key.playlist)) else { continue };
            let gap = input.now.saturating_sub(run.last_used);
            if gap > GAP {
                run.changed_at += gap;
            }
            run.last_used = input.now;
            if visible && input.now.saturating_sub(run.changed_at) >= Duration::from_secs(list.every_secs) {
                let failed = &self.failed;
                run.step(true, &|p| (input.usable)(p) && !failed.contains(p), input.now, &mut self.rng);
            }
        }

        let mut shown = HashMap::new();
        for m in input.monitors {
            let waits = !self.fresh && input.hidden.contains(&m.device);
            if waits && let Some(s) = self.shown.remove(&m.device) {
                shown.insert(m.device.clone(), s);
                continue;
            }
            let Some((why, content)) = self.in_charge(&m.device) else { continue };
            let Some(path) = self.path_of(content) else { continue };
            shown.insert(m.device.clone(), Shown { path, why: describe(why, content) });
        }
        self.runs.retain(|k, _| cfg.auto.playlist(&k.playlist).is_some());
        self.shown = shown;
        self.fresh = false;

        Output {
            plan: input.monitors.iter().filter_map(|m| Some((m.device.clone(), self.shown.get(&m.device)?.path.clone()))).collect(),
            pause: rule.is_some_and(|r| r.pause),
        }
    }

    /// What the screens show, as of the last tick.
    pub fn plan(&self) -> Vec<(String, PathBuf)> {
        let mut plan: Vec<_> = self.shown.iter().map(|(d, s)| (d.clone(), s.path.clone())).collect();
        plan.sort();
        plan
    }

    /// What a screen gets, and why in words: the user's pick, or else its most important layer.
    fn in_charge(&self, device: &str) -> Option<(String, &Content)> {
        if let Some(p) = self.picks.get(device) {
            return Some(("picked by you".into(), &p.content));
        }
        let (layer, content) = self.tops.get(device)?;
        let why = match layer {
            Layer::Rule(app) => format!("while {app} runs"),
            Layer::Schedule(why) => why.clone(),
            Layer::Plain => String::new(),
        };
        Some((why, content))
    }

    fn path_of(&self, content: &Content) -> Option<PathBuf> {
        match content {
            Content::Path(p) => Some(p.clone()),
            Content::Playlist(key) => self.runs.get(key)?.current.clone(),
        }
    }

    /// Next or previous on some screens. A playlist moves on; on anything else this walks through
    /// the library. Returns the wallpapers picked that way, which the caller saves.
    pub fn step(&mut self, cfg: &Config, input: &Input, devices: &[String], forward: bool, library: &[PathBuf]) -> Vec<(String, PathBuf)> {
        self.tick(cfg, input);
        let mut stepped: Vec<RunKey> = Vec::new();
        let mut picks = Vec::new();
        for device in devices {
            let picked = self.picks.get(device).map(|p| p.content.clone());
            let playlist = match (picked, self.tops.get(device)) {
                (Some(Content::Playlist(key)), _) => Some(key),
                (_, Some((_, Content::Playlist(key)))) => {
                    self.picks.remove(device);
                    Some(key.clone())
                }
                _ => None,
            };
            if let Some(key) = playlist {
                if !stepped.contains(&key) && let Some(run) = self.runs.get_mut(&key) {
                    let failed = &self.failed;
                    run.step(forward, &|p| (input.usable)(p) && !failed.contains(p), input.now, &mut self.rng);
                    stepped.push(key);
                }
                continue;
            }
            let current = self.shown.get(device).map(|s| &s.path);
            let n = library.len();
            let at = library.iter().position(|p| Some(p) == current);
            let next = (1..=n)
                .map(|i| match (at, forward) {
                    (Some(at), true) => (at + i) % n,
                    (Some(at), false) => (at + n - i) % n,
                    (None, true) => i - 1,
                    (None, false) => n - i,
                })
                .map(|i| &library[i])
                .find(|p| Some(*p) != current && (input.usable)(p) && !self.failed.contains(*p));
            if let Some(p) = next {
                picks.push((device.clone(), p.clone()));
            }
        }
        for (device, path) in &picks {
            self.pick(std::slice::from_ref(device), path);
        }
        self.fresh = true;
        picks
    }

    /// The user chose a wallpaper. The caller also saves it as the plain wallpaper.
    pub fn pick(&mut self, devices: &[String], path: &Path) {
        self.failed.remove(path);
        for d in devices {
            self.picks.insert(d.clone(), Pick { content: Content::Path(path.to_path_buf()), over: None });
        }
        self.fresh = true;
    }

    /// The user started a playlist, on one screen or on all (`monitor` = `*`). The caller also
    /// saves that.
    pub fn pick_playlist(&mut self, devices: &[String], monitor: &str, playlist: &str) {
        let key = RunKey { monitor: monitor.into(), playlist: playlist.into() };
        for d in devices {
            self.picks.insert(d.clone(), Pick { content: Content::Playlist(key.clone()), over: None });
        }
        self.fresh = true;
    }

    /// Ends the picks on some screens, for example because the wallpaper was removed there.
    pub fn release(&mut self, devices: &[String]) {
        self.picks.retain(|d, _| !devices.contains(d));
        self.fresh = true;
    }

    /// The wallpaper can't be played: leave it out from now on.
    pub fn failed(&mut self, path: &Path) {
        self.failed.insert(path.to_path_buf());
        self.picks.retain(|_, p| !matches!(&p.content, Content::Path(c) if c == path));
        self.fresh = true;
    }

    /// The settings or the screens changed: wallpapers that failed get another chance, and hidden
    /// screens show the result too.
    pub fn forgive(&mut self) {
        self.failed.clear();
        self.fresh = true;
    }

    /// Why a screen shows what it shows, in words. Empty for a plain wallpaper.
    pub fn why(&self, device: &str) -> String {
        self.shown.get(device).map(|s| s.why.clone()).unwrap_or_default()
    }

    /// What is on the screens now, as the content of a setup.
    pub fn snapshot(&self, monitors: &[MonitorInfo]) -> Vec<Show> {
        let show = |m: &MonitorInfo| {
            let (path, playlist) = match self.in_charge(&m.device)?.1 {
                Content::Path(p) => (Some(p.clone()), None),
                Content::Playlist(key) => (None, Some(key.playlist.clone())),
            };
            Some(Show { monitor: m.device.clone(), path, playlist })
        };
        let mut shows: Vec<Show> = monitors.iter().filter_map(show).collect();
        let same = |s: &Show| s.path == shows[0].path && s.playlist == shows[0].playlist;
        if shows.len() == monitors.len() && shows.iter().all(same) && !shows.is_empty() {
            shows.truncate(1);
            shows[0].monitor = "*".into();
        }
        shows
    }
}

fn describe(mut words: String, content: &Content) -> String {
    if let Content::Playlist(key) = content {
        if !words.is_empty() {
            words.push_str(", ");
        }
        words.push_str(&format!("playlist {}", key.playlist));
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use litbg_ipc::{PlaylistUse, Rule, Schedule, Slot};
    use crate::config::Assignment;

    /// A little world to put the director in.
    struct World {
        d: Director,
        cfg: Config,
        now: u64,
        minute: u16,
        dark: bool,
        apps: Vec<String>,
        hidden: Vec<String>,
        monitors: Vec<MonitorInfo>,
        missing: Vec<&'static str>,
    }

    impl World {
        fn new(screens: &[&str]) -> Self {
            let monitors = screens.iter().map(|s| MonitorInfo { device: s.to_string(), width: 1, height: 1, primary: false }).collect();
            Self {
                d: Director::new(7),
                cfg: Config::default(),
                now: 1000,
                minute: 12 * 60,
                dark: false,
                apps: Vec::new(),
                hidden: Vec::new(),
                monitors,
                missing: Vec::new(),
            }
        }
        fn plain(mut self, path: &str) -> Self {
            self.cfg.wallpapers = vec![Assignment { monitor: "*".into(), path: path.into() }];
            self
        }
        /// Runs a playlist of `items`, 60 s each, on `monitor`.
        fn list(mut self, monitor: &str, items: &str, shuffle: bool) -> Self {
            let name = format!("list{}", self.cfg.auto.playlists.len());
            let items = items.split(' ').map(PathBuf::from).collect();
            self.cfg.auto.playlists.push(Playlist { name: name.clone(), items, every_secs: 60, shuffle });
            self.cfg.auto.playing.push(PlaylistUse { monitor: monitor.into(), playlist: name });
            self
        }
        fn setup(mut self, name: &str, path: &str) -> Self {
            let show = Show { monitor: "*".into(), path: Some(path.into()), playlist: None };
            self.cfg.auto.setups.push(Setup { name: name.into(), shows: vec![show] });
            self
        }
        fn rule(mut self, app: &str, setup: &str) -> Self {
            self.cfg.auto.rules.push(Rule { app: app.into(), setup: Some(setup.into()), pause: false });
            self
        }
        fn times(mut self, slots: &[(&str, &str)]) -> Self {
            let slots = slots.iter().map(|(at, s)| Slot { at: at.to_string(), setup: s.to_string() }).collect();
            self.cfg.auto.schedule = Schedule { mode: "times".into(), slots, ..Default::default() };
            self
        }
        fn with<R>(&mut self, f: impl FnOnce(&mut Director, &Config, &Input) -> R) -> R {
            let missing = &self.missing;
            let usable = |p: &Path| !missing.iter().any(|m| Path::new(m) == p);
            let input = Input {
                now: Duration::from_secs(self.now),
                minute: self.minute,
                dark: self.dark,
                apps: &self.apps,
                hidden: &self.hidden,
                monitors: &self.monitors,
                usable: &usable,
            };
            f(&mut self.d, &self.cfg, &input)
        }
        fn out(&mut self) -> Output {
            self.with(|d, c, i| d.tick(c, i))
        }
        /// What every screen shows now, separated by spaces.
        fn see(&mut self) -> String {
            self.out().plan.iter().map(|(_, p)| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
        }
        /// Lets time pass with the engine running, one tick a second.
        fn wait(&mut self, secs: u64) -> String {
            for _ in 0..secs {
                self.now += 1;
                self.out();
            }
            self.see()
        }
        fn step(&mut self, devices: &[&str], forward: bool, library: &[&str]) -> Vec<(String, PathBuf)> {
            let devices: Vec<String> = devices.iter().map(|d| d.to_string()).collect();
            let library: Vec<PathBuf> = library.iter().map(PathBuf::from).collect();
            self.with(|d, c, i| d.step(c, i, &devices, forward, &library))
        }
        fn pick(&mut self, path: &str) {
            let devices: Vec<String> = self.monitors.iter().map(|m| m.device.clone()).collect();
            self.d.pick(&devices, Path::new(path));
        }
    }

    #[test]
    fn nothing_set_up_means_the_plain_wallpaper() {
        let mut w = World::new(&["A", "B"]).plain("plain");
        assert_eq!(w.see(), "plain plain");
        w.cfg.wallpapers.clear();
        w.d.forgive();
        assert_eq!(w.see(), "");
    }

    #[test]
    fn pick_beats_rule_beats_schedule_beats_playlist_beats_plain() {
        let mut w = World::new(&["A"]).plain("plain");
        assert_eq!(w.see(), "plain");
        w = w.list("*", "list", false);
        assert_eq!(w.see(), "list");
        w = w.setup("noon", "scheduled").times(&[("12:00", "noon")]);
        assert_eq!(w.see(), "scheduled");
        w = w.setup("work", "ruled").rule("blender.exe", "work");
        assert_eq!(w.see(), "scheduled");
        w.apps = vec!["blender".into()];
        assert_eq!(w.see(), "ruled");
        w.pick("picked");
        assert_eq!(w.see(), "picked");
        assert_eq!(w.wait(600), "picked");
    }

    #[test]
    fn a_playlist_changes_on_its_timer_and_starts_over() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        assert_eq!(w.see(), "a");
        assert_eq!(w.wait(59), "a");
        assert_eq!(w.wait(1), "b");
        assert_eq!(w.wait(60), "c");
        assert_eq!(w.wait(60), "a");
    }

    #[test]
    fn shuffle_plays_everything_once_before_repeating() {
        let mut w = World::new(&["A"]).list("*", "a b c d e", true);
        let mut seen = vec![w.see()];
        for _ in 0..49 {
            seen.push(w.wait(60));
        }
        for round in seen.chunks(5) {
            let mut r = round.to_vec();
            r.sort();
            assert_eq!(r, ["a", "b", "c", "d", "e"]);
        }
        assert!(seen.windows(2).all(|p| p[0] != p[1]), "the same one twice in a row: {seen:?}");
        assert!(seen.chunks(5).any(|r| r != &seen[..5]), "every round has the same order");
    }

    #[test]
    fn previous_goes_back_the_way_it_came() {
        for shuffle in [false, true] {
            let mut w = World::new(&["A"]).list("*", "a b c d", shuffle);
            let first = w.see();
            let second = w.wait(60);
            let third = w.wait(60);
            assert!(first != second && second != third);
            w.step(&["A"], false, &[]);
            assert_eq!(w.see(), second);
            w.step(&["A"], false, &[]);
            assert_eq!(w.see(), first);
            w.step(&["A"], true, &[]);
            w.step(&["A"], true, &[]);
            assert_eq!(w.see(), third);
        }
    }

    #[test]
    fn next_restarts_the_timer() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.wait(50);
        w.step(&["A"], true, &[]);
        assert_eq!(w.wait(59), "b");
        assert_eq!(w.wait(1), "c");
    }

    #[test]
    fn screens_on_the_same_playlist_change_together() {
        let mut w = World::new(&["A", "B"]).list("*", "a b c", true);
        for _ in 0..10 {
            let s = w.wait(60);
            let (a, b) = s.split_once(' ').unwrap();
            assert_eq!(a, b);
        }
        let before = w.see();
        w.step(&["A", "B"], true, &[]);
        w.step(&["A", "B"], false, &[]);
        assert_eq!(w.see(), before);
    }

    #[test]
    fn stopping_a_shared_playlist_on_one_screen_does_not_restart_it_on_the_other() {
        let mut w = World::new(&["A", "B"]).plain("plain").list("*", "a b c", false);
        w.see();
        assert_eq!(w.wait(90), "b b");
        w.cfg.auto.playing[0].monitor = "B".into();
        assert_eq!(w.see(), "plain b");
        assert_eq!(w.wait(30), "plain c");
    }

    #[test]
    fn screens_can_have_their_own_playlists() {
        let mut w = World::new(&["A", "B"]).plain("plain").list("B", "x y", false);
        assert_eq!(w.see(), "plain x");
        assert_eq!(w.wait(60), "plain y");
        w.step(&["B"], true, &[]);
        assert_eq!(w.see(), "plain x");
    }

    #[test]
    fn missing_files_are_skipped() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.missing = vec!["b"];
        w.see();
        assert_eq!(w.wait(60), "c");
        w.missing = vec!["a", "c"];
        assert_eq!(w.wait(60), "b");
    }

    #[test]
    fn a_playlist_with_no_files_left_shows_the_plain_wallpaper() {
        let mut w = World::new(&["A"]).plain("plain").list("*", "a b", false);
        w.missing = vec!["a", "b"];
        assert_eq!(w.see(), "plain");
        w.missing.clear();
        assert_eq!(w.see(), "a");
    }

    #[test]
    fn a_video_that_does_not_play_is_skipped_until_forgiven() {
        let mut w = World::new(&["A"]).plain("plain").list("*", "a b", false);
        w.see();
        w.d.failed(Path::new("a"));
        assert_eq!(w.see(), "b");
        assert_eq!(w.wait(200), "b");
        w.d.failed(Path::new("b"));
        assert_eq!(w.see(), "plain");
        w.d.forgive();
        assert_ne!(w.see(), "plain");
    }

    #[test]
    fn editing_a_playlist_keeps_the_current_item() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.wait(60);
        w.cfg.auto.playlists[0].items = ["c", "b", "x"].map(PathBuf::from).to_vec();
        assert_eq!(w.see(), "b");
        assert_eq!(w.wait(60), "x");
        w.cfg.auto.playlists[0].items = vec!["new".into()];
        assert_eq!(w.see(), "new");
    }

    #[test]
    fn the_schedule_runs_across_midnight() {
        let mut w = World::new(&["A"]).setup("day", "sun").setup("night", "moon").times(&[("07:00", "day"), ("19:00", "night")]);
        for (minute, want) in [(6 * 60 + 59, "moon"), (7 * 60, "sun"), (18 * 60 + 59, "sun"), (19 * 60, "moon"), (0, "moon")] {
            w.minute = minute;
            assert_eq!(w.see(), want, "minute {minute}");
        }
    }

    #[test]
    fn setting_the_clock_back_goes_back_in_the_schedule() {
        let mut w = World::new(&["A"]).setup("day", "sun").setup("night", "moon").times(&[("07:00", "day"), ("19:00", "night")]);
        w.minute = 19 * 60 + 5;
        assert_eq!(w.see(), "moon");
        w.minute = 18 * 60 + 5;
        assert_eq!(w.see(), "sun");
    }

    #[test]
    fn follows_the_system_theme() {
        let mut w = World::new(&["A"]).plain("plain").setup("day", "sun").setup("night", "moon");
        w.cfg.auto.schedule = Schedule { mode: "system".into(), light: "day".into(), dark: "night".into(), ..Default::default() };
        assert_eq!(w.see(), "sun");
        w.dark = true;
        assert_eq!(w.see(), "moon");
        w.cfg.auto.schedule.dark.clear();
        assert_eq!(w.see(), "plain");
    }

    #[test]
    fn hidden_screens_wait() {
        let mut w = World::new(&["A", "B"]).list("A", "a b c", false).setup("day", "sun").setup("night", "moon");
        assert_eq!(w.see(), "a");
        w.hidden = vec!["A".into()];
        assert_eq!(w.wait(300), "a");
        w.hidden.clear();
        assert_eq!(w.see(), "b");
        assert_eq!(w.wait(59), "b");
        w = w.times(&[("07:00", "day")]);
        w.hidden = vec!["A".into()];
        assert_eq!(w.see(), "b sun");
        w.hidden.clear();
        assert_eq!(w.see(), "sun sun");
    }

    #[test]
    fn a_pick_or_next_does_not_wait_for_a_hidden_screen() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.hidden = vec!["A".into()];
        w.step(&["A"], true, &[]);
        assert_eq!(w.see(), "b");
        w.pick("picked");
        assert_eq!(w.see(), "picked");
    }

    #[test]
    fn after_a_long_sleep_at_most_one_change() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.wait(30);
        w.now += 8 * 3600;
        let woke = w.see();
        assert!(woke == "a" || woke == "b", "{woke}");
        assert_eq!(w.wait(29), woke);
    }

    #[test]
    fn restarting_an_app_quickly_changes_nothing() {
        let mut w = World::new(&["A"]).plain("plain").setup("work", "ruled").rule("Blender.exe", "work");
        w.apps = vec!["blender".into()];
        assert_eq!(w.see(), "ruled");
        w.apps.clear();
        assert_eq!(w.wait(4), "ruled");
        w.apps = vec!["blender".into()];
        assert_eq!(w.wait(4), "ruled");
        w.apps.clear();
        assert_eq!(w.wait(6), "plain");
    }

    #[test]
    fn after_a_rule_ends_the_playlist_continues_where_it_was() {
        let mut w = World::new(&["A"]).list("*", "a b c", false).setup("work", "ruled").rule("blender", "work");
        w.see();
        assert_eq!(w.wait(70), "b");
        w.apps = vec!["blender".into()];
        assert_eq!(w.wait(600), "ruled");
        w.apps.clear();
        assert_eq!(w.wait(10), "b");
        assert_eq!(w.wait(60), "c");
    }

    #[test]
    fn the_first_matching_rule_wins() {
        let mut w = World::new(&["A"]).setup("1", "one").setup("2", "two").rule("x", "1").rule("y", "2");
        w.apps = vec!["y".into(), "x".into()];
        assert_eq!(w.see(), "one");
        w.cfg.auto.rules.swap(0, 1);
        assert_eq!(w.see(), "two");
    }

    #[test]
    fn a_rule_can_pause() {
        let mut w = World::new(&["A"]).plain("plain");
        w.cfg.auto.rules = vec![Rule { app: "game.exe".into(), setup: None, pause: true }];
        assert!(!w.out().pause);
        w.apps = vec!["game".into()];
        let out = w.out();
        assert!(out.pause);
        assert_eq!(out.plan.len(), 1);
    }

    #[test]
    fn a_pick_lasts_until_the_schedule_changes() {
        let mut w = World::new(&["A"]).setup("day", "sun").setup("night", "moon").times(&[("07:00", "day"), ("19:00", "night")]);
        w.see();
        w.pick("picked");
        assert_eq!(w.wait(100), "picked");
        w.minute = 19 * 60;
        assert_eq!(w.see(), "moon");
        w.minute = 7 * 60;
        assert_eq!(w.see(), "sun");
    }

    #[test]
    fn next_on_a_playlist_drops_the_pick() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.pick("picked");
        assert_eq!(w.see(), "picked");
        assert!(w.step(&["A"], true, &["l1", "l2"]).is_empty());
        assert_eq!(w.see(), "b");
    }

    #[test]
    fn next_on_a_plain_wallpaper_walks_the_library() {
        let mut w = World::new(&["A", "B"]).plain("l2");
        w.see();
        w.missing = vec!["l3"];
        let lib = ["l1", "l2", "l3", "l4"];
        let picks = w.step(&["A"], true, &lib);
        assert_eq!(picks, [("A".to_string(), PathBuf::from("l4"))]);
        w.cfg.wallpapers.insert(0, Assignment { monitor: "A".into(), path: "l4".into() });
        assert_eq!(w.see(), "l4 l2");
        assert_eq!(w.step(&["A"], true, &lib)[0].1, PathBuf::from("l1"));
        w.cfg.wallpapers[0].path = "l1".into();
        w.see();
        assert_eq!(w.step(&["A"], false, &lib)[0].1, PathBuf::from("l4"));
        assert!(w.step(&["B"], true, &["l2"]).is_empty());
        assert!(w.step(&["B"], true, &[]).is_empty());
    }

    #[test]
    fn next_walks_on_from_a_pick_over_a_schedule() {
        let mut w = World::new(&["A"]).setup("day", "l1").times(&[("07:00", "day")]);
        w.see();
        for want in ["l2", "l3", "l1"] {
            w.step(&["A"], true, &["l1", "l2", "l3"]);
            assert_eq!(w.see(), want);
        }
    }

    #[test]
    fn a_deleted_setup_is_ignored() {
        let mut w = World::new(&["A"]).plain("plain").times(&[("07:00", "gone")]).rule("x", "gone too");
        w.apps = vec!["x".into()];
        assert_eq!(w.see(), "plain");
    }

    #[test]
    fn a_setup_can_leave_a_screen_alone_and_can_run_a_playlist() {
        let mut w = World::new(&["A", "B"]).plain("plain").list("nowhere", "a b", false);
        let show = Show { monitor: "B".into(), path: None, playlist: Some("list0".into()) };
        w.cfg.auto.setups.push(Setup { name: "s".into(), shows: vec![show] });
        w = w.times(&[("00:00", "s")]);
        assert_eq!(w.see(), "plain a");
        assert_eq!(w.wait(60), "plain b");
    }

    #[test]
    fn says_why() {
        let mut w = World::new(&["A"]).plain("plain").list("*", "a b", false).setup("work", "ruled").rule("Blender.exe", "work");
        w.see();
        assert_eq!(w.d.why("A"), "playlist list0");
        w.apps = vec!["blender".into()];
        w.see();
        assert_eq!(w.d.why("A"), "while Blender.exe runs");
        w.pick("picked");
        w.see();
        assert_eq!(w.d.why("A"), "picked by you");
        assert_eq!(w.d.why("nobody"), "");
    }

    #[test]
    fn what_is_on_screen_can_be_saved_as_a_setup() {
        let mut w = World::new(&["A", "B"]).plain("plain");
        w.see();
        let show = |m: &str, path: Option<&str>, list: Option<&str>| Show { monitor: m.into(), path: path.map(Into::into), playlist: list.map(Into::into) };
        assert_eq!(w.d.snapshot(&w.monitors), [show("*", Some("plain"), None)]);
        w = w.list("B", "a b", false);
        w.see();
        assert_eq!(w.d.snapshot(&w.monitors), [show("A", Some("plain"), None), show("B", None, Some("list0"))]);
        w.d.pick(&["B".into()], Path::new("picked"));
        w.see();
        assert_eq!(w.d.snapshot(&w.monitors)[1], show("B", Some("picked"), None));
    }

    #[test]
    fn a_screen_that_comes_back_shows_what_it_should() {
        let mut w = World::new(&["A", "B"]).plain("plain");
        w.see();
        let b = w.monitors.pop().unwrap();
        assert_eq!(w.see(), "plain");
        w.cfg.wallpapers[0].path = "new".into();
        w.hidden = vec!["B".into()];
        w.monitors.push(b);
        assert_eq!(w.see(), "new new");
    }

    #[test]
    fn next_after_a_long_pick_keeps_the_normal_timer() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        w.pick("picked");
        assert_eq!(w.wait(3600), "picked");
        w.step(&["A"], true, &[]);
        assert_eq!(w.wait(59), "b");
        assert_eq!(w.wait(2), "c");
    }

    #[test]
    fn a_pick_survives_its_screen_going_away_for_a_moment() {
        let mut w = World::new(&["A", "B"]).list("*", "a b c", false);
        w.see();
        w.pick("picked");
        w.see();
        let b = w.monitors.pop().unwrap();
        w.wait(5);
        w.monitors.push(b);
        assert_eq!(w.see(), "picked picked");
    }

    #[test]
    fn files_deleted_while_the_playlist_runs() {
        let mut w = World::new(&["A"]).plain("plain").list("*", "a b", false);
        assert_eq!(w.see(), "a");
        w.missing = vec!["a"];
        assert_eq!(w.see(), "b");
        w.missing = vec!["a", "b"];
        assert_eq!(w.see(), "plain");
        w.missing.clear();
        assert_eq!(w.see(), "b");
    }

    #[test]
    fn a_rule_with_a_deleted_setup_does_not_block_the_next_rule() {
        let mut w = World::new(&["A"]).plain("plain").setup("2", "two").rule("x", "gone").rule("y", "2");
        w.apps = vec!["x".into(), "y".into()];
        assert_eq!(w.see(), "two");
    }

    #[test]
    fn a_playlist_started_by_hand_goes_over_the_schedule() {
        let mut w = World::new(&["A"]).setup("day", "sun").setup("night", "moon").times(&[("07:00", "day"), ("19:00", "night")]).list("*", "a b c", false);
        assert_eq!(w.see(), "sun");
        w.d.pick_playlist(&["A".into()], "*", "list0");
        assert_eq!(w.see(), "a");
        assert_eq!(w.d.why("A"), "picked by you, playlist list0");
        assert_eq!(w.wait(60), "b");
        w.step(&["A"], true, &["l1"]);
        assert_eq!(w.see(), "c");
        assert_eq!(w.d.snapshot(&w.monitors)[0].playlist.as_deref(), Some("list0"));
        w.minute = 19 * 60;
        assert_eq!(w.see(), "moon");
    }

    #[test]
    fn renaming_a_running_playlist_keeps_its_place() {
        let mut w = World::new(&["A"]).list("*", "a b c", false);
        w.see();
        assert_eq!(w.wait(90), "b");
        w.cfg.auto.playlists[0].name = "new name".into();
        w.cfg.auto.playing[0].playlist = "new name".into();
        assert_eq!(w.see(), "b");
        assert_eq!(w.wait(30), "c");
    }
}
