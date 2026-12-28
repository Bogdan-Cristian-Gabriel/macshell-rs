//! The Dock: what is in it, how it moves and what clicks do. A port of the Dock in MacDock.qml.
//! Nothing here touches Wayland: `docks.rs` owns the surfaces, asks for pictures and passes the pointer on.

use super::apps::{self, App};
use super::cc::{blit, within};
use super::glass::{self, Backdrop, PAD, Slab};
use super::glyph::{self, paint};
use super::gpu::{Brush, Gpu, Tex};
use super::model::{Settings, config_dir, rgb};
use super::panel::{Curve, Ease, edge_colour, mid, rgba};
use super::text::Fonts;
use super::watch::{self, Shot, Want, What};
use resvg::tiny_skia::{Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Point, SpreadMode, Stroke, Transform};
use serde_json::Value;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HPAD: f32 = 10.0;
const TOP: f32 = 8.0;
/// room under the icons, where the dots of running applications are
const BOTTOM: f32 = 9.0;
const SEP: f32 = 9.0;
const LEAVE: Duration = Duration::from_millis(340);
/// bounce for this long at most when an application doesn't open a window
const LAUNCH: Duration = Duration::from_millis(8000);
/// new windows get their preview a little later: many are gone again by then
const YOUNG: Duration = Duration::from_millis(200);
/// so long after windows opened, closed or moved the glass shows the workspace as a whole: Hyprland's animations are over then
const STIR: Duration = Duration::from_millis(900);
const HOLD: Duration = Duration::from_millis(1200);
/// room above the Dock for the labels
const LABELS: f32 = 72.0;
/// and for the menu
const MENU: f32 = 300.0;

// ── settings ──

#[derive(Clone, PartialEq, Debug)]
pub struct Set {
    pub on: bool,
    pub icon: f32,
    pub mag: f32,
    pub spacing: f32,
    pub margin: f32,
    pub radius: f32,
    pub liquid: bool,
    pub opacity: f32,
    pub rim: f32,
    pub grain: f32,
    pub strength: f32,
    pub blur: f32,
    pub wallpaper: String,
    pub accent: [f32; 3],
    /// smart, always, never
    pub hide: String,
    pub delay: Duration,
    pub monitor: String,
    pub trash: bool,
    pub labels: bool,
    pub dots: bool,
    pub bounce: bool,
    pub thumbs: bool,
    pub capture: bool,
    /// Real-time glass
    pub live: bool,
    /// colour and strength
    pub tint: Option<([f32; 3], f32)>,
}
impl Set {
    pub fn read(v: &Value) -> Set {
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        let f = |k: &str, d: f64| v[k].as_f64().unwrap_or(d) as f32;
        let t = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        let c = |k: &str, d: [f32; 3]| v[k].as_str().and_then(rgb).unwrap_or(d);
        let blue = [0.039, 0.518, 1.0];
        Set {
            on: b("dockEnabled", true),
            icon: f("iconSize", 52.0).round().clamp(16.0, 160.0),
            mag: if b("magnificationEnabled", true) { f("magnification", 1.7).clamp(1.0, 4.0) } else { 1.0 },
            spacing: f("spacing", 6.0).round(),
            margin: f("margin", 6.0).round(),
            radius: f("cornerRadius", 18.0),
            liquid: t("dockStyle") == "liquid",
            opacity: f("glassOpacity", 0.42),
            rim: f("glassRim", 0.45),
            grain: f("glassGrain", 0.03),
            strength: f("glassLiquid", 1.0),
            blur: f("glassBlur", 5.0),
            wallpaper: t("wallpaperPath"),
            accent: c("accent", blue),
            hide: v["hideMode"].as_str().unwrap_or("smart").into(),
            delay: Duration::from_millis(f("hideDelay", 450.0).max(0.0) as u64),
            monitor: t("monitor"),
            trash: b("showTrash", true),
            labels: b("showLabels", true),
            dots: b("showIndicators", true),
            bounce: b("bounceOnLaunch", true),
            thumbs: b("showThumbs", true),
            capture: b("windowCapture", true),
            live: b("glassLive", true),
            tint: b("iconTint", false).then(|| (c("iconTintColor", blue), f("iconTintStrength", 1.0))),
        }
    }
    fn height(&self) -> f32 { self.icon + TOP + BOTTOM }
    /// size of the labels and the menu against the original 52 px icons
    pub fn k(&self) -> f32 { ((self.icon as f64 / 52.0).clamp(0.7, 2.2)) as f32 }
    fn reach(&self) -> f32 { (self.icon + self.spacing) * 2.6 }
    fn grow(&self) -> f32 { self.icon * (self.mag - 1.0) }
    /// height of the Dock's surface, without the room for the menu
    pub fn surface(&self) -> f32 { (self.margin + self.height() + self.grow() + LABELS).ceil() }
    pub fn menu_surface(&self) -> f32 { (self.margin + self.height() + self.grow() + LABELS + MENU).ceil() }
    /// room it keeps free when it never hides
    pub fn zone(&self) -> i32 { (self.height() + self.margin) as i32 }
}
pub fn dir() -> std::path::PathBuf { config_dir().join("macdock") }
pub const PINNED: [&str; 17] = ["com.system76.CosmicFiles", "org.gnome.Nautilus", "org.kde.dolphin", "thunar", "firefox", "zen", "chromium", "google-chrome", "kitty", "com.mitchellh.ghostty", "Alacritty", "foot", "code", "discord", "spotify", "steam", "obsidian"];
/// settings and pinned applications
pub fn files() -> (Set, Vec<Value>) {
    let read = |n: &str| std::fs::read(dir().join(n)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let pins = read("pinned.json").and_then(|v| v.as_array().cloned()).unwrap_or_else(|| PINNED.map(Value::from).to_vec());
    (Set::read(&read("settings.json").unwrap_or(Value::Null)), pins)
}
pub fn store_pins(v: &[Value]) {
    if !super::model::SAVE.load(std::sync::atomic::Ordering::Relaxed) { return; }
    let (f, tmp) = (dir().join("pinned.json"), dir().join("pinned.json.rs-tmp"));
    let _ = std::fs::create_dir_all(dir());
    if serde_json::to_vec_pretty(v).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) { let _ = std::fs::rename(tmp, f); }
}

