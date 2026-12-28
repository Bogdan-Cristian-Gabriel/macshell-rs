//! What the Control Center switches and shows: brightness, media player, screen recording, privacy, and the toggles.
//! The commands are the ones MacShell runs.

use super::model::{Pic, Player, Privacy, Settings, store};
use super::net;
use super::sources::Shared;
use super::tray;
use macshelld::{bus::{Props, get}, sys};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zbus::blocking::{Connection, MessageIterator, Proxy};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
pub fn sh(c: &str) {
    super::list::spawn(vec!["sh".into(), "-c".into(), c.into()]);
}

// ── brightness ──

pub fn read_brightness(s: &Shared) {
    let line = sys::brightness().or_else(|| Some(String::from_utf8_lossy(&sys::run("brightnessctl", &["-m"])?).into_owned()));
    let pct = line.as_ref().and_then(|l| l.lines().next()?.split(',').nth(3)?.trim_end_matches('%').parse::<f32>().ok());
    if let Some(p) = pct {
        s.update(|m| m.bright = p / 100.0);
    }
}
/// at most one brightnessctl every 40 ms, always ending on the last value
pub fn set_brightness(s: &Shared, v: f32) {
    static TX: OnceLock<Mutex<mpsc::Sender<f32>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<f32>();
        let s = s.clone();
        thread::spawn(move || while let Ok(mut v) = rx.recv() {
            thread::sleep(Duration::from_millis(40));
            while let Ok(n) = rx.try_recv() { v = n; }
            sys::run("brightnessctl", &["-q", "set", &format!("{}%", (v * 100.0).round().max(1.0))]);
            read_brightness(&s);
        });
        Mutex::new(tx)
    });
    if let Ok(t) = tx.lock() {
        let _ = t.send(v.clamp(0.01, 1.0));
    }
}

// ── media ──

const MPRIS: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

fn picture(url: &str) -> Option<Pic> {
    let bytes = if let Some(p) = url.strip_prefix("file://") {
        std::fs::read(tray::percent(p)).ok()?
    } else if let Some(d) = url.strip_prefix("data:") {
        let mut c = Command::new("base64").arg("-d").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
        let mut i = c.stdin.take()?;
        let d = d.split_once(',')?.1.to_owned();
        let w = thread::spawn(move || i.write_all(d.as_bytes()));
        let o = c.wait_with_output().ok()?.stdout;
        w.join().ok()?.ok()?;
        o
    } else if url.starts_with("https://") || url.starts_with("http://") {
        sys::run("curl", &["-sfL", "--proto", "=http,https", "--max-time", "10", "--max-filesize", "20000000", "--", url])?
    } else {
        return None;
    };
    Some(Pic(Arc::new(tray::picture(bytes, 400, true)?)))
}

