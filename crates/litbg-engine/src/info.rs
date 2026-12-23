//! Collects what the taskbar clock shows, on threads of their own: PC stats every two seconds and
//! the weather every half hour. Neither runs unless it is switched on, and both rest while the PC
//! is locked or the screen is off.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use litbg_ipc::TaskbarExtras;
use litbg_stats::{Reader, Stats, Wants, lines};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use crate::state::{DISPLAY_OFF, LOCKED};
use crate::weather;

const STATS_EVERY: Duration = Duration::from_secs(2);
/// Numbers older than this are wrong rather than useful: a reading is stuck.
const STATS_STALE: Duration = Duration::from_secs(12);

/// A thread that keeps a value up to date until this is dropped. It is not waited for, because it
/// may be waiting for the network or another program.
struct Worker<T> {
    _stop: Sender<()>,
    value: Arc<Mutex<T>>,
}

impl<T: Default + Clone + Send + 'static> Worker<T> {
    fn start(name: &str, run: impl FnOnce(Receiver<()>, Arc<Mutex<T>>) + Send + 'static) -> Option<Self> {
        let (_stop, stopped) = mpsc::channel();
        let value = Arc::new(Mutex::new(T::default()));
        let theirs = value.clone();
        std::thread::Builder::new().name(name.into()).spawn(move || run(stopped, theirs)).ok()?;
        Some(Self { _stop, value })
    }

    fn get(&self) -> T {
        self.value.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

fn put<T>(value: &Mutex<T>, new: T) {
    *value.lock().unwrap_or_else(|p| p.into_inner()) = new;
}

fn stopped(stop: &Receiver<()>, wait: Duration) -> bool {
    !matches!(stop.recv_timeout(wait), Err(RecvTimeoutError::Timeout))
}

fn nobody_looks() -> bool {
    LOCKED.load(Ordering::SeqCst) || DISPLAY_OFF.load(Ordering::SeqCst)
}

#[derive(Clone, Default)]
struct Weather {
    text: Option<(String, Instant)>,
    place: String,
    problem: Option<String>,
}

type Reading = Option<(Stats, Instant)>;

#[derive(Default)]
pub struct Info {
    stats: Option<(Wants, Worker<Reading>)>,
    weather: Option<((String, bool), Worker<Weather>)>,
}

fn read_stats(wants: Wants, stop: Receiver<()>, out: Arc<Mutex<Reading>>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // for the current song
    }
    let mut reader = Reader::new();
    reader.read(&Wants { song: false, ..wants });
    while !stopped(&stop, STATS_EVERY) {
        if !nobody_looks() {
            let s = reader.read(&wants);
            put(&out, Some((s, Instant::now())));
        }
    }
}

fn watch_weather(city: String, fahrenheit: bool, stop: Receiver<()>, out: Arc<Mutex<Weather>>) {
    let mut now = Weather::default();
    let mut place = None;
    let mut due = Instant::now();
    let mut failures = 0;
    loop {
        if Instant::now() >= due && !nobody_looks() {
            let found = match &place {
                Some(p) => Ok(Some(p)),
                None => weather::get(weather::place_request(&city)).and_then(|a| weather::parse_place(&a, &city)).map(|p| {
                    place = p;
                    place.as_ref()
                }),
            };
            let result = match found {
                Ok(None) => {
                    now.problem = Some(format!("weather: no place called {city} was found"));
                    put(&out, now);
                    return; // asking again won't help
                }
                Ok(Some(p)) => {
                    now.place = p.name.clone();
                    weather::get(weather::weather_request(p, fahrenheit)).and_then(|a| weather::parse_weather(&a))
                }
                Err(e) => Err(e),
            };
            failures = if result.is_ok() { 0 } else { failures + 1 };
            due = Instant::now() + weather::wait_after(failures);
            now.problem = result.as_ref().err().map(|e| format!("weather: {e}"));
            if let Ok(text) = result {
                now.text = Some((text, Instant::now()));
            }
            put(&out, now.clone());
        }
        if stopped(&stop, Duration::from_secs(5)) {
            return;
        }
    }
}

impl Info {
    /// Starts and stops what the settings ask for. What did not change keeps running.
    pub fn apply(&mut self, on: bool, e: &TaskbarExtras) {
        let wants = Wants {
            cpu: e.shows("cpu"),
            memory: e.shows("memory"),
            gpu: e.shows("gpu"),
            network: e.shows("network"),
            battery: e.shows("battery"),
            song: e.shows("song"),
        };
        if !on || wants == Wants::default() {
            self.stats = None;
        } else if self.stats.as_ref().map(|(w, _)| *w) != Some(wants) {
            self.stats = Worker::start("stats", move |stop, out| read_stats(wants, stop, out)).map(|w| (wants, w));
        }
        let ask = (e.city.clone(), e.fahrenheit);
        if !on || e.city.is_empty() {
            self.weather = None;
        } else if self.weather.as_ref().map(|(a, _)| a) != Some(&ask) {
            let (city, fahrenheit) = ask.clone();
            self.weather = Worker::start("weather", move |stop, out| watch_weather(city, fahrenheit, stop, out)).map(|w| (ask, w));
        }
    }

    /// The words for next to the clock, right now.
    pub fn line(&self) -> String {
        let stats = self.stats.as_ref().and_then(|(_, w)| w.get()).filter(|(_, at)| at.elapsed() < STATS_STALE);
        let weather = self.weather().and_then(|w| w.text).filter(|(_, at)| at.elapsed() < weather::STALE);
        lines(&stats.map(|(s, _)| s).unwrap_or_default(), weather.as_ref().map(|(t, _)| t.as_str()))
    }

    fn weather(&self) -> Option<Weather> {
        self.weather.as_ref().map(|(_, w)| w.get())
    }

    pub fn place(&self) -> String {
        self.weather().map(|w| w.place).unwrap_or_default()
    }

    pub fn problem(&self) -> Option<String> {
        self.weather()?.problem
    }
}