// ── windows ──

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Client {
    pub addr: String,
    /// also the name the compositor gives it in the capture protocol; grows with every new window
    pub id: String,
    pub class: String,
    pub title: String,
    pub ws: i64,
    pub ws_name: String,
    pub mon: i64,
    pub at: [f32; 4],
    pub floating: bool,
    pub hidden: bool,
    pub full: bool,
    pub focus: i64,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Mon {
    pub name: String,
    pub id: i64,
    pub at: (f32, f32),
    pub ws: i64,
    pub ws_name: String,
    pub special: i64,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Desk {
    pub mons: Vec<Mon>,
    pub wins: Vec<Client>,
}
impl Desk {
    pub fn read(mons: &Value, clients: &Value) -> Desk {
        let t = |v: &Value| v.as_str().unwrap_or("").to_owned();
        let n = |v: &Value| v.as_i64().unwrap_or(0);
        let f = |v: &Value| v.as_f64().unwrap_or(0.0) as f32;
        let mut wins: Vec<Client> = clients.as_array().into_iter().flatten().filter(|c| c["mapped"] != false).map(|c| Client {
            addr: t(&c["address"]), id: t(&c["stableId"]), class: t(&c["class"]), title: t(&c["title"]),
            ws: n(&c["workspace"]["id"]), ws_name: t(&c["workspace"]["name"]), mon: n(&c["monitor"]),
            at: [f(&c["at"][0]), f(&c["at"][1]), f(&c["size"][0]), f(&c["size"][1])],
            floating: c["floating"] == true, hidden: c["hidden"] == true, full: c["fullscreen"].as_i64().unwrap_or(0) > 0, focus: c["focusHistoryID"].as_i64().unwrap_or(i64::MAX),
        }).collect();
        // in the order they were opened
        wins.sort_by_key(|w| u64::from_str_radix(&w.id, 16).unwrap_or(u64::MAX));
        let mons = mons.as_array().into_iter().flatten().map(|m| Mon {
            name: t(&m["name"]), id: n(&m["id"]), at: (f(&m["x"]), f(&m["y"])), ws: m["activeWorkspace"]["id"].as_i64().unwrap_or(-999), ws_name: t(&m["activeWorkspace"]["name"]), special: n(&m["specialWorkspace"]["id"]),
        }).collect();
        Desk { mons, wins }
    }
    pub fn now() -> Option<Desk> {
        Some(Desk::read(&super::sources::json("monitors")?, &super::sources::json("clients")?))
    }
    /// on the workspace a screen is showing
    fn shown<'a>(&'a self, m: &'a Mon) -> impl Iterator<Item = &'a Client> {
        self.wins.iter().filter(move |c| !c.hidden && c.mon == m.id && (c.ws == m.ws || (m.special != 0 && c.ws == m.special)))
    }
    /// the same from the bottom to the top
    pub fn visible(&self, screen: &str) -> Vec<&Client> {
        let Some(m) = self.mon(screen) else { return vec![] };
        let mut l: Vec<&Client> = self.shown(m).collect();
        l.sort_by_key(|c| (c.ws != m.ws, c.full, c.floating, if c.floating { -c.focus.min(9999) } else { 0 }));
        l
    }
    /// none has been opened or closed
    pub fn same_windows(&self, o: &Desk) -> bool { self.wins.len() == o.wins.len() && self.wins.iter().zip(&o.wins).all(|(a, b)| a.id == b.id) }
    pub fn mon(&self, name: &str) -> Option<&Mon> { self.mons.iter().find(|m| m.name == name) }
    /// a tiled window is in the way of the Dock
    pub fn busy(&self, name: &str) -> bool { self.mon(name).is_some_and(|m| self.shown(m).any(|c| !c.floating)) }
}

// ── what is in the Dock ──

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Kind {
    #[default]
    App,
    /// one open window
    Win,
    Sep,
    Trash,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Item {
    pub kind: Kind,
    pub key: String,
    /// desktop entry, or the window's class when there is none
    pub id: String,
    pub name: String,
    pub icon: String,
    pub entry: bool,
    pub running: bool,
    pub pinned: bool,
    /// stableId of the window
    pub win: String,
    pub leaving: bool,
}
fn sep(key: &str) -> Item { Item { kind: Kind::Sep, key: key.into(), ..Default::default() } }
/// MacShell's own windows share one class; the Clock is an application of its own
fn class_of(c: &Client) -> &str { if c.class == "org.quickshell" && c.title == "Clock" { "macshell-clock" } else { &c.class } }
fn key_of(l: &[App], class: &str) -> String { apps::lookup(l, class).map_or(class, |a| &a.id).to_lowercase() }
pub fn pin_id(v: &Value) -> &str { let s = v.as_str().unwrap_or(""); s.strip_suffix(".desktop").unwrap_or(s) }

/// everything that belongs in the Dock now; `ready`: the window is old enough for a preview
pub fn arrange(set: &Set, pins: &[Value], apps: &[App], wins: &[Client], ready: impl Fn(&Client) -> bool) -> Vec<Item> {
    let logo = || config_dir().join("quickshell/MacShell/assets/macshell-logo.png").to_string_lossy().into_owned();
    let mut running: Vec<(String, &Client)> = vec![];
    for c in wins.iter().filter(|c| !c.class.is_empty()) {
        let k = key_of(apps, class_of(c));
        if running.iter().all(|r| r.0 != k) { running.push((k, c)); }
    }
    let mut out: Vec<Item> = vec![];
    for a in pins.iter().filter_map(|p| apps.iter().find(|a| a.id == pin_id(p))) {
        let key = a.id.to_lowercase();
        if out.iter().any(|i| i.key == key) { continue; }
        out.push(Item { running: running.iter().any(|r| r.0 == key), key, id: a.id.clone(), name: a.name.clone(), icon: a.icon.clone(), entry: true, pinned: true, ..Default::default() });
    }
    let pinned = out.len();
    let is_pinned = |out: &[Item], k: &str| out[..pinned].iter().any(|i| i.key == k);
    for (k, c) in running {
        if is_pinned(&out, &k) { continue; }
        if out.len() == pinned && pinned > 0 { out.push(sep("sep:run")); }
        let (class, own) = (class_of(c), class_of(c) == "org.quickshell");
        let e = apps::lookup(apps, class);
        out.push(Item {
            key: k, id: e.map_or(class, |a| &a.id).into(), entry: e.is_some(), running: true,
            name: if own { "MacShell".into() } else { e.map_or(class, |a| &a.name).into() },
            icon: if own { logo() } else { e.map_or(class.to_lowercase(), |a| a.icon.clone()) },
            ..Default::default()
        });
    }
    let mut cells = vec![];
    for c in wins.iter().filter(|c| set.thumbs && !c.class.is_empty() && c.title != "macshell Settings" && ready(c)) {
        // without live pictures the cell is only an icon, and a pinned application has that already
        if !set.capture && is_pinned(&out, &key_of(apps, class_of(c))) { continue; }
        let (e, own) = (apps::lookup(apps, class_of(c)), c.class == "org.quickshell");
        cells.push(Item {
            kind: Kind::Win, key: format!("win:{}", c.id), win: c.id.clone(), id: c.class.clone(),
            name: if own { if c.title.is_empty() { "MacShell".into() } else { c.title.clone() } } else { e.map_or(c.class.clone(), |a| a.name.clone()) },
            icon: if own { logo() } else { e.map_or(c.class.to_lowercase(), |a| a.icon.clone()) },
            ..Default::default()
        });
    }
    let any = !cells.is_empty();
    if set.trash || any { out.push(sep("sep:win")); }
    out.extend(cells);
    if set.trash && any { out.push(sep("sep:trash")); }
    if set.trash { out.push(Item { kind: Kind::Trash, key: "__trash".into(), name: "Trash".into(), icon: "user-trash".into(), pinned: true, ..Default::default() }); }
    out
}
/// what has just gone stays for a moment, next to what was in front of it
fn keep_leaving(list: &mut Vec<Item>, prev: &[Item], still: impl Fn(&str) -> bool) {
    for (n, p) in prev.iter().enumerate() {
        if list.iter().any(|i| i.key == p.key) || !still(&p.key) { continue; }
        let at = prev[..n].iter().rev().find_map(|b| list.iter().position(|i| i.key == b.key)).map_or(0, |i| i + 1);
        list.insert(at, Item { leaving: true, win: String::new(), ..p.clone() });
    }
}
/// the pinned applications after one of the visible ones has moved
pub fn reorder(pins: &[Value], shown: &[&str], from: usize, to: usize) -> Vec<Value> {
    let mut v = shown.to_vec();
    if from >= v.len() { return pins.to_vec(); }
    let x = v.remove(from);
    v.insert(to.min(v.len()), x);
    let rest = pins.iter().filter(|p| !shown.iter().any(|s| s.eq_ignore_ascii_case(pin_id(p))));
    v.iter().map(|s| Value::from(*s)).chain(rest.cloned()).collect()
}

/// what a click or a drop asks for
#[derive(Clone, PartialEq, Debug)]
pub enum Do {
    /// start it: desktop entry (or class)
    Launch(String),
    Focus(String),
    Close(Vec<String>),
    Pins(Vec<Value>),
    OpenTrash,
    EmptyTrash,
    Settings,
    /// Hyprland dispatchers, in this order
    Hypr(Vec<String>),
}

#[derive(Clone, Copy)]
enum Lift {
    Down,
    Bounce(Instant),
    Settle(Instant),
}
struct Cell {
    appear: Ease,
    lift: Lift,
    /// a bounce was seen, so it deserves its end
    seen: bool,
}
impl Cell {
    fn lift(&self, now: Instant) -> f32 {
        // up and down again; falling is the mirror image of rising
        let hop = |t: f32, h: f32, ms: f32, rise: fn(f32) -> f32| if t < 2.0 * ms { h * rise((t / ms).min(2.0 - t / ms)) } else { 0.0 };
        let ms = |t: Instant| now.saturating_duration_since(t).as_secs_f32() * 1000.0;
        let quad = |t: f32| t * (2.0 - t);
        match self.lift {
            Lift::Down => 0.0,
            Lift::Bounce(t) => hop(ms(t), 0.42, 280.0, |t| 1.0 - (1.0 - t).powi(3)),
            Lift::Settle(t) if ms(t) < 340.0 => hop(ms(t), 0.16, 170.0, quad),
            Lift::Settle(t) => hop(ms(t) - 340.0, 0.06, 120.0, quad),
        }
    }
    fn resting(&self, now: Instant) -> bool {
        match self.lift {
            Lift::Down => true,
            Lift::Bounce(t) => now.saturating_duration_since(t).as_millis() >= 560,
            Lift::Settle(t) => now.saturating_duration_since(t).as_millis() >= 580,
        }
    }
}

/// icon, width in pixels, pressed
type Stamp = (String, u32, bool);
/// what all the screens share
/// a picture of a window where it is needed: next to the processor or the graphics chip
pub enum Pic { Cpu(Pixmap), Gpu(Rc<Tex>) }
impl Pic {
    fn size(&self) -> (f32, f32) { match self { Pic::Cpu(p) => (p.width() as f32, p.height() as f32), Pic::Gpu(t) => (t.w as f32, t.h as f32) } }
    fn cpu(&self) -> Option<&Pixmap> { if let Pic::Cpu(p) = self { Some(p) } else { None } }
    fn gpu(&self) -> Option<&Rc<Tex>> { if let Pic::Gpu(t) = self { Some(t) } else { None } }
}
pub struct Seen { what: What, id: String, part: [f32; 4], pic: Pic, turn: u64 }
pub struct Dock {
    pub set: Set,
    pub pins: Vec<Value>,
    pub apps: Arc<Vec<App>>,
    pub desk: Desk,
    pub full: bool,
    pub items: Vec<Item>,
    cells: HashMap<String, Cell>,
    launching: HashMap<String, Instant>,
    leaving: HashMap<String, Instant>,
    /// number of the newest picture
    turn: u64,
    /// screens whose wallpaper is a playing video, and the number of its picture
    pub film: Vec<String>,
    pub frame: u64,
    /// when a window was last opened or closed
    pub churn: Option<Instant>,
    /// windows have begun to open, close or move
    pub stir: Option<Instant>,
    born: HashMap<String, Instant>,
    /// pictures of windows by purpose
    shots: Vec<Seen>,
    /// icons in the largest size they are shown in; None = there is no such icon
    pub icons: HashMap<String, Option<Arc<Pixmap>>>,
    pub icon_px: u32,
    stamps: HashMap<Stamp, Arc<Pixmap>>,
    /// for the graphics chip: the shadows of the icons at rest and at their largest
    shades: HashMap<(String, u32), Arc<Pixmap>>,
    /// wallpaper of every screen in half resolution, and the colour of the edge
    pub walls: HashMap<String, Arc<Pixmap>>,
    pub edge: [f32; 3],
    /// the wallpaper is there, or there is none
    pub ready: bool,
    /// changes with every picture behind the glass
    rev: u64,
    first: bool,
}

impl Dock {
    pub fn new(set: Set, pins: Vec<Value>) -> Dock {
        Dock { set, pins, apps: Default::default(), desk: Default::default(), full: false, items: vec![], cells: HashMap::new(), launching: HashMap::new(), leaving: HashMap::new(), turn: 0, film: vec![], frame: 0, churn: None, stir: None, born: HashMap::new(), shots: vec![], icons: HashMap::new(), icon_px: 0, stamps: HashMap::new(), shades: HashMap::new(), walls: HashMap::new(), edge: edge_colour([0.541, 0.604, 0.710], true), ready: false, rev: 0, first: true }
    }
    /// icons that are needed and not there yet
    pub fn missing(&self) -> Vec<String> {
        let mut v: Vec<String> = self.items.iter().filter(|i| i.kind != Kind::Sep).map(|i| i.icon.clone()).collect();
        if self.set.trash { v.push("user-trash-full".into()); }
        v.push(apps::NONE.into());
        v.retain(|n| !n.is_empty() && !self.icons.contains_key(n));
        v.sort();
        v.dedup();
        v
    }
    pub fn windows(&self, key: &str) -> Vec<&Client> {
        self.desk.wins.iter().filter(|c| !c.class.is_empty() && key_of(&self.apps, class_of(c)) == key).collect()
    }
    fn client(&self, id: &str) -> Option<&Client> { self.desk.wins.iter().find(|c| c.id == id) }
    /// a window of an application that isn't known yet
    pub fn stranger(&self) -> Option<&str> {
        self.desk.wins.iter().map(class_of).find(|c| !c.is_empty() && apps::lookup(&self.apps, c).is_none())
    }
    pub fn rebuild(&mut self, now: Instant) {
        if self.apps.is_empty() { return; }
        let wins = &self.desk.wins;
        self.born.retain(|k, _| wins.iter().any(|w| w.id == *k));
        for w in wins {
            // windows that were there before the Dock aren't new
            let t = if self.first { now - YOUNG } else { now };
            self.born.entry(w.id.clone()).or_insert(t);
        }
        if self.stir.is_some_and(|t| now >= t + STIR) { self.stir = None; self.rev += 1; }
        let stir = self.stir.is_some();
        self.shots.retain(|s| if s.what.space() { stir } else { wins.iter().any(|w| w.id == s.id) });
        let born = &self.born;
        let mut list = arrange(&self.set, &self.pins, &self.apps, wins, |c| born.get(&c.id).is_some_and(|t| now.duration_since(*t) >= YOUNG));
        self.launching.retain(|k, t| now.duration_since(*t) < LAUNCH && !list.iter().any(|i| i.key == *k && i.running));
        self.leaving.retain(|k, t| now.duration_since(*t) < LEAVE && list.iter().all(|i| i.key != *k));
        let mut left = std::mem::take(&mut self.leaving);
        if !self.first {
            for p in &self.items {
                if !p.leaving && list.iter().all(|i| i.key != p.key) { left.entry(p.key.clone()).or_insert(now); }
            }
            keep_leaving(&mut list, &self.items, |k| left.contains_key(k));
        }
        self.leaving = left;
        for i in &list {
            let first = self.first;
            let c = self.cells.entry(i.key.clone()).or_insert_with(|| {
                let mut appear = Ease::still(if first { 1.0 } else { 0.0 });
                appear.go(now, 1.0, 320.0, Curve::OutCubic);
                Cell { appear, lift: Lift::Down, seen: false }
            });
            if i.leaving { c.appear.go(now, 0.0, LEAVE.as_millis() as f32, Curve::InOutCubic) } else { c.appear.go(now, 1.0, 320.0, Curve::OutCubic) }
        }
        self.cells.retain(|k, _| list.iter().any(|i| i.key == *k));
        self.items = list;
        self.first = false;
    }
    /// the next moment something changes by itself
    pub fn next(&self) -> Option<Instant> {
        let young = self.born.values().map(|t| *t + YOUNG).filter(|_| self.set.thumbs && self.items.iter().filter(|i| i.kind == Kind::Win).count() < self.desk.wins.len());
        self.leaving.values().map(|t| *t + LEAVE).chain(self.launching.values().map(|t| *t + LAUNCH)).chain(young.filter(|t| *t > Instant::now())).chain(self.held(Instant::now())).chain(self.stir.map(|t| t + STIR)).min()
    }
    /// without Real-time glass the glass keeps its picture while windows open and close; until when
    fn held(&self, now: Instant) -> Option<Instant> { self.churn.map(|t| t + HOLD).filter(|t| !self.set.live && *t > now) }
    pub fn take(&mut self, s: Shot, g: Option<&Gpu>) {
        if s.what.space() && self.stir.is_none() { return; }
        let pic = match (s.pic, g) {
            (watch::Pic::Cpu(p), None) => Pic::Cpu(p),
            (watch::Pic::Cpu(p), Some(g)) => Pic::Gpu(Rc::new(g.upload(&p))),
            // a copy in the size that is needed: the original is drawn over soon
            (watch::Pic::Dma(d, (w, h)), Some(g)) => {
                let Some((from, to)) = g.import(&d, false).and_then(|f| Some((f, g.canvas(w, h, false)?))) else { return };
                g.on(&to, true).area(&from, [0.0, 0.0, to.w as f32, to.h as f32], 1.0, [0.0; 2], [0.0; 3], s.part);
                g.flush();
                Pic::Gpu(Rc::new(to))
            }
            (watch::Pic::Dma(..), None) => return,
        };
        if matches!(s.what, What::Glass | What::Space) { self.rev += 1; }
        self.shots.retain(|o| (&o.id, o.what) != (&s.id, s.what));
        self.turn += 1;
        self.shots.push(Seen { what: s.what, id: s.id, part: s.part, pic, turn: self.turn });
    }
    /// from the graphics chip to the processor or back: nothing that belongs to the other one is of use
    pub fn drop_pictures(&mut self) {
        self.shots.clear();
        self.stamps.clear();
        self.shades.clear();
        self.rev += 1;
    }
    pub fn moved(&mut self) { self.rev += 1; }
    /// part of the window, picture and its number
    pub fn picture(&self, id: &str, what: What) -> Option<([f32; 4], &Rc<Tex>, u64)> { self.shot(id, what).and_then(|s| Some((s.part, s.pic.gpu()?, s.turn))) }
    /// pictures for panels that are closed
    pub fn drop_panes(&mut self, keep: impl Fn(&str) -> bool) { self.shots.retain(|s| !matches!(s.what, What::Pane | What::SpacePane) || keep(&s.id)); }
    fn shot(&self, id: &str, what: What) -> Option<&Seen> { self.shots.iter().find(|s| s.id == id && s.what == what) }

    fn activate(&mut self, i: &Item, new: bool, now: Instant) -> Vec<Do> {
        match i.kind {
            Kind::Sep => return vec![],
            Kind::Trash => return vec![Do::OpenTrash],
            Kind::Win => return vec![Do::Focus(i.win.clone())],
            Kind::App => {}
        }
        let w = self.windows(&i.key);
        if !w.is_empty() && !new {
            // the next one of several
            let on = w.iter().position(|c| c.focus == 0).map_or(0, |n| (n + 1) % w.len());
            return vec![Do::Focus(w[on].id.clone())];
        }
        self.launching.insert(i.key.clone(), now);
        vec![Do::Launch(i.id.clone())]
    }
    fn toggle_pin(&self, i: &Item) -> Vec<Value> {
        let mut v: Vec<Value> = self.pins.iter().filter(|p| !pin_id(p).eq_ignore_ascii_case(&i.key)).cloned().collect();
        if v.len() == self.pins.len() && i.entry { v.push(i.id.as_str().into()); }
        v
    }
    pub fn menu(&self, i: &Item) -> Vec<Row> {
        // MacDock.qml translates every label when it draws it, window titles too
        let row = |t: &str, act: Pick| Row { label: super::lang::tr(t), act: Some(act), confirm: false, off: false };
        let line = || Row { label: String::new(), act: None, confirm: false, off: false };
        let mut m = match i.kind {
            Kind::Sep => return vec![],
            Kind::Win => vec![row("Show", Pick::Open(false)), row("Close", Pick::Do(Do::Close(vec![i.win.clone()])))],
            Kind::Trash => vec![row("Open", Pick::Open(false)), Row { confirm: true, off: !self.full, ..row("Empty Trash", Pick::Do(Do::EmptyTrash)) }],
            Kind::App => {
                let w = self.windows(&i.key);
                let mut m: Vec<Row> = w.iter().take(8).map(|c| row(&format!("{}{}", if c.focus == 0 { "✓  " } else { "" }, if c.title.is_empty() { &i.name } else { &c.title }), Pick::Do(Do::Focus(c.id.clone())))).collect();
                if !w.is_empty() { m.push(line()); }
                if i.entry {
                    m.push(row(if i.pinned { "Remove from Dock" } else { "Keep in Dock" }, Pick::Do(Do::Pins(self.toggle_pin(i)))));
                    m.push(row(if w.is_empty() { "Open" } else { "New Window" }, Pick::Open(true)));
                }
                if !w.is_empty() { m.extend([line(), row("Quit", Pick::Do(Do::Close(w.iter().map(|c| c.id.clone()).collect())))]); }
                m
            }
        };
        m.extend([line(), row("Settings…", Pick::Do(Do::Settings))]);
        m
    }

    /// draw the icons about to be needed, several at a time: magnifying goes through many sizes
    fn warm(&mut self, want: Vec<Stamp>, scale: f32) {
        if self.stamps.len() > 260 { self.stamps.clear(); }
        let none = self.icons.get(apps::NONE).cloned().flatten();
        let mut todo: Vec<(Stamp, Arc<Pixmap>)> = vec![];
        for k in want {
            if self.stamps.contains_key(&k) || todo.iter().any(|t| t.0 == k) { continue; }
            // not loaded yet: nothing; no such icon: the general one
            let src = match self.icons.get(&k.0) { Some(p) => p.clone().or(none.clone()), None if k.0.is_empty() => none.clone(), None => None };
            if let Some(p) = src { todo.push((k, p)); }
        }
        let tint = self.set.tint;
        let make = |(k, src): (Stamp, Arc<Pixmap>)| icon(&src, k.1, scale, k.2, tint).map(|p| (k, Arc::new(p)));
        if todo.len() < 3 { return self.stamps.extend(todo.into_iter().filter_map(make)); }
        let n = todo.len().div_ceil(6);
        let done: Vec<_> = std::thread::scope(|s| {
            let mut t = vec![];
            while !todo.is_empty() {
                let part = todo.split_off(todo.len().saturating_sub(n));
                t.push(s.spawn(move || part.into_iter().filter_map(make).collect::<Vec<_>>()));
            }
            t.into_iter().filter_map(|t| t.join().ok()).flatten().collect()
        });
        self.stamps.extend(done);
    }
    /// the picture of an icon, or the general one
    fn art(&self, name: &str) -> Option<&Arc<Pixmap>> {
        match self.icons.get(name) { Some(Some(p)) => Some(p), None if !name.is_empty() => None, _ => self.icons.get(apps::NONE)?.as_ref() }
    }
    /// shadows for icons of these sizes
    fn shade(&mut self, name: &str, sizes: [u32; 2], scale: f32) {
        if self.shades.len() > 400 { self.shades.clear(); }
        for w in sizes {
            if self.shades.contains_key(&(name.to_owned(), w)) { continue; }
            if let Some(p) = self.art(name).and_then(|a| shadow(a, w, scale)) { self.shades.insert((name.to_owned(), w), Arc::new(p)); }
        }
    }
    fn icon_of<'a>(&self, i: &'a Item) -> &'a str {
        if i.kind == Kind::Trash && self.full && !matches!(self.icons.get("user-trash-full"), Some(None)) { "user-trash-full" } else { &i.icon }
    }
    pub fn forget(&mut self) { self.stamps.clear(); self.shades.clear(); }
}

/// room around an icon for its shadow, in pixels
fn icon_pad(scale: f32) -> u32 { (14.0 * scale).ceil() as u32 }
/// size of a picture inside a square box, as Image.PreserveAspectFit, and its corner
fn fit(src: &Pixmap, w: u32) -> [u32; 4] {
    let k = w as f32 / src.width().max(src.height()) as f32;
    let (iw, ih) = (((src.width() as f32 * k).round() as u32).max(1), ((src.height() as f32 * k).round() as u32).max(1));
    [(w - iw.min(w)) / 2, (w - ih.min(w)) / 2, iw, ih]
}
/// the shadow alone: blur 0.55 of 32 px, 3 px down, 32 %
fn shade_of(art: &Pixmap, w: u32, [x0, y0]: [u32; 2], scale: f32) -> Option<Pixmap> {
    let pad = icon_pad(scale);
    let (n, x0, y0) = ((w + 2 * pad) as usize, (pad + x0) as usize, (pad + y0) as usize);
    // half the size is plenty for something this soft
    let m = n / 2 + 1;
    let mut a = vec![[0f32; 1]; m * m];
    for (y, row) in art.data().chunks_exact(art.width() as usize * 4).enumerate() {
        for (x, p) in row.chunks_exact(4).enumerate() { a[(y + y0) / 2 * m + (x + x0) / 2][0] += p[3] as f32 / 1020.0; }
    }
    glass::soft_blur_at(&mut a, m, m, 0.55, 0.25 * scale);
    let mut pm = Pixmap::new(n as u32, n as u32)?;
    let mut line = vec![0f32; m];
    for (y, row) in pm.data_mut().chunks_exact_mut(n * 4).enumerate() {
        let v = ((y as f32 + 0.5 - 3.0 * scale) / 2.0 - 0.5).max(0.0);
        let (r, f) = ((v as usize).min(m - 2), v.fract());
        for (x, l) in line.iter_mut().enumerate() { *l = (a[r * m + x][0] * (1.0 - f) + a[(r + 1) * m + x][0] * f) * 0.32 * 255.0; }
        for (x, p) in row.chunks_exact_mut(4).enumerate() {
            let c = x / 2;
            // between two of them: a quarter to either side
            let o = if x % 2 == 0 { c.saturating_sub(1) } else { (c + 1).min(m - 1) };
            p[3] = (line[c] * 0.75 + line[o] * 0.25 + 0.5) as u8;
        }
    }
    Some(pm)
}
fn shadow(src: &Pixmap, w: u32, scale: f32) -> Option<Pixmap> {
    let [x, y, iw, ih] = fit(src, w);
    shade_of(&glyph::resize(src, iw, ih)?, w, [x, y], scale)
}
/// MultiEffect: shadow, pressed and tinted colours
pub fn icon(src: &Pixmap, w: u32, scale: f32, pressed: bool, tint: Option<([f32; 3], f32)>) -> Option<Pixmap> {
    let [x0, y0, iw, ih] = fit(src, w);
    let mut art = glyph::resize(src, iw, ih)?;
    let mut pm = shade_of(&art, w, [x0, y0], scale)?;
    if pressed || tint.is_some() {
        let (c, s) = tint.unwrap_or(([0.0; 3], 0.0));
        let bright = if pressed { -0.3 } else { 0.0 } + 0.14 * s;
        for p in art.data_mut().chunks_exact_mut(4) {
            let al = p[3] as f32 / 255.0;
            let mut v = [p[0], p[1], p[2]].map(|v| v as f32 / 255.0);
            v = v.map(|v| (v - 0.5 * al) * (1.0 + 0.04 * s) + 0.5 * al + bright * al);
            let g = v[0] * 0.299 + v[1] * 0.587 + v[2] * 0.114;
            // coloured first, then paler towards the grey of before (measured from the original's pictures)
            for i in 0..3 { p[i] = ((g + (v[i] + (g * c[i] - v[i]) * s - g) * (1.0 - 0.75 * s)).clamp(0.0, al) * 255.0).round() as u8; }
        }
    }
    let pad = icon_pad(scale);
    blit(&mut pm, &art, ((pad + x0) as i32, (pad + y0) as i32), 1.0);
    Some(pm)
}

// ── one screen ──

#[derive(Clone, PartialEq, Debug)]
pub enum Pick {
    /// the item itself; true = a new window
    Open(bool),
    Do(Do),
}
#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub label: String,
    pub act: Option<Pick>,
    pub confirm: bool,
    pub off: bool,
}
pub struct Menu {
    item: Item,
    rows: Vec<Row>,
    /// middle of the icon it belongs to, width of the bubble
    cx: f32,
    w: f32,
    vis: Ease,
    grow: Ease,
    hover: Option<usize>,
    armed: Option<usize>,
    pub open: bool,
    skin: Option<Arc<Pixmap>>,
    /// with its rows, and which of them were marked
    face: Option<(Arc<Pixmap>, (Option<usize>, Option<usize>))>,
    mask: Option<Arc<Pixmap>>,
}
struct Drag {
    key: String,
    index: usize,
    target: usize,
    from: f32,
    x: f32,
    shift: f32,
}
/// something pulled out of the Dock
pub struct Tear {
    item: Item,
    at: (f32, f32),
    home: (f32, f32),
    since: Instant,
    state: Held,
    /// a window's address, its size while held, where it is on this screen now
    addr: String,
    size: (f32, f32),
    old: Option<[f32; 4]>,
    lift: Ease,
    /// the real window has taken over
    following: Option<Instant>,
}
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Hand,
    Home(Instant),
    Launch(Instant),
    /// only the last picture is still fading
    Gone,
}

