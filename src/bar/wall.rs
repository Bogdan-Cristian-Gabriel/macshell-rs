//! Wallpapers: setting them, and the picker (port of `wpWin` in MacBar.qml).

use super::canvas::{Canvas, Look};
use super::cc::{Sub, blit, blit_scaled, within};
use super::field::{Field, Key, window};
use super::glass::{Backdrop, Slab};
use super::glyph::{self, rrect};
use super::model::{self, Model, Pic, Settings};
use super::osd;
use super::panel::{Curve, Ease, border, fill, framed, menu_border, palette, rgba};
use super::sources::{Behind, Shared, json};
use super::spot::text;
use super::text::Fonts;
use image_webp::WebPDecoder;
use resvg::tiny_skia::{Color, FillRule, Mask, Pixmap, Transform};
use std::collections::HashMap;
use std::io::Cursor;
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

// ── what there is ──

#[derive(Clone, PartialEq, Debug, Default)]
pub struct File {
    pub path: String,
    pub name: String,
    pub fav: bool,
    pub video: bool,
    pub thumb: String,
    pub preview: String,
}
/// found on disk
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Walls {
    dir: Arc<Vec<String>>,
    /// favourites that still exist
    ok: Vec<String>,
    thumbs: HashMap<String, String>,
    previews: HashMap<String, String>,
    pub status: String,
    /// counts the pictures that arrived
    loaded: u32,
    /// counts how often the folder dialog was closed: the picker comes back
    pub back: u32,
}

pub fn folder(set: &Settings) -> String {
    let d = Some(set.wall.dir.trim()).filter(|d| !d.is_empty()).unwrap_or("~/Pictures/Wallpapers");
    let d = match d.strip_prefix('~') { Some(r) => std::env::var("HOME").unwrap_or_default() + r, None => d.into() };
    let t = d.trim_end_matches('/');
    if t.is_empty() { "/".into() } else { t.into() }
}
pub fn is_video(p: &str) -> bool {
    let p = p.to_lowercase();
    [".mp4", ".webm", ".mkv", ".mov", ".m4v"].iter().any(|e| p.ends_with(e))
}
fn name(p: &str) -> &str {
    let n = &p[p.rfind('/').map_or(0, |i| i + 1)..];
    match n.rfind('.') { Some(i) if i > 0 => &n[..i], _ => n }
}
/// favourites first, then the rest
pub fn files(w: &Walls, favs: &[String]) -> Vec<File> {
    let make = |p: &String, fav| File { path: p.clone(), name: name(p).into(), fav, video: is_video(p), thumb: w.thumbs.get(p).cloned().unwrap_or_default(), preview: w.previews.get(p).cloned().unwrap_or_default() };
    let mut out: Vec<File> = vec![];
    for p in favs {
        if (w.dir.contains(p) || w.ok.contains(p)) && !out.iter().any(|f| f.path == *p) { out.push(make(p, true)); }
    }
    let n = out.len();
    let rest: Vec<_> = w.dir.iter().filter(|p| !out[..n].iter().any(|f| f.path == **p)).map(|p| make(p, false)).collect();
    out.extend(rest);
    out
}
/// "<name>-Light.ext" and "<name>-Dark.ext" belong together
fn pair_of(path: &str, dir: &[String]) -> Option<(String, String)> {
    let cut = |p: &str| -> Option<(String, bool)> {
        let dot = p.rfind('.').filter(|i| p.len() > i + 1 && p[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric()))?;
        let stem = &p[..dot];
        for (word, light) in [("light", true), ("dark", false)] {
            let Some(at) = stem.len().checked_sub(word.len()).filter(|i| stem.is_char_boundary(*i)) else { continue };
            if stem[at..].eq_ignore_ascii_case(word) && stem[..at].ends_with(['-', '_', ' ']) { return Some((stem[..at].into(), light)); }
        }
        None
    };
    let (base, light) = cut(path)?;
    let other = dir.iter().find(|p| cut(p) == Some((base.clone(), !light)))?.clone();
    Some(if light { (path.into(), other) } else { (other, path.into()) })
}

fn output(script: &str, args: &[String]) -> String {
    let o = Command::new("sh").args(["-c", script, "sh"]).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}
fn pairs(text: &str, mark: &str) -> HashMap<String, String> {
    text.lines().filter_map(|l| l.strip_prefix(mark)?.split_once('\t')).map(|(a, b)| (a.into(), b.into())).collect()
}
/// look through the folder; thumbnails of videos follow later
pub fn scan(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        static BUSY: Mutex<()> = Mutex::new(());
        let Ok(_one) = BUSY.try_lock() else { return };
        let set = s.get().set;
        let mut a = vec![folder(&set), if set.wall.dir.trim().is_empty() { "1" } else { "0" }.into()];
        a.extend(set.wall.favs.iter().cloned());
        let out = output(include_str!("scripts/scan-wallpapers.sh"), &a);
        let all = |m: &str| out.lines().filter_map(|l| l.strip_prefix(m)).map(String::from).collect::<Vec<_>>();
        let dir = all("A:");
        let videos: Vec<String> = dir.iter().filter(|p| is_video(p)).cloned().collect();
        s.update(|m| (m.walls.dir, m.walls.ok) = (Arc::new(dir), all("F:")));
        if videos.is_empty() { return; }
        let thumbs = pairs(&output(include_str!("scripts/video-thumbs.sh"), &videos), "T:");
        // the looping preview lies next to the thumbnail
        let previews = thumbs.iter().map(|(v, t)| (v.clone(), t.replace(".jpg", ".webp"))).filter(|p| std::path::Path::new(&p.1).exists()).collect();
        s.update(|m| (m.walls.thumbs, m.walls.previews) = (thumbs, previews));
    });
}
/// the system's folder dialog
pub fn pick(s: &Shared, set: &Settings) {
    let (s, dir) = (s.clone(), folder(set));
    std::thread::spawn(move || {
        let r = output(include_str!("scripts/pick-folder.sh"), &[dir]);
        match r.trim() {
            "!nopicker" => s.update(|m| m.walls.status = "No folder dialog found (install zenity or kdialog) - type the path instead.".into()),
            "" => {}
            d => set_folder(&s, d),
        }
        s.update(|m| m.walls.back += 1);
    });
}
pub fn set_folder(s: &Shared, d: &str) {
    model::store(&[("wallpaperDir", d.trim().into())]);
    s.update(|m| (m.set.wall.dir, m.walls.status) = (d.trim().into(), String::new()));
    scan(s);
}
pub fn favourite(s: &Shared, path: &str) {
    let mut f = s.get().set.wall.favs;
    match f.iter().position(|p| p == path) { Some(i) => drop(f.remove(i)), None => f.push(path.into()) }
    model::store(&[("wallpaperFavs", f.clone().into())]);
    s.update(|m| m.set.wall.favs = f);
}

// ── setting one ──

