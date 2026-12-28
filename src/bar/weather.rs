//! Weather for the desktop widget, from Open-Meteo: the place by IP address or a city typed in Settings.

use super::cards::condition;
use super::sources::Shared;
use macshelld::sys::run;
use serde_json::Value;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Hour { pub at: String, pub temp: i32, pub kind: &'static str }
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Day { pub name: String, pub lo: i32, pub hi: i32, pub kind: &'static str }
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Weather {
    pub ready: bool,
    /// the last attempt came to nothing
    pub failed: bool,
    pub city: String,
    /// found by itself, not typed
    pub located: bool,
    pub temp: i32,
    pub hi: i32,
    pub lo: i32,
    pub code: i32,
    pub day: bool,
    pub hours: Vec<Hour>,
    pub days: Vec<Day>,
}
/// what the settings want
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Ask { pub on: bool, pub fahrenheit: bool, pub city: Option<String> }
impl Ask {
    pub fn read(v: &Value) -> Ask {
        let city = v["cityName"].as_str().unwrap_or("").trim();
        Ask {
            on: v["widgets"].as_array().is_some_and(|l| l.iter().any(|w| w["type"] == "weather")),
            fahrenheit: v["tempUnit"] == "F",
            city: (v["locMode"] == "city" && !city.is_empty()).then(|| city.into()),
        }
    }
}

fn curl(args: &[&str]) -> Option<Value> {
    let mut a = vec!["-fsS", "--proto", "=https", "--max-time", "8", "--max-filesize", "2000000"];
    a.extend(args);
    serde_json::from_slice(&run("curl", &a)?).ok()
}
/// latitude, longitude, name
fn place(ask: &Ask) -> Option<(f64, f64, String)> {
    if let Some(c) = &ask.city {
        let v = curl(&["-G", "https://geocoding-api.open-meteo.com/v1/search", "--data-urlencode", &format!("name={c}"), "-d", "count=1", "-d", "language=en", "-d", "format=json"])?;
        let r = &v["results"][0];
        return Some((r["latitude"].as_f64()?, r["longitude"].as_f64()?, r["name"].as_str()?.into()));
    }
    let v = curl(&["https://ipwho.is/"]).filter(|v| v["latitude"].is_number()).or_else(|| curl(&["https://ipapi.co/json/"]))?;
    let name = ["city", "region", "country"].iter().filter_map(|k| v[*k].as_str()).find(|s| !s.is_empty()).unwrap_or("Current Location");
    Some((v["latitude"].as_f64()?, v["longitude"].as_f64()?, name.into()))
}
/// JavaScript's Math.round
fn round(v: &Value) -> Option<i32> { Some((v.as_f64()? + 0.5).floor() as i32) }
/// 0 = Sunday
fn weekday(d: &str) -> Option<usize> {
    let mut p = d.split('-').map(|v| v.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    let (y, m) = if m < 3 { (y - 1, m + 12) } else { (y, m) };
    Some((d + (13 * (m + 1)) / 5 + y + y / 4 - y / 100 + y / 400 + 6).rem_euclid(7) as usize)
}
pub fn parse(o: &Value, city: String, located: bool) -> Option<Weather> {
    let (c, h, d) = (&o["current"], &o["hourly"], &o["daily"]);
    let now = c["time"].as_str()?.get(..13)?;
    let times = h["time"].as_array()?;
    let start = times.iter().position(|t| t.as_str().and_then(|t| t.get(..13)) == Some(now)).unwrap_or(0);
    let hours = (start..times.len()).take(6).filter_map(|i| {
        let n: i32 = times[i].as_str()?.get(11..13)?.parse().ok()?;
        let at = if i == start { "Now".into() } else { format!("{}{}", (n + 11) % 12 + 1, if n < 12 { "AM" } else { "PM" }) };
        Some(Hour { at, temp: round(&h["temperature_2m"][i])?, kind: condition(h["weather_code"][i].as_i64()? as i32, h["is_day"][i] == 1).1 })
    }).collect();
    let (hi, lo) = (&d["temperature_2m_max"], &d["temperature_2m_min"]);
    let days = d["time"].as_array()?.iter().enumerate().take(5).filter_map(|(i, t)| {
        let name = if i == 0 { "Today" } else { ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][weekday(t.as_str()?.get(..10)?)?] };
        Some(Day { name: name.into(), lo: round(&lo[i])?, hi: round(&hi[i])?, kind: condition(d["weather_code"][i].as_i64()? as i32, true).1 })
    }).collect();
    Some(Weather { ready: true, failed: false, city, located, temp: round(&c["temperature_2m"])?, hi: round(&hi[0])?, lo: round(&lo[0])?, code: c["weather_code"].as_i64()? as i32, day: c["is_day"] == 1, hours, days })
}
fn fetch(ask: &Ask) -> Option<Weather> {
    let (lat, lon, city) = place(ask)?;
    let (lat, lon) = (format!("latitude={lat}"), format!("longitude={lon}"));
    let v = curl(&["-G", "https://api.open-meteo.com/v1/forecast", "-d", &lat, "-d", &lon, "-d", "current=temperature_2m,weather_code,is_day", "-d", "hourly=temperature_2m,weather_code,is_day",
        "-d", "daily=temperature_2m_max,temperature_2m_min,weather_code", "-d", if ask.fahrenheit { "temperature_unit=fahrenheit" } else { "temperature_unit=celsius" }, "-d", "timezone=auto", "-d", "forecast_days=6"])?;
    parse(&v, city, ask.city.is_none())
}
/// every message asks again, 0.7 s after the last one; besides that every 15 minutes
pub fn start(s: &Shared) -> mpsc::Sender<Ask> {
    let (tx, rx) = mpsc::channel::<Ask>();
    let s = s.clone();
    std::thread::spawn(move || {
        let mut ask = Ask::default();
        let mut next = None::<Instant>;
        loop {
            let got = match next { Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())), None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            match got {
                Ok(a) => {
                    ask = a;
                    next = ask.on.then(|| Instant::now() + Duration::from_millis(700));
                }
                Err(RecvTimeoutError::Timeout) => {
                    let w = fetch(&ask);
                    // without a network at start it doesn't take a quarter of an hour
                    next = Some(Instant::now() + Duration::from_secs(if w.is_some() { 900 } else { 60 }));
                    s.update(|m| match w { Some(w) => m.weather = w, None => m.weather.failed = true });
                }
                Err(_) => return,
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forecasts_are_read() {
        assert_eq!([weekday("2026-12-27"), weekday("2026-02-28"), weekday("2024-02-29"), weekday("2000-01-01")], [Some(0), Some(6), Some(4), Some(6)]);
        let hours: Vec<String> = (0..48).map(|h| format!("2026-12-{:02}T{:02}:00", 27 + h / 24, h % 24)).collect();
        let v = serde_json::json!({"current": {"time": "2026-12-27T22:45", "temperature_2m": -0.5, "weather_code": 3, "is_day": 0},
            "hourly": {"time": hours, "temperature_2m": (0..48).collect::<Vec<_>>(), "weather_code": vec![0; 48], "is_day": vec![0; 48]},
            "daily": {"time": ["2026-12-27", "2026-12-28", "2026-12-29"], "temperature_2m_max": [4.5, 3.2, 1.0], "temperature_2m_min": [-1.5, -2.6, 0.0], "weather_code": [0, 61, 71]}});
        let w = parse(&v, "X".into(), true).unwrap();
        assert_eq!((w.temp, w.hi, w.lo, w.day), (0, 5, -1, false));
        assert_eq!(w.hours.iter().map(|h| h.at.as_str()).collect::<Vec<_>>(), ["Now", "11PM", "12AM", "1AM", "2AM", "3AM"]);
        assert_eq!((w.hours[0].temp, w.hours[0].kind), (22, "moon"));
        assert_eq!(w.days.iter().map(|d| (d.name.as_str(), d.kind)).collect::<Vec<_>>(), [("Today", "sun"), ("Mon", "rain"), ("Tue", "snow")]);
        assert_eq!(parse(&serde_json::json!({"error": true}), "X".into(), true), None);
    }
}