pub struct View {
    pub name: String,
    /// size of the screen; everything here is in its coordinates
    pub w: f32,
    pub h: f32,
    /// a demonstration sits higher, above MacShell's own Dock, and doesn't hide
    pub raise: f32,
    pub scale: f32,
    mx: Ease,
    strength: Ease,
    slide: Ease,
    pub hover: Option<(f32, f32)>,
    revealed: bool,
    hide_at: Option<Instant>,
    press: Option<(String, u32, f32, f32)>,
    drag: Option<Drag>,
    pub tear: Option<Tear>,
    pub menu: Option<Menu>,
    tips: HashMap<String, Ease>,
    shifts: HashMap<String, Ease>,
    fades: HashMap<String, Ease>,
    bubbles: HashMap<String, (Arc<Pixmap>, u64, Arc<Pixmap>)>,
    back: Option<Back>,
    deep: Option<Deep>,
}
/// the same for the graphics chip
struct Deep { rev: u64, top: i32, raw: Tex, dock: Tex, bubble: Option<Tex> }
/// the desktop behind the Dock
struct Back {
    rev: u64,
    top: i32,
    raw: (usize, usize, Vec<[f32; 3]>),
    dock: Backdrop,
    bubble: Option<Backdrop>,
    /// the glass across the whole screen: where the last one was, and its picture if that was needed twice
    strip: Option<(Slab, (f32, f32), Option<Pixmap>)>,
}
struct Place {
    i: usize,
    /// left edge and width of the cell, magnification
    x: f32,
    w: f32,
    s: f32,
    appear: f32,
}
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    places: Vec<Place>,
}
fn half_up(v: f32) -> f32 { (v as f64 + 0.5 + 1e-4).floor() as f32 }

impl View {
    pub fn new(name: &str, w: f32, h: f32, scale: f32, raise: f32) -> View {
        View { name: name.into(), w, h, raise, scale, mx: Ease::still(0.0), strength: Ease::still(0.0), slide: Ease::still(-1.0), hover: None, revealed: false, hide_at: None, press: None, drag: None, tear: None, menu: None, tips: HashMap::new(), shifts: HashMap::new(), fades: HashMap::new(), bubbles: HashMap::new(), back: None, deep: None }
    }
    fn bottom(&self) -> f32 { self.h - self.raise }
    pub fn tucked(&self, d: &Dock) -> bool {
        let wants = match d.set.hide.as_str() { "always" => true, "smart" => d.desk.busy(&self.name), _ => false };
        wants && self.raise == 0.0 && !self.revealed && !self.menu.as_ref().is_some_and(|m| m.open) && self.drag.is_none() && !self.held()
    }
    fn held(&self) -> bool { self.tear.as_ref().is_some_and(|t| t.state == Held::Hand) }
    /// from here down the pointer magnifies
    fn active_top(&self, s: &Set) -> f32 { self.bottom() - s.margin - s.height() - s.grow() - 12.0 }
    /// bring every animation in line with the state
    pub fn settle(&mut self, d: &mut Dock, now: Instant) {
        if self.hide_at.is_some_and(|t| now >= t) && self.drag.is_none() { (self.hide_at, self.revealed) = (None, false); }
        let tucked = self.tucked(d);
        let away = if tucked { d.set.height() + d.set.margin + 6.0 } else { 0.0 };
        if self.slide.goal() < 0.0 { self.slide = Ease::still(away) } else { self.slide.go(now, away, 240.0, Curve::OutCubic) }
        let active = self.drag.is_some() || self.hover.is_some_and(|p| p.1 > self.active_top(&d.set)) && !tucked;
        self.strength.go(now, active as u8 as f32, 140.0, Curve::OutCubic);
        let on = self.on_label(d, now);
        for i in &d.items {
            let o = on.as_ref() == Some(&i.key);
            if o || self.tips.contains_key(&i.key) { self.tips.entry(i.key.clone()).or_insert(Ease::still(0.0)).go(now, o as u8 as f32, 120.0, Curve::Linear); }
            let torn = self.held() && self.tear.as_ref().is_some_and(|t| t.item.key == i.key);
            let f = if torn { 0.3 } else if self.drag.as_ref().is_some_and(|x| x.key == i.key) { 0.92 } else { 1.0 };
            if f < 1.0 || self.fades.contains_key(&i.key) { self.fades.entry(i.key.clone()).or_insert(Ease::still(1.0)).go(now, f, 220.0, Curve::OutCubic); }
        }
        self.tips.retain(|_, e| e.goal() > 0.0 || !e.done(now));
        self.fades.retain(|_, e| e.goal() < 1.0 || !e.done(now));
        self.bubbles.retain(|k, _| self.tips.contains_key(k));
        if let Some(g) = &self.drag {
            for (n, i) in d.items.iter().enumerate().filter(|i| i.1.key != g.key) {
                let to = if g.index < n && n <= g.target { -g.shift } else if g.target <= n && n < g.index { g.shift } else { 0.0 };
                if to != 0.0 || self.shifts.contains_key(&i.key) { self.shifts.entry(i.key.clone()).or_insert(Ease::still(0.0)).go(now, to, 160.0, Curve::OutCubic); }
            }
        }
        self.shifts.retain(|_, e| e.goal() != 0.0 || !e.done(now));
        // bouncing belongs to a Dock that can be seen
        for i in &d.items {
            let Some(c) = d.cells.get_mut(&i.key) else { continue };
            let wants = d.set.bounce && i.kind == Kind::App && d.launching.contains_key(&i.key);
            if tucked { (c.lift, c.seen) = (Lift::Down, false); continue; }
            if !c.resting(now) { continue; }
            c.lift = if wants { c.seen = true; Lift::Bounce(now) } else if std::mem::take(&mut c.seen) { Lift::Settle(now) } else { Lift::Down };
        }
        if self.menu.as_ref().is_some_and(|m| !m.open && m.vis.done(now)) { self.menu = None; }
        if let Some(t) = &mut self.tear {
            let up = if t.addr.is_empty() { 0.0 } else { ((self.h - self.raise - d.set.margin - d.set.height() - d.set.grow() - 12.0 - t.at.1) / 240.0).clamp(0.0, 1.0) };
            t.lift.go(now, 1.0 - (1.0 - up).powi(3), 140.0, Curve::OutCubic);
            let over = match t.state { Held::Hand => false, Held::Home(s) => now.duration_since(s).as_millis() >= 420, Held::Launch(s) => now.duration_since(s).as_millis() >= 460, Held::Gone => t.following.is_none_or(|s| now.duration_since(s).as_millis() >= 420) };
            if over { self.tear = None; }
        }
    }
    pub fn moving(&self, d: &Dock, now: Instant) -> bool {
        let e = |e: &Ease| !e.done(now);
        e(&self.mx) || e(&self.strength) || e(&self.slide) || self.tips.values().chain(self.shifts.values()).chain(self.fades.values()).any(e)
            || (self.slide.goal() == 0.0 && d.cells.values().any(|c| e(&c.appear) || !matches!(c.lift, Lift::Down)))
    }
    /// there is something of the Dock on the screen
    /// everything the graphics chip has to do before the picture itself; false: it can't
    pub fn prepare(&mut self, g: &Gpu, d: &Dock, liquid: bool) -> bool {
        self.back = None;
        !liquid || self.deep(g, d, self.menu.is_some() || !self.tips.is_empty()).is_some()
    }
    pub fn seen(&self, now: Instant) -> bool { self.slide.goal() == 0.0 || !self.slide.done(now) }
    pub fn next(&self) -> Option<Instant> { self.hide_at }

