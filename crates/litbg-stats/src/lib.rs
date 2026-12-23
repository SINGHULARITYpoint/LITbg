//! PC stats, read only when asked for and only the ones asked for. Reading is Windows only for
//! now; elsewhere every value is `None`. Use a `Reader` on a thread of its own: the current song
//! comes from another program, which may take its time to answer.

use std::time::Instant;

#[cfg(windows)]
mod win;

/// What to read. Things that are off cost nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    pub cpu: bool,
    pub memory: bool,
    pub gpu: bool,
    pub network: bool,
    pub battery: bool,
    pub song: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Percent of all cores together.
    pub cpu: Option<u8>,
    /// Percent of memory in use.
    pub memory: Option<u8>,
    /// Percent of the busiest part of the busiest graphics card.
    pub gpu: Option<u8>,
    /// Bytes per second, down and up.
    pub network: Option<(u64, u64)>,
    pub battery: Option<Battery>,
    pub song: Option<Song>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Song {
    pub title: String,
    pub artist: String,
}

/// Turns ever-growing counters into what happened between two readings.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Meter<const N: usize> {
    last: Option<([u64; N], Instant)>,
}

impl<const N: usize> Meter<N> {
    /// The growth since the last reading and the seconds it took. Nothing the first time, or when
    /// a counter went back (a network adapter was unplugged).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn step(&mut self, now: [u64; N], at: Instant) -> Option<([u64; N], f64)> {
        let (before, then) = self.last.replace((now, at))?;
        let secs = at.saturating_duration_since(then).as_secs_f64();
        if secs <= 0.0 || (0..N).any(|i| now[i] < before[i]) {
            return None;
        }
        Some((std::array::from_fn(|i| now[i] - before[i]), secs))
    }
}

/// CPU load from the growth of the idle, kernel and user times (kernel time includes idle time).
#[cfg_attr(not(windows), allow(dead_code))]
fn cpu_percent([idle, kernel, user]: [u64; 3]) -> Option<u8> {
    let total = kernel + user;
    (total > 0).then(|| (100 * total.saturating_sub(idle) / total) as u8)
}

/// GPU load as Task Manager counts it: each engine's load is the sum over all programs, and the
/// busiest engine is the load of the card. Counter names look like
/// `pid_4120_luid_0x00000000_0x0000C6D5_phys_0_eng_3_engtype_VideoDecode`.
#[cfg_attr(not(windows), allow(dead_code))]
fn gpu_percent<'a>(counters: impl IntoIterator<Item = (&'a str, f64)>) -> Option<u8> {
    let mut engines: Vec<(&str, f64)> = Vec::new();
    for (name, value) in counters {
        let Some(at) = name.find("luid_") else { continue };
        let engine = &name[at..];
        match engines.iter_mut().find(|(e, _)| *e == engine) {
            Some((_, sum)) => *sum += value,
            None => engines.push((engine, value)),
        }
    }
    engines.iter().map(|(_, v)| *v).max_by(f64::total_cmp).map(|v| v.round().clamp(0.0, 100.0) as u8)
}

/// Keeps what is needed between two readings.
#[derive(Default)]
pub struct Reader {
    #[cfg_attr(not(windows), allow(dead_code))]
    cpu: Meter<3>,
    #[cfg_attr(not(windows), allow(dead_code))]
    network: Meter<2>,
    #[cfg(windows)]
    gpu: Option<win::Gpu>,
}

impl Reader {
    pub fn new() -> Self {
        Self::default()
    }

    /// CPU, GPU and network need two readings before they say anything.
    #[cfg(windows)]
    pub fn read(&mut self, wants: &Wants) -> Stats {
        let now = Instant::now();
        if !wants.gpu {
            self.gpu = None;
        } else if self.gpu.is_none() {
            self.gpu = win::Gpu::open();
        }
        let network = wants.network.then(win::network_bytes).flatten().and_then(|n| self.network.step(n, now));
        Stats {
            cpu: wants.cpu.then(win::cpu_times).flatten().and_then(|t| self.cpu.step(t, now)).and_then(|(d, _)| cpu_percent(d)),
            memory: wants.memory.then(win::memory).flatten(),
            gpu: self.gpu.as_mut().and_then(|g| g.read()),
            network: network.map(|([down, up], secs)| ((down as f64 / secs) as u64, (up as f64 / secs) as u64)),
            battery: wants.battery.then(win::battery).flatten(),
            song: wants.song.then(win::song).flatten(),
        }
    }

    #[cfg(not(windows))]
    pub fn read(&mut self, _wants: &Wants) -> Stats {
        Stats::default()
    }
}

/// A speed in at most four digits: `0 KB/s`, `840 KB/s`, `1.2 MB/s`, `115 MB/s`.
pub fn speed(bytes: u64) -> String {
    let kb = bytes as f64 / 1024.0;
    let mb = kb / 1024.0;
    if kb < 999.5 {
        format!("{kb:.0} KB/s")
    } else if mb < 9.95 {
        format!("{mb:.1} MB/s")
    } else {
        format!("{mb:.0} MB/s")
    }
}