pub fn players(s: &Shared) -> Option<()> {
    let c = Connection::session().ok()?;
    let (tx, rx) = mpsc::channel::<()>();
    let watch = |path: Option<&'static str>, iface: &'static str| {
        let (c, tx) = (c.clone(), tx.clone());
        thread::spawn(move || {
            let mut r = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(iface).ok()?;
            r = match path { Some(p) => r.path(p).ok()?, None => r.member("NameOwnerChanged").ok()?.arg0ns(MPRIS).ok()? };
            for _ in MessageIterator::for_match_rule(r.build(), &c, None).ok()? { tx.send(()).ok()?; }
            Some(())
        });
    };
    watch(Some("/org/mpris/MediaPlayer2"), "org.freedesktop.DBus.Properties");
    watch(Some("/org/mpris/MediaPlayer2"), PLAYER);
    watch(None, "org.freedesktop.DBus");
    // address, small, large, colour
    let mut art: (String, Option<Pic>, Option<Pic>, Option<(f32, f32)>) = Default::default();
    loop {
        let names: Vec<String> = Proxy::new(&c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus").ok()?.call("ListNames", &()).ok()?;
        let mut best: Option<(Player, String)> = None;
        for n in names.into_iter().filter(|n| n.starts_with("org.mpris.MediaPlayer2.") && !n.ends_with(".playerctld")) {
            let all = || -> Option<Props> { Proxy::new(&c, n.clone(), "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties").ok()?.call("GetAll", &(PLAYER,)).ok() };
            let Some(p) = all() else { continue };
            let meta: Props = get::<HashMap<String, zbus::zvariant::OwnedValue>>(&p, "Metadata").unwrap_or_default();
            let playing = get::<String>(&p, "PlaybackStatus").as_deref() == Some("Playing");
            if best.is_some() && !playing {
                continue;
            }
            let artist = get::<Vec<String>>(&meta, "xesam:artist").map(|a| a.join(", ")).unwrap_or_default();
            best = Some((Player { dest: n, title: get(&meta, "xesam:title").unwrap_or_default(), artist, playing, art: None,
                album: get(&meta, "xesam:album").unwrap_or_default(), cover: None, tint: None,
                track: get::<zbus::zvariant::OwnedObjectPath>(&meta, "mpris:trackid").map(|p| p.to_string()).or_else(|| get(&meta, "mpris:trackid")).unwrap_or_default(),
                length: number(&meta, "mpris:length") / 1e6, was: (number(&p, "Position") / 1e6, Some(Instant::now())), rate: get(&p, "Rate").unwrap_or(1.0),
                can_seek: get(&p, "CanSeek").unwrap_or(false), shuffle: get(&p, "Shuffle"),
                repeat: get::<String>(&p, "LoopStatus").map(|l| match l.as_str() { "Track" => 1, "Playlist" => 2, _ => 0 }) }, get(&meta, "mpris:artUrl").unwrap_or_default()));
            if playing {
                break;
            }
        }
        let player = best.map(|(mut p, url)| {
            if url != art.0 {
                // the text first, the cover when it is there
                let q = p.clone();
                s.update(|m| m.player = Some(q));
                let large = picture(&url);
                let small = large.as_ref().and_then(|p| super::glyph::resize(&p.0, 192, 192)).map(|p| Pic(Arc::new(p)));
                art = (url.clone(), small, large.clone(), large.and_then(|p| super::cards::tint(&p.0)));
            }
            (p.art, p.cover, p.tint) = (art.1.clone(), art.2.clone(), art.3);
            p
        });
        s.update(|m| m.player = player);
        rx.recv().ok()?;
        thread::sleep(Duration::from_millis(60));
        while rx.try_recv().is_ok() {}
    }
}
/// some players send whole numbers of the other kind, or fractions
fn number(p: &Props, k: &str) -> f64 {
    get::<i64>(p, k).map(|v| v as f64).or_else(|| get::<u64>(p, k).map(|v| v as f64)).or_else(|| get::<f64>(p, k)).unwrap_or(0.0)
}
pub fn seek(p: &Player, at: f64) {
    let (dest, track, by) = (p.dest.clone(), p.track.clone(), at - p.position(Instant::now()));
    thread::spawn(move || {
        let c = Connection::session().ok()?;
        let us = |v: f64| (v * 1e6) as i64;
        let (to, path, i) = (Some(dest.as_str()), "/org/mpris/MediaPlayer2", Some(PLAYER));
        match zbus::zvariant::ObjectPath::try_from(track.as_str()) {
            Ok(t) => c.call_method(to, path, i, "SetPosition", &(&t, us(at))).ok(),
            Err(_) => c.call_method(to, path, i, "Seek", &(us(by),)).ok(),
        }
    });
}
/// shuffle or repeat
pub fn media_set(dest: String, key: &'static str, v: zbus::zvariant::Value<'static>) {
    thread::spawn(move || {
        let c = Connection::session().ok()?;
        c.call_method(Some(dest.as_str()), "/org/mpris/MediaPlayer2", Some("org.freedesktop.DBus.Properties"), "Set", &(PLAYER, key, v)).ok()
    });
}
pub fn media(dest: String, method: &'static str) {
    thread::spawn(move || {
        let c = Connection::session().ok()?;
        c.call_method(Some(dest.as_str()), "/org/mpris/MediaPlayer2", Some(PLAYER), method, &()).ok()
    });
}

// ── who uses the microphone, the camera, the screen ──

fn privacy_of(dump: &Value) -> Privacy {
    let mut out = Privacy::default();
    let all = || dump.as_array().into_iter().flatten();
    let nodes: HashMap<i64, &Value> = all().filter(|o| o["type"] == "PipeWire:Interface:Node").filter_map(|o| Some((o["id"].as_i64()?, &o["info"]["props"]))).collect();
    for l in all().filter(|o| o["type"] == "PipeWire:Interface:Link" && o["info"]["state"] == "active") {
        let node = |k: &str| nodes.get(&l["info"][k].as_i64()?).copied();
        let (Some(src), Some(dst)) = (node("output-node-id"), node("input-node-id")) else { continue };
        let t = |n: &Value, k: &str| n[k].as_str().unwrap_or("").to_owned();
        let who = ["application.name", "node.description", "node.name"].iter().map(|k| t(dst, k)).find(|v| !v.is_empty()).unwrap_or("An app".into());
        let low = who.to_lowercase();
        let who = [" input", " output"].iter().find(|e| low.ends_with(**e)).map_or(who.clone(), |e| who[..who.len() - e.len()].trim_end().to_owned());
        let (sc, dc) = (t(src, "media.class"), t(dst, "media.class"));
        let list = if dc == "Stream/Input/Audio" {
            // recording what the computer plays is not using the microphone
            if sc.contains("Sink") || t(dst, "media.name").eq_ignore_ascii_case("peak detect") || t(dst, "application.id").contains("pavucontrol") { continue }
            &mut out.mic
        } else if sc.contains("Video") && dc.contains("Video") {
            let n = t(src, "node.name");
            let cam = !src["device.api"].is_null() || t(src, "media.role") == "Camera" || n.starts_with("v4l2") || n.starts_with("libcamera");
            if cam { &mut out.cam } else { &mut out.share }
        } else {
            continue;
        };
        if !list.contains(&who) { list.push(who); }
    }
    out
}

// ── screen recording ──

fn pid_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or("/tmp".into())).join("macbar-recorder.pid")
}
/// a recorder started by us or by MacShell: they share the pid file
pub fn recorder() -> Option<(i32, u64)> {
    let f = pid_file();
    let pid: i32 = std::fs::read_to_string(&f).ok()?.trim().parse().ok()?;
    if std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim() != "wf-recorder" {
        return None;
    }
    Some((pid, std::fs::metadata(&f).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs()))
}
const RECORD: &str = r#"f="$1"; out="$2"; r="${XDG_RUNTIME_DIR:-/tmp}"; pf="$r/macbar-recorder.pid"; log="$r/macbar-recorder.log"
mkdir -p "$(dirname "$f")"
( echo "$(exec sh -c 'echo $PPID')" > "$pf"
  set -- -f "$f" -p preset=veryfast -p crf=20
  [ -n "$out" ] && set -- "$@" -o "$out"
  exec 2>"$log" </dev/null
  if wf-recorder --help 2>&1 | grep -q -- --framerate; then set -- "$@" -r 60; fi
  if command -v setpriv >/dev/null 2>&1; then exec setpriv --pdeathsig INT wf-recorder "$@"; fi
  exec wf-recorder "$@" )