const STOP: &str = include_str!("scripts/stop-video.sh");
const SET: &str = include_str!("scripts/set-wallpaper.sh");

fn setwall() -> String {
    model::config_dir().join("hypr-macshell/scripts/macshell-setwall.sh").to_string_lossy().into_owned()
}
/// one after the other; only the last one asked for counts. `done` gets what the script printed.
fn work(argv: Vec<String>, done: impl FnOnce(String) + Send + 'static) {
    static LAST: Mutex<u64> = Mutex::new(0);
    static ONE: Mutex<()> = Mutex::new(());
    let me = { let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner()); *l += 1; *l };
    std::thread::spawn(move || {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if *LAST.lock().unwrap_or_else(|e| e.into_inner()) != me { return; }
        let Ok(o) = Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).output() else { return };
        let e = String::from_utf8_lossy(&o.stderr);
        if !e.trim().is_empty() { eprintln!("macbar-rs: wallpaper: {}", e.trim()); }
        done(String::from_utf8_lossy(&o.stdout).trim().into());
    });
}
/// how a picture gets on the desktop: awww and friends, or the user's own command
fn picture_script(set: &Settings) -> String {
    match set.wall.cmd.trim() { "" => SET.into(), c => format!("{STOP}\n{}", c.replace("{}", "\"$1\"")) }
}
fn show(script: String, path: &str) {
    work(["sh", "-c", &script, "sh", path].map(String::from).to_vec(), |_| {});
}
fn keep(s: &Shared, f: impl Fn(&mut model::Wall)) {
    let mut w = s.get().set.wall;
    f(&mut w);
    model::store(&[
        ("wallpaperPath", w.path.clone().into()), ("wallpaperVideo", w.video.clone().into()), ("wpRestorePath", w.restore.clone().into()),
        ("wpPairLight", w.pair.0.clone().into()), ("wpPairDark", w.pair.1.clone().into()), ("wallpaperAppearance", w.mode.clone().into()),
    ]);
    model::store_dock_wall(&w.path);
    s.update(|m| m.set.wall = w);
}
fn play(s: &Shared, argv: Vec<String>) {
    let s = s.clone();
    work(argv, move |out| if let Some(still) = out.lines().last().filter(|l| !l.trim().is_empty()).map(str::to_owned) { keep(&s, |w| w.path = still.trim().into()) });
}
pub fn apply(s: &Shared, path: &str) {
    let m = s.get();
    if let Some(p) = pair_of(path, &m.walls.dir) {
        keep(s, |w| w.pair = p.clone());
        return appearance(s, true);
    }
    let video = is_video(path);
    keep(s, |w| {
        w.pair = Default::default();
        if video { w.video = path.into() } else { (w.video, w.restore, w.path) = (String::new(), path.into(), path.into()) }
    });
    if video { play(s, vec![setwall(), path.into()]) } else { show(picture_script(&m.set), path) }
}
/// which picture of a pair: follows Dark Mode or the time of day
fn of_pair(w: &model::Wall, dark: bool, minute: u32) -> &str {
    let light = match w.mode.as_str() { "light" => true, "dark" => false, "dynamic" => (390..1110).contains(&minute), _ => !dark };
    if light { &w.pair.0 } else { &w.pair.1 }
}
/// `again`: even if it is on the screen already
pub fn appearance(s: &Shared, again: bool) {
    static SHOWN: Mutex<String> = Mutex::new(String::new());
    let set = s.get().set;
    if set.wall.pair.0.is_empty() || set.wall.pair.1.is_empty() { return; }
    let minute = super::list::strf("%H", None).parse::<u32>().unwrap_or(12) * 60 + super::list::strf("%M", None).parse::<u32>().unwrap_or(0);
    let p = of_pair(&set.wall, set.dark, minute).to_owned();
    if set.wall.path != p || !set.wall.video.is_empty() { keep(s, |w| (w.video, w.path) = (String::new(), p.clone())); }
    let mut l = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if again || *l != p { show(SET.into(), &p); }
    *l = p;
}
pub fn set_mode(s: &Shared, mode: &str) {
    if !["auto", "light", "dark", "dynamic"].contains(&mode) { return; }
    keep(s, |w| w.mode = mode.into());
    appearance(s, false);
}
/// awww and mpvpaper start empty after login: put the last choice back, then watch over it
pub fn start(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        scan(&s);
        std::thread::sleep(Duration::from_millis(1000));
        let m = s.get();
        if m.set.wall.pair.0.is_empty() || m.set.wall.pair.1.is_empty() {
            if let Some(p) = pair_of(&m.set.wall.path, &m.walls.dir) { keep(&s, |w| w.pair = p.clone()); }
        }
        appearance(&s, false);
        std::thread::sleep(Duration::from_millis(1000));
        let w = s.get().set.wall;
        if w.pair.0.is_empty() || w.pair.1.is_empty() {
            if !w.video.is_empty() {
                let a = ["sh", "-c", "[ -x \"$1\" ] && exec \"$1\" \"$2\"", "sh", &setwall(), &w.video].map(String::from).to_vec();
                play(&s, a);
            } else if !w.restore.is_empty() {
                let own = !w.cmd.trim().is_empty();
                let skip = if own { "" } else { "if command -v awww >/dev/null 2>&1 && awww query 2>/dev/null | grep -qF -- \"$1\"; then exit 0; fi\n" };
                show(format!("[ -f \"$1\" ] || exit 0\n{skip}{}", picture_script(&s.get().set)), &w.restore);
            }
        }
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let m = s.get();
            if m.set.wall.mode == "dynamic" && !m.gaming() { appearance(&s, false); }
        }
    });
}

/// monitors whose desktop can't be seen
fn covered(mons: &serde_json::Value, wins: &serde_json::Value) -> Vec<(String, bool)> {
    let n = |v: &serde_json::Value| v.as_f64().unwrap_or(0.0);
    mons.as_array().into_iter().flatten().map(|m| {
        let k = Some(n(&m["scale"])).filter(|k| *k > 0.0).unwrap_or(1.0);
        let (w, h) = (n(&m["width"]) / k, n(&m["height"]) / k);
        let (mut area, mut full) = (0.0, false);
        for c in wins.as_array().into_iter().flatten() {
            if c["mapped"] != true || c["hidden"] == true || c["monitor"] != m["id"] || c["workspace"]["id"] != m["activeWorkspace"]["id"] { continue; }
            full |= n(&c["fullscreen"]) > 0.0 || c["fullscreen"] == true;
            if c["floating"] != true { area += n(&c["size"][0]).min(w) * n(&c["size"][1]).min(h); }
        }
        (m["name"].as_str().unwrap_or("").to_owned(), full || area >= w * h * 0.86)
    }).collect()
}
/// a video nobody can see is paused
pub fn pause_hidden(s: &Shared, set: &Settings, clock: bool) {
    static NOW: Mutex<(String, Vec<(String, bool)>)> = Mutex::new((String::new(), vec![]));
    let video = !set.wall.video.is_empty() && model::SAVE.load(std::sync::atomic::Ordering::Relaxed);
    if !video && !clock { return; }
    let (Some(m), Some(c)) = (json("monitors"), json("clients")) else { return };
    let new = covered(&m, &c);
    s.update(|m| m.covered = new.iter().filter(|c| c.1).map(|c| c.0.clone()).collect());
    if !video { return; }
    let mut old = NOW.lock().unwrap_or_else(|e| e.into_inner());
    if old.0 != set.wall.video { *old = (set.wall.video.clone(), vec![]); }
    let script = model::config_dir().join("hypr-macshell/scripts/macshell-wallpause.sh").to_string_lossy().into_owned();
    for (name, hidden) in &new {
        if *hidden != old.1.iter().any(|o| o.0 == *name && o.1) { super::list::spawn(vec![script.clone(), name.clone(), if *hidden { "pause" } else { "resume" }.into()]); }
    }
    old.1 = new;
}

