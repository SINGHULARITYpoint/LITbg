//! Developer tool for the spike: `litbg-tap-ctl <dll> <clear|solid|acrylic|off> [AARRGGBB] [seconds] [hideline]`
#[cfg(windows)]
fn run() {
    use litbg_taskbar::shared::{self, Owner, Settings};
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: litbg-tap-ctl <dll> <clear|solid|acrylic|off> [AARRGGBB] [seconds] [hideline]");
        std::process::exit(2);
    }
    let dll = std::path::PathBuf::from(&a[1]);
    let (mode, default_tint) = match a[2].as_str() {
        "clear" => (shared::MODE_SOLID, 0u32),
        "solid" => (shared::MODE_SOLID, 0xCC000000),
        "acrylic" => (shared::MODE_ACRYLIC, 0x00000000),
        _ => (shared::MODE_OFF, 0),
    };
    let tint = a.get(3).and_then(|s| u32::from_str_radix(s, 16).ok()).unwrap_or(default_tint);
    let secs: u64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(20);
    let flags = if a.iter().any(|s| s == "hideline") { shared::FLAG_HIDE_LINE } else { 0 };

    let owner = match Owner::create() {
        Ok(o) => o,
        Err(e) => return eprintln!("cannot create shared state: {e}"),
    };
    owner.write(Settings { mode, tint, flags, ..Default::default() });
    match litbg_taskbar::inject::inject(&dll, &owner) {
        Ok(()) => println!("injected; mode {} tint {tint:08X}; holding {secs}s then restoring", a[2]),
        Err(e) => return eprintln!("inject failed: {e}"),
    }
    owner.write(Settings { mode, tint, flags, ..Default::default() });
    std::thread::sleep(std::time::Duration::from_secs(secs));
    println!("exiting (the taskbar goes back to normal)");
}

fn main() {
    #[cfg(windows)]
    run();
}