rm -f "$pf"
if [ -s "$f" ]; then notify-send -a macbar 'Screen Recording Saved' "$f"
elif ! command -v wf-recorder >/dev/null 2>&1; then notify-send -a macbar 'Screen Recording Failed' 'wf-recorder is not installed'
else notify-send -a macbar 'Screen Recording Failed' "$(grep -v '^\s*$' "$log" 2>/dev/null | tail -n 2)"; fi"#;

/// a recorder whose shell crashed would go on for ever: let it finish its file
pub fn finish_orphans() {
    sh("for p in $(pgrep -x wf-recorder); do pp=$(ps -o ppid= -p \"$p\" | tr -d ' '); c=$(cat /proc/$pp/comm 2>/dev/null); case \"$c\" in systemd|init) kill -INT \"$p\";; esac; done; exit 0");
}
pub fn toggle_recording(s: &Shared) {
    static LAST: Mutex<u64> = Mutex::new(0);
    // a double click must not start two recorders
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if now_ms() < *last + 1500 {
        return;
    }
    *last = now_ms();
    if let Some((pid, _)) = recorder() {
        unsafe { libc::kill(pid, libc::SIGINT) };
        return s.update(|m| m.recording = None);
    }
    s.update(|m| m.recording = Some(now_ms() / 1000));
    let s = s.clone();
    thread::spawn(move || {
        let name = super::list::strf("%Y%m%d-%H%M%S", None);
        let file = format!("{}/Videos/Screen-Recording-{name}.mp4", std::env::var("HOME").unwrap_or_default());
        let out = super::sources::focused_output().unwrap_or_default();
        let _ = Command::new("sh").args(["-c", RECORD, "sh", &file, &out]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        s.update(|m| m.recording = None);
    });
}
pub fn rec_time(since: u64) -> String {
    let s = (now_ms() / 1000).saturating_sub(since);
    format!("{}:{:02}", s / 60, s % 60)
}

// ── while the Control Center is open ──

pub fn watch(s: &Shared, open: impl Fn() -> bool + Send + 'static) {
    let s = s.clone();
    thread::spawn(move || {
        net::wifi_state(&s);
        net::bt_state(&s);
        let mut n = 0;
        while open() {
            read_brightness(&s);
            let rec = recorder().map(|r| r.1);
            if n % 3 == 0 {
                let p = sys::run("pw-dump", &[]).and_then(|b| serde_json::from_slice(&b).ok()).map(|v| privacy_of(&v)).unwrap_or_default();
                s.update(|m| m.privacy = p);
            }
            s.update(|m| {
                if rec.is_some() || m.recording.is_some_and(|t| now_ms() / 1000 > t + 3) { m.recording = rec }
                m.rec_tick = m.recording.map_or(0, |_| now_ms() / 1000);
            });
            n += 1;
            for _ in 0..4 { if open() { thread::sleep(Duration::from_millis(212)); } }
        }
    });
}

// ── toggles ──

/// Night Shift and Keep Awake: programs that run as long as the switch is on
pub struct Helpers {
    night: Option<Child>,
    awake: Option<Child>,
}
pub fn helper(args: &[&str]) -> Option<Child> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(args[0]);
    c.args(&args[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // it goes away together with the bar
    unsafe { c.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }) };
    c.spawn().ok()
}
pub fn stop(c: &mut Option<Child>) {
    if let Some(mut c) = c.take() {
        unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
        thread::spawn(move || c.wait());
    }
}
impl Helpers {
    pub fn new() -> Helpers {
        Helpers { night: None, awake: None }
    }
    /// call from the main thread: the helpers end with the thread that started them
    pub fn apply(&mut self, set: &Settings) {
        match (set.night, &self.night) {
            (true, None) => self.night = helper(&["hyprsunset", "-t", &set.night_temp.to_string()]),
            (false, Some(_)) => stop(&mut self.night),
            _ => {}
        }
        match (set.awake, &self.awake) {
            (true, None) => self.awake = helper(&["systemd-inhibit", "--what=idle:sleep", "--who=macbar", "--why=Keep Awake", "sleep", "infinity"]),
            (false, Some(_)) => stop(&mut self.awake),
            _ => {}
        }
    }
}