// ── the pictures in the grid ──

#[derive(Default)]
struct Loader {
    have: HashMap<String, Option<Pic>>,
    want: Vec<String>,
    busy: Vec<String>,
    size: (u32, u32, f32),
    round: u32,
}
static LOADER: LazyLock<Mutex<Loader>> = LazyLock::new(Default::default);
fn loader() -> std::sync::MutexGuard<'static, Loader> {
    LOADER.lock().unwrap_or_else(|e| e.into_inner())
}
fn corners(p: &mut Pixmap, r: f32) {
    let (w, h) = (p.width(), p.height());
    if let (Some(mut m), Some(path)) = (Mask::new(w, h), rrect(0.0, 0.0, w as f32, h as f32, r)) {
        m.fill_path(&path, FillRule::Winding, true, Transform::identity());
        p.apply_mask(&m);
    }
}
pub fn load(path: &str, (w, h, r): (u32, u32, f32)) -> Option<Pic> {
    // decoded larger, then averaged: photos are far bigger than their tiles
    let big = |d| super::tray::picture_in(d, w * 4, h * 4, true);
    let p = std::fs::read(path).ok().and_then(big).or_else(|| {
        // formats the library doesn't know, like BMP
        let o = Command::new("ffmpeg").args(["-loglevel", "error", "-i", path, "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"]).stdin(Stdio::null()).output().ok()?;
        big(o.stdout)
    })?;
    let mut p = glyph::resize(&p, w, h)?;
    corners(&mut p, r);
    Some(Pic(Arc::new(p)))
}
/// have these ready soon; what is no longer asked for is skipped
fn request(paths: Vec<String>, size: (u32, u32, f32), s: &Shared) {
    let mut l = loader();
    if l.size != size { (l.size, l.have) = (size, HashMap::new()); }
    l.want = paths.into_iter().filter(|p| !p.is_empty() && !l.have.contains_key(p) && !l.busy.contains(p)).collect();
    for _ in l.busy.len()..l.want.len().min(4) {
        let (s, round) = (s.clone(), l.round);
        std::thread::spawn(move || loop {
            let (path, size) = {
                let mut l = loader();
                if l.want.is_empty() || l.round != round {
                    drop(l);
                    unsafe { libc::malloc_trim(0) };
                    return;
                }
                let p = l.want.remove(0);
                l.busy.push(p.clone());
                (p, l.size)
            };
            let pic = load(&path, size);
            {
                let mut l = loader();
                l.busy.retain(|b| *b != path);
                if l.round != round || l.size != size { continue; }
                l.have.insert(path, pic);
            }
            s.update(|m| m.walls.loaded = m.walls.loaded.wrapping_add(1));
        });
    }
}
fn forget() {
    let mut l = loader();
    (l.have, l.want, l.round) = (HashMap::new(), vec![], l.round.wrapping_add(1));
}

/// the looping preview of a video, one picture at a time
pub struct Preview {
    pub path: String,
    web: WebPDecoder<Cursor<Vec<u8>>>,
    buf: Vec<u8>,
    pub pic: Option<Pixmap>,
    pub due: Instant,
}
impl Preview {
    pub fn open(path: &str) -> Option<Preview> {
        let web = WebPDecoder::new(Cursor::new(std::fs::read(path).ok()?)).ok()?;
        if !web.is_animated() { return None; }
        let buf = vec![0; web.output_buffer_size()?];
        Some(Preview { path: path.into(), web, buf, pic: None, due: Instant::now() })
    }
    pub fn step(&mut self, (w, h, r): (u32, u32, f32), now: Instant) {
        if now < self.due { return; }
        let ms = match self.web.read_frame(&mut self.buf) {
            Ok(ms) => ms,
            Err(_) => {
                self.web.reset_animation();
                match self.web.read_frame(&mut self.buf) { Ok(ms) => ms, Err(_) => return self.due = now + Duration::from_secs(3600) }
            }
        };
        self.due = now + Duration::from_millis(ms.max(20) as u64);
        let (iw, ih) = self.web.dimensions();
        let (Some(mut p), Some(mut o)) = (Pixmap::new(iw, ih), Pixmap::new(w, h)) else { return };
        let n = if self.web.has_alpha() { 4 } else { 3 };
        for (d, s) in p.data_mut().chunks_exact_mut(4).zip(self.buf.chunks_exact(n)) {
            let a = if n == 4 { s[3] as u32 } else { 255 };
            d.copy_from_slice(&[(s[0] as u32 * a / 255) as u8, (s[1] as u32 * a / 255) as u8, (s[2] as u32 * a / 255) as u8, a as u8]);
        }
        let k = (w as f32 / iw as f32).max(h as f32 / ih as f32);
        blit_scaled(&mut o, &p, k, ((w as f32 - iw as f32 * k) / 2.0, (h as f32 - ih as f32 * k) / 2.0), 1.0);
        corners(&mut o, r);
        self.pic = Some(o);
    }
}

// ── the picker ──

const ROOM: f32 = 14.0;
const GX: f32 = 16.0;
const GY: f32 = 94.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Over {
    Choose,
    Dir,
    Search,
    Erase,
    Tile(usize),
    Star(usize),
    Thumb,
    Track,
}
#[derive(PartialEq, Debug)]
pub enum Out {
    Nothing,
    Close,
    Apply(String),
    Fav(String),
    Folder(String),
    Pick,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Focus {
    Grid,
    Search,
    Dir,
}
#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Text,
    Thumb(f32),
}
pub struct Wall {
    screen: (f32, f32),
    pub opening: bool,
    vis: Ease,
    scale: Ease,
    pub white: bool,
    border: [f32; 3],
    pub backdrop: Option<Backdrop>,
    /// the empty pane, drawn once
    pane: Option<Pixmap>,
    focus: Focus,
    search: Field,
    dir: Field,
    typed: Instant,
    all: Vec<File>,
    shown: Vec<File>,
    seen: (u32, String),
    pub sel: usize,
    scroll: Ease,
    over: Option<Over>,
    down: Option<Over>,
    grab: Option<Grab>,
    strips: HashMap<usize, Ease>,
    thumb_w: Ease,
    preview: Option<Preview>,
}