fn shorten(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= most {
        return text;
    }
    let cut: String = text.chars().take(most - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The words next to the taskbar clock: numbers on the first line, the rest on the second. With
/// nothing for one of them there is only one line.
pub fn lines(s: &Stats, weather: Option<&str>) -> String {
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    for (name, v) in [("CPU", s.cpu), ("RAM", s.memory), ("GPU", s.gpu)] {
        top.extend(v.map(|v| format!("{name} {v}%")));
    }
    top.extend(s.battery.map(|b| format!("{} {}%", if b.charging { "Charging" } else { "Battery" }, b.percent)));
    bottom.extend(s.network.map(|(down, up)| format!("↓ {}  ↑ {}", speed(down), speed(up))));
    bottom.extend(s.song.as_ref().filter(|s| !s.title.trim().is_empty()).map(|s| {
        let name = if s.artist.trim().is_empty() { s.title.clone() } else { format!("{} – {}", s.title, s.artist) };
        format!("♪ {}", shorten(&name, 36))
    }));
    bottom.extend(weather.map(str::to_string));
    [top.join("  "), bottom.join("  ")].into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_meter_needs_two_readings_and_survives_an_unplugged_adapter() {
        let t = Instant::now();
        let s = |n| t + Duration::from_secs(n);
        let mut m = Meter::default();
        assert_eq!(m.step([100, 10], s(0)), None);
        assert_eq!(m.step([300, 10], s(2)), Some(([200, 0], 2.0)));
        assert_eq!(m.step([5, 1], s(4)), None);
        assert_eq!(m.step([6, 3], s(5)), Some(([1, 2], 1.0)));
        assert_eq!(m.step([6, 3], s(5)), None, "no time passed");
    }

    #[test]
    fn cpu_load_leaves_out_idle_time() {
        assert_eq!(cpu_percent([75, 80, 20]), Some(25));
        assert_eq!(cpu_percent([100, 100, 0]), Some(0));
        assert_eq!(cpu_percent([0, 0, 0]), None);
    }

    #[test]
    fn gpu_load_adds_programs_up_and_takes_the_busiest_engine() {
        let c = [
            ("pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 20.0),
            ("pid_2_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 15.4),
            ("pid_1_luid_0x0_0xA_phys_0_eng_3_engtype_VideoDecode", 30.0),
            ("pid_1_luid_0x0_0xB_phys_0_eng_0_engtype_3D", 5.0),
            ("_Total", 99.0),
        ];
        assert_eq!(gpu_percent(c), Some(35));
        assert_eq!(gpu_percent([("luid_a", 180.0)]), Some(100));
        assert_eq!(gpu_percent([]), None);
    }

    #[test]
    fn speeds_stay_short() {
        for (bytes, text) in [
            (0, "0 KB/s"),
            (840 * 1024, "840 KB/s"),
            (1_258_291, "1.2 MB/s"),
            (1024 * 1023, "1.0 MB/s"),
            (120_586_240, "115 MB/s"),
        ] {
            assert_eq!(speed(bytes), text);
        }
    }

    #[test]
    fn numbers_go_on_top_and_words_below() {
        let mut s = Stats { cpu: Some(12), memory: Some(41), ..Default::default() };
        assert_eq!(lines(&s, None), "CPU 12%  RAM 41%");
        assert_eq!(lines(&s, Some("18° Rain")), "CPU 12%  RAM 41%\n18° Rain");
        s.battery = Some(Battery { percent: 80, charging: true });
        s.network = Some((1_258_291, 0));
        assert_eq!(lines(&s, None), "CPU 12%  RAM 41%  Charging 80%\n↓ 1.2 MB/s  ↑ 0 KB/s");
        assert_eq!(lines(&Stats::default(), Some("18° Rain")), "18° Rain");
        assert_eq!(lines(&Stats::default(), None), "");
    }

    #[test]
    fn long_songs_are_cut_and_odd_ones_do_not_break_the_line() {
        let song = |t: &str, a: &str| Stats { song: Some(Song { title: t.into(), artist: a.into() }), ..Default::default() };
        assert_eq!(lines(&song("Hey Jude", "The Beatles"), None), "♪ Hey Jude – The Beatles");
        assert_eq!(lines(&song("Intro\nPart 2", ""), None), "♪ Intro Part 2");
        assert_eq!(lines(&song("  ", "Someone"), None), "");
        let long = lines(&song(&"é".repeat(80), "x"), None);
        assert_eq!(long.chars().count(), 38);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn nothing_wanted_reads_nothing() {
        assert_eq!(Reader::new().read(&Wants::default()), Stats::default());
    }

    #[cfg(windows)]
    #[test]
    fn reads_this_pc() {
        let wants = Wants { cpu: true, memory: true, network: true, battery: true, ..Default::default() };
        let mut r = Reader::new();
        r.read(&wants);
        std::thread::sleep(Duration::from_millis(300));
        let s = r.read(&wants);
        assert!(s.cpu.is_some_and(|v| v <= 100), "{s:?}");
        assert!(s.memory.is_some_and(|v| v > 0 && v <= 100), "{s:?}");
    }
}