    pub fn shape(&self, d: &Dock, now: Instant) -> Shape {
        let s = &d.set;
        let n = d.items.iter().filter(|i| i.kind != Kind::Sep).count() as f32;
        let seps = d.items.len() as f32 - n;
        let left = (self.w - (n * (s.icon + s.spacing) + seps * (SEP + s.spacing) - s.spacing).max(0.0)) / 2.0;
        let (mx, on) = (self.mx.at(now), self.strength.at(now));
        let (mut a, mut b, mut x, mut places) = (0.0, 0.0, 0.0, vec![]);
        for (i, it) in d.items.iter().enumerate() {
            let line = it.kind == Kind::Sep;
            let c0 = a * (s.icon + s.spacing) + b * (SEP + s.spacing) + if line { SEP } else { s.icon } / 2.0;
            let far = (mx - left - c0).abs();
            let f = if line || far >= s.reach() { 0.0 } else { 0.5 * (1.0 + (std::f32::consts::PI * far / s.reach()).cos()) };
            let z = 1.0 + (s.mag - 1.0) * f * on;
            if line { b += 1.0 } else { a += 1.0 }
            let appear = d.cells.get(&it.key).map_or(1.0, |c| c.appear.at(now));
            let w = if line { SEP } else { s.icon * z } * appear;
            places.push(Place { i, x, w, s: z, appear });
            // a row skips what has no width
            if w > 0.0 { x += w + s.spacing; }
        }
        let row = (x - s.spacing).max(0.0);
        let w = row + 2.0 * HPAD;
        let dx = mid(self.w) - mid(w);
        let rx = dx + mid(w) - mid(row);
        for p in &mut places { p.x += rx; }
        Shape { x: dx, y: self.bottom() - s.margin - s.height() + self.slide.at(now), w, places }
    }
    /// icon width and its left edge
    fn art(&self, s: &Set, p: &Place) -> (f32, f32) {
        let w = half_up(s.icon * 0.99 * p.s * p.appear).max(1.0);
        (p.x + half_up((p.w - w) / 2.0), w)
    }
    fn cell_at<'a>(&self, d: &'a Dock, sh: &Shape, (x, y): (f32, f32), now: Instant) -> Option<(&'a Item, usize)> {
        let base = sh.y + TOP + d.set.icon;
        sh.places.iter().find(|p| {
            let i = &d.items[p.i];
            let dx = self.shifts.get(&i.key).map_or(0.0, |e| e.at(now));
            i.kind != Kind::Sep && !i.leaving && within([p.x + dx, base - self.art(&d.set, p).1, p.w, self.art(&d.set, p).1 + BOTTOM], x, y)
        }).map(|p| (&d.items[p.i], p.i))
    }
    fn on_label(&self, d: &Dock, now: Instant) -> Option<String> {
        if !d.set.labels || self.press.is_some() || self.drag.is_some() || self.held() || self.menu.as_ref().is_some_and(|m| m.open) { return None; }
        self.cell_at(d, &self.shape(d, now), self.hover?, now).map(|c| c.0.key.clone())
    }
    /// the part that takes clicks, in screen coordinates
    pub fn region(&self, d: &Dock, now: Instant) -> [i32; 4] {
        let b = self.bottom();
        if self.tucked(d) { return [0, b as i32 - 5, self.w as i32, 5]; }
        let s = self.shape(d, now);
        let y = if self.hover.is_some() { self.active_top(&d.set) } else { s.y };
        [s.x.floor() as i32, y.floor() as i32, s.w.ceil() as i32, (b - y).ceil() as i32]
    }

    // ── pointer ──

    pub fn motion(&mut self, d: &mut Dock, (x, y): (f32, f32), now: Instant) -> Vec<Do> {
        self.hover = Some((x, y));
        (self.revealed, self.hide_at) = (true, None);
        if self.drag.is_none() { self.mx.go(now, x, 55.0, Curve::OutQuad); }
        if let Some(m) = self.menu.as_mut().filter(|m| m.open) {
            let h = m.row_at(self.w, self.h - self.raise, &d.set, x, y);
            if h != m.hover { (m.hover, m.armed) = (h, None); }
            return vec![];
        }
        let mut out = vec![];
        if let Some(t) = self.tear.as_mut().filter(|t| t.state == Held::Hand) {
            t.at = (x, y);
            let up = self.h - self.raise - d.set.margin - d.set.height() - d.set.grow() - 12.0 - y;
            if t.following.is_some() { out.push(Do::Hypr(vec![t.go(d, &self.name)])) }
            // pulled up far enough to be as large as the window: the window takes over
            else if !t.addr.is_empty() && up >= 240.0 { out.push(Do::Hypr(t.hand_over(d, &self.name, now))); }
            return out;
        }
        let Some((key, 0x110, px, py)) = self.press.clone() else { return out };
        let sh = self.shape(d, now);
        let Some(n) = d.items.iter().position(|i| i.key == key) else { return out };
        let item = d.items[n].clone();
        if py - y > 56.0 && matches!(item.kind, Kind::App | Kind::Win) {
            if self.drag.take().is_some() { self.shifts.clear(); }
            let (ax, w) = self.art(&d.set, &sh.places[n]);
            let mut t = Tear { home: (ax + w / 2.0, sh.y + TOP + d.set.icon - w / 2.0), at: (x, y), item, since: now, state: Held::Hand, addr: String::new(), size: (900.0, 600.0), old: None, lift: Ease::still(0.0), following: None };
            if let (Some(c), Some(m)) = (d.client(&t.item.win), d.desk.mon(&self.name)) {
                t.addr = c.addr.clone();
                // something very large comes off in a comfortable size
                let k = (self.w * 0.78 / c.at[2].max(1.0)).min(self.h * 0.78 / c.at[3].max(1.0)).min(1.0);
                t.size = ((c.at[2] * k).round(), (c.at[3] * k).round());
                t.old = (c.ws == m.ws).then_some([c.at[0] - m.at.0, c.at[1] - m.at.1, c.at[2], c.at[3]]);
            }
            self.tear = Some(t);
            return out;
        }
        if item.kind != Kind::App || !item.pinned { return out; }
        if self.drag.is_none() {
            if (x - px).abs() < 8.0 { return out; }
            self.drag = Some(Drag { key, index: n, target: n, from: px, x, shift: sh.places[n].w + d.set.spacing });
        }
        if let Some(g) = &mut self.drag {
            g.x = x;
            let at = |i: usize| sh.places[i].x + sh.places[i].w / 2.0;
            let me = at(g.index) + x - g.from;
            g.target = (0..pinned(&d.items)).filter(|j| *j != g.index && at(*j) < me).count();
        }
        out
    }
    pub fn leave(&mut self, d: &Dock, now: Instant) {
        self.hover = None;
        self.hide_at = Some(now + d.set.delay);
        if let Some(m) = &mut self.menu { (m.hover, m.armed) = (None, None); }
    }
    /// `out`: beside the Dock, on the surface that is only there while the menu is open
    pub fn press(&mut self, d: &Dock, p: (f32, f32), button: u32, now: Instant) {
        if let Some(m) = self.menu.as_ref().filter(|m| m.open) {
            if m.row_at(self.w, self.bottom(), &d.set, p.0, p.1).is_none() && !within(m.rect(self.w, self.bottom(), &d.set), p.0, p.1) { self.close_menu(now); }
            return;
        }
        if self.press.is_some() { return; }
        self.press = self.cell_at(d, &self.shape(d, now), p, now).map(|c| (c.0.key.clone(), button, p.0, p.1));
    }
    pub fn close_menu(&mut self, now: Instant) {
        if let Some(m) = self.menu.as_mut().filter(|m| m.open) {
            m.open = false;
            m.hover = None;
            m.vis.go(now, 0.0, 110.0, Curve::Linear);
            m.grow.go(now, 0.96, 110.0, Curve::OutCubic);
        }
        self.press = None;
    }
    pub fn release(&mut self, d: &mut Dock, p: (f32, f32), button: u32, f: &Fonts, now: Instant) -> Vec<Do> {
        if let Some(m) = self.menu.as_mut().filter(|m| m.open) {
            if button != 0x110 { return vec![]; }
            let Some(n) = m.row_at(self.w, self.h - self.raise, &d.set, p.0, p.1) else { return vec![] };
            if m.rows[n].confirm && m.armed != Some(n) {
                m.armed = Some(n);
                return vec![];
            }
            let (act, item) = (m.rows[n].act.clone(), m.item.clone());
            self.close_menu(now);
            return match act { Some(Pick::Do(a)) => vec![a], Some(Pick::Open(new)) => d.activate(&item, new, now), None => vec![] };
        }
        let Some((key, b, ..)) = self.press.take_if(|p| p.1 == button) else { return vec![] };
        let top = self.active_top(&d.set) - 30.0;
        if let Some(t) = self.tear.as_mut().filter(|t| t.state == Held::Hand) {
            if !t.addr.is_empty() && (t.following.is_some() || t.at.1 < top) {
                // it simply stays where it is let go
                let mut v = if t.following.is_none() { t.hand_over(d, &self.name, now) } else { vec![] };
                v.push(format!("hl.dsp.window.set_prop({{ prop = \"no_anim\", value = \"0\", {} }})", t.sel()));
                t.state = Held::Gone;
                return vec![Do::Hypr(v)];
            }
            if t.at.1 < top {
                t.state = Held::Launch(now);
                let i = t.item.clone();
                return d.activate(&i, false, now);
            }
            t.state = Held::Home(now);
            return vec![];
        }
        if let Some(g) = self.drag.take() {
            self.shifts.clear();
            if g.target == g.index { return vec![]; }
            let ids: Vec<&str> = d.items[..pinned(&d.items)].iter().map(|i| i.id.as_str()).collect();
            return vec![Do::Pins(reorder(&d.pins, &ids, g.index, g.target))];
        }
        let sh = self.shape(d, now);
        let Some((item, n)) = self.cell_at(d, &sh, p, now).filter(|c| c.0.key == key).map(|c| (c.0.clone(), c.1)) else { return vec![] };
        if b != 0x111 { return d.activate(&item, b == 0x112, now); }
        self.open_menu(d, &item, sh.places[n].x + sh.places[n].w / 2.0, f, now);
        vec![]
    }
    pub fn open_menu(&mut self, d: &Dock, item: &Item, cx: f32, f: &Fonts, now: Instant) {
        let k = d.set.k();
        let fs = half_up(13.0 * k).max(9.0);
        let rows = d.menu(item);
        let w = |t: &str| f.line(t, fs, false, 0.0).width;
        let widest = rows.iter().map(|r| w(&r.label).max(if r.confirm { w(&super::lang::tr("Click again to confirm")) } else { 0.0 })).fold(0.0, f32::max);
        let width = (widest.ceil() + half_up(38.0 * k)).min(half_up(360.0 * k)).max(half_up(168.0 * k));
        let (mut vis, mut grow) = (Ease::still(0.0), Ease::still(0.96));
        vis.go(now, 1.0, 110.0, Curve::Linear);
        grow.go(now, 1.0, 110.0, Curve::OutCubic);
        self.menu = Some(Menu { item: item.clone(), rows, cx, w: width, vis, grow, hover: None, armed: None, open: true, skin: None, face: None, mask: None });
    }
    /// the menu of an item without a click, for looking at it
    pub fn demo(&mut self, d: &Dock, key: &str, f: &Fonts, now: Instant) {
        let sh = self.shape(d, now);
        let Some(p) = sh.places.iter().find(|p| d.items[p.i].key == key) else { return };
        self.open_menu(d, &d.items[p.i], p.x + p.w / 2.0, f, now);
    }
    /// middle of an item, for the same purpose
    pub fn place_of(&self, d: &Dock, key: &str, now: Instant) -> Option<(f32, f32)> {
        let sh = self.shape(d, now);
        sh.places.iter().find(|p| d.items[p.i].key == key).map(|p| (p.x + p.w / 2.0, sh.y + TOP + d.set.icon / 2.0))
    }

    // ── what is behind the glass ──

    /// first row of the desktop that is needed: the Dock with what its glass bends into it, its labels, or the menu as well
    fn back_top(&self, d: &Dock) -> f32 {
        let s = &d.set;
        let h = if self.menu.is_some() { s.menu_surface() + 40.0 } else if s.labels && (self.hover.is_some() || !self.tips.is_empty()) { s.surface() + 40.0 } else { s.margin + (s.strength * 40.0 + 12.0).max(s.height() + 24.0) };
        (((self.bottom() - h).max(0.0)) / 2.0).floor() * 2.0
    }
    /// pictures to lay over the wallpaper, from the bottom to the top, and what each is a part of (on this screen): the windows, or
    /// the workspace as a whole while they move
    fn stack<'a>(&self, d: &'a Dock, m: &Mon) -> Vec<(&'a Seen, [f32; 4])> {
        if let Some(s) = d.shot(&m.ws_name, What::Space).filter(|_| m.special == 0) { return vec![(s, [0.0, 0.0, self.w, self.h])]; }
        let mut l: Vec<&Client> = d.desk.shown(m).collect();
        // floating ones on top, the last used highest
        l.sort_by_key(|c| if c.floating { 100 - c.focus.min(90) } else { 0 });
        l.into_iter().filter_map(|c| Some((d.shot(&c.id, What::Glass)?, [c.at[0] - m.at.0, c.at[1] - m.at.1, c.at[2], c.at[3]]))).collect()
    }
    pub fn wants(&self, d: &Dock, liquid: bool, now: Instant) -> Vec<Want> {
        let mut v = vec![];
        if let Some(t) = self.tear.as_ref().filter(|t| !t.addr.is_empty()) {
            let k = self.scale;
            v.push(Want { id: t.item.win.clone(), what: What::Full, part: [0.0, 0.0, 1.0, 1.0], size: ((t.size.0 * k) as u32, (t.size.1 * k) as u32), every: Duration::from_millis(33) });
        }
        let Some(m) = d.desk.mon(&self.name).filter(|_| self.seen(now)) else { return v };
        // also while it slides away: a new window is what sends it away, and its glass shows that window
        if liquid && d.held(now).is_none() {
            let top = self.back_top(d);
            if d.set.live && m.special == 0 {
                let part = [0.0, top / self.h, 1.0, (self.bottom() - top) / self.h];
                v.push(Want { id: m.ws_name.clone(), what: What::Space, part, size: ((self.w / 2.0) as u32, ((self.bottom() - top) / 2.0) as u32), every: if d.stir.is_some() { super::live::EVERY } else { watch::ASLEEP } });
            }
            for c in d.desk.shown(m) {
                let [x, y, w, h] = [c.at[0] - m.at.0, c.at[1] - m.at.1, c.at[2], c.at[3]];
                let (x0, y0, x1, y1) = (x.max(0.0), y.max(top), (x + w).min(self.w), (y + h).min(self.bottom()));
                if x1 - x0 < 2.0 || y1 - y0 < 2.0 { continue; }
                v.push(Want { id: c.id.clone(), what: What::Glass, part: [(x0 - x) / w, (y0 - y) / h, (x1 - x0) / w, (y1 - y0) / h], size: (((x1 - x0) / 2.0) as u32, ((y1 - y0) / 2.0) as u32), every: super::live::EVERY });
            }
        }
        if d.set.capture {
            let px = (d.set.icon * d.set.mag * self.scale).ceil();
            for c in d.items.iter().filter(|i| i.kind == Kind::Win).filter_map(|i| d.client(&i.win)) {
                let k = px / c.at[2].max(c.at[3]).max(1.0);
                v.push(Want { id: c.id.clone(), what: What::Thumb, part: [0.0, 0.0, 1.0, 1.0], size: (((c.at[2] * k) as u32).max(1), ((c.at[3] * k) as u32).max(1)), every: Duration::from_millis(if self.hover.is_some() { 33 } else { 2000 }) });
            }
        }
        v
    }
    /// `look` on the graphics chip
    fn deep(&mut self, g: &Gpu, d: &Dock, bubble: bool) -> Option<()> {
        let top = self.back_top(d) as i32;
        if self.deep.as_ref().is_none_or(|b| b.rev != d.rev || b.top != top) {
            let (w, end) = ((self.w / 2.0).floor(), ((self.bottom() - top as f32) / 2.0).floor());
            let raw = g.canvas(w as u32, end as u32 + 20, true)?;
            let p = g.on(&raw, true);
            let t = Transform::identity();
            match d.walls.get(&self.name) {
                Some(q) => {
                    let (pw, ph) = (q.width() as f32, q.height() as f32);
                    p.draw(super::gpu::Prog::Copy, [0.0, 0.0, w, end], 1.0, &[[0.0, top as f32 / 2.0 / ph, w / pw, end / ph]], [Some(&g.keep(q)), None], false);
                }
                None => {
                    // the original's placeholder
                    let mut q = Pixmap::new(65, 1)?;
                    for (x, o) in q.data_mut().chunks_exact_mut(4).enumerate() {
                        let t = x as f32 / 32.0;
                        let (a, b, t) = if t < 1.0 { ([0.184, 0.420, 1.0], [0.706, 0.298, 1.0], t) } else { ([0.706, 0.298, 1.0], [1.0, 0.541, 0.239], t - 1.0) };
                        for c in 0..3 { o[c] = ((a[c] + (b[c] - a[c]) * t as f64) * 255.0) as u8; }
                        o[3] = 255;
                    }
                    p.picture(&g.upload(&q), [0.0, 0.0, w, end], 1.0);
                }
            }
            if let Some(m) = d.desk.mon(&self.name) {
                for (s, at) in self.stack(d, m) {
                    let Some(t) = s.pic.gpu() else { continue };
                    let (x, y) = ((at[0] + s.part[0] * at[2]) / 2.0, (at[1] + s.part[1] * at[3] - top as f32) / 2.0);
                    p.picture(t, [x, y, s.part[2] * at[2] / 2.0, s.part[3] * at[3] / 2.0], 1.0);
                }
            }
            // the blur also sees that there is nothing below the screen
            p.rect([0.0, end, w, 20.0], 0.0, [0.0; 2], Color::BLACK, t);
            let dock = g.mixed(&raw, glass::soft((d.set.blur + 8.0) * 1.5 / 64.0 / 2.0, 1.0))?;
            self.deep = Some(Deep { rev: d.rev, top, raw, dock, bubble: None });
        }
        let b = self.deep.as_mut()?;
        if bubble && b.bubble.is_none() { b.bubble = Some(g.mixed(&b.raw, glass::soft(0.85, 0.5))?); }
        Some(())
    }
    /// wallpaper and windows, half as large, blurred for the Dock and (much more) for the bubbles
    fn look(&mut self, d: &Dock, bubble: bool) {
        let top = self.back_top(d) as i32;
        let fresh = self.back.as_ref().is_some_and(|b| b.rev == d.rev && b.top == top);
        if !fresh {
            // the blur also sees that there is nothing below the screen
            let (w, h) = ((self.w / 2.0) as usize, ((self.bottom() - top as f32) / 2.0) as usize + 20);
            let mut px = vec![[0f32; 3]; w * h];
            let end = h - 20;
            for (y, row) in px.chunks_exact_mut(w).take(end).enumerate() {
                match d.walls.get(&self.name) {
                    Some(p) => {
                        let (pw, ph) = (p.width() as usize, p.height() as usize);
                        let line = &p.data()[((y + top as usize / 2).min(ph - 1)) * pw * 4..][..pw * 4];
                        for (x, q) in row.iter_mut().enumerate() { let s = &line[x.min(pw - 1) * 4..][..3]; *q = [s[0], s[1], s[2]].map(|v| v as f32 / 255.0); }
                    }
                    // the original's placeholder
                    None => for (x, q) in row.iter_mut().enumerate() {
                        let t = (x as f32 + 0.5) / w as f32 * 2.0;
                        let (a, b, t) = if t < 1.0 { ([0.184, 0.420, 1.0], [0.706, 0.298, 1.0], t) } else { ([0.706, 0.298, 1.0], [1.0, 0.541, 0.239], t - 1.0) };
                        *q = std::array::from_fn(|c: usize| a[c] + (b[c] - a[c]) * t);
                    },
                }
            }
            if let Some(m) = d.desk.mon(&self.name) {
                for (s, at) in self.stack(d, m) {
                    let Some(pic) = s.pic.cpu() else { continue };
                    let (x, y) = ((at[0] + s.part[0] * at[2]) / 2.0, (at[1] + s.part[1] * at[3] - top as f32) / 2.0);
                    let (dw, dh) = (s.part[2] * at[2] / 2.0, s.part[3] * at[3] / 2.0);
                    let (sw, sh) = (pic.width() as usize, pic.height() as usize);
                    let from = |v: f32| v.round().max(0.0) as usize;
                    for r in from(y)..from(y + dh).min(end) {
                        let v = (((r as f32 + 0.5 - y) / dh * sh as f32).max(0.0) as usize).min(sh - 1);
                        for q in from(x)..from(x + dw).min(w) {
                            let u = (((q as f32 + 0.5 - x) / dw * sw as f32).max(0.0) as usize).min(sw - 1);
                            let p = &pic.data()[(v * sw + u) * 4..][..4];
                            let (o, keep) = (&mut px[r * w + q], 1.0 - p[3] as f32 / 255.0);
                            for c in 0..3 { o[c] = p[c] as f32 / 255.0 + o[c] * keep; }
                        }
                    }
                }
            }
            let mut a = px.clone();
            // half resolution from 8 px on, as the original
            let e = d.set.blur + 8.0;
            glass::soft_blur_at(&mut a, w, h, e * 1.5 / 64.0 / 2.0, 1.0);
            let back = |px| Backdrop { x: 0.0, y: top as f32, w, h, px, k: 0.5, id: glass::fresh(), todo: None, ready: Default::default() };
            self.back = Some(Back { rev: d.rev, top, raw: (w, h, px), dock: back(a), bubble: None, strip: None });
        }
        if let Some(b) = self.back.as_mut().filter(|b| bubble && b.bubble.is_none()) {
            let (w, h, mut px) = b.raw.clone();
            glass::soft_blur_at(&mut px, w, h, 0.85, 0.5);
            b.bubble = Some(Backdrop { x: 0.0, y: b.top as f32, w, h, px, k: 0.5, id: glass::fresh(), todo: None, ready: Default::default() });
        }
    }

    // ── drawing ──

    /// `g`: the chip `pm` draws with. What it needs is prepared first: `prepare`
    pub fn draw(&mut self, pm: &mut Brush, d: &mut Dock, set: &Settings, f: &Fonts, out: Transform, liquid: bool, now: Instant) {
        let sh = self.shape(d, now);
        let (s, k) = (d.set.clone(), out.sx);
        let (h, y) = (s.height(), sh.y);
        if y > self.bottom() + 2.0 { return; }
        let r = s.radius.min(h / 2.0).min(sh.w / 2.0);
        if liquid {
            let g = Slab { w: sh.w, h, x: sh.x, y, radius: s.radius, thickness: 30.0 / 1.6, strength: s.strength, tint: s.opacity, rim: s.rim * 0.20, grain: s.grain * 1.5, shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark: true, split: 1.0, dock: true };
            match pm { Brush::Gpu(p) => {
                let Some(b) = &self.deep else { return };
                p.glass(&g, (out.tx + sh.x * k, out.ty + y * k), k, (&b.dock, b.place(self.w)), 1.0);
            } Brush::Cpu(pm) => {
            self.look(d, !self.tips.is_empty());
            let Some(b) = &mut self.back else { return };
            let (dx, dy) = (out.tx + (sh.x - PAD) * k, out.ty + (y - PAD) * k);
            let off = (dx - dx.floor(), dy - dy.floor());
            // the widest that can be needed, ends off the screen
            let all = Slab { x: -80.0, w: self.w + 160.0, ..g.clone() };
            let ax = out.tx + (all.x - PAD) * k;
            let at = (ax - ax.floor(), off.1);
            let again = b.strip.as_ref().is_some_and(|s| s.0 == all && s.1 == at);
            if !again { b.strip = Some((all, at, None)); }
            else if let Some((all, at, p @ None)) = &mut b.strip { *p = all.render(&b.dock, k, *at); }
            let strip = b.strip.as_ref().and_then(|s| s.2.as_ref()).map(|p| (p, (dx.floor() - ax.floor()) as i32));
            if let Some(p) = g.render_on(&b.dock, k, off, strip) { blit(pm, &p, (dx.floor() as i32, dy.floor() as i32), 1.0); }
            } }
        } else {
            pm.fill(sh.x, y, sh.w, h, r, rgba(0.10, 0.10, 0.11, s.opacity), out);
            pm.border(sh.x, y, sh.w, h, r - 0.35, 0.25, rgba(1.0, 1.0, 1.0, 0.06), out);
        }
        pm.border(sh.x, y, sh.w, h, r, 1.25, rgba(d.edge[0], d.edge[1], d.edge[2], 0.16), out);
        sides(pm, [sh.x, y, sh.w, h], r, out);
        if !liquid {
            let c = d.edge.map(|c| c + (1.0 - c) * 0.42);
            pm.border(sh.x, y, sh.w, h, r, 0.35, rgba(c[0], c[1], c[2], 0.72 * 0.12), out);
        }
        // the one being dragged is above the others
        let held = self.drag.as_ref().map(|g| g.index);
        let order = (0..sh.places.len()).filter(|i| Some(*i) != held).chain(held.filter(|i| *i < sh.places.len()));
        let want = sh.places.iter().filter(|p| p.w > 0.0 && d.items[p.i].kind != Kind::Sep).map(|p| {
            let i = &d.items[p.i];
            (d.icon_of(i).to_owned(), (self.art(&s, p).1 * k).round().max(1.0) as u32, self.pressed(&s, i, p, y + TOP + s.icon))
        }).collect();
        if let Brush::Gpu(_) = pm {
            let both = [s.icon, s.icon * s.mag].map(|v| (v * k).round().max(1.0) as u32);
            for n in sh.places.iter().filter(|p| p.w > 0.0 && d.items[p.i].kind != Kind::Sep).map(|p| d.icon_of(&d.items[p.i]).to_owned()).collect::<Vec<_>>() { d.shade(&n, both, k); }
        } else { d.warm(want, k); }
        for n in order { self.cell(pm, d, &s, &sh, n, out, now); }
        for p in &sh.places {
            let i = &d.items[p.i];
            let Some(a) = self.tips.get(&i.key).map(|e| e.at(now)).filter(|a| *a > 0.0) else { continue };
            self.label(pm, d, &s, i, p, y, a, set.dark, f, out, liquid, now);
        }
    }
    fn pressed(&self, s: &Set, i: &Item, p: &Place, base: f32) -> bool {
        let w = self.art(s, p).1;
        self.press.as_ref().is_some_and(|q| q.0 == i.key) && self.drag.is_none() && self.hover.is_some_and(|h| within([p.x, base - w, p.w, w + BOTTOM], h.0, h.1))
    }
    #[allow(clippy::too_many_arguments)]
    fn cell(&self, pm: &mut Brush, d: &Dock, s: &Set, sh: &Shape, n: usize, out: Transform, now: Instant) {
        let (p, it) = (&sh.places[n], d.items[n].clone());
        if p.w <= 0.0 { return; }
        let (k, base) = (out.sx, sh.y + TOP + s.icon);
        let drag = self.drag.as_ref().filter(|g| g.key == it.key);
        let dx = drag.map_or_else(|| self.shifts.get(&it.key).map_or(0.0, |e| e.at(now)), |g| g.x - g.from);
        let a = self.fades.get(&it.key).map_or(1.0, |e| e.at(now)) * if it.leaving { p.appear } else { 1.0 };
        if it.kind == Kind::Sep {
            let l = s.icon * 0.85;
            // centred on whole pixels, as anchors do
            return pm.fill(p.x + mid(p.w) - mid(1.0), sh.y + TOP + mid(s.icon) - mid(l), 1.0, l, 0.0, rgba(1.0, 1.0, 1.0, 0.28 * a), out);
        }
        let (ax, w) = self.art(s, p);
        let up = half_up(d.cells.get(&it.key).map_or(0.0, |c| c.lift(now)) * s.icon);
        let down = self.pressed(s, &it, p, base);
        let (x, y) = (ax + dx, base - up - w);
        match d.shot(&it.win, What::Thumb).filter(|_| it.kind == Kind::Win && s.capture) {
            None => {
                let (n, pad) = ((w * k).round().max(1.0) as u32, icon_pad(k) as i32);
                if let Brush::Gpu(g) = pm {
                    // whole pixels at rest; growing it glides between them
                    let still = (w - s.icon).abs() < 0.01;
                    let px = if still { n as f32 } else { w * k };
                    let at = |v: f32| if still { v.round() } else { v };
                    let (px0, py0) = (at(out.tx + x * k), at(out.ty + (y + w) * k) - px);
                    self.icon(g, d, s, d.icon_of(&it), [px0, py0, px], down, k, a);
                } else if let Some(q) = d.stamps.get(&(d.icon_of(&it).to_owned(), n, down)) { pm.put(q, ((out.tx + x * k).round() as i32 - pad, (out.ty + (y + w) * k).round() as i32 - n as i32 - pad), a); }
            }
            Some(t) => {
                let ar = { let (w, h) = t.pic.size(); w / h };
                let tw = w.min(w * ar);
                let th = tw / ar;
                let (tx, ty) = (x + (w - tw) / 2.0, y + (w - th) / 2.0);
                pm.fill(tx, ty + 3.0, tw, th, 5.0, rgba(0.0, 0.0, 0.0, 0.32 * a), out);
                match (&mut *pm, &t.pic) {
                    (Brush::Gpu(g), Pic::Gpu(t)) => g.area(t, [(out.tx + tx * k).round(), (out.ty + ty * k).round(), (tw * k).round().max(1.0), (th * k).round().max(1.0)], a, [0.0; 2], [0.0; 3], [0.0, 0.0, 1.0, 1.0]),
                    (Brush::Cpu(pm), Pic::Cpu(t)) => if let Some(q) = glyph::resize(t, (tw * k).round().max(1.0) as u32, (th * k).round().max(1.0) as u32) { blit(pm, &q, ((out.tx + tx * k).round() as i32, (out.ty + ty * k).round() as i32), a); },
                    _ => {}
                }
                if down { pm.fill(tx, ty, tw, th, 3.0, rgba(0.0, 0.0, 0.0, 0.3 * a), out); }
                pm.border(tx, ty, tw, th, 3.0, 1.0, rgba(1.0, 1.0, 1.0, 0.28 * a), out);
                let b = w * 0.46;
                let own = d.icons.get(&it.icon).and_then(|p| p.as_ref());
                if let Brush::Gpu(g) = pm {
                    if let Some(p) = own { let n = (b * k).round(); g.area(&g.gpu().keep(p), [(out.tx + (x + w - b + 3.0) * k).round(), (out.ty + (y + w - b + 3.0) * k).round(), n, n], a, [0.0; 2], [0.0; 3], [0.0, 0.0, 1.0, 1.0]); }
                } else if let Some(q) = own.and_then(|p| glyph::resize(p, (b * k).round() as u32, (b * k).round() as u32)).map(Arc::new) {
                    pm.put(&q, ((out.tx + (x + w - b + 3.0) * k).round() as i32, (out.ty + (y + w - b + 3.0) * k).round() as i32), a);
                }
            }
        }
        if it.running && s.dots {
            pm.fill(p.x + dx + mid(p.w) - mid(4.0), base + 3.0, 4.0, 4.0, 2.0, rgba(1.0, 1.0, 1.0, 0.85 * a), out);
        }
    }
    /// an icon of any size: its shadow is mixed from the smallest and the largest one
    #[allow(clippy::too_many_arguments)]
    fn icon(&self, g: &super::gpu::Pass, d: &Dock, s: &Set, name: &str, [x, y, w]: [f32; 3], down: bool, k: f32, a: f32) {
        let Some(p) = d.art(name) else { return };
        let (rest, big) = (s.icon * k, s.icon * s.mag * k);
        let t = if big > rest + 1.0 { ((w - rest) / (big - rest)).clamp(0.0, 1.0) } else { 0.0 };
        for (n, a) in [(rest, a * (1.0 - t)), (big, a * t)] {
            let n = n.round().max(1.0);
            let Some(q) = d.shades.get(&(name.to_owned(), n as u32)).filter(|_| a > 0.0) else { continue };
            // the icon in it lies exactly under the real one
            let (z, pad) = (w / n, icon_pad(k) as f32);
            g.picture(&g.gpu().keep(q), [x - pad * z, y - pad * z, q.width() as f32 * z, q.height() as f32 * z], a);
        }
        let z = w / p.width().max(p.height()) as f32;
        let (iw, ih) = (p.width() as f32 * z, p.height() as f32 * z);
        let (c, t) = d.set.tint.unwrap_or(([0.0; 3], 0.0));
        let at = |v: f32| if w.fract() == 0.0 { v.floor() } else { v };
        g.area(&g.gpu().keep(p), [x + at((w - iw) / 2.0), y + at((w - ih) / 2.0), iw, ih], a, [if down { -0.3 } else { 0.0 } + 0.14 * t, t], c, [0.0, 0.0, 1.0, 1.0]);
    }
    #[allow(clippy::too_many_arguments)]
    fn label(&mut self, pm: &mut Brush, d: &Dock, s: &Set, i: &Item, p: &Place, y: f32, a: f32, dark: bool, f: &Fonts, out: Transform, liquid: bool, now: Instant) {
        let (k, scale) = (s.k(), out.sx);
        let title = d.client(&i.win).map(|c| c.title.as_str()).filter(|t| !t.is_empty()).unwrap_or(&i.name);
        let sub = if i.kind == Kind::Win && !i.name.is_empty() && i.name != title { i.name.as_str() } else { "" };
        let room = half_up(320.0 * k);
        let tl = f.fit(title, half_up(13.0 * k).max(9.0), false, room);
        let sl = f.fit(sub, half_up(10.2 * k).max(8.0), false, room);
        let b = Bubble { body: if sub.is_empty() { 26.0 } else { 32.0 } * k, w: tl.width.max(sl.width).ceil() + 2.0 * half_up(12.0 * k), r: 11.7 * k, tail: (21.0 * k, 5.8 * k, 2.4 * k), tail_x: None, k, dark };
        let up = half_up(d.cells.get(&i.key).map_or(0.0, |c| c.lift(now)) * s.icon);
        let x = p.x + mid(p.w) - mid(b.w);
        let y = y + TOP + s.icon - self.art(s, p).1 - up - (b.body + b.tail.1) - half_up(9.0 * k);
        // the outline is the same wherever it is: it moves with the magnified icon
        let mut key = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&(title, sub, dark, liquid, scale.to_bits()), &mut key);
        let key = std::hash::Hasher::finish(&key);
        if self.bubbles.get(&i.key).is_none_or(|c| c.1 != key) {
            let Some(mut skin) = b.skin(scale, liquid) else { return };
            let t = Transform::from_scale(scale, scale).pre_translate(ROOM, ROOM);
            let mut line = |l: &super::text::Line, cy: f32, a: f32| f.draw(&mut skin, l, mid(b.w) - mid(l.width.ceil()), cy - mid(l.height.ceil()) + l.ascent, if dark { rgba(1.0, 1.0, 1.0, a) } else { rgba(0.0, 0.0, 0.0, a) }, t);
            if sub.is_empty() { line(&tl, b.body / 2.0 + 0.5 * k, if dark { 0.92 } else { 0.86 }) } else {
                line(&tl, 9.2 * k, if dark { 0.92 } else { 0.86 });
                line(&sl, 22.4 * k, if dark { 0.60 } else { 0.58 });
            }
            let Some(mask) = b.mask(scale) else { return };
            self.bubbles.insert(i.key.clone(), (Arc::new(skin), key, Arc::new(mask)));
        }
        let Some((skin, _, mask)) = self.bubbles.get(&i.key) else { return };
        let (px, py) = ((out.tx + (x - ROOM) * scale).round() as i32, (out.ty + (y - ROOM) * scale).round() as i32);
        match pm {
            Brush::Gpu(g) => if let Some((q, back)) = self.deep.as_ref().filter(|_| liquid).and_then(|q| Some((q, q.bubble.as_ref()?))) { b.shine(g, back, q.place(self.w), mask, out, [px as f32, py as f32], 1.0, a) },
            Brush::Cpu(pm) => if let Some(back) = self.back.as_ref().and_then(|b| b.bubble.as_ref()).filter(|_| liquid) {
                if let Some(g) = b.glass(back, scale, (x, y)) { blit(pm, &g, (px, py), a); }
            },
        }
        pm.put(skin, (px, py), a);
    }
    /// place of the menu's surface on the screen
    pub fn menu_bounds(&self, d: &Dock) -> Option<[i32; 4]> {
        let [x, y, w, h] = self.menu.as_ref()?.rect(self.w, self.bottom(), &d.set);
        let (x0, y0) = ((x - ROOM).floor().max(0.0), (y - ROOM).floor().max(0.0));
        Some([x0 as i32, y0 as i32, ((x + w + ROOM).ceil().min(self.w) - x0) as i32, ((y + h + 12.0 * d.set.k() + ROOM).ceil().min(self.h) - y0) as i32])
    }
    pub fn draw_menu(&mut self, pm: &mut Brush, d: &Dock, set: &Settings, f: &Fonts, out: Transform, liquid: bool, now: Instant) {
        if liquid && matches!(pm, Brush::Cpu(_)) { self.look(d, true); }
        let bottom = self.bottom();
        let Some(m) = &mut self.menu else { return };
        let [x, y, w, h] = m.rect(self.w, bottom, &d.set);
        let (k, scale) = (d.set.k(), out.sx);
        let b = Bubble { body: h, w, r: 16.0 * k, tail: (24.0 * k, 9.0 * k, 3.6 * k), tail_x: Some(m.cx - x), k, dark: set.dark };
        if m.skin.is_none() { (m.skin, m.mask) = (b.skin(scale, liquid).map(Arc::new), b.mask(scale).map(Arc::new)); }
        let (Some(skin), Some(mask)) = (&m.skin, &m.mask) else { return };
        if m.face.as_ref().is_none_or(|f| f.1 != (m.hover, m.armed)) {
        let mut face = Pixmap::clone(skin);
        let all = &mut face;
        let t = Transform::from_scale(scale, scale).pre_translate(ROOM, ROOM);
        let g = |a: f32, b: f32| if set.dark { rgba(1.0, 1.0, 1.0, a) } else { rgba(0.0, 0.0, 0.0, b) };
        let (pad, side, fs) = (half_up(5.0 * k), half_up(11.0 * k), half_up(13.0 * k).max(9.0));
        let mut at = pad;
        for (n, r) in m.rows.iter().enumerate() {
            let rh = row_h(r, k);
            if r.act.is_none() { super::panel::fill(all, pad, at + mid(rh) - mid(1.0), w - 2.0 * pad, 1.0, 0.0, g(0.14, 0.12), t); } else {
                let (on, armed) = (m.hover == Some(n) && !r.off, m.armed == Some(n));
                if on { super::panel::fill(all, pad, at, w - 2.0 * pad, rh, half_up(8.0 * k), if armed { rgba(1.0, 0.271, 0.227, 1.0) } else { rgba(d.set.accent[0], d.set.accent[1], d.set.accent[2], 1.0) }, t); }
                let sure = super::lang::tr("Click again to confirm");
                let l = f.fit(if armed { &sure } else { &r.label }, fs, false, w - 2.0 * pad - 2.0 * side);
                f.draw(all, &l, pad + side, at + mid(rh) - mid(l.height.ceil()) + l.ascent, if on { Color::WHITE } else if r.off { g(0.30, 0.28) } else { g(0.92, 0.86) }, t);
            }
            at += rh;
        }
        m.face = Some((Arc::new(face), (m.hover, m.armed)));
        }
        let Some((all, _)) = &m.face else { return };
        let (z, a) = (m.grow.at(now), m.vis.at(now));
        // grows out of the bottom edge
        let (ox, oy) = (x + w / 2.0, y + h + b.tail.1);
        let (px, py) = (out.tx + (ox + (x - ROOM - ox) * z) * scale, out.ty + (oy + (y - ROOM - oy) * z) * scale);
        let still = (z - 1.0).abs() < 1e-3;
        let (z, px, py) = if still { (1.0, px.round(), py.round()) } else { (z, px, py) };
        match pm {
            Brush::Gpu(g) => if let Some((q, back)) = self.deep.as_ref().filter(|_| liquid).and_then(|q| Some((q, q.bubble.as_ref()?))) { b.shine(g, back, q.place(self.w), mask, out, [px, py], z, a) },
            Brush::Cpu(pm) => if let Some(q) = self.back.as_ref().and_then(|q| q.bubble.as_ref()).filter(|_| liquid).and_then(|q| b.glass(q, scale, (x, y))) {
                // as one picture, so that nothing shines through while it fades
                let mut q = q;
                blit(&mut q, all, (0, 0), 1.0);
                if still { blit(pm, &q, (px as i32, py as i32), a) } else { super::cc::blit_scaled(pm, &q, z, (px, py), a) }
                return;
            },
        }
        if still { pm.put(all, (px as i32, py as i32), a) } else { pm.scaled(all, z, (px, py), a) }
    }
    pub fn menu_moving(&self, now: Instant) -> bool { self.menu.as_ref().is_some_and(|m| !m.vis.done(now) || !m.open) }
    pub fn menu_open(&self) -> bool { self.menu.as_ref().is_some_and(|m| m.open) }

    /// what has been pulled out of the Dock, over the whole screen
    pub fn draw_tear(&self, pm: &mut Brush, d: &Dock, out: Transform, now: Instant) {
        let Some(t) = &self.tear else { return };
        let (k, ms) = (out.sx, |s: Instant| now.duration_since(s).as_secs_f32() * 1000.0);
        let quint = |v: f32| 1.0 - (1.0 - v.min(1.0)).powi(5);
        let cubic = |v: f32| 1.0 - (1.0 - v.min(1.0)).powi(3);
        if !t.addr.is_empty() {
            let pic = d.shot(&t.item.win, What::Full);
            if let (Some([x, y, w, h]), Some(s)) = (t.old, t.following) {
                // a still copy where it was, so that the place isn't suddenly empty
                let z = 1.0 - 0.06 * quint(ms(s) / 420.0);
                window(pm, pic, [x + w * (1.0 - z) / 2.0, y + h * (1.0 - z) / 2.0, w * z, h * z], (15.0, 8.0, 0.30), 1.0 - cubic(ms(s) / 340.0), false, out);
            }
            let a = t.following.map_or(1.0, |s| 1.0 - cubic(ms(s) / 180.0));
            let back = if let Held::Home(s) = t.state { quint(ms(s) / 420.0) } else { 0.0 };
            let l = t.lift.at(now) * (1.0 - back);
            let (cx, cy) = (t.at.0 + (t.home.0 - t.at.0) * back, t.at.1 + (t.home.1 - t.at.1) * back);
            let w = 170.0 + (t.size.0 - 170.0) * l;
            let h = w * t.size.1 / t.size.0;
            window(pm, pic, [cx - w / 2.0, cy - h * (0.5 + (0.035 - 0.5) * l), w, h], (9.0 + 16.0 * l, 6.0 + 14.0 * l, 0.30 + 0.15 * l), a, true, out);
            return;
        }
        let (mut z, mut a, mut at, mut swing) = (1.0, 1.0, t.at, 1.0);
        match t.state {
            Held::Launch(s) => (z, a, swing) = (1.0 + 1.6 * quint(ms(s) / 460.0), 1.0 - cubic(ms(s) / 460.0), 1.0 - (ms(s) / 200.0).min(1.0)),
            Held::Home(s) => {
                let q = quint(ms(s) / 420.0);
                (at, swing) = ((at.0 + (t.home.0 - at.0) * q, at.1 + (t.home.1 - at.1) * q), 1.0 - (ms(s) / 200.0).min(1.0));
            }
            _ => {}
        }
        let Some(p) = d.icons.get(&t.item.icon).cloned().flatten().or_else(|| d.icons.get(apps::NONE).cloned().flatten()) else { return };
        // to 2.5 degrees, to -2.5, back: a light wiggle
        let u = ms(t.since) % 360.0;
        let sine = |v: f32| 0.5 - 0.5 * (std::f32::consts::PI * v).cos();
        let deg = 2.5 * swing * if u < 90.0 { sine(u / 90.0) } else if u < 270.0 { 1.0 - 2.0 * sine((u - 90.0) / 180.0) } else { sine((u - 270.0) / 90.0) - 1.0 };
        let w = d.set.icon * 1.12 * z;
        if let Brush::Gpu(g) = pm {
            let (c, s) = (deg.to_radians().cos(), deg.to_radians().sin());
            g.turned(&g.gpu().keep(&p), (out.tx + at.0 * k, out.ty + at.1 * k), w * k, (c, s), a);
            return;
        }
        let Brush::Cpu(pm) = pm else { return };
        let n = (w * k).round().max(1.0) as u32;
        let Some(q) = glyph::resize(&p, n, n) else { return };
        let r = Transform::from_translate(-(n as f32) / 2.0, -(n as f32) / 2.0).post_rotate(deg).post_translate(out.tx + at.0 * k, out.ty + at.1 * k);
        pm.draw_pixmap(0, 0, q.as_ref(), &PixmapPaint { opacity: a.clamp(0.0, 1.0), quality: FilterQuality::Bilinear, ..Default::default() }, r, None);
    }
}
fn pinned(l: &[Item]) -> usize { l.iter().take_while(|i| i.kind == Kind::App && i.pinned).count() }