impl Wall {
    pub fn new(m: &Model, screen: (f32, f32)) -> Wall {
        let mut w = Wall {
            screen, opening: true, vis: Ease::still(0.0), scale: Ease::still(0.96), white: true, border: [0.541, 0.604, 0.710], backdrop: None, pane: None, focus: Focus::Grid,
            search: Field::default(), dir: Field::default(), typed: Instant::now(), all: vec![], shown: vec![], seen: (0, String::new()), sel: 0, scroll: Ease::still(0.0),
            over: None, down: None, grab: None, strips: HashMap::new(), thumb_w: Ease::still(5.0), preview: None,
        };
        w.update(m);
        w
    }
    pub fn rect(&self) -> [f32; 4] {
        let (w, h) = ((self.screen.0 - 120.0).min(980.0), (self.screen.1 - 160.0).min(640.0));
        [((self.screen.0 - w) / 2.0).round(), ((self.screen.1 - h) / 2.0).round(), w, h]
    }
    pub fn bounds(&self) -> [i32; 4] {
        let [x, y, w, h] = self.rect();
        [(x - ROOM) as i32, (y - ROOM) as i32, (w + 2.0 * ROOM).ceil() as i32, (h + 2.0 * ROOM).ceil() as i32]
    }
    pub fn behind_rect(&self) -> [i32; 4] {
        let [x, y, w, h] = self.rect().map(|v| v as i32);
        [x - 96, y - 96, w + 192, h + 192]
    }
    pub fn start(&mut self, b: Behind, set: &Settings, liquid: bool) {
        let now = Instant::now();
        self.white = if set.auto_contrast { super::sources::pick_tone(0, b.tone.0, b.tone.1, set.dark) == -1 } else { set.dark };
        self.border = super::panel::edge_colour(b.accent, set.dark);
        self.backdrop = b.shot.filter(|_| liquid).map(|mut s| { s.soften(40.0 * 1.4 / 64.0); s });
        self.vis.go(now, 1.0, 120.0, Curve::Linear);
        self.scale.go(now, 1.0, 180.0, Curve::OutCubic);
    }
    pub fn close(&mut self) {
        let now = Instant::now();
        (self.opening, self.preview) = (false, None);
        self.vis.go(now, 0.0, 120.0, Curve::Linear);
        self.scale.go(now, 0.96, 180.0, Curve::OutCubic);
    }
    pub fn settle(&mut self) {
        for e in [&mut self.vis, &mut self.scale] { *e = Ease::still(e.goal()); }
    }
    pub fn gone(&self, now: Instant) -> bool {
        !self.opening && self.vis.done(now)
    }
    pub fn moving(&self, now: Instant) -> bool {
        [&self.vis, &self.scale, &self.scroll, &self.thumb_w].into_iter().chain(self.strips.values()).any(|e| !e.done(now))
    }
    /// when to draw again although nothing happened: caret, preview
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let ms = now.duration_since(self.typed).as_millis() as u64;
        let caret = (self.focus != Focus::Grid).then(|| self.typed + Duration::from_millis((ms / 500 + 1) * 500));
        [caret, self.preview.as_ref().map(|p| p.due.max(now + Duration::from_millis(5)))].into_iter().flatten().min()
    }
    pub fn update(&mut self, m: &Model) {
        let d = folder(&m.set);
        if self.seen.1 != d {
            self.dir.set(&d);
            self.seen.1 = d;
        }
        let all = files(&m.walls, &m.set.wall.favs);
        if all != self.all {
            self.all = all;
            self.filter();
        }
    }
    fn filter(&mut self) {
        let q = self.search.text.trim().to_lowercase();
        self.shown = self.all.iter().filter(|f| q.is_empty() || f.name.to_lowercase().contains(&q)).cloned().collect();
        self.sel = self.sel.min(self.shown.len().saturating_sub(1));
        self.scroll_to(self.scroll.goal(), 0.0);
    }
    /// after every change of the text in the search field
    fn searched(&mut self) {
        (self.sel, self.scroll, self.strips) = (0, Ease::still(0.0), HashMap::new());
        self.filter();
    }

    // ── layout, relative to the panel ──

    fn grid(&self) -> [f32; 4] {
        let [_, _, w, h] = self.rect();
        [GX, GY, w - 38.0, h - GY - 14.0]
    }
    /// columns, cell size
    fn cells(&self) -> (usize, f32, f32) {
        let w = self.grid()[2];
        let n = (w / 210.0).floor().max(2.0);
        let c = (w / n).floor();
        (n as usize, c, (c * 0.64).round())
    }
    fn scroll_range(&self) -> f32 {
        let (n, _, ch) = self.cells();
        (self.shown.len().div_ceil(n) as f32 * ch - self.grid()[3]).max(0.0)
    }
    fn scroll_to(&mut self, to: f32, ms: f32) {
        self.scroll.go(Instant::now(), to.clamp(0.0, self.scroll_range()), ms, Curve::OutCubic);
    }
    /// the picture's place inside its cell
    fn tile(&self, i: usize, scroll: f32) -> [f32; 4] {
        let (n, cw, ch) = self.cells();
        [GX + (i % n) as f32 * cw + 5.0, GY + (i / n) as f32 * ch - scroll + 5.0, cw - 10.0, ch - 10.0]
    }
    /// scroll bar: top, length of the thumb and length of the track
    fn thumb(&self, scroll: f32) -> Option<(f32, f32, f32)> {
        let (win, range) = (self.grid()[3], self.scroll_range());
        let track = win - 4.0;
        (range > 1.0).then(|| {
            let th = (win / (win + range) * track).max(32.0);
            (GY + 2.0 + scroll / range * (track - th).max(1.0), th, track)
        })
    }
    fn search_box(&self) -> [f32; 4] {
        [22.0, 54.0, (self.rect()[2] * 0.4).min(260.0), 28.0]
    }
    fn dir_box(&self, f: &Fonts) -> [f32; 4] {
        let x = 22.0 + f.line(&super::lang::tr("Wallpapers"), 15.0, true, 0.0).width + 18.0;
        [x, 16.0, self.rect()[2] - 22.0 - 84.0 - 10.0 - x, 30.0]
    }
    fn hit(&self, f: &Fonts, sx: f32, sy: f32) -> Option<Over> {
        let [px, py, w, _] = self.rect();
        let (x, y) = (sx - px, sy - py);
        let s = self.scroll.at(Instant::now());
        if within([w - 106.0, 16.0, 84.0, 30.0], x, y) { return Some(Over::Choose); }
        if within(self.dir_box(f), x, y) { return Some(Over::Dir); }
        let b = self.search_box();
        if !self.search.text.is_empty() && within([b[0] + b[2] - 22.0, b[1] + 6.0, 16.0, 16.0], x, y) { return Some(Over::Erase); }
        if within(b, x, y) { return Some(Over::Search); }
        if let Some((ty, th, track)) = self.thumb(s) {
            if within([w - 17.5, ty - 4.0, 13.0, th + 8.0], x, y) { return Some(Over::Thumb); }
            if within([w - 16.0, GY + 2.0, 10.0, track], x, y) { return Some(Over::Track); }
        }
        if !within(self.grid(), x, y) { return None; }
        let (n, cw, ch) = self.cells();
        let i = ((y - GY + s) / ch) as usize * n + ((x - GX) / cw) as usize;
        if x - GX >= n as f32 * cw || i >= self.shown.len() { return None; }
        let [tx, ty, tw, _] = self.tile(i, s);
        if within([tx + tw - 33.0, ty + 7.0, 26.0, 26.0], x, y) { return Some(Over::Star(i)); }
        within(self.tile(i, s), x, y).then_some(Over::Tile(i))
    }

    // ── input ──

    fn field(&mut self) -> Option<&mut Field> {
        match self.focus { Focus::Grid => None, Focus::Search => Some(&mut self.search), Focus::Dir => Some(&mut self.dir) }
    }
    fn focus(&mut self, on: Focus) {
        (self.focus, self.typed) = (on, Instant::now());
    }
    fn chosen(&self) -> Out {
        self.shown.get(self.sel).map_or(Out::Nothing, |f| Out::Apply(f.path.clone()))
    }
    fn select(&mut self, i: usize) {
        self.sel = i;
        let (n, _, ch) = self.cells();
        let (y, win) = ((i / n) as f32 * ch, self.grid()[3]);
        self.scroll_to(self.scroll.goal().min(y).max(y + ch - win), 0.0);
    }
    pub fn key(&mut self, k: Key, ctrl: bool, shift: bool) -> Out {
        self.typed = Instant::now();
        if k == Key::Esc {
            if self.search.text.is_empty() { return Out::Close; }
            self.search.set("");
            self.searched();
            return Out::Nothing;
        }
        let (n, count) = (self.cells().0, self.shown.len());
        match (self.focus, k) {
            (Focus::Grid | Focus::Search, Key::Enter) => return self.chosen(),
            (Focus::Dir, Key::Enter) => {
                self.focus(Focus::Grid);
                return Out::Folder(self.dir.text.clone());
            }
            (Focus::Search, Key::Down) => self.focus(Focus::Grid),
            (Focus::Grid, Key::Left) if self.sel > 0 => self.select(self.sel - 1),
            (Focus::Grid, Key::Right) if self.sel + 1 < count => self.select(self.sel + 1),
            (Focus::Grid, Key::Up) if self.sel >= n => self.select(self.sel - n),
            (Focus::Grid, Key::Down) if self.sel + n < count => self.select(self.sel + n),
            (Focus::Grid, _) => {}
            _ => {
                let old = self.search.text.clone();
                if let Some(f) = self.field() { f.key(k, ctrl, shift); }
                if self.search.text != old { self.searched(); }
            }
        }
        Out::Nothing
    }
    pub fn type_text(&mut self, s: &str) -> Out {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        self.typed = Instant::now();
        if self.focus == Focus::Grid {
            match s.as_str() {
                "" => return Out::Nothing,
                " " => return self.shown.get(self.sel).map_or(Out::Nothing, |f| Out::Fav(f.path.clone())),
                _ => {}
            }
            // typing anywhere starts a search
            self.focus(Focus::Search);
            self.search.go(self.search.text.len(), false);
            if s == "/" { return Out::Nothing; }
        }
        if let Some(f) = self.field() { f.insert(&s); }
        if self.focus == Focus::Search { self.searched(); }
        Out::Nothing
    }
    pub fn select_all(&mut self) {
        if let Some(f) = self.field() { f.select_all(); }
    }
    pub fn selected(&mut self) -> String {
        self.field().map_or(String::new(), |f| f.selected().into())
    }
    pub fn cut(&mut self) {
        if let Some(f) = self.field() { f.insert(""); }
        if self.focus == Focus::Search { self.searched(); }
    }
    pub fn editing(&self) -> bool {
        self.focus != Focus::Grid
    }
    fn caret(&mut self, f: &Fonts, sx: f32, select: bool) {
        let x = sx - self.rect()[0];
        let (left, w) = match self.focus {
            Focus::Search => { let b = self.search_box(); (b[0] + 30.0, b[2] - 56.0) }
            _ => { let b = self.dir_box(f); (b[0] + 10.0, b[2] - 20.0) }
        };
        if let Some(t) = self.field() {
            let to = t.nearest(f, 12.0, x - left + t.shift(f, 12.0, w));
            t.go(to, select);
        }
    }
    fn drag_thumb(&mut self, sy: f32, from: f32) {
        let Some((_, th, track)) = self.thumb(0.0) else { return };
        let v = (sy - self.rect()[1] - GY - 2.0 - from) / (track - th).max(1.0);
        self.scroll_to(v.clamp(0.0, 1.0) * self.scroll_range(), 0.0);
    }
    /// `moved`: by hand; a picture appearing under a resting pointer selects nothing. true = draw again
    pub fn motion(&mut self, f: &Fonts, x: f32, y: f32, moved: bool) -> bool {
        match self.grab {
            Some(Grab::Text) => { self.caret(f, x, true); return true; }
            Some(Grab::Thumb(d)) => { self.drag_thumb(y, d); return true; }
            None => {}
        }
        let (old, was) = (self.sel, self.over);
        self.over = self.hit(f, x, y);
        if let Some(Over::Tile(i)) = self.over.filter(|_| moved) { self.select(i); }
        self.over != was || self.sel != old
    }
    /// is there something at this place that reacts to a click?
    pub fn busy_at(&self, f: &Fonts, x: f32, y: f32) -> bool {
        let [px, py, ..] = self.rect();
        self.hit(f, x, y).is_some() || within(self.grid(), x - px, y - py)
    }
    pub fn leave(&mut self) {
        if self.grab.is_none() { self.over = None; }
    }
    pub fn press(&mut self, f: &Fonts, x: f32, y: f32) {
        self.motion(f, x, y, false);
        self.down = self.over;
        match self.over {
            Some(Over::Search | Over::Dir) => {
                self.focus(if self.over == Some(Over::Dir) { Focus::Dir } else { Focus::Search });
                self.caret(f, x, false);
                self.grab = Some(Grab::Text);
            }
            Some(o @ (Over::Thumb | Over::Track)) => if let Some((ty, th, _)) = self.thumb(self.scroll.at(Instant::now())) {
                if o == Over::Thumb { self.grab = Some(Grab::Thumb(y - self.rect()[1] - ty)); } else { self.drag_thumb(y, th / 2.0); }
            },
            _ => {}
        }
    }
    pub fn release(&mut self, f: &Fonts, x: f32, y: f32) -> Out {
        self.grab = None;
        self.motion(f, x, y, false);
        let Some(o) = self.down.take().filter(|d| self.over == Some(*d)) else { return Out::Nothing };
        let path = |i: usize| self.shown.get(i).map(|f| f.path.clone());
        match o {
            Over::Choose => Out::Pick,
            Over::Erase => {
                self.search.set("");
                self.searched();
                self.focus(Focus::Grid);
                Out::Nothing
            }
            Over::Tile(i) => path(i).map_or(Out::Nothing, Out::Apply),
            Over::Star(i) => path(i).map_or(Out::Nothing, Out::Fav),
            _ => Out::Nothing,
        }
    }
    pub fn wheel(&mut self, d: f32) {
        self.scroll_to(self.scroll.goal() + d, 120.0);
    }

    // ── drawing ──

    /// `out`: screen → buffer
    pub fn draw(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, out: Transform, shared: &Shared, now: Instant) {
        let set = &m.set;
        let [x, y, w, h] = self.rect();
        let t = out.pre_translate(x, y);
        let (k, a) = (self.scale.at(now), self.vis.at(now));
        let (cx, cy) = (t.tx + w / 2.0 * t.sx, t.ty + h / 2.0 * t.sy);
        let to = Look { at: (cx * (1.0 - k), cy * (1.0 - k)), scale: k, alpha: a, ..Default::default() };
        if pm.on_chip() {
            self.pane = None;
            let Some(mut p) = pm.other(pm.width(), pm.height()) else { return };
            self.back(&mut p, set, t);
            self.content(&mut p, m, f, t, shared, now);
            return pm.lay(p, to);
        }
        if self.pane.as_ref().is_none_or(|p| (p.width(), p.height()) != (pm.width(), pm.height())) {
            let Some(mut p) = pm.other(pm.width(), pm.height()) else { return };
            self.back(&mut p, set, t);
            self.pane = p.finish();
        }
        if k == 1.0 && a == 1.0 {
            if let Some(p) = &self.pane { pm.data_mut().copy_from_slice(p.data()); }
            return self.content(pm, m, f, t, shared, now);
        }
        let Some(mut p) = self.pane.clone() else { return };
        self.content(&mut p, m, f, t, shared, now);
        blit_scaled(pm, &p, k, to.at, a);
    }
    fn back(&self, p: &mut Canvas, set: &Settings, t: Transform) {
        let [x, y, w, h] = self.rect();
        match &self.backdrop {
            Some(b) => {
                let g = Slab { w, h, x, y, radius: 28.0, thickness: 22.0, strength: 0.75 * set.glass_liquid, tint: set.glass_opacity, rim: set.glass_rim, grain: set.glass_grain, shadow: 1.0, flat_inner: 0.0, ring: 1.4, dark: set.dark, split: 1.3, dock: false };
                osd::slab(p, &g, b, t);
            }
            None => osd::plain(p, [0.0, 0.0, w, h], 28.0, set.glass_opacity, set.dark, t),
        }
        menu_border(p, w, h, 28.0, self.border, set.dark, 1.0, t);
    }
    fn content(&mut self, pm: &mut Pixmap, m: &Model, f: &Fonts, t: Transform, shared: &Shared, now: Instant) {
        let pal = palette(&m.set, self.white);
        let [_, _, w, h] = self.rect();
        let blink = self.opening && now.duration_since(self.typed).as_millis() / 500 % 2 == 0;
        // header
        text(pm, f, &f.line(&super::lang::tr("Wallpapers"), 15.0, true, 0.0), 22.0, 14.0, 34.0, pal.fg, t);
        fill(pm, w - 106.0, 16.0, 84.0, 30.0, 10.0, if self.over == Some(Over::Choose) { pal.btn_hover } else { pal.btn_off }, t);
        let l = f.line(&super::lang::tr("Choose…"), 12.0, false, 0.0);
        text(pm, f, &l, w - 106.0 + (84.0 - l.width) / 2.0, 16.0, 30.0, pal.fg, t);
        let line = |on: bool| if on { pal.accent } else { pal.tile_border };
        let [dx, dy, dw, dh] = self.dir_box(f);
        framed(pm, [dx, dy, dw, dh], 10.0, pal.tile, line(self.focus == Focus::Dir), t);
        self.dir.draw(pm, f, (dx + 10.0, dy, dw - 20.0, dh), 12.0, &pal, blink && self.focus == Focus::Dir, t);
        // search
        let [sx, sy, sw, sh] = self.search_box();
        framed(pm, [sx, sy, sw, sh], 10.0, pal.tile, line(self.focus == Focus::Search), t);
        glyph::draw(pm, t.pre_translate(sx + 9.0, sy + 7.5), 13.0, "search", 0.0, false, pal.fg2);
        if self.search.text.is_empty() && self.focus != Focus::Search {
            text(pm, f, &f.line(&super::lang::tr("Search"), 12.0, false, 0.0), sx + 30.0, sy, sh, pal.fg3, t);
        } else {
            self.search.draw(pm, f, (sx + 30.0, sy, sw - 56.0, sh), 12.0, &pal, blink && self.focus == Focus::Search, t);
        }
        if !self.search.text.is_empty() {
            fill(pm, sx + sw - 22.0, sy + 6.0, 16.0, 16.0, 8.0, pal.btn_off, t);
            let l = f.line("×", 12.0, false, 0.0);
            text(pm, f, &l, sx + sw - 22.0 + (16.0 - l.width) / 2.0, sy + 6.0, 16.0, pal.fg, t);
        }
        let n = self.shown.len();
        let s = if !m.walls.status.is_empty() { m.walls.status.clone() } else {
            format!("{n} image{}{}  ·  Type to search, Enter apply, Space favourite", if n == 1 { "" } else { "s" }, if m.set.wall.favs.is_empty() { "" } else { "  ·  ★ first" })
        };
        text(pm, f, &f.fit(&s, 11.0, false, w - 22.0 - (sx + sw + 14.0)), sx + sw + 14.0, sy, 28.0, pal.fg3, t);
        if n == 0 {
            let s = if !self.search.text.is_empty() { format!("{}{}”", super::lang::tr("No wallpapers match “"), self.search.text) } else { format!("{}{}{}", super::lang::tr("No images in "), folder(&m.set), super::lang::tr("\nDrop some in, or pick another folder with Choose…")) };
            let v = super::notif::lines(f, &s, 13.0, false, w - 80.0, 8);
            let lh = f.line("X", 13.0, false, 0.0).height;
            for (i, s) in v.iter().enumerate() {
                let l = f.line(s, 13.0, false, 0.0);
                f.draw(pm, &l, (w - l.width) / 2.0, (h - lh * v.len() as f32) / 2.0 + lh * i as f32 + l.ascent, pal.fg2, t);
            }
        }
        self.tiles(pm, m, f, t, shared, now);
        // scroll bar
        let hot = matches!(self.grab, Some(Grab::Thumb(_)));
        self.thumb_w.go(now, if hot || self.over == Some(Over::Thumb) { 7.0 } else { 5.0 }, 100.0, Curve::Linear);
        if let Some((ty, th, track)) = self.thumb(self.scroll.at(now)) {
            fill(pm, w - 13.0, GY + 2.0, 4.0, track, 2.0, Color::from_rgba(pal.track.red(), pal.track.green(), pal.track.blue(), pal.track.alpha() * 0.6).unwrap_or(pal.track), t);
            let tw = self.thumb_w.at(now);
            fill(pm, w - 11.0 - tw / 2.0, ty, tw, th, tw / 2.0, if hot { pal.fg2 } else { pal.fg3 }, t);
        }
    }
    fn tiles(&mut self, pm: &mut Pixmap, m: &Model, f: &Fonts, t: Transform, shared: &Shared, now: Instant) {
        let pal = palette(&m.set, self.white);
        let (cols, cw, ch) = self.cells();
        let g = self.grid();
        let scroll = self.scroll.at(now);
        let px = (((cw - 10.0) * t.sx).round() as u32, ((ch - 10.0) * t.sy).round() as u32, 12.0 * t.sx);
        let seen = (scroll / ch) as usize * cols..(((scroll + g[3]) / ch).ceil() as usize * cols).min(self.shown.len());
        // the visible ones first, then the next screenful
        let ahead = seen.clone().chain(seen.end..(seen.end + cols * 2).min(self.shown.len()));
        request(ahead.map(|i| if self.shown[i].video { self.shown[i].thumb.clone() } else { self.shown[i].path.clone() }).collect(), px, shared);
        // the preview plays where the pointer or the selection is
        let play = self.shown.get(self.sel).map(|f| f.preview.clone()).filter(|p| !p.is_empty() && self.opening && seen.contains(&self.sel));
        if self.preview.as_ref().map(|p| &p.path) != play.as_ref() { self.preview = play.and_then(|p| Preview::open(&p)); }
        if let Some(p) = &mut self.preview { p.step(px, now); }
        let Some(mut s) = window(t, g) else { return };
        for i in seen {
            let file = &self.shown[i];
            let [x, y, w, h] = self.tile(i, scroll);
            let sel = i == self.sel;
            let hover = matches!(self.over, Some(Over::Tile(j) | Over::Star(j)) if i == j);
            let at = ((s.t.tx + x * s.t.sx).round() as i32, (s.t.ty + y * s.t.sy).round() as i32);
            let q = s.t;
            let pm = &mut s.pm;
            let pic = loader().have.get(if file.video { &file.thumb } else { &file.path }).cloned().flatten();
            match &pic {
                Some(p) => blit(pm, &p.0, at, 1.0),
                None => fill(pm, x, y, w, h, 12.0, pal.btn_off, q),
            }
            if let Some(p) = self.preview.as_ref().filter(|p| sel && p.path == file.preview).and_then(|p| p.pic.as_ref()) { blit(pm, p, at, 1.0); }
            let strip = self.strips.entry(i).or_insert(Ease::still(if sel { 1.0 } else { 0.0 }));
            strip.go(now, if sel || hover { 1.0 } else { 0.0 }, 120.0, Curve::Linear);
            let a = strip.at(now);
            if a > 0.0 {
                if let Some(mut b) = window(q, [x, y + h - 26.0, w, 26.0]) {
                    fill(&mut b.pm, x, y, w, h, 12.0, rgba(0.0, 0.0, 0.0, 0.5), b.t);
                    text(&mut b.pm, f, &f.fit(&file.name, 11.0, false, w - 46.0), x + 10.0, y + h - 26.0, 26.0, Color::WHITE, b.t);
                    b.put(pm, a);
                }
            }
            if file.video {
                let l = f.line(&super::lang::tr("▶  Animated"), 10.0, true, 0.0);
                fill(pm, x + 8.0, y + 8.0, l.width + 14.0, 20.0, 10.0, rgba(0.0, 0.0, 0.0, 0.5), q);
                text(pm, f, &l, x + 15.0, y + 8.0, 20.0, Color::WHITE, q);
            }
            let wall = &m.set.wall;
            let cur = if file.video { wall.video == file.path } else { wall.video.is_empty() && wall.path == file.path };
            if sel { border(pm, x, y, w, h, 12.0, 3.0, pal.accent, q) } else if cur { border(pm, x, y, w, h, 12.0, 2.0, Color::WHITE, q) }
            if file.fav || hover {
                let on = self.over == Some(Over::Star(i));
                fill(pm, x + w - 33.0, y + 7.0, 26.0, 26.0, 13.0, rgba(0.0, 0.0, 0.0, if on { 0.62 } else { 0.45 }), q);
                let l = f.line(if file.fav { "★" } else { "☆" }, 15.0, false, 0.0);
                text(pm, f, &l, x + w - 33.0 + (26.0 - l.width) / 2.0, y + 7.0, 26.0, if file.fav { rgba(1.0, 0.839, 0.039, 1.0) } else { Color::WHITE }, q);
            }
        }
        self.strips.retain(|_, e| e.goal() > 0.0 || !e.done(now));
        Sub::put(s, pm, 1.0);
    }
}
impl Drop for Wall {
    fn drop(&mut self) {
        forget();
    }
}
/// wait until the visible pictures are there (comparison pictures)
pub fn loaded() -> bool {
    let l = loader();
    l.want.is_empty() && l.busy.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn walls(v: &[&str]) -> Walls {
        Walls { dir: Arc::new(v.iter().map(|s| s.to_string()).collect()), ok: vec!["/else/old.png".into()], ..Default::default() }
    }
    #[test]
    fn favourites_come_first() {
        let v = files(&walls(&["/w/a.jpg", "/w/b.c.png", "/w/v.MP4"]), &["/w/b.c.png".into(), "/gone.png".into(), "/else/old.png".into(), "/w/b.c.png".into()]);
        assert_eq!(v.iter().map(|f| (f.name.as_str(), f.fav, f.video)).collect::<Vec<_>>(), [("b.c", true, false), ("old", true, false), ("a", false, false), ("v", false, true)]);
        assert_eq!((name("/x/.hidden"), name("plain")), (".hidden", "plain"));
    }
    #[test]
    fn light_and_dark_belong_together() {
        let dir: Vec<String> = ["/w/Sky-Light.jpg", "/w/Sea-dark.png", "/w/Sky-DARK.png", "/w/Highlight.png"].map(String::from).to_vec();
        let sky = Some(("/w/Sky-Light.jpg".to_string(), "/w/Sky-DARK.png".to_string()));
        assert_eq!((pair_of("/w/Sky-Light.jpg", &dir), pair_of("/w/Sky-DARK.png", &dir)), (sky.clone(), sky.clone()));
        assert_eq!((pair_of("/w/Sea-dark.png", &dir), pair_of("/w/Highlight.png", &dir), pair_of("/ș", &dir)), (None, None, None));
        let mut w = model::Wall { pair: sky.unwrap(), mode: "auto".into(), ..Default::default() };
        let light = |w: &model::Wall, dark, min| of_pair(w, dark, min).contains("Light");
        assert!(light(&w, false, 0) && !light(&w, true, 720));
        w.mode = "dynamic".into();
        assert!(light(&w, true, 390) && !light(&w, false, 1110) && !light(&w, false, 389));
    }
    #[test]
    fn hidden_desktops_are_found() {
        let m = serde_json::json!([{"id": 0, "name": "A", "width": 1920, "height": 1080, "scale": 1.2, "activeWorkspace": {"id": 1}}, {"id": 1, "name": "B", "width": 1000, "height": 1000, "scale": 1, "activeWorkspace": {"id": 2}}]);
        let win = |mon: i32, ws: i32, w: i32, h: i32, float: bool, full: i32| serde_json::json!({"mapped": true, "hidden": false, "monitor": mon, "workspace": {"id": ws}, "size": [w, h], "floating": float, "fullscreen": full});
        let c = |v: Vec<serde_json::Value>| covered(&m, &v.into()).iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(c(vec![win(0, 1, 1580, 860, false, 0), win(1, 3, 1000, 1000, false, 2)]), [true, false]);
        assert_eq!(c(vec![win(0, 1, 1580, 860, true, 0), win(1, 2, 10, 10, true, 2)]), [false, true]);
    }
    #[test]
    fn keys_and_pointer_drive_it() {
        let (tx, _rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
        let _s = Shared::new(tx);
        let mut m = Model::new();
        (m.set.wall, m.walls) = (Default::default(), Walls { dir: Arc::new((0..30).map(|i| format!("/w/pic {i}.png")).collect()), ..Default::default() });
        let mut w = Wall::new(&m, (1600.0, 900.0));
        assert_eq!((w.rect(), w.cells()), ([310.0, 130.0, 980.0, 640.0], (4, 235.0, 150.0)));
        for (k, to) in [(Key::Left, 0), (Key::Up, 0), (Key::Right, 1), (Key::Down, 5), (Key::Down, 9), (Key::Down, 13), (Key::Down, 17)] {
            assert_eq!((w.key(k, false, false), w.sel), (Out::Nothing, to));
        }
        // just enough to show the fifth row
        assert_eq!(w.scroll.goal(), 5.0 * 150.0 - 532.0);
        w.select(27);
        w.key(Key::Down, false, false);
        assert_eq!(w.sel, 27);
        assert_eq!(w.type_text(" "), Out::Fav("/w/pic 27.png".into()));
        w.type_text("c");
        w.type_text(" 2");
        assert_eq!((w.shown.len(), w.sel, w.scroll.goal()), (11, 0, 0.0));
        assert_eq!(w.key(Key::Enter, false, false), Out::Apply("/w/pic 2.png".into()));
        assert_eq!((w.key(Key::Esc, false, false), w.shown.len(), w.key(Key::Esc, false, false)), (Out::Nothing, 30, Out::Close));
        let Some(f) = Fonts::open(&model::config_dir().join("quickshell/MacShell")) else { return };
        // second picture: only a moving pointer selects it
        let (x, y) = (310.0 + 16.0 + 235.0 + 50.0, 130.0 + 94.0 + 50.0);
        assert!(w.motion(&f, x, y, false) && w.sel == 0 && w.motion(&f, x, y, true) && w.sel == 1);
        w.press(&f, x, y);
        assert_eq!(w.release(&f, x, y), Out::Apply("/w/pic 1.png".into()));
        w.press(&f, x, y);
        assert_eq!(w.release(&f, x + 235.0, y), Out::Nothing);
        let star = (310.0 + 16.0 + 235.0 - 5.0 - 20.0, 130.0 + 94.0 + 5.0 + 20.0);
        w.press(&f, star.0, star.1);
        assert_eq!(w.release(&f, star.0, star.1), Out::Fav("/w/pic 0.png".into()));
        // the thumb follows the pointer down to the end
        let (ty, th, _) = w.thumb(0.0).unwrap();
        let tx = 310.0 + 980.0 - 11.0;
        w.press(&f, tx, 130.0 + ty + th / 2.0);
        assert!(w.motion(&f, tx, 5000.0, true) && w.scroll.goal() == w.scroll_range());
        w.release(&f, tx, 5000.0);
        // folder field
        let b = w.dir_box(&f);
        w.press(&f, 310.0 + b[0] + b[2] - 12.0, 130.0 + 30.0);
        w.release(&f, 310.0 + b[0] + b[2] - 12.0, 130.0 + 30.0);
        w.select_all();
        w.type_text("/tmp");
        assert_eq!(w.key(Key::Enter, false, false), Out::Folder("/tmp".into()));
    }
    #[test]
    fn the_script_uses_the_first_daemon_that_accepts() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("macbar-rs-wall-{}", std::process::id()));
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(d.join(".config/macshell")).unwrap();
        std::fs::write(d.join(".config/macshell/wallpaper-video"), "old.mp4").unwrap();
        // everything that could reach the real desktop is replaced
        for n in ["awww", "awww-daemon", "swww", "noctalia", "hyprctl", "qs", "swaybg", "pkill", "pgrep", "notify-send", "setsid"] {
            let c = if n == "awww" { "[ -e \"$HOME/broken\" ] && exit 1; echo \"$@\" >> \"$HOME/log\"" } else if n == "noctalia" { "echo \"noctalia $@\" >> \"$HOME/log\"" } else { "exit 1" };
            std::fs::write(bin.join(n), format!("#!/bin/sh\n{c}\n")).unwrap();
            std::fs::set_permissions(bin.join(n), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |script: &str| {
            let _ = std::fs::remove_file(d.join("log"));
            Command::new("sh").args(["-c", script, "sh", "/w/a b.jpg"]).env("HOME", &d).env("PATH", format!("{}:/usr/bin", bin.display())).output().unwrap();
            std::fs::read_to_string(d.join("log")).unwrap_or_default()
        };
        assert_eq!(run(SET), "query\nimg /w/a b.jpg --transition-type fade --transition-duration 0.7\n");
        // the video that was playing isn't started again
        assert!(!d.join(".config/macshell/wallpaper-video").exists());
        let mut set = Model::new().set;
        set.wall.cmd = "echo own {} >> \"$HOME/log\"".into();
        assert_eq!(run(&picture_script(&set)), "own /w/a b.jpg\n");
        std::fs::write(d.join("broken"), "").unwrap();
        assert_eq!(run(&SET.replace("sleep 0.3", "true")), "noctalia msg wallpaper-set /w/a b.jpg\n");
        std::fs::remove_dir_all(d).unwrap();
    }
}
