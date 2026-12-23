//! Weather for the taskbar, from Open-Meteo (https://open-meteo.com, CC BY 4.0). Nothing is sent
//! until a city is set. Then the city's name goes out once, to look up where it is, and the
//! place's coordinates every 30 minutes. No key, no account, nothing that identifies the PC.

use std::time::Duration;

use serde_json::Value;

const EVERY: Duration = Duration::from_secs(30 * 60);
/// After a failure: soon again, because the network may only just be coming up, then less often.
const RETRY: Duration = Duration::from_secs(15);
const RETRY_MOST: Duration = Duration::from_secs(5 * 60);

/// How long to wait after this many failures in a row.
pub fn wait_after(failures: u32) -> Duration {
    match failures {
        0 => EVERY,
        n => (RETRY * 2u32.pow((n - 1).min(10))).min(RETRY_MOST),
    }
}

/// Weather older than this is not shown any more.
pub const STALE: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// Such as "Paris, Île-de-France, France", so that the wrong Paris can be noticed.
    pub name: String,
    lat: f64,
    lon: f64,
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// "Paris, Texas" as the name to look up and what else has to fit.
fn split(city: &str) -> (&str, &str) {
    let (name, rest) = city.split_once(',').unwrap_or((city, ""));
    (name.trim(), rest.trim())
}

/// Host and path that look up a city. The service only searches names, so what comes after a comma
/// is compared here.
pub fn place_request(city: &str) -> (&'static str, String) {
    let (name, rest) = split(city);
    let count = if rest.is_empty() { 1 } else { 50 };
    ("geocoding-api.open-meteo.com", format!("/v1/search?name={}&count={count}&language=en&format=json", escape(name)))
}

/// `Ok(None)`: the service knows no such place.
pub fn parse_place(answer: &str, city: &str) -> Result<Option<Place>, String> {
    let v: Value = serde_json::from_str(answer).map_err(|_| "the weather service sent something else than an answer")?;
    if v["error"] == true {
        return Err(v["reason"].as_str().unwrap_or("the weather service refused").to_string());
    }
    let wanted: Vec<String> = split(city).1.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect();
    let fits = |r: &&Value| {
        let known: Vec<String> =
            ["admin1", "admin2", "country", "country_code"].iter().filter_map(|k| r[*k].as_str()).map(str::to_lowercase).collect();
        wanted.iter().all(|w| known.contains(w))
    };
    let Some(r) = v["results"].as_array().and_then(|all| all.iter().find(fits)) else { return Ok(None) };
    let (Some(name), Some(lat), Some(lon)) = (r["name"].as_str(), r["latitude"].as_f64(), r["longitude"].as_f64()) else {
        return Ok(None);
    };
    let mut parts = vec![name];
    for more in [&r["admin1"], &r["country"]].into_iter().filter_map(Value::as_str) {
        if !parts.contains(&more) {
            parts.push(more);
        }
    }
    Ok(Some(Place { name: parts.join(", "), lat, lon }))
}

/// Host and path that ask for the weather now. A hundredth of a degree is about a kilometre.
pub fn weather_request(p: &Place, fahrenheit: bool) -> (&'static str, String) {
    let unit = if fahrenheit { "&temperature_unit=fahrenheit" } else { "" };
    ("api.open-meteo.com", format!("/v1/forecast?latitude={:.2}&longitude={:.2}&current=temperature_2m,weather_code{unit}", p.lat, p.lon))
}

/// Such as "18° Rain".
pub fn parse_weather(answer: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(answer).map_err(|_| "the weather service sent something else than an answer")?;
    if v["error"] == true {
        return Err(v["reason"].as_str().unwrap_or("the weather service refused").to_string());
    }
    let now = &v["current"];
    let degrees = now["temperature_2m"].as_f64().ok_or("the weather service left out the temperature")?.round() as i64;
    let words = now["weather_code"].as_u64().map(words).unwrap_or_default();
    Ok(format!("{degrees}° {words}").trim_end().to_string())
}

/// WMO weather codes.
fn words(code: u64) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=65 => "Rain",
        66 | 67 => "Freezing rain",
        71..=77 => "Snow",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95..=99 => "Thunderstorm",
        _ => "",
    }
}