impl Tear {
    fn sel(&self) -> String { format!("window = \"address:{}\"", self.addr) }
    fn go(&self, d: &Dock, mon: &str) -> String {
        let o = d.desk.mon(mon).map_or((0.0, 0.0), |m| m.at);
        format!("hl.dsp.window.move({{ x = {}, y = {}, \"exact\", {} }})", (o.0 + self.at.0 - self.size.0 / 2.0).round(), (o.1 + self.at.1 - self.size.1 * 0.035).round(), self.sel())
    }
    /// the real window jumps to where its picture is and follows the pointer from now on
    fn hand_over(&mut self, d: &Dock, mon: &str, now: Instant) -> Vec<String> {
        self.following = Some(now);
        let s = self.sel();
        let mut v = vec![];
        if let Some(m) = d.desk.mon(mon).filter(|m| !m.ws_name.is_empty()) { v.push(format!("hl.dsp.window.move({{ workspace = \"{}\", follow = false, {s} }})", m.ws_name.replace(['"', '\\'], ""))); }
        v.push(format!("hl.dsp.window.fullscreen_state({{ internal = 0, client = 0, {s} }})"));
        v.push(format!("hl.dsp.window.float({{ action = \"enable\", {s} }})"));
        v.push(format!("hl.dsp.window.set_prop({{ prop = \"no_anim\", value = \"1\", {s} }})"));
        v.push(format!("hl.dsp.window.resize({{ x = {}, y = {}, \"exact\", {s} }})", self.size.0, self.size.1));
        v.push(self.go(d, mon));
        v.push(format!("hl.dsp.focus({{ {s} }})"));
        v
    }
}
fn row_h(r: &Row, k: f32) -> f32 { half_up(if r.act.is_none() { 11.0 } else { 22.0 } * k) }
impl Menu {
    /// the body of the bubble; its tail is below
    fn rect(&self, w: f32, bottom: f32, s: &Set) -> [f32; 4] {
        let k = s.k();
        let mw = self.w;
        let h = self.rows.iter().map(|r| row_h(r, k)).sum::<f32>() + 2.0 * half_up(5.0 * k);
        let x = (self.cx - mw / 2.0).min(w - mw - 8.0).max(8.0);
        [x, bottom - s.margin - s.height() - s.grow() - half_up(10.0 * k) - h - 9.0 * k, mw, h]
    }
    fn row_at(&self, w: f32, bottom: f32, s: &Set, x: f32, y: f32) -> Option<usize> {
        let ([mx, my, mw, _], k) = (self.rect(w, bottom, s), s.k());
        let pad = half_up(5.0 * k);
        let mut at = my + pad;
        for (n, r) in self.rows.iter().enumerate() {
            let h = row_h(r, k);
            if within([mx + pad, at, mw - 2.0 * pad, h], x, y) { return (r.act.is_some() && !r.off).then_some(n); }
            at += h;
        }
        None
    }
}

