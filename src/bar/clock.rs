//! The Clock app without its window (port of ClockApp.qml): alarms, timer, stopwatch, world clocks and what rings.
//! Kept in ~/.config/macshell/clock.json, which the lock screen reads as well. All moments are Unix times in ms.

use super::cards::Date;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

#[derive(Clone, PartialEq, Debug)]
pub struct Alarm { pub id: String, pub h: i32, pub m: i32, pub label: String, pub on: bool, /// 0 = Sunday; none: once
    pub days: Vec<i32> }
#[derive(Clone, PartialEq, Debug)]
pub struct City { pub name: String, pub tz: String }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Run { Idle, Running, Paused }
#[derive(Clone, PartialEq, Debug)]
pub struct Timer { pub state: Run, pub total: i64, pub end: i64, pub left: i64, pub label: String }
impl Timer {
    pub fn left(&self, now: i64) -> i64 { if self.state == Run::Running { (self.end - now).max(0) } else { self.left } }
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Watch { pub running: bool, pub start: i64, pub acc: i64, /// moments of the laps, newest first
    pub laps: Vec<i64> }
impl Watch {
    pub fn elapsed(&self, now: i64) -> i64 { self.acc + if self.running { now - self.start } else { 0 } }
    pub fn active(&self) -> bool { self.running || self.acc > 0 }
    /// how long every lap took, newest first; the first one is still going on while it is active
    pub fn times(&self, now: i64) -> Vec<i64> {
        let l = &self.laps;
        let mut v = vec![];
        if self.active() { v.push(self.elapsed(now) - l.first().copied().unwrap_or(0)); }
        v.extend(l.iter().enumerate().map(|(i, t)| t - l.get(i + 1).copied().unwrap_or(0)));
        v
    }
}
#[derive(Clone, PartialEq, Debug)]
pub struct Ring { pub timer: bool, pub label: String, pub time: String }

#[derive(Clone, PartialEq, Debug)]
pub struct State {
    pub alarms: Vec<Alarm>,
    pub cities: Vec<City>,
    pub timer: Timer,
    pub watch: Watch,
    /// lengths of the last timers
    pub recents: Vec<i64>,
    pub snoozes: Vec<(i64, String)>,
    pub ringing: Option<Ring>,
    pub h24: bool,
    /// the minute the alarms were last looked at
    minute: Option<[i32; 5]>,
}
impl Default for State {
    fn default() -> State {
        let c = |name: &str, tz: &str| City { name: name.into(), tz: tz.into() };
        State {
            alarms: vec![], cities: vec![c("Cupertino", "America/Los_Angeles"), c("New York", "America/New_York"), c("London", "Europe/London"), c("Tokyo", "Asia/Tokyo")],
            timer: Timer { state: Run::Idle, total: 300_000, end: 0, left: 300_000, label: String::new() }, watch: Watch::default(), recents: vec![], snoozes: vec![], ringing: None, h24: true, minute: None,
        }
    }
}
/// JavaScript writes whole numbers as well as fractions
fn int(v: &Value) -> i64 { v.as_i64().or_else(|| v.as_f64().map(|v| v as i64)).unwrap_or(0) }
fn text(v: &Value) -> String { v.as_str().unwrap_or("").into() }

impl State {
    /// what is missing or damaged stays as it is
    pub fn read(&mut self, v: &Value) {
        let list = |k: &str| v[k].as_array();
        if let Some(l) = list("alarms") {
            self.alarms = l.iter().map(|a| Alarm { id: text(&a["id"]), h: int(&a["h"]).clamp(0, 23) as i32, m: int(&a["m"]).clamp(0, 59) as i32, label: text(&a["label"]), on: a["on"] == true, days: a["days"].as_array().into_iter().flatten().map(|d| int(d) as i32).filter(|d| (0..7).contains(d)).collect() }).collect();
        }
        if let Some(l) = list("cities") { self.cities = l.iter().map(|c| City { name: text(&c["name"]), tz: text(&c["tz"]) }).collect(); }
        if let Some(l) = list("recents") { self.recents = l.iter().map(int).filter(|r| *r > 0).collect(); }
        if let Some(l) = list("snoozes") { self.snoozes = l.iter().map(|s| (int(&s["at"]), text(&s["label"]))).collect(); }
        let t = &v["timer"];
        if t.is_object() {
            let state = match t["state"].as_str() { Some("running") => Run::Running, Some("paused") => Run::Paused, _ => Run::Idle };
            self.timer = Timer { state, total: int(&t["total"]).max(0), end: int(&t["endAt"]), left: int(&t["left"]).max(0), label: text(&t["label"]) };
        }
        let w = &v["sw"];
        if w.is_object() { self.watch = Watch { running: w["running"] == true, start: int(&w["startAt"]), acc: int(&w["acc"]), laps: w["laps"].as_array().into_iter().flatten().map(int).collect() }; }
    }
    pub fn json(&self) -> Value {
        json!({
            "alarms": self.alarms.iter().map(|a| json!({"id": a.id, "h": a.h, "m": a.m, "label": a.label, "on": a.on, "days": a.days})).collect::<Vec<_>>(),
            "cities": self.cities.iter().map(|c| json!({"name": c.name, "tz": c.tz})).collect::<Vec<_>>(),
            "timer": {"state": match self.timer.state { Run::Idle => "idle", Run::Running => "running", Run::Paused => "paused" }, "total": self.timer.total, "endAt": self.timer.end, "left": self.timer.left, "label": self.timer.label},
            "sw": {"running": self.watch.running, "startAt": self.watch.start, "acc": self.watch.acc, "laps": self.watch.laps},
            "recents": self.recents, "snoozes": self.snoozes.iter().map(|s| json!({"at": s.0, "label": s.1})).collect::<Vec<_>>(),
            "ringing": self.ringing.as_ref().map(|r| json!({"kind": if r.timer { "timer" } else { "alarm" }, "label": r.label, "time": r.time})),
        })
    }
    pub fn hm(&self, h: i32, m: i32) -> String {
        if self.h24 { return format!("{h:02}:{m:02}"); }
        format!("{}:{m:02}", if h % 12 == 0 { 12 } else { h % 12 })
    }
    pub fn half(&self, h: i32) -> &'static str { if self.h24 { "" } else if h < 12 { "AM" } else { "PM" } }
    /// with AM or PM
    pub fn hma(&self, h: i32, m: i32) -> String { format!("{} {}", self.hm(h, m), self.half(h)).trim_end().into() }