/// Fetches `https://host/path`. Waits for the network, so call it from a thread of its own.
#[cfg(windows)]
pub fn get((host, path): (&str, String)) -> Result<String, String> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, PCWSTR, w};

    /// Closes the handle in the end.
    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    fn open(h: *mut c_void) -> Result<Handle, String> {
        if h.is_null() { Err(format!("no connection: {}", windows::core::Error::from_win32().message())) } else { Ok(Handle(h)) }
    }

    const MOST: usize = 256 * 1024;
    let offline = |e: windows::core::Error| format!("no connection to {host}: {}", e.message());
    let agent = HSTRING::from(concat!("LITbg/", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = open(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000).map_err(offline)?;
        let connection = open(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = open(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(offline)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(offline)?;
        let mut body = Vec::new();
        let mut part = [0u8; 4096];
        loop {
            let mut n = 0u32;
            WinHttpReadData(request.0, part.as_mut_ptr() as *mut _, part.len() as u32, &mut n).map_err(offline)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&part[..n as usize]);
            if body.len() > MOST {
                return Err(format!("{host} sent far too much"));
            }
        }
        String::from_utf8(body).map_err(|_| format!("{host} sent something else than text"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn city_names_are_escaped() {
        assert_eq!(place_request("São Paulo & more").1, "/v1/search?name=S%C3%A3o%20Paulo%20%26%20more&count=1&language=en&format=json");
    }

    #[test]
    fn a_place_is_named_in_full() {
        let a = r#"{"results":[{"id":1,"name":"Paris","latitude":48.85341,"longitude":2.3488,"country":"France","admin1":"Île-de-France"}]}"#;
        let p = parse_place(a, "Paris").unwrap().unwrap();
        assert_eq!(p.name, "Paris, Île-de-France, France");
        assert_eq!(weather_request(&p, false).1, "/v1/forecast?latitude=48.85&longitude=2.35&current=temperature_2m,weather_code");
        assert!(weather_request(&p, true).1.ends_with("&temperature_unit=fahrenheit"));
        let s = r#"{"results":[{"name":"Singapore","latitude":1.3,"longitude":103.9,"country":"Singapore"}]}"#;
        assert_eq!(parse_place(s, "Singapore").unwrap().unwrap().name, "Singapore");
    }

    #[test]
    fn the_right_paris_can_be_asked_for() {
        assert_eq!(place_request("Paris, Texas").1, "/v1/search?name=Paris&count=50&language=en&format=json");
        let a = r#"{"results":[
            {"name":"Paris","latitude":48.9,"longitude":2.3,"country":"France","country_code":"FR","admin1":"Île-de-France"},
            {"name":"Paris","latitude":33.7,"longitude":-95.6,"country":"United States","country_code":"US","admin1":"Texas"}]}"#;
        let name = |city: &str| parse_place(a, city).unwrap().map(|p| p.name);
        assert_eq!(name("Paris").unwrap(), "Paris, Île-de-France, France");
        assert_eq!(name("paris, texas, us").unwrap(), "Paris, Texas, United States");
        assert_eq!(name("Paris, Ohio"), None);
    }

    #[test]
    fn failures_are_retried_soon_and_then_less_often() {
        assert_eq!([1, 2, 3, 9, 4000].map(|n| wait_after(n).as_secs()), [15, 30, 60, 300, 300]);
        assert_eq!(wait_after(0), EVERY);
    }

    #[test]
    fn unknown_places_and_bad_answers_are_told_apart() {
        assert_eq!(parse_place(r#"{"generationtime_ms":0.5}"#, "x"), Ok(None));
        assert!(parse_place("<html>sign in to the hotel wifi</html>", "x").is_err());
        assert_eq!(parse_place(r#"{"error":true,"reason":"Daily API request limit exceeded."}"#, "x"), Err("Daily API request limit exceeded.".into()));
    }

    #[test]
    fn weather_in_words() {
        let w = |t: &str, c: &str| parse_weather(&format!(r#"{{"current":{{"temperature_2m":{t},"weather_code":{c}}}}}"#));
        assert_eq!(w("17.6", "61").unwrap(), "18° Rain");
        assert_eq!(w("-0.4", "71").unwrap(), "0° Snow");
        assert_eq!(w("20", "4").unwrap(), "20°", "a code without a word");
        assert!(parse_weather("{}").is_err());
        assert!(parse_weather(r#"{"error":true,"reason":"no"}"#).is_err());
    }
}