pub fn airplane(s: &Shared, on: bool) {
    s.update(|m| (m.wifi_on, m.net.bt_on) = (!on, !on));
    let s = s.clone();
    thread::spawn(move || {
        sys::run("sh", &["-c", if on { "rfkill block all" } else { "rfkill unblock all; sleep 0.5; bluetoothctl power on" }]);
        thread::sleep(Duration::from_millis(900));
        net::wifi_state(&s);
        net::bt_state(&s);
    });
}
pub fn dnd(s: &Shared, on: bool) {
    s.update(|m| m.set.dnd = on);
    store(&[("notifDnd", on.into()), ("dnd", on.into())]);
}
pub fn dark(s: &Shared, on: bool) {
    s.update(|m| m.set.dark = on);
    let mode = if on { "dark" } else { "light" };
    store(&[("darkMode", on.into()), ("appearanceMode", mode.into())]);
    // next to MacShell (`--overlay`) the system's scheme is not ours
    if super::model::SAVE.load(std::sync::atomic::Ordering::Relaxed) { sh(&format!("gsettings set org.gnome.desktop.interface color-scheme prefer-{mode}")); }
}
pub fn controls(s: &Shared, v: Vec<String>) {
    store(&[("ccControls", v.clone().into())]);
    s.update(|m| m.set.cc_controls = v);
}