    /// `id`: change that one; it is switched on either way
    pub fn put_alarm(&mut self, id: Option<&str>, h: i32, m: i32, label: String, days: Vec<i32>, now: i64) {
        let new = |id: String| Alarm { id, h, m, label, on: true, days };
        match id {
            Some(id) => if let Some(a) = self.alarms.iter_mut().find(|a| a.id == id) { *a = new(id.into()); },
            None => self.alarms.push(new(format!("{now:x}-{}", self.alarms.len()))),
        }
        self.alarms.sort_by_key(|a| a.h * 60 + a.m);
    }
    pub fn start_timer(&mut self, ms: i64, label: String, now: i64) {
        if ms <= 0 { return; }
        self.timer = Timer { state: Run::Running, total: ms, end: now + ms, left: ms, label };
        self.recents.retain(|r| *r != ms);
        self.recents.insert(0, ms);
        self.recents.truncate(6);
    }
    /// pause or go on
    pub fn hold_timer(&mut self, now: i64) {
        let t = &mut self.timer;
        match t.state {
            Run::Running => (t.left, t.state) = (t.left(now), Run::Paused),
            Run::Paused => (t.end, t.state) = (now + t.left, Run::Running),
            Run::Idle => {}
        }
    }
    pub fn cancel_timer(&mut self) { (self.timer.state, self.timer.left) = (Run::Idle, self.timer.total); }
    pub fn start_watch(&mut self, now: i64) { let w = &mut self.watch; if !w.running { (w.running, w.start) = (true, now); } }
    pub fn stop_watch(&mut self, now: i64) { let w = &mut self.watch; (w.acc, w.running, w.start) = (w.elapsed(now), false, 0); }
    pub fn lap(&mut self, now: i64) { let e = self.watch.elapsed(now); self.watch.laps.insert(0, e); }
    /// nine minutes later again
    pub fn snooze(&mut self, now: i64) { if let Some(r) = self.ringing.take() { self.snoozes.push((now + 9 * 60_000, r.label)); } }