/// a dark hairline over the left and right edge that is gone where the straight top and bottom begin
fn sides(pm: &mut Brush, [x, y, w, h]: [f32; 4], r: f32, t: Transform) {
    let fade = (r * 1.05).min(w / 2.0);
    let pm = match pm { Brush::Cpu(p) => p, Brush::Gpu(g) => return g.rect([x, y, w, h], r.max(2.0), [1.6, fade], rgba(0.0, 0.0, 0.0, 0.14), t) };
    let mut l = vec![];
    for k in 0..=24 {
        let u = k as f32 / 24.0;
        let a = 0.14 * (1.0 - u * u * u * (u * (u * 6.0 - 15.0) + 10.0));
        for at in [u * fade / w, 1.0 - u * fade / w] { l.push((at, a)); }
    }
    l.sort_by(|a, b| a.0.total_cmp(&b.0));
    let stops = l.into_iter().map(|(at, a)| GradientStop::new(at, rgba(0.0, 0.0, 0.0, a))).collect();
    let Some(shader) = LinearGradient::new(Point::from_xy(x, 0.0), Point::from_xy(x + w, 0.0), stops, SpreadMode::Pad, Transform::identity()) else { return };
    if let Some(p) = glyph::rrect(x, y, w, h, r.max(2.0)) {
        pm.stroke_path(&p, &Paint { shader, anti_alias: true, ..Default::default() }, &Stroke { width: 1.6, ..Default::default() }, t, None);
    }
}
/// a window in the hand: shadow, dark backing, its picture with round corners
fn window(pm: &mut Brush, pic: Option<&Seen>, [x, y, w, h]: [f32; 4], (blur, down, dark): (f32, f32, f32), a: f32, frame: bool, t: Transform) {
    if a <= 0.0 || w < 2.0 || h < 2.0 { return; }
    if let Brush::Gpu(g) = pm {
        let k = t.sx;
        let q = [t.tx + x * k, t.ty + y * k, w * k, h * k];
        let all = [q[0] - blur * k - 1.0, q[1] - blur * k - 1.0, q[2] + 2.0 * blur * k + 2.0, q[3] + (2.0 * blur + down) * k + 2.0];
        let s = pic.and_then(|p| p.pic.gpu());
        return g.draw(super::gpu::Prog::Lifted, all, a.min(1.0), &[q, [10.0 * k, blur * k, down * k, dark], [frame as u8 as f32, s.is_some() as u8 as f32, k, 0.0]], [s.map(|t| &**t), None], true);
    }
    let Brush::Cpu(pm) = pm else { return };
    let k = t.sx;
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let (x0, y0, x1, y1) = (t.tx + x * k, t.ty + y * k, t.tx + (x + w) * k, t.ty + (y + h) * k);
    let (cx, cy, hx, hy, r) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0, 10.0 * k);
    let far = |px: f32, py: f32| { let (dx, dy) = ((px - cx).abs() - (hx - r), (py - cy).abs() - (hy - r)); dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r };
    let (b, dn) = (blur * k, down * k);
    let src = pic.and_then(|s| s.pic.cpu()).map(|p| (p, p.width() as f32 / (x1 - x0), p.height() as f32 / (y1 - y0)));
    let rows = ph.div_ceil(8);
    std::thread::scope(|sc| for (n, part) in pm.data_mut().chunks_mut(rows * pw * 4).enumerate() {
        sc.spawn(move || for (i, row) in part.chunks_exact_mut(pw * 4).enumerate() {
            let py = (n * rows + i) as f32 + 0.5;
            if py < y0 - b || py > y1 + b + dn { continue; }
            let (from, to) = (((x0 - b).max(0.0) as usize).min(pw), ((x1 + b).max(0.0) as usize).min(pw));
            for q in from..to {
                let px = q as f32 + 0.5;
                let cov = (0.5 - far(px, py)).clamp(0.0, 1.0);
                let mut c = [0f32; 4];
                if cov > 0.0 {
                    c = [0.09 * 0.88, 0.08 * 0.88, 0.09 * 0.88, 0.88];
                    if let Some((p, sx, sy)) = src {
                        let (u, v) = (((px - x0) * sx) as usize, ((py - y0) * sy) as usize);
                        let s = &p.data()[(v.min(p.height() as usize - 1) * p.width() as usize + u.min(p.width() as usize - 1)) * 4..][..4];
                        let keep = 1.0 - s[3] as f32 / 255.0;
                        for j in 0..4 { c[j] = s[j] as f32 / 255.0 + c[j] * keep; }
                    }
                    if frame {
                        let e = (1.0 - (far(px, py) + 0.5 * k).abs() / (0.5 * k + 0.5)).clamp(0.0, 1.0) * 0.25;
                        for v in &mut c { *v = *v * (1.0 - e) + e; }
                    }
                    for v in &mut c { *v *= cov; }
                }
                if cov < 1.0 {
                    let s = ((b - far(px, py - dn)) / (2.0 * b)).clamp(0.0, 1.0);
                    c[3] += s * s * (3.0 - 2.0 * s) * dark * (1.0 - cov);
                }
                let d = &mut row[q * 4..][..4];
                let keep = 1.0 - c[3] * a;
                for j in 0..4 { d[j] = (c[j] * a * 255.0 + d[j] as f32 * keep).round().min(255.0) as u8; }
            }
        });
    });
}