/// a window that makes Game Mode switch itself on (gameClassRe)
pub fn is_game(w: &Value) -> bool {
    let c = w["class"].as_str().filter(|c| !c.is_empty()).or(w["initialClass"].as_str()).unwrap_or("").to_lowercase();
    let full = w["fullscreen"].as_i64().is_some_and(|f| f > 0) || w["fullscreen"] == true;
    let id = c.strip_prefix("steam_app_").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let exact = ["gamescope", "org.vinegarhq.sober", "sober", "lutris", "heroic", "osu", "osu!", "cs2", "dota2", "hl2_linux", "factorio"].contains(&c.as_str());
    full && (id || exact || ["robloxplayer", "minecraft", "com.mojang", "terraria", "stardew"].iter().any(|p| c.starts_with(p)) || c.ends_with(".exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn games() {
        let g = |c: &str, f: i64| is_game(&json!({"class": c, "fullscreen": f}));
        assert!(g("steam_app_570", 2) && g("Game.exe", 1) && g("CS2", 2));
        assert!(!g("steam_app_570", 0) && !g("steam_app_", 2) && !g("steam_app_x1", 2) && !g("firefox", 2));
    }
    #[test]
    fn privacy_tells_microphone_camera_and_screen_apart() {
        let node = |id: i64, p: Value| json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"props": p}});
        let link = |a: i64, b: i64, st: &str| json!({"id": 100 + a, "type": "PipeWire:Interface:Link", "info": {"state": st, "output-node-id": a, "input-node-id": b}});
        let d = json!([
            node(1, json!({"media.class": "Audio/Source"})), node(2, json!({"media.class": "Stream/Input/Audio", "application.name": "Zoom input"})),
            node(3, json!({"media.class": "Audio/Sink"})), node(4, json!({"media.class": "Stream/Input/Audio", "application.name": "cava"})),
            node(5, json!({"media.class": "Video/Source", "device.api": "v4l2"})), node(6, json!({"media.class": "Stream/Input/Video", "application.name": "Zoom"})),
            node(7, json!({"media.class": "Video/Source", "node.name": "xdph"})), node(8, json!({"media.class": "Stream/Input/Video", "node.name": "obs"})),
            link(1, 2, "active"), link(3, 4, "active"), link(5, 6, "active"), link(7, 8, "active"), link(1, 4, "paused")
        ]);
        assert_eq!(privacy_of(&d), Privacy { mic: vec!["Zoom".into()], cam: vec!["Zoom".into()], share: vec!["obs".into()] });
    }
}
