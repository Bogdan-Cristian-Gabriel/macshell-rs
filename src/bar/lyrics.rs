//! Lyrics for the player on the desktop: with times from LRCLIB, else plain ones from Genius.

use super::model::{Player, config_dir};
use super::sources::Shared;
use macshelld::sys::run;
use serde_json::Value;
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, PartialEq, Debug)]
pub struct Line { pub at: f64, pub text: String }
#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    /// the song they belong to
    pub key: String,
    pub lines: Vec<Line>,
    pub synced: bool,
    /// looked for and not found
    pub none: bool,
}
/// the voice comes a little before the line does
const EARLY: f64 = 0.3;
impl State {
    /// the line being sung, -1 before the first
    pub fn line_at(&self, pos: f64) -> i32 { if self.synced { self.lines.partition_point(|l| l.at <= pos + EARLY) as i32 - 1 } else { -1 } }
    /// seconds of the song until the next line
    pub fn next(&self, pos: f64) -> Option<f64> { self.lines.get(self.synced.then(|| self.line_at(pos) + 1)? as usize).map(|l| l.at - pos - EARLY) }
}
#[derive(Clone, PartialEq, Debug)]
pub struct Song { title: String, artist: String, album: String, length: i64 }
impl Song {
    pub fn of(p: &Player) -> Song { Song { title: p.title.clone(), artist: p.artist.clone(), album: p.album.clone(), length: p.length.round() as i64 } }
    pub fn key(&self) -> String { format!("{}|{}|{}|{}", self.title, self.artist, self.album, self.length) }
}

fn lrc(t: &str) -> Vec<Line> {
    let mut out = vec![];
    for l in t.lines() {
        let (mut times, mut text, mut rest) = (vec![], String::new(), l);
        while let Some((a, b)) = rest.split_once('[') {
            let Some((tag, after)) = b.split_once(']') else { break };
            text.push_str(a);
            let time = tag.split_once(':').and_then(|(m, s)| Some((m.parse::<u32>().ok()?, s.bytes().all(|c| c.is_ascii_digit() || c == b'.').then(|| s.parse::<f64>().ok())??)));
            if let Some((m, s)) = time { times.push(m as f64 * 60.0 + s); }
            rest = after;
        }
        text.push_str(rest);
        out.extend(times.into_iter().map(|at| Line { at, text: text.trim().into() }));
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}
fn read(v: &Value) -> State {
    let t = |v: &Value, k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    let one = match v.as_array() { Some(l) => l.iter().find(|o| t(o, "syncedLyrics").is_some()).or_else(|| l.iter().find(|o| t(o, "plainLyrics").is_some())), None => Some(v) };
    let Some(o) = one.filter(|o| o["instrumental"] != true) else { return State { none: true, ..Default::default() } };
    let lines = t(o, "syncedLyrics").map(|s| lrc(&s)).unwrap_or_default();
    if !lines.is_empty() { return State { lines, synced: true, ..Default::default() }; }
    let lines: Vec<Line> = t(o, "plainLyrics").unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| Line { at: -1.0, text: l.into() }).collect();
    State { none: lines.is_empty(), lines, ..Default::default() }
}
fn find(s: &Song) -> State {
    let ask = |args: &[&str]| -> Option<Value> {
        let mut a = vec!["-fsS", "--proto", "=https", "--max-time", "8", "--max-filesize", "4000000", "-A", "macshell-widgets", "-G"];
        a.extend(args);
        serde_json::from_slice(&run("curl", &a)?).ok()
    };
    let lib = ask(&["https://lrclib.net/api/get", "--data-urlencode", &format!("track_name={}", s.title), "--data-urlencode", &format!("artist_name={}", s.artist), "--data-urlencode", &format!("album_name={}", s.album), "-d", &format!("duration={}", s.length)])
        .or_else(|| ask(&["https://lrclib.net/api/search", "--data-urlencode", &format!("q={} {}", s.artist, s.title)]));
    let lib = lib.as_ref().map(read);
    if let Some(l) = lib.as_ref().filter(|l| l.synced) { return l.clone(); }
    let genius = || -> Option<State> {
        let script = config_dir().join("quickshell/MacShell/genius-lyrics.py");
        let cache = format!("{}/.cache/macshell/lyrics", std::env::var("HOME").ok()?);
        let o = run("python3", &[script.to_str()?, &s.artist, &s.title, &cache])?;
        let v: Value = serde_json::from_slice(&o).ok()?;
        Some(read(&serde_json::json!({"plainLyrics": v["plain"].as_str()?}))).filter(|s| !s.none)
    };
    genius().or(lib).unwrap_or(State { none: true, ..Default::default() })
}
/// half a second after the last request
pub fn start(s: &Shared) -> mpsc::Sender<Song> {
    let (tx, rx) = mpsc::channel::<Song>();
    let s = s.clone();
    std::thread::spawn(move || {
        let mut next = None;
        while let Some(mut song) = next.take().or_else(|| rx.recv().ok()) {
            while let Ok(n) = rx.recv_timeout(Duration::from_millis(500)) { song = n; }
            let l = find(&song);
            // the song has changed in the meantime
            next = rx.try_iter().last();
            if next.as_ref().is_none_or(|n| *n == song) {
                next = None;
                s.update(|m| m.words = State { key: song.key(), ..l });
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lyrics_have_times() {
        let v = serde_json::json!([{"plainLyrics": "a\n\n b "}, {"syncedLyrics": "[ar: X]\n[00:10.50] one\n[01:02]two [x]\n[00:05.00][00:20.00] again\nnothing"}]);
        let s = read(&v);
        assert!(s.synced);
        assert_eq!(s.lines.iter().map(|l| (l.at, l.text.as_str())).collect::<Vec<_>>(), [(5.0, "again"), (10.5, "one"), (20.0, "again"), (62.0, "two")]);
        assert_eq!([s.line_at(0.0), s.line_at(4.8), s.line_at(11.0), s.line_at(99.0)], [-1, 0, 1, 3]);
        assert!((s.next(0.0).unwrap() - 4.7).abs() < 1e-6 && s.next(99.0).is_none());
        let s = read(&v[0]);
        assert_eq!((s.synced, s.lines.len(), s.line_at(5.0), s.next(0.0)), (false, 2, -1, None));
        assert!(read(&serde_json::json!({"instrumental": true, "plainLyrics": "x"})).none && read(&serde_json::json!({})).none);
    }
}