    /// is there anything to wait for?
    pub fn armed(&self) -> bool { self.timer.state == Run::Running || !self.snoozes.is_empty() || self.alarms.iter().any(|a| a.on) }
    /// what is due now rings; true = something changed
    pub fn check(&mut self, now: i64, d: Date) -> bool {
        let mut did = false;
        if self.timer.state == Run::Running && now >= self.timer.end {
            self.cancel_timer();
            let t = &self.timer;
            self.ringing = Some(Ring { timer: true, label: if t.label.is_empty() { "Timer".into() } else { t.label.clone() }, time: length(t.total) });
            did = true;
        }
        if let Some(s) = self.snoozes.iter().rfind(|s| s.0 <= now) {
            self.ringing = Some(Ring { timer: false, label: s.1.clone(), time: self.hm(d.hour, d.min) });
            self.snoozes.retain(|s| s.0 > now);
            did = true;
        }
        let minute = Some([d.year, d.month, d.day, d.hour, d.min]);
        if minute == self.minute { return did; }
        self.minute = minute;
        for i in 0..self.alarms.len() {
            let a = &self.alarms[i];
            if !a.on || (a.h, a.m) != (d.hour, d.min) || !a.days.is_empty() && !a.days.contains(&d.weekday) { continue; }
            self.ringing = Some(Ring { timer: false, label: if a.label.is_empty() { "Alarm".into() } else { a.label.clone() }, time: self.hma(a.h, a.m) });
            // without days only once
            self.alarms[i].on = !self.alarms[i].days.is_empty();
            did = true;
        }
        did
    }
}
/// rounded up to whole seconds
pub fn length(ms: i64) -> String {
    let s = (ms + 999).div_euclid(1000);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}
pub fn exact(ms: i64) -> String {
    let (h, m, s, c) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms / 10 % 100);
    if h > 0 { format!("{h}:{m:02}:{s:02},{c:02}") } else { format!("{m:02}:{s:02},{c:02}") }
}
pub fn repeats(days: &[i32]) -> String {
    let mut d = days.to_vec();
    d.sort();
    match d.as_slice() {
        [] => String::new(),
        [_, _, _, _, _, _, _] => "every day".into(),
        [1, 2, 3, 4, 5] => "weekdays".into(),
        [0, 6] => "weekends".into(),
        d => d.iter().map(|i| ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][*i as usize % 7]).collect::<Vec<_>>().join(", "),
    }
}
/// minutes east of UTC here
pub fn here(now: i64) -> i32 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now.div_euclid(1000), &mut tm); }
    (tm.tm_gmtoff / 60) as i32
}
/// "Tomorrow, +7HRS"
pub fn day_text(now: i64, off: i32, here: i32) -> String {
    let day = |o: i32| (now + o as i64 * 60_000).div_euclid(86_400_000);
    let name = match day(off) - day(here) { 0 => "Today", 1.. => "Tomorrow", _ => "Yesterday" };
    let diff = off - here;
    let h = diff.abs() as f32 / 60.0;
    let n = if h.fract() == 0.0 { format!("{h}") } else { format!("{h:.1}") };
    format!("{name}, {}{n}{}", if diff >= 0 { "+" } else { "-" }, if h == 1.0 { "HR" } else { "HRS" })
}
/// minutes east of UTC, as the system's own tables say
pub fn zones(tz: Vec<String>) -> HashMap<String, i32> {
    let o = Command::new("sh").args(["-c", "for z in \"$@\"; do printf '%s %s\\n' \"$z\" \"$(TZ=$z date +%z)\"; done", "sh"]).args(tz).output();
    String::from_utf8_lossy(&o.map(|o| o.stdout).unwrap_or_default()).lines().filter_map(|l| {
        let (z, o) = l.split_once(' ')?;
        let n: i32 = o.get(1..5)?.parse().ok()?;
        Some((z.to_owned(), (n / 100 * 60 + n % 100) * if o.starts_with('-') { -1 } else { 1 }))
    }).collect()
}
pub fn file() -> std::path::PathBuf { super::model::config_dir().join("macshell/clock.json") }
pub fn save(s: &State) {
    let p = file();
    let write = || {
        std::fs::create_dir_all(p.parent()?).ok()?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{:#}\n", s.json())).ok()?;
        std::fs::rename(&tmp, &p).ok()
    };
    if write().is_none() { eprintln!("macbar-rs: could not save {}", p.display()); }
}
/// switched off in the settings, or by hand in components.json
pub fn enabled(setting: bool) -> bool {
    let v: Option<Value> = std::fs::read(super::model::config_dir().join("macshell/components.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    v.and_then(|v| v["clockEnabled"].as_bool()).unwrap_or(setting)
}

/// the sound, over and over
pub struct Bell(Child);
impl Bell {
    pub fn new(timer: bool) -> Option<Bell> {
        let f = format!("{}/.local/share/sounds/macshell/{}.wav", std::env::var("HOME").ok()?, if timer { "timer" } else { "alarm" });
        if !std::path::Path::new(&f).exists() { eprintln!("macbar-rs: no sound, {f} is missing"); return None; }
        let mut c = Command::new("sh");
        c.args(["-c", "while :; do pw-play --volume=0.9 \"$1\" || sleep 5; sleep 0.25; done", "sh", &f]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        // it must not outlive the program
        unsafe { c.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }); }
        c.spawn().ok().map(Bell)
    }
}
impl Drop for Bell {
    fn drop(&mut self) {
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGTERM); }
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(weekday: i32, hour: i32, min: i32) -> Date { Date { year: 2026, month: 11, day: 20 + weekday, weekday, hour, min, sec: 0.0 } }
    #[test]
    fn alarms_ring_once_a_minute() {
        let mut s = State::default();
        s.put_alarm(None, 9, 30, String::new(), vec![], 1);
        s.put_alarm(None, 7, 5, "Up".into(), vec![1, 2], 2);
        assert_eq!(s.alarms[0].label, "Up");
        assert!(!s.check(0, at(0, 7, 5)), "not on a Sunday");
        assert!(s.check(0, at(1, 7, 5)));
        assert_eq!(s.ringing, Some(Ring { timer: false, label: "Up".into(), time: "07:05".into() }));
        s.ringing = None;
        assert!(!s.check(500, at(1, 7, 5)), "the same minute");
        assert!(s.alarms[0].on);
        assert!(s.check(0, at(1, 9, 30)));
        assert!(!s.alarms[1].on, "without days only once");
        s.snooze(1000);
        assert!(!s.check(1000 + 9 * 60_000 - 1, at(1, 9, 38)));
        assert!(s.check(1000 + 9 * 60_000, at(1, 9, 39)));
        assert!(s.ringing.is_some() && s.snoozes.is_empty());
    }
    #[test]
    fn timer_and_stopwatch() {
        let mut s = State::default();
        s.start_timer(10_000, String::new(), 1000);
        s.hold_timer(4000);
        assert_eq!((s.timer.left(9000), s.armed()), (7000, false));
        s.hold_timer(20_000);
        assert!(!s.check(26_999, at(1, 1, 1)) && s.check(27_000, at(1, 1, 1)));
        assert_eq!((s.timer.state, s.timer.left, s.ringing.as_ref().map(|r| r.timer)), (Run::Idle, 10_000, Some(true)));
        for i in 1..9 { s.start_timer(i * 1000, String::new(), 0); }
        s.start_timer(5000, String::new(), 0);
        assert_eq!(s.recents, [5000, 8000, 7000, 6000, 4000, 3000]);
        s.start_watch(100);
        s.lap(1100);
        s.lap(3100);
        assert_eq!(s.watch.times(3600), [500, 2000, 1000]);
        s.stop_watch(3600);
        s.start_watch(10_000);
        assert_eq!(s.watch.elapsed(10_500), 4000);
    }
    #[test]
    fn files_and_texts() {
        let mut s = State::default();
        s.put_alarm(None, 0, 5, "x".into(), vec![0, 6], 7);
        s.start_timer(61_000, "Tea".into(), 5);
        s.lap(3);
        s.snoozes.push((9, "z".into()));
        let mut t = State { cities: vec![], ..State::default() };
        t.read(&s.json());
        assert_eq!(s, t);
        // damaged entries don't get in the way
        t.read(&json!({"alarms": [{"h": 99.0, "days": [9, "x", 3.0]}], "timer": 3, "sw": null}));
        assert_eq!((t.alarms[0].h, t.alarms[0].days.clone(), t.timer.total), (23, vec![0, 3], 61_000));
        assert_eq!((length(300_000), length(3_600_001), exact(83_456)), ("05:00".into(), "1:00:01".into(), "01:23,45".into()));
        assert_eq!((repeats(&[5, 4, 3, 2, 1]), repeats(&[6, 1])), ("weekdays".into(), "Mon, Sat".into()));
        assert_eq!((s.hma(0, 5), State { h24: false, ..s.clone() }.hma(0, 5), State { h24: false, ..s }.hma(13, 7)), ("00:05".into(), "12:05 AM".into(), "1:07 PM".into()));
        // 23:00 in UTC
        let ms = 23 * 3_600_000;
        assert_eq!((day_text(ms, 120, 0), day_text(ms, 60, 120), day_text(ms, 330, 120), day_text(ms, 0, 120)), ("Tomorrow, +2HRS".into(), "Today, -1HR".into(), "Today, +3.5HRS".into(), "Yesterday, -2HRS".into()));
    }
}