// ── labels and menu: a bubble of strongly blurred glass with a tail (DockGlassPanel.qml, GlassShape.js) ──

/// room around it for its shadow
const ROOM: f32 = 48.0;
struct Bubble {
    w: f32,
    body: f32,
    r: f32,
    /// width, depth, radius of the tip
    tail: (f32, f32, f32),
    tail_x: Option<f32>,
    k: f32,
    dark: bool,
}
impl Deep {
    /// its place on the screen, which is `w` wide
    fn place(&self, w: f32) -> [f32; 4] { [0.0, self.top as f32, (w / 2.0).floor() * 2.0, self.raw.h as f32 * 2.0] }
}
impl Bubble {
    /// `glass` on the graphics chip; `at` in pixels, `z` its size
    #[allow(clippy::too_many_arguments)]
    fn shine(&self, g: &super::gpu::Pass, back: &Tex, b: [f32; 4], mask: &Arc<Pixmap>, t: Transform, at: [f32; 2], z: f32, a: f32) {
        let k = t.sx;
        g.draw(super::gpu::Prog::Bubble, [at[0], at[1], mask.width() as f32 * z, mask.height() as f32 * z], a.min(1.0), &[[t.tx + b[0] * k, t.ty + b[1] * k, b[2] * k, b[3] * k], [if self.dark { -0.03 } else { 0.03 }, 0.0, 0.0, 0.0]], [Some(back), Some(&g.gpu().keep(mask))], true);
    }
    fn mask(&self, k: f32) -> Option<Pixmap> {
        let (mut m, t) = self.canvas(k)?;
        m.fill_path(&self.outline()?, &paint(Color::BLACK), FillRule::Winding, t, None);
        Some(m)
    }
    fn outline(&self) -> Option<Path> {
        let (w, h, (tw, th, tr)) = (self.w, self.body, self.tail);
        let c = (self.r.min(h / 2.0) * 1.12).min(w / 2.0).min(h / 2.0).max(0.5);
        let q = c * 0.66;
        let mut b = PathBuilder::new();
        b.move_to(c, 0.0);
        b.line_to(w - c, 0.0);
        b.cubic_to(w - c + q, 0.0, w, c - q, w, c);
        b.line_to(w, h - c);
        b.cubic_to(w, h - c + q, w - c + q, h, w - c, h);
        let hb = tw / 2.0;
        let hw = hb * 0.68;
        let (f, g) = (hb - hw, tr.max(0.5) * 1.5);
        let mut deep = th;
        for _ in 0..4 { deep = th + 0.5 * g * deep / hw.hypot(deep); }
        let l = hw.hypot(deep);
        let (ux, uy) = (hw / l, deep / l);
        let cx = self.tail_x.unwrap_or(w / 2.0).min(w - c - hb).max(c + hb);
        b.line_to(cx + hb, h);
        b.quad_to(cx + hw, h, cx + hw - ux * f, h + uy * f);
        b.line_to(cx + ux * g, h + deep - uy * g);
        b.quad_to(cx, h + deep, cx - ux * g, h + deep - uy * g);
        b.line_to(cx - hw + ux * f, h + uy * f);
        b.quad_to(cx - hw, h, cx - hb, h);
        b.line_to(c, h);
        b.cubic_to(c - q, h, 0.0, h - c + q, 0.0, h - c);
        b.line_to(0.0, c);
        b.cubic_to(0.0, c - q, c - q, 0.0, c, 0.0);
        b.close();
        b.finish()
    }
    fn canvas(&self, k: f32) -> Option<(Pixmap, Transform)> {
        Some((Pixmap::new(((self.w + 2.0 * ROOM) * k).ceil() as u32, ((self.body + self.tail.1 + 2.0 * ROOM) * k).ceil() as u32)?, Transform::from_scale(k, k).pre_translate(ROOM, ROOM)))
    }
    /// shadow, dark line outside, tint and bright rim: everything that doesn't depend on what is behind it
    fn skin(&self, k: f32, live: bool) -> Option<Pixmap> {
        let path = self.outline()?;
        let mask = self.mask(k)?;
        let (mut pm, t) = self.canvas(k)?;
        let (w, h) = (pm.width() as usize, pm.height() as usize);
        let mut a: Vec<[f32; 1]> = mask.data().chunks_exact(4).map(|p| [p[3] as f32 / 255.0]).collect();
        glass::blur(&mut a, w, h, 10.0 * self.k * k);
        let down = (6.0 * self.k * k).round() as usize;
        let mut line = Pixmap::new(w as u32, h as u32)?;
        line.stroke_path(&path, &paint(rgba(0.0, 0.0, 0.0, if self.dark { 0.40 } else { 0.13 })), &Stroke { width: 2.0, ..Default::default() }, t, None);
        let dark = if self.dark { 0.50 } else { 0.26 };
        for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            let out = 1.0 - mask.data()[i * 4 + 3] as f32 / 255.0;
            let s = if i / w >= down { a[i - down * w][0] * dark * out } else { 0.0 };
            let l = line.data()[i * 4 + 3] as f32 / 255.0 * out;
            p[3] = ((l + s * (1.0 - l)) * 255.0).round() as u8;
        }
        let c = |r: u8, g: u8, b: u8, a: f32| rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a);
        let grad = |h: f32, v: &[(f32, Color)]| Some(Paint { shader: LinearGradient::new(Point::from_xy(0.0, 0.0), Point::from_xy(0.0, h), v.iter().map(|s| GradientStop::new(s.0, s.1)).collect(), SpreadMode::Pad, Transform::identity())?, anti_alias: true, ..Default::default() });
        let fillc = match (self.dark, live) {
            (true, true) => [c(56, 56, 62, 0.50), c(30, 30, 34, 0.58)],
            (true, false) => [c(54, 54, 59, 0.78), c(34, 34, 38, 0.82)],
            (false, true) => [c(255, 255, 255, 0.44), c(255, 255, 255, 0.36)],
            (false, false) => [c(246, 246, 249, 0.80), c(236, 236, 241, 0.84)],
        };
        pm.fill_path(&path, &grad(self.body + self.tail.1, &[(0.0, fillc[0]), (1.0, fillc[1])])?, FillRule::Winding, t, None);
        let v = if self.dark { [0.30, 0.10, 0.08, 0.18] } else { [0.55, 0.18, 0.12, 0.22] };
        let rim = grad(self.body, &[0.0, 0.3, 0.7, 1.0].iter().zip(v).map(|(o, a)| (*o, rgba(1.0, 1.0, 1.0, a))).collect::<Vec<_>>())?;
        let mut edge = Pixmap::new(w as u32, h as u32)?;
        edge.stroke_path(&path, &rim, &Stroke { width: 2.0, ..Default::default() }, t, None);
        // only the inner half of it
        for (p, m) in edge.data_mut().chunks_exact_mut(4).zip(mask.data().chunks_exact(4)) { for v in p { *v = (*v as u32 * m[3] as u32 / 255) as u8; } }
        blit(&mut pm, &edge, (0, 0), 1.0);
        Some(pm)
    }
    /// the blurred desktop in its shape; `at`: where the body is on the screen
    fn glass(&self, b: &Backdrop, k: f32, at: (f32, f32)) -> Option<Pixmap> {
        let (mut pm, t) = self.canvas(k)?;
        pm.fill_path(&self.outline()?, &paint(Color::BLACK), FillRule::Winding, t, None);
        let (w, lift) = (pm.width() as usize, if self.dark { -0.03 } else { 0.03 });
        for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            if p[3] == 0 { continue; }
            let c = b.at(at.0 - ROOM + ((i % w) as f32 + 0.5) / k, at.1 - ROOM + ((i / w) as f32 + 0.5) / k).map(|v| v + lift);
            let g = c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114;
            for j in 0..3 { p[j] = ((g + (c[j] - g) * 1.3).clamp(0.0, 1.0) * p[3] as f32).round() as u8; }
        }
        Some(pm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_glass_waits_for_windows_only_without_real_time() {
        let mut d = Dock::new(Set::read(&serde_json::json!({"glassLive": false})), vec![]);
        let now = Instant::now();
        assert_eq!(d.held(now), None);
        d.churn = Some(now);
        assert_eq!(d.held(now), Some(now + HOLD));
        assert_eq!(d.held(now + HOLD), None);
        d.set.live = true;
        assert_eq!(d.held(now), None);
        let w = |id: &str| Client { id: id.into(), ..Default::default() };
        let (a, b) = (Desk { wins: vec![w("1"), w("2")], ..Default::default() }, Desk { wins: vec![w("1"), w("3")], ..Default::default() });
        assert!(a.same_windows(&a) && !a.same_windows(&b));
    }
    fn app(id: &str, class: &str) -> App { App { id: id.into(), name: id.to_uppercase(), icon: format!("{id}-icon"), class: class.into(), ..Default::default() } }
    fn win(id: &str, class: &str, focus: i64) -> Client { Client { id: id.into(), addr: format!("0x{id}"), class: class.into(), title: format!("Title {id}"), ws: 1, ws_name: "1".into(), at: [100.0, 100.0, 800.0, 500.0], floating: true, focus, ..Default::default() } }
    fn keys(l: &[Item]) -> Vec<&str> { l.iter().map(|i| i.key.as_str()).collect() }
    fn set(v: Value) -> Set { Set::read(&v) }
    fn dock(wins: Vec<Client>) -> Dock {
        let mut d = Dock::new(set(serde_json::json!({"iconSize": 42, "magnification": 1.65, "windowCapture": false})), ["a", "b", "c"].map(Value::from).to_vec());
        d.apps = Arc::new(vec![app("a", ""), app("b", ""), app("c", ""), app("x", "Xclass")]);
        d.desk = Desk { mons: vec![Mon { name: "M".into(), ws: 1, ws_name: "1".into(), ..Default::default() }], wins };
        d.rebuild(Instant::now());
        d
    }
    fn later(t: Instant, ms: u64) -> Instant { t + Duration::from_millis(ms) }
    /// one pointer, on a screen of 1600 x 900
    struct Hand { v: View, t: Instant, f: Fonts, p: (f32, f32) }
    impl Hand {
        fn new(d: &mut Dock) -> Hand {
            let mut v = View::new("M", 1600.0, 900.0, 1.0, 0.0);
            let t = Instant::now();
            v.settle(d, t);
            Hand { v, t, f: Fonts::open(&config_dir().join("quickshell/MacShell")).expect("fonts"), p: (0.0, 0.0) }
        }
        fn wait(&mut self, d: &mut Dock, ms: u64) { self.t = later(self.t, ms); self.v.settle(d, self.t); }
        fn to(&mut self, d: &mut Dock, p: (f32, f32)) -> Vec<Do> { self.p = p; let o = self.v.motion(d, p, self.t); self.wait(d, 0); self.wait(d, 300); o }
        fn on(&mut self, d: &mut Dock, key: &str) { for _ in 0..4 { let p = self.v.place_of(d, key, self.t).unwrap(); self.to(d, p); } }
        fn down(&mut self, d: &mut Dock, b: u32) { self.v.press(d, self.p, b, self.t); self.wait(d, 10); }
        fn up(&mut self, d: &mut Dock, b: u32) -> Vec<Do> { let o = self.v.release(d, self.p, b, &self.f, self.t); self.wait(d, 10); o }
        fn click(&mut self, d: &mut Dock, key: &str, b: u32) -> Vec<Do> { self.on(d, key); self.down(d, b); self.up(d, b) }
        /// the entry of the open menu with this text
        fn choose(&mut self, d: &mut Dock, text: &str) -> Vec<Do> {
            let m = self.v.menu.as_ref().unwrap();
            let ([x, y, ..], k) = (m.rect(1600.0, 900.0, &d.set), d.set.k());
            let n = m.rows.iter().position(|r| r.label == text).unwrap_or_else(|| panic!("no {text}"));
            let at = y + half_up(5.0 * k) + m.rows[..n].iter().map(|r| row_h(r, k)).sum::<f32>() + 5.0;
            self.to(d, (x + 30.0, at));
            self.down(d, 0x110);
            self.up(d, 0x110)
        }
    }

    #[test]
    fn what_is_in_it() {
        let apps = [app("a", ""), app("b", ""), app("x", "Xclass")];
        let pins = ["a.desktop", "gone", "b", "a"].map(Value::from);
        let pins = [&pins[..], &[Value::Null]].concat();
        let wins = [win("1", "Xclass", 1), win("2", "a", 0), win("3", "Xclass", 2), win("4", "odd", 3), win("5", "", 4)];
        let mut s = set(serde_json::json!({"windowCapture": false}));
        let l = arrange(&s, &pins, &apps, &wins, |_| true);
        assert_eq!(keys(&l), ["a", "b", "sep:run", "x", "odd", "sep:win", "win:1", "win:3", "win:4", "sep:trash", "__trash"]);
        assert_eq!(l.iter().map(|i| i.running).collect::<Vec<_>>(), [true, false, false, true, true, false, false, false, false, false, false]);
        assert_eq!((l[4].name.as_str(), l[4].icon.as_str(), l[4].entry), ("odd", "odd", false));
        s.capture = true;
        assert_eq!(arrange(&s, &pins, &apps, &wins, |c| c.id != "3").iter().filter(|i| i.kind == Kind::Win).count(), 3);
        (s.thumbs, s.trash) = (false, false);
        assert_eq!(keys(&arrange(&s, &pins, &apps, &[], |_| true)), ["a", "b"]);
    }
    #[test]
    fn closed_applications_shrink_away() {
        let t = Instant::now();
        let mut d = dock(vec![win("1", "Xclass", 0)]);
        assert!(keys(&d.items).contains(&"x"));
        d.desk.wins.clear();
        d.rebuild(t);
        assert_eq!(keys(&d.items), ["a", "b", "c", "sep:run", "x", "sep:win", "win:1", "sep:trash", "__trash"]);
        assert!(d.items.iter().find(|i| i.key == "x").unwrap().leaving && d.next().is_some());
        // it opens again meanwhile
        d.desk.wins.push(win("2", "Xclass", 0));
        d.rebuild(later(t, 100));
        assert!(!d.items.iter().find(|i| i.key == "x").unwrap().leaving);
        d.desk.wins.clear();
        d.rebuild(later(t, 200));
        d.rebuild(later(t, 700));
        assert_eq!(keys(&d.items), ["a", "b", "c", "sep:win", "__trash"]);
    }
    #[test]
    fn smart_hiding() {
        let mut d = dock(vec![Client { floating: false, ..win("1", "a", 0) }]);
        assert!(d.desk.busy("M") && !d.desk.busy("other"));
        let mut h = Hand::new(&mut d);
        assert!(h.v.tucked(&d) && !h.v.seen(h.t));
        assert_eq!(h.v.region(&d, h.t), [0, 895, 1600, 5]);
        h.to(&mut d, (800.0, 898.0));
        assert!(!h.v.tucked(&d) && h.v.seen(h.t));
        h.v.leave(&d, h.t);
        h.wait(&mut d, 400);
        assert!(!h.v.tucked(&d));
        h.wait(&mut d, 60);
        assert!(h.v.tucked(&d) && h.v.seen(h.t));
        h.wait(&mut d, 250);
        assert!(!h.v.seen(h.t));
        d.desk.wins[0].floating = true;
        h.wait(&mut d, 0);
        assert!(!h.v.tucked(&d));
    }
    #[test]
    fn magnifying() {
        let mut d = dock(vec![]);
        let mut h = Hand::new(&mut d);
        let rest = h.v.shape(&d, h.t);
        assert!(rest.places.iter().all(|p| p.s == 1.0));
        h.on(&mut d, "b");
        let s = h.v.shape(&d, h.t);
        assert!((s.places[1].s - 1.65).abs() < 0.02 && s.places[0].s > 1.2 && s.w > rest.w);
        // above the Dock nothing grows
        h.to(&mut d, (800.0, 700.0));
        assert_eq!(h.v.shape(&d, h.t).w, rest.w);
    }
    #[test]
    fn clicks() {
        let mut d = dock(vec![win("1", "b", 1), win("2", "b", 0), win("3", "b", 2)]);
        let mut h = Hand::new(&mut d);
        assert_eq!(h.click(&mut d, "a", 0x110), [Do::Launch("a".into())]);
        assert!(d.launching.contains_key("a"));
        // the window after the one in use, then a new one
        assert_eq!(h.click(&mut d, "b", 0x110), [Do::Focus("3".into())]);
        assert_eq!(h.click(&mut d, "b", 0x112), [Do::Launch("b".into())]);
        assert_eq!(h.click(&mut d, "__trash", 0x110), [Do::OpenTrash]);
        // let go somewhere else
        h.on(&mut d, "a");
        h.down(&mut d, 0x110);
        h.on(&mut d, "b");
        assert_eq!(h.up(&mut d, 0x110), []);
    }
    #[test]
    fn menus() {
        let mut d = dock(vec![win("1", "Xclass", 1), win("2", "Xclass", 0)]);
        let mut h = Hand::new(&mut d);
        assert_eq!(h.click(&mut d, "x", 0x111), []);
        let t: Vec<_> = h.v.menu.as_ref().unwrap().rows.iter().map(|r| r.label.clone()).collect();
        assert_eq!(t, ["Title 1", "✓  Title 2", "", "Keep in Dock", "New Window", "", "Quit", "", "Settings…"]);
        assert_eq!(h.choose(&mut d, "Keep in Dock"), [Do::Pins(["a", "b", "c", "x"].map(Value::from).to_vec())]);
        h.wait(&mut d, 200);
        assert!(h.v.menu.is_none());
        h.click(&mut d, "x", 0x111);
        assert_eq!(h.choose(&mut d, "Quit"), [Do::Close(vec!["1".into(), "2".into()])]);
        h.wait(&mut d, 200);
        h.click(&mut d, "a", 0x111);
        assert_eq!(h.choose(&mut d, "Remove from Dock"), [Do::Pins(["b", "c"].map(Value::from).to_vec())]);
        h.wait(&mut d, 200);
        h.click(&mut d, "a", 0x111);
        // a click beside it closes it and does nothing else
        h.to(&mut d, (300.0, 500.0));
        h.down(&mut d, 0x110);
        assert!(h.up(&mut d, 0x110).is_empty() && !h.v.menu_open());
    }
    #[test]
    fn the_trash_asks_first() {
        let mut d = dock(vec![]);
        let mut h = Hand::new(&mut d);
        h.click(&mut d, "__trash", 0x111);
        assert_eq!(h.choose(&mut d, "Empty Trash"), [], "it is empty");
        assert!(h.v.menu_open());
        h.v.close_menu(h.t);
        h.wait(&mut d, 200);
        d.full = true;
        h.click(&mut d, "__trash", 0x111);
        assert_eq!(h.choose(&mut d, "Empty Trash"), []);
        // leaving the entry disarms it
        h.to(&mut d, (100.0, 600.0));
        assert_eq!(h.choose(&mut d, "Empty Trash"), []);
        h.down(&mut d, 0x110);
        assert_eq!(h.up(&mut d, 0x110), [Do::EmptyTrash]);
    }
    #[test]
    fn dragging_changes_the_order() {
        let mut d = dock(vec![]);
        let mut h = Hand::new(&mut d);
        h.on(&mut d, "a");
        h.down(&mut d, 0x110);
        let p = h.p;
        h.to(&mut d, (p.0 + 5.0, p.1));
        assert!(h.v.drag.is_none());
        h.to(&mut d, (p.0 + 95.0, p.1));
        assert_eq!(h.v.drag.as_ref().unwrap().target, 1);
        assert_eq!(h.up(&mut d, 0x110), [Do::Pins(["b", "a", "c"].map(Value::from).to_vec())]);
        assert!(h.v.drag.is_none() && h.v.shifts.is_empty());
        // what isn't shown keeps its place behind the others
        let pins = [Value::from("gone"), "a".into(), Value::Null, "b.desktop".into()];
        assert_eq!(reorder(&pins, &["a", "b"], 1, 0), [Value::from("b"), "a".into(), "gone".into(), Value::Null]);
    }
    #[test]
    fn pulled_out() {
        let mut d = dock(vec![win("1", "Xclass", 0)]);
        let mut h = Hand::new(&mut d);
        // let go over the desktop: it starts
        h.on(&mut d, "b");
        h.down(&mut d, 0x110);
        h.to(&mut d, (500.0, 400.0));
        assert!(h.v.tear.is_some());
        assert_eq!(h.up(&mut d, 0x110), [Do::Launch("b".into())]);
        h.wait(&mut d, 500);
        assert!(h.v.tear.is_none());
        // let go near the Dock: it flies back
        h.on(&mut d, "a");
        h.down(&mut d, 0x110);
        h.to(&mut d, (500.0, 700.0));
        h.to(&mut d, (500.0, 810.0));
        assert!(h.up(&mut d, 0x110).is_empty() && h.v.tear.is_some());
        h.wait(&mut d, 450);
        assert!(h.v.tear.is_none());
        // a window takes over from its picture and then follows
        h.on(&mut d, "win:1");
        h.down(&mut d, 0x110);
        assert!(h.to(&mut d, (500.0, 700.0)).is_empty());
        let o = h.to(&mut d, (500.0, 300.0));
        let [Do::Hypr(c)] = &o[..] else { panic!("{o:?}") };
        assert_eq!(c.len(), 7);
        assert_eq!(c[5], "hl.dsp.window.move({ x = 100, y = 283, \"exact\", window = \"address:0x1\" })");
        assert!(matches!(&h.to(&mut d, (600.0, 300.0))[..], [Do::Hypr(c)] if c.len() == 1 && c[0].contains("x = 200,")));
        assert!(matches!(&h.up(&mut d, 0x110)[..], [Do::Hypr(c)] if c.len() == 1 && c[0].contains("\"0\"")));
        h.wait(&mut d, 500);
        assert!(h.v.tear.is_none());
    }
    #[test]
    fn bouncing_ends() {
        let t = Instant::now();
        let mut c = Cell { appear: Ease::still(1.0), lift: Lift::Bounce(t), seen: true };
        assert!((c.lift(later(t, 280)) - 0.42).abs() < 1e-3 && c.lift(later(t, 560)) == 0.0 && c.resting(later(t, 560)));
        c.lift = Lift::Settle(t);
        assert!((c.lift(later(t, 170)) - 0.16).abs() < 1e-3 && (c.lift(later(t, 460)) - 0.06).abs() < 1e-3 && c.lift(later(t, 580)) == 0.0);
        // no window came: it gives up after eight seconds
        let mut d = dock(vec![]);
        let i = d.items[0].clone();
        d.activate(&i, false, t);
        d.rebuild(later(t, 7900));
        assert!(!d.launching.is_empty());
        d.rebuild(later(t, 8100));
        assert!(d.launching.is_empty());
    }
}
