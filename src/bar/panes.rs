//! The pages of the Settings window (port of the panes in MacDock.qml): what is on them and what the controls do.
//! `prefs.rs` draws them and handles the pointer.

use super::apps;
use super::control;
use super::lang::tr;
use super::list::spawn;
use super::model::{self, Model, Settings, config_dir, rgb};
use super::panel::rgba;
use super::sources::{Audio, Shared, json};
use super::text::Fonts;
use super::{net, wall, widgets};
use macshelld::sys;
use resvg::tiny_skia::Color;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

// ── the settings files ──

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum File { Bar, Dock, Wid }
impl File {
    pub fn path(self) -> std::path::PathBuf {
        config_dir().join(match self { File::Bar => "macbar", File::Dock => "macdock", File::Wid => "macwidgets" }).join("settings.json")
    }
}
/// everything in them, also what only MacShell itself uses
#[derive(Clone, Default)]
pub struct Vals { pub bar: Value, pub dock: Value, pub wid: Value }
impl Vals {
    pub fn load() -> Vals {
        let r = |f: File| std::fs::read(f.path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object).unwrap_or(json!({}));
        Vals { bar: r(File::Bar), dock: r(File::Dock), wid: r(File::Wid) }
    }
    pub fn of(&self, f: File) -> &Value { match f { File::Bar => &self.bar, File::Dock => &self.dock, File::Wid => &self.wid } }
    pub fn set(&mut self, f: File, k: &str, v: Value) {
        let o = match f { File::Bar => &mut self.bar, File::Dock => &mut self.dock, File::Wid => &mut self.wid };
        if !o.is_object() { *o = json!({}); }
        o[k] = v;
    }
    fn b(&self, f: File, k: &str, d: bool) -> bool { self.of(f)[k].as_bool().unwrap_or(d) }
    fn n(&self, f: File, k: &str, d: f64) -> f64 { self.of(f)[k].as_f64().unwrap_or(d) }
    fn t(&self, f: File, k: &str, d: &str) -> String { self.of(f)[k].as_str().unwrap_or(d).to_owned() }
    fn colour(&self, f: File, k: &str) -> String { self.t(f, k, "#0a84ff").to_lowercase() }
    fn list(&self, k: &str, d: &[&str]) -> Vec<String> {
        self.bar[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_else(|| d.iter().map(|s| s.to_string()).collect())
    }
}

// ── what has to be asked for ──

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Port { pub dev: String, pub kind: String, pub state: String, pub con: String, pub ip: String, pub speed: String }
impl Port { fn up(&self) -> bool { self.state.starts_with("connected") } }
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Mon { pub name: String, pub desc: String, pub w: i64, pub h: i64, pub hz: f64, pub scale: f64, pub at: (i64, i64), pub modes: Vec<(i64, i64, f64)> }
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Update { pub checking: bool, pub state: String, pub version: String, pub url: String, pub dialog: bool }
/// part of the model: a change shows by itself
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Info {
    pub user: String,
    pub ports: Vec<Port>,
    pub profile: String,
    /// seconds the battery lasts
    pub left: i64,
    pub mons: Vec<Mon>,
    pub main: String,
    /// the lock screen's player is at the bottom
    pub low: bool,
    pub update: Update,
    /// counts pictures that were loaded, and changes of the user's own
    /// wallpaper colour of the glass' edges
    pub edge: Option<[f32; 3]>,
    pub pics: u32,
    pub face: u32,
    pub trouble: String,
    /// a dialog's answer: which one, path, number
    pub chosen: (&'static str, String, u32),
}
/// a display mode that is taken back unless it is confirmed
#[derive(Clone, PartialEq, Debug)]
pub struct Trial { pub out: String, pub mode: String, pub before: String, pub end: Instant }

/// what the pages themselves remember
#[derive(Default)]
pub struct Local {
    /// UI scale of the smallest screen
    pub ui: f64,
    pub filter: usize,
    pub find: String,
    pub grid: f32,
    pub style: [usize; 5],
    pub size: [Option<usize>; 5],
    pub editing: bool,
    pub armed: Option<Instant>,
    pub res: HashMap<String, String>,
    pub trial: Option<Trial>,
    pub pins: Vec<Value>,
}

// ── what a control does ──

#[derive(Clone, PartialEq, Debug)]
pub enum Do {
    Nothing,
    Set(File, &'static str, Value),
    /// several at once
    All(Vec<Do>),
    /// the same in the bar and the Dock
    Look(&'static str, Value),
    Appearance(&'static str),
    BarWidget(&'static str, bool),
    Control(&'static str, bool),
    Preset(&'static str),
    Filter(usize), Find(String), Style(usize, usize), Size(usize, usize), Edit, Arm, Reset,
    Audio(AudioTo), Bright(f32),
    Wifi(bool), Scan, Join(String), Connect(String), Bt(bool), BtScan, BtConnect(String, bool),
    Profile(&'static str), Mode(String, String), Keep, Revert, Main(String),
    AddWidget(usize), DropWidget(String), DropLast(&'static str), DropAll,
    Pins(Vec<Value>), DefaultPins,
    Slot(bool), Run(Vec<String>), Lock, ClearNotes,
    ShotDir, Picture, Wall(String), Fav(String), WallScan,
    CheckUpdate, OpenUpdate, CloseDialog,
}
#[derive(Clone, PartialEq, Debug)]
pub enum AudioTo { Out(f32), Mute(bool), Mic(f32), Sink(String), Source(String) }
impl From<AudioTo> for Audio {
    fn from(a: AudioTo) -> Audio {
        match a { AudioTo::Out(v) => Audio::Out(v), AudioTo::Mute(m) => Audio::OutMute(m), AudioTo::Mic(v) => Audio::Mic(v), AudioTo::Sink(s) => Audio::DefaultSink(s), AudioTo::Source(s) => Audio::DefaultSource(s) }
    }
}
fn run(v: &[&str]) -> Do { Do::Run(v.iter().map(|s| s.to_string()).collect()) }

// ── building blocks ──

pub type On<T> = Rc<dyn Fn(T) -> Do>;
#[derive(Clone)]
pub struct Slide {
    pub w: f32, pub from: f64, pub to: f64, pub step: f64, pub value: f64,
    /// value of "Reset to default"
    pub reset: Option<f64>,
    pub ends: (String, String),
    /// only takes effect when it is let go
    pub late: bool,
    pub act: On<f64>,
}
impl Slide {
    pub fn pos(&self, v: f64) -> f32 { if self.to > self.from { ((v - self.from) / (self.to - self.from)).clamp(0.0, 1.0) as f32 } else { 0.0 } }
    pub fn can_reset(&self, v: f64) -> bool { self.reset.is_some_and(|r| (v - r).abs() > ((self.to - self.from).abs() * 0.004).max(1e-6)) }
    /// value at a place along it
    pub fn at(&self, x: f32) -> f64 {
        let p = ((x - 14.0) / (self.w - 28.0)).clamp(0.0, 1.0) as f64;
        let mut v = self.from + p * (self.to - self.from);
        if self.step > 0.0 { v = (v / self.step).round() * self.step; }
        (v * 1000.0).round() / 1000.0
    }
}
#[derive(Clone)]
pub enum Ctl {
    Switch(bool, On<bool>),
    Slider(Rc<Slide>),
    Seg { model: Vec<String>, each: f32, cur: Option<usize>, act: On<usize> },
    Button { text: String, act: Do, danger: bool, faint: bool },
    Pop { model: Vec<String>, cur: usize, act: On<usize> },
    /// `live`: every letter counts, else what stands there in the end
    Field { size: [f32; 2], pad: f32, text: String, hint: String, live: bool, max: usize, act: On<String> },
    /// the wallpapers' search
    Find(f32, String),
    Dot { d: f32, c: Color, line: (f32, Color), ring: Option<Color>, act: Do },
    Theme { dark: bool, split: bool, sel: bool, label: String, act: Do },
    Clock { n: usize, sel: bool, act: Do },
    Text(String, Color, f32),
    Charge(f32, Color),
    Glyph(&'static str),
    Link(String, Do),
    Care,
    Tile { w: f32, h: f32, file: wall::File, cur: bool },
}
impl Ctl {
    pub fn size(&self, f: &Fonts) -> (f32, f32) {
        match self {
            Ctl::Switch(..) => (46.0, 21.0),
            Ctl::Slider(s) => (s.w, if s.reset.is_some() || !s.ends.0.is_empty() || !s.ends.1.is_empty() { 40.0 } else { 22.0 }),
            Ctl::Seg { model, each, .. } => (model.len() as f32 * each + 4.0, 28.0),
            Ctl::Button { text, .. } => (f.line(text, 13.0, false, 0.0).width + 26.0, 24.0),
            Ctl::Pop { .. } => (220.0, 26.0),
            Ctl::Field { size, .. } => (size[0], size[1]),
            Ctl::Find(w, _) => (*w, 36.0),
            Ctl::Dot { d, ring, .. } => if ring.is_some() { (26.0, 26.0) } else { (*d, *d) },
            Ctl::Theme { .. } => (84.0, 78.0),
            Ctl::Clock { .. } => (92.0, 98.0 + tall(f, 12.0, false, 1)),
            Ctl::Text(s, _, px) => (f.line(s, *px, false, 0.0).width, tall(f, *px, false, 1)),
            Ctl::Charge(..) => (120.0, 10.0),
            Ctl::Glyph(_) => (18.0, 18.0),
            Ctl::Link(s, _) => (f.line(s, 12.0, false, 0.0).width, tall(f, 12.0, false, 1)),
            Ctl::Care => (150.0, 32.0),
            Ctl::Tile { w, h, .. } => (*w, *h),
        }
    }
    /// only shows something
    pub fn still(&self) -> bool { matches!(self, Ctl::Text(..) | Ctl::Charge(..) | Ctl::Glyph(_)) || matches!(self, Ctl::Dot { act: Do::Nothing, .. }) }
    fn centred(&self) -> bool { !matches!(self, Ctl::Button { .. } | Ctl::Field { .. }) && !matches!(self, Ctl::Dot { d, .. } if *d == 18.0) }
}
/// a text wrapped to a width. Finding the breaks takes long and they are the same in every frame
pub fn lines(f: &Fonts, s: &str, px: f32, bold: bool, w: f32, max: usize) -> Vec<String> {
    type Known = HashMap<(String, [u32; 3], bool, usize), Vec<String>>;
    thread_local!(static KNOWN: std::cell::RefCell<Known> = Default::default());
    // the width of a letter tells one font from another
    let key = (s.to_owned(), [px.to_bits(), w.to_bits(), f.line("m", px, bold, 0.0).width.to_bits()], bold, max);
    KNOWN.with_borrow_mut(|k| {
        if k.len() > 1500 { k.clear(); }
        k.entry(key).or_insert_with(|| super::notif::lines(f, s, px, bold, w, max)).clone()
    })
}
/// height of a text of `n` lines
pub fn tall(f: &Fonts, px: f32, bold: bool, n: usize) -> f32 { f.line("X", px, bold, 0.0).height.ceil() * n as f32 }

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Src { File(String), Icon(String) }
#[derive(Clone)]
pub enum Paint {
    /// radius, colour, border
    Rect(f32, Color, Option<(f32, Color)>),
    Fade(f32, Vec<(f32, Color)>),
    /// alignment: 0 left, 1 centre, 2 right
    Text(Vec<String>, f32, bool, u8, Color),
    /// `Src::Icon` as it is, a file cut to the rectangle and its radius
    Pic(Src, f32),
    Ctl(String, Ctl),
}
#[derive(Clone)]
pub struct Item {
    pub r: [f32; 4],
    /// 1 = opaque; `off`: doesn't react either
    pub a: f32,
    pub off: bool,
    pub clip: Option<[f32; 4]>,
    pub p: Paint,
}

/// colours of the window
pub struct Look {
    pub dark: bool, pub accent: Color, pub content: Color, pub sidebar: Color, pub side: Color, pub card: Color, pub card_border: Color, pub sep: Color, pub text: Color, pub text2: Color, pub text3: Color,
    pub track: Color, pub off: Color, pub ctrl: Color, pub ctrl_sel: Color, pub button: Color, pub pressed: Color, pub button_border: Color, pub field: Color, pub hover: Color, pub sel: Color, pub light_off: Color, pub danger: Color,
}
fn hex(s: &str) -> Color { let c = rgb(s).unwrap_or([1.0; 3]); rgba(c[0], c[1], c[2], 1.0) }
impl Look {
    pub fn new(dark: bool, accent: [f32; 3]) -> Look {
        let g = |d: f32, l: f32| if dark { rgba(1.0, 1.0, 1.0, d) } else { rgba(0.0, 0.0, 0.0, l) };
        let h = |d: &str, l: &str| hex(if dark { d } else { l });
        Look {
            dark, accent: rgba(accent[0], accent[1], accent[2], 1.0), content: h("#1E1E1E", "#F5F5F7"), sidebar: h("#292929", "#E9E9EC"),
            side: if dark { rgba(0.17, 0.17, 0.18, 0.55) } else { rgba(0.94, 0.94, 0.96, 0.60) },
            card: h("#2B2B2D", "#FFFFFF"), card_border: g(0.06, 0.12), sep: g(0.09, 0.12), text: h("#F5F5F7", "#1D1D1F"), text2: g(0.56, 0.52), text3: g(0.32, 0.30), track: g(0.20, 0.13), off: g(0.22, 0.14),
            ctrl: g(0.10, 0.06), ctrl_sel: h("#636366", "#FFFFFF"), button: if dark { g(0.13, 0.0) } else { hex("#FFFFFF") }, pressed: if dark { g(0.24, 0.0) } else { hex("#E4E4E7") }, button_border: g(0.08, 0.20),
            field: g(0.09, 0.06), hover: g(0.06, 0.05), sel: g(0.14, 0.12), light_off: g(0.20, 0.15), danger: hex("#FF453A"),
        }
    }
}
const GREEN: &str = "#30D158";

pub struct Page<'a> {
    pub f: &'a Fonts, pub l: &'a Look, pub v: &'a Vals, pub m: &'a Model, pub s: &'a Local, pub w: f32,
    y: f32, gap: f32, first: bool, top: f32, seen: HashMap<String, usize>,
    pub items: Vec<Item>,
    /// how far the wallpapers can be scrolled
    pub over: f32,
}
impl<'a> Page<'a> {
    pub fn new(f: &'a Fonts, l: &'a Look, v: &'a Vals, m: &'a Model, s: &'a Local, w: f32) -> Page<'a> {
        Page { f, l, v, m, s, w, y: 0.0, gap: 10.0, first: true, top: 0.0, seen: HashMap::new(), items: vec![], over: 0.0 }
    }
    pub fn height(&self) -> f32 { self.y }
    /// controls keep their state under a name, wherever they move
    fn name(&mut self, s: &str) -> String {
        let n = self.seen.entry(s.into()).or_insert(0);
        *n += 1;
        format!("{s}#{n}")
    }
    fn put(&mut self, r: [f32; 4], p: Paint) { self.items.push(Item { r, a: 1.0, off: false, clip: None, p }); }
    fn rect(&mut self, r: [f32; 4], radius: f32, c: Color, line: Option<Color>) { self.put(r, Paint::Rect(radius, c, line.map(|c| (1.0, c)))); }
    /// a text wrapped to a width; returns its height
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, s: &str, px: f32, bold: bool, x: f32, y: f32, w: f32, align: u8, c: Color) -> f32 {
        let l = lines(self.f, s, px, bold, w, 40);
        let h = tall(self.f, px, bold, l.len());
        self.put([x, y, w, h], Paint::Text(l, px, bold, align, c));
        h
    }
    fn line(&mut self, s: &str, px: f32, bold: bool, x: f32, y: f32, w: f32, c: Color) {
        let one = lines(self.f, s, px, bold, w, 1);
        self.put([x, y, w, tall(self.f, px, bold, 1)], Paint::Text(one, px, bold, 0, c));
    }
    fn ctl(&mut self, name: &str, c: Ctl, x: f32, y: f32) {
        let (w, h) = c.size(self.f);
        let id = self.name(name);
        self.put([x, y, w, h], Paint::Ctl(id, c));
    }
    /// place for the next block
    fn next(&mut self) -> f32 {
        if !std::mem::take(&mut self.first) { self.y += self.gap; }
        self.y
    }
    /// blocks with a distance of their own between them
    fn col(&mut self, gap: f32, f: impl FnOnce(&mut Self)) {
        self.next();
        let was = std::mem::replace(&mut self.gap, gap);
        self.first = true;
        f(self);
        (self.gap, self.first) = (was, false);
    }
    fn card(&mut self, f: impl FnOnce(&mut Self)) {
        let (was, first) = (self.y, self.first);
        let top = self.next();
        let i = self.items.len();
        self.rect([0.0; 4], 10.0, self.l.card, Some(self.l.card_border));
        self.top = top;
        f(self);
        // without rows there is no card either
        if self.y == top { self.items.truncate(i); (self.y, self.first) = (was, first); } else { self.items[i].r = [0.0, top, self.w, self.y - top]; }
    }
    /// height of a part of a card; draws the line above it
    fn part(&mut self, h: f32) -> f32 {
        let y = self.y;
        if y > self.top + 0.5 { self.rect([14.0, y, self.w - 14.0, 1.0], 0.0, self.l.sep, None); }
        self.y += h;
        y
    }
    fn row(&mut self, title: &str, sub: &str, c: Vec<Ctl>) { self.row_of(title, sub, "", 8.0, true, c) }
    fn row_of(&mut self, title: &str, sub: &str, icon: &str, gap: f32, on: bool, c: Vec<Ctl>) {
        let sizes: Vec<_> = c.iter().map(|c| c.size(self.f)).collect();
        let cw = sizes.iter().map(|s| s.0).sum::<f32>() + gap * c.len().saturating_sub(1) as f32;
        let ch = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
        let x = if icon.is_empty() { 14.0 } else { 54.0 };
        let w = (self.w - x - cw - 28.0).max(0.0);
        let th = tall(self.f, 13.0, false, 1);
        let l = if sub.is_empty() { vec![] } else { lines(self.f, sub, 12.0, false, w, 40) };
        let all = th + if l.is_empty() { 0.0 } else { 2.0 + tall(self.f, 12.0, false, l.len()) };
        let h = 44f32.max(all + 22.0).max(ch + 20.0);
        let y = self.part(h);
        let from = self.items.len();
        if !icon.is_empty() { self.put([14.0, y + (h - 28.0) / 2.0, 28.0, 28.0], Paint::Pic(Src::Icon(icon.into()), 0.0)); }
        let ty = y + (h - all) / 2.0;
        self.line(title, 13.0, false, x, ty, w, self.l.text);
        if !l.is_empty() { self.put([x, ty + th + 2.0, w, all - th - 2.0], Paint::Text(l, 12.0, false, 0, self.l.text2)); }
        let (mut cx, top) = (self.w - 14.0 - cw, y + (h - ch) / 2.0);
        for (c, s) in c.into_iter().zip(sizes) {
            let cy = if c.centred() { top + (ch - s.1) / 2.0 } else { top };
            self.ctl(title, c, cx, cy);
            cx += s.0 + gap;
        }
        if !on { for i in &mut self.items[from..] { (i.a, i.off) = (0.45, true); } }
    }
    fn label(&mut self, s: &str) { let c = self.l.text2; self.label_of(s, false, 0.0, c) }
    fn header(&mut self, s: &str) { let c = self.l.text2; self.label_of(&tr(s), true, 8.0, c) }
    fn label_of(&mut self, s: &str, bold: bool, pad: f32, c: Color) {
        let y = self.next() + pad;
        self.y = y + self.text(s, 12.0, bold, 4.0, y, self.w - 4.0, 0, c);
    }
    /// controls in a line below each other's cards
    fn buttons(&mut self, c: Vec<Ctl>) {
        let y = self.next();
        let mut x = 0.0;
        for c in c { let w = c.size(self.f).0; self.ctl("buttons", c, x, y); x += w + 8.0; }
        self.y += 24.0;
    }

    // controls bound to a key

    fn sw(&self, f: File, k: &'static str, d: bool) -> Vec<Ctl> { vec![Ctl::Switch(self.v.b(f, k, d), Rc::new(move |v| Do::Set(f, k, v.into())))] }
    /// a row with a switch
    fn toggle(&mut self, title: &str, sub: &str, f: File, k: &'static str, d: bool) {
        let c = self.sw(f, k, d);
        let sub = if sub.is_empty() { String::new() } else { tr(sub) };
        self.row(&tr(title), &sub, c);
    }
    /// a row with a slider for a key: from, to, step, default; `whole` numbers
    #[allow(clippy::too_many_arguments)]
    fn slide(&mut self, title: &str, sub: &str, f: File, k: &'static str, [from, to, step, d]: [f64; 4], ends: (&str, &str), whole: bool) {
        let act: On<f64> = Rc::new(move |v| Do::Set(f, k, if whole { json!(v.round() as i64) } else { json!(v) }));
        let c = slider(from, to, step, self.v.n(f, k, d), d, ends, act);
        let sub = if sub.is_empty() { String::new() } else { tr(sub) };
        self.row(&tr(title), &sub, vec![c]);
    }
}
fn slider(from: f64, to: f64, step: f64, value: f64, reset: f64, ends: (&str, &str), act: On<f64>) -> Ctl {
    Ctl::Slider(Rc::new(Slide { w: 230.0, from, to, step, value, reset: Some(reset), ends: (tr(ends.0), tr(ends.1)), late: false, act }))
}
fn seg(model: &[&str], each: f32, cur: Option<usize>, act: impl Fn(usize) -> Do + 'static) -> Vec<Ctl> {
    vec![Ctl::Seg { model: model.iter().map(|s| tr(s)).collect(), each, cur, act: Rc::new(act) }]
}
/// segments that store one of several words
fn choice(p: &Page, f: File, k: &'static str, d: &str, words: &'static [&'static str], names: &[&str], each: f32) -> Vec<Ctl> {
    let now = p.v.t(f, k, d);
    seg(names, each, words.iter().position(|w| *w == now), move |i| Do::Set(f, k, words[i].into()))
}
fn button(t: &str, act: Do) -> Ctl { Ctl::Button { text: tr(t), act, danger: false, faint: false } }
fn field(w: f32, h: f32, text: String, hint: &str, live: bool, act: impl Fn(String) -> Do + 'static) -> Ctl {
    Ctl::Field { size: [w, h], pad: 8.0, text, hint: hint.into(), live, max: 0, act: Rc::new(act) }
}

// ── the pages ──

pub struct Pane { pub id: &'static str, pub sec: u8, pub name: &'static str, pub glyph: &'static str, pub c: [&'static str; 2], pub keys: &'static str }
const fn pane(id: &'static str, sec: u8, name: &'static str, glyph: &'static str, c1: &'static str, c2: &'static str, keys: &'static str) -> Pane { Pane { id, sec, name, glyph, c: [c1, c2], keys } }
/// glyphs with a + are drawn for the sidebar, the others are the menu bar's
pub const PANES: [Pane; 22] = [
    pane("wifi", 1, "Wi-Fi", "wifi", "#3D9BFF", "#0A6CFF", "wireless network internet ssid join"),
    pane("bluetooth", 1, "Bluetooth", "bluetooth", "#3D9BFF", "#0A6CFF", "devices pair headphones mouse keyboard"),
    pane("network", 1, "Network", "ethernet", "#3D9BFF", "#0A6CFF", "ethernet ip address vpn tailscale connection"),
    pane("general", 2, "General", "+behavior", "#8E8E93", "#636366", "language shell enable disable dock menu bar panel show hide off on"),
    pane("appearance", 2, "Appearance", "+appearance", "#3A3A3C", "#1C1C1E", "theme dark light auto mode accent color glass liquid apple style blur font spotlight top bar menus"),
    pane("wallpaper", 2, "Wallpaper", "+wallpaper", "#5AC8FA", "#007AFF", "wallpaper background picture image video animated live motion desktop dynamic"),
    pane("displays", 2, "Displays", "sun", "#3D9BFF", "#0A6CFF", "brightness night shift monitor resolution refresh scale"),
    pane("battery", 2, "Battery", "bolt", "#4CD964", "#28A745", "power energy charge profile performance game mode gaming fullscreen"),
    pane("dock", 3, "Desktop & Dock", "+dock", "#2C2C2E", "#1C1C1E", "size icon magnification zoom spacing margin distance corner radius round square edge hide auto labels indicators bounce trash monitor preview app switcher alt tab"),
    pane("menubar", 3, "Menu Bar", "+menubar", "#3D9BFF", "#0A6CFF", "panel bar height clock date seconds 24 hour battery tray search spotlight week monday style liquid bluetooth screenshots"),
    pane("controlcenter", 3, "Control Center", "cc", "#8E8E93", "#636366", "modules tiles controls"),
    pane("widgets", 3, "Widgets", "+widgets", "#FF9F0A", "#FF7A00", "desktop widgets weather clock calendar player image photo add remove arrange edit size temperature fahrenheit celsius city location"),
    pane("notifications", 4, "Notifications", "bell", "#FF5E57", "#E8342A", "alerts banners popups do not disturb screenshot"),
    pane("sound", 4, "Sound", "speaker", "#FF5E7E", "#E8344F", "volume output input microphone speakers headphones effects ui sounds"),
    pane("focus", 4, "Focus", "moon", "#7D7AFF", "#5856D6", "do not disturb keep awake sleep"),
    pane("lockscreen", 5, "Lock Screen", "lock", "#3A3A3C", "#1C1C1E", "lock password album lyrics media clock"),
    pane("users", 5, "Users & Groups", "smile", "#3D9BFF", "#0A6CFF", "account user name picture avatar"),
    pane("keyboard", 6, "Keyboard", "keyboard", "#A7A7AD", "#7C7C82", "repeat rate delay layout typing"),
    pane("mouse", 6, "Mouse", "mouse", "#A7A7AD", "#7C7C82", "tracking speed scroll natural"),
    pane("trackpad", 6, "Trackpad", "trackpad", "#A7A7AD", "#7C7C82", "tap click natural scroll touchpad gestures"),
    pane("apps", 7, "Applications", "+apps", "#FFB340", "#FF9500", "pinned apps keep remove reset dock"),
    pane("about", 7, "About", "+about", "#A7A7AD", "#7C7C82", "version reset config folder macdock macbar macshell"),
];
pub const USERS: usize = 16;

use File::{Bar, Dock, Wid};
impl Page<'_> {
    pub fn build(&mut self, id: &str) {
        match id {
            "wifi" => self.wifi(), "bluetooth" => self.bluetooth(), "network" => self.network(), "general" => self.general(), "appearance" => self.appearance(), "wallpaper" => self.wallpaper(),
            "displays" => self.displays(), "battery" => self.battery(),
            "dock" => {
                self.gap = 18.0;
                self.col(10.0, Self::dock);
                self.header("App Switcher (Alt + Tab)");
                self.card(|p| {
                    let c = choice(p, Bar, "switcherStyle", "glass", &["glass", "frosted", "opaque"], &["Liquid Glass", "Frosted", "Opaque"], 92.0);
                    p.row(&tr("Style"), &tr("Liquid Glass refracts what's behind it, Frosted blurs it, Opaque is a solid panel"), c);
                });
                self.header("Behavior");
                self.col(10.0, Self::behavior);
            }
            "menubar" => self.menubar(), "controlcenter" => self.controls(), "widgets" => self.widgets(), "notifications" => self.notifications(), "sound" => self.sound(),
            "focus" => self.card(|p| {
                p.toggle("Do Not Disturb", "Silences notification banners", Bar, "notifDnd", false);
                p.toggle("Keep Awake", "Stop the computer from going to sleep or locking", Bar, "keepAwake", false);
            }),
            "lockscreen" => self.lock(), "users" => self.users(),
            "keyboard" => {
                self.card(|p| {
                    p.slide("Key repeat rate", "", Bar, "kbRepeatRate", [10.0, 80.0, 0.0, 35.0], ("Slow", "Fast"), true);
                    let v = 1.0 - (p.v.n(Bar, "kbRepeatDelay", 250.0) - 150.0) / 650.0;
                    p.row(&tr("Delay until repeat"), "", vec![slider(0.0, 1.0, 0.0, v, 0.846, ("Long", "Short"), Rc::new(|v| Do::Set(Bar, "kbRepeatDelay", json!((150.0 + (1.0 - v) * 650.0).round() as i64))))]);
                });
                self.label(&format!("{}us. Changes apply right away.", tr("Layout: ")));
            }
            "mouse" => self.card(|p| {
                p.slide("Tracking speed", "", Bar, "mouseSens", [-1.0, 1.0, 0.0, 0.0], ("Slow", "Fast"), false);
                p.toggle("Natural scrolling", "Content tracks finger movement", Bar, "mouseNatural", false);
            }),
            "trackpad" => self.card(|p| {
                p.toggle("Tap to click", "", Bar, "tpTap", true);
                p.toggle("Natural scrolling", "", Bar, "tpNatural", true);
                p.toggle("Ignore trackpad while typing", "", Bar, "tpDwt", true);
                p.slide("Scrolling speed", "", Bar, "tpScroll", [0.2, 2.0, 0.0, 0.7], ("Slow", "Fast"), false);
            }),
            "apps" => self.apps(),
            _ => self.about(),
        }
    }
    fn light(&self, on: bool) -> Ctl { Ctl::Dot { d: 10.0, c: if on { hex(GREEN) } else { self.l.text3 }, line: (0.0, Color::TRANSPARENT), ring: None, act: Do::Nothing } }
    fn wifi(&mut self) {
        let m = self.m;
        if let Some(e) = m.prefs.ports.iter().find(|p| p.kind == "ethernet") {
            let ip = if e.ip.is_empty() { String::new() } else { format!(" · {}", e.ip) };
            let speed = if e.speed.parse::<i64>().unwrap_or(0) > 0 { format!(" · {}{}", e.speed, tr(" Mb/s")) } else { String::new() };
            let s = if e.up() { format!("{}{ip}{speed}", tr("Connected")) } else { tr("Cable unplugged") };
            self.card(|p| { let l = p.light(e.up()); p.row(&tr("Ethernet"), &s, vec![Ctl::Glyph("ethernet"), l]) });
        }
        let s = if !m.wifi_on { tr("Off") } else if m.net.ssid.is_empty() { tr("Not connected") } else { format!("{}{}", tr("Connected to "), m.net.ssid) };
        self.card(|p| p.row(&tr("Wi-Fi"), &s, vec![Ctl::Switch(m.wifi_on, Rc::new(Do::Wifi))]));
        if m.wifi_on {
            self.header("Known Networks & Other Networks");
            self.card(|p| for n in &m.net.wifi {
                let known = n.saved || !n.secure;
                let sub = format!("{}{} · {}%", tr(if n.secure { "Secured" } else { "Open" }), if n.saved { tr(" · Saved") } else { String::new() }, n.signal);
                let b = if n.in_use { button("Connected", Do::Nothing) } else if known { button("Connect", Do::Connect(n.ssid.clone())) } else { button("Join…", Do::Join(n.ssid.clone())) };
                p.row(&format!("{}{}", n.ssid, if n.in_use { "  ✓" } else { "" }), &sub, vec![b]);
            });
        }
        self.buttons(vec![button("Scan Again", Do::Scan)]);
    }
    fn bluetooth(&mut self) {
        let n = &self.m.net;
        let s = if n.bt_on { format!("{}{}\"", tr("This computer is discoverable as \""), self.m.prefs.user) } else { tr("Off") };
        self.card(|p| p.row(&tr("Bluetooth"), &s, vec![Ctl::Switch(n.bt_on, Rc::new(Do::Bt))]));
        let free = n.bt_busy.is_empty();
        let (mine, near): (Vec<_>, Vec<_>) = n.bt.iter().partition(|d| d.paired || d.connected);
        let act = |d: &net::Bt| if free { Do::BtConnect(d.mac.clone(), d.connected) } else { Do::Nothing };
        if !mine.is_empty() {
            self.header("My Devices");
            self.card(|p| for d in mine {
                let s = if n.bt_busy == d.mac { tr(if d.connected { "Disconnecting…" } else { "Connecting…" }) } else { (if d.connected { "Connected" } else { "Not Connected" }).into() };
                p.row(&d.name, &s, vec![button(if d.connected { "Disconnect" } else { "Connect" }, act(d))]);
            });
        }
        if n.bt_on {
            self.header(if n.bt_scanning { "Nearby Devices — searching…" } else { "Nearby Devices" });
            self.card(|p| {
                for d in &near { p.row(&d.name, &tr(if n.bt_busy == d.mac { "Pairing…" } else { "Not paired" }), vec![button("Connect", act(d))]); }
                if near.is_empty() {
                    let t = tr(if n.bt_scanning { "Searching for devices…" } else { "No new devices found" });
                    p.row(&t, &tr("Put the device in pairing mode, then scan again"), vec![button("Scan Again", if n.bt_scanning { Do::Nothing } else { Do::BtScan })]);
                }
            });
        }
        if !n.bt_error.is_empty() { self.label(&n.bt_error); }
    }
    fn network(&mut self) {
        let m = self.m;
        self.card(|p| for d in &m.prefs.ports {
            let t = match d.kind.as_str() { "ethernet" => tr("Ethernet"), "wifi" => tr("Wi-Fi"), "tun" => tr(if d.dev == "tailscale0" { "Tailscale" } else { "VPN" }), _ => d.dev.clone() };
            let more = [&d.con, &d.ip].iter().filter(|s| !s.is_empty()).map(|s| format!(" · {s}")).collect::<String>();
            // always grey in the original, connected or not
            let l = p.light(false);
            p.row(&t, &format!("{}{more}", tr(if d.up() { "Connected" } else { "Not Connected" })), vec![l]);
        });
    }
    fn battery(&mut self) {
        let (pct, full) = self.m.battery.unwrap_or((0, false));
        let left = self.m.prefs.left;
        let s = if full { tr("Charging") } else if left > 0 { format!("{} h {}{}", left / 3600, (left % 3600 + 30) / 60, tr(" min remaining")) } else { tr("On battery") };
        self.card(|p| {
            let c = if pct <= 20 && !full { p.l.danger } else { hex(GREEN) };
            p.row(&tr("Battery Level"), &s, vec![Ctl::Charge(pct as f32 / 100.0, c), Ctl::Text(format!("{pct}%"), p.l.text, 13.0)]);
            const ALL: [&str; 3] = ["power-saver", "balanced", "performance"];
            let cur = ALL.iter().position(|a| *a == p.m.prefs.profile);
            p.row(&tr("Energy Mode"), &tr("Power profile used by the system"), seg(&["Low Power", "Automatic", "High Power"], 84.0, cur, |i| Do::Profile(ALL[i])));
        });
        self.header("Game Mode");
        self.card(|p| {
            p.toggle("Game Mode", "Turns off blur, shadows, animations and Liquid Glass, pauses an animated wallpaper and uses the performance power profile. Everything comes back when it turns off.", Bar, "gamingMode", false);
            let now = p.m.game && p.v.b(Bar, "gamingAuto", true);
            p.toggle("Turn on automatically for fullscreen games", if now { "On now: a game is fullscreen" } else { "Steam, Sober (Roblox), Minecraft, Lutris, Heroic and Windows games" }, Bar, "gamingAuto", true);
        });
    }
    fn general(&mut self) {
        self.card(|p| {
            let c = choice(p, Bar, "language", "auto", &["auto", "en", "ru", "es"], &["Automatic", "English", "Русский", "Español"], 88.0);
            p.row(&tr("Language"), &tr("Automatic follows the system language"), c);
        });
        self.header("Shell");
        self.card(|p| {
            p.toggle("Dock", "Show the Dock at the bottom of the screen", Dock, "dockEnabled", true);
            p.toggle("Menu Bar", "Show the panel at the top of the screen. Spotlight, Control Center and the calendar belong to it.", Bar, "barEnabled", true);
        });
        // the command is ours now
        self.label(&tr("If you turn both off, reopen this window with:  qs -c MacShell ipc call settings open").replace("qs -c MacShell ipc call", "macbar-rs call"));
        let u = &self.m.prefs.update;
        let s = if u.checking { tr("Checking for updates…") } else { match u.state.as_str() {
            "available" => format!("{}{}", tr("New update "), u.version), "uptodate" => tr("MacShell is up to date"), "error" => tr("Couldn't check for updates"), _ => String::new(),
        } };
        self.card(|p| {
            let mut c = vec![Ctl::Button { text: tr("Check for updates"), act: if u.checking { Do::Nothing } else { Do::CheckUpdate }, danger: false, faint: u.checking }];
            if u.state == "available" { c.insert(0, button("Update", Do::OpenUpdate)); }
            p.row(&tr("Software Update"), &s, c);
        });
    }
    fn menubar(&mut self) {
        self.card(|p| {
            let c = seg(&["Normal Blur", "Apple Liquid Glass"], 128.0, Some((p.v.t(Bar, "barStyle", "liquid") == "liquid") as usize), |i| Do::Set(Bar, "barStyle", ["blur", "liquid"][i].into()));
            p.row(&tr("Menu Bar style"), &tr("Style of the menus and popovers"), c);
            p.toggle("Liquid Glass bar", "The menu bar strip itself is Liquid Glass, refracting the wallpaper and windows under it (needs Apple Liquid Glass style)", Bar, "barGlass", true);
        });
        self.card(|p| p.slide("Menu Bar size", "Scales the bar, its widgets, the menus and the Control Center; the left and right groups stay tucked into the screen corners", Bar, "barHeight", [18.0, 48.0, 1.0, 28.0], ("Compact", "Large"), true));
        self.card(|p| {
            p.toggle("Automatic scaling", "Shrinks the menu bar, its menus, Spotlight, Control Center and the Settings / About windows on screens smaller than 1920×1080", Bar, "uiScaleAuto", true);
            let Ctl::Slider(s) = slider(0.5, 1.25, 0.05, p.v.n(Bar, "uiScaleManual", 1.0), 1.0, ("Smaller", "Larger"), Rc::new(|v| Do::Set(Bar, "uiScaleManual", json!((v * 100.0).round() / 100.0)))) else { return };
            let now = (p.s.ui * 100.0).round();
            // the whole window changes its size: only when it is let go
            p.row(&tr("UI scale"), &format!("{}{now}%)", tr("Your own multiplier, applied on top of automatic scaling (")), vec![Ctl::Slider(Rc::new(Slide { late: true, ..(*s).clone() }))]);
        });
        self.card(|p| {
            let c = choice(p, Bar, "barLogoMode", "arch", &["arch", "apple", "custom"], &["Arch", "Apple", "Custom"], 68.0);
            p.row(&tr("Menu Bar logo"), &tr("Choose the Arch mark, Apple logo, or a custom image"), c);
            if p.v.t(Bar, "barLogoMode", "arch") == "custom" {
                let e = field(210.0, 26.0, p.v.t(Bar, "barCustomLogoPath", ""), "~/Pictures/logo.png", true, |t| Do::Set(Bar, "barCustomLogoPath", t.into()));
                p.row(&tr("Custom image path"), &tr("Enter a local image path (PNG, SVG, or other supported format)"), vec![e, button("Clear", Do::Set(Bar, "barCustomLogoPath", "".into()))]);
            }
        });
        self.card(|p| p.slide("Bar background", "A separate layer (macbarbg) so Hyprland can blur it. Needs: layerrule = blur, macbarbg", Bar, "barBgOpacity", [0.0, 0.6, 0.01, 0.10], ("Hidden", "Tinted"), false));
        self.card(|p| {
            p.toggle("24-hour clock", "", Bar, "use24h", true);
            p.toggle("Show date", "", Bar, "showDate", true);
            p.toggle("Show seconds", "", Bar, "showSeconds", false);
            p.toggle("Week starts on Monday", "", Bar, "weekStartsMonday", false);
        });
        self.card(|p| {
            p.toggle("Battery percentage", "", Bar, "showBatteryPercent", true);
            p.toggle("Real-time glass", "Keep window captures live so popovers, Spotlight and the Dock open on current pixels. Turn off to save GPU.", Bar, "glassRealtime", false);
            p.toggle("Animated wallpaper in glass", "Play the animated wallpaper inside the Liquid Glass in real time. Off by default: the glass refracts a still frame and uses no video memory.", Bar, "liveWallGlass", false);
        });
        self.header("Top Bar Widgets");
        self.card(|p| {
            let on = p.v.list("barWidgets", &model::WIDGETS);
            let w = |p: &mut Self, t: &str, sub: &str, id: &'static str| p.row(&tr(t), &if sub.is_empty() { String::new() } else { tr(sub) }, vec![Ctl::Switch(on.iter().any(|w| w == id), Rc::new(move |v| Do::BarWidget(id, v)))]);
            w(p, "Apple menu", "", "appleMenu");
            w(p, "Application menus", "", "appMenus");
            w(p, "Workspace switcher", "", "workspaces");
            p.toggle("System tray", "", Bar, "showTray", true);
            w(p, "Volume", "", "volume");
            w(p, "Bluetooth", "Show the Bluetooth status icon, even while Bluetooth is off", "bluetooth");
            w(p, "Keyboard layout", "", "keyboard");
            w(p, "Notifications", "", "notifications");
            w(p, "Wi-Fi and network", "", "wifi");
            p.toggle("Spotlight search", "", Bar, "showSearch", true);
            w(p, "Privacy indicators", "", "privacy");
            w(p, "Control Center", "", "controlCenter");
            w(p, "Clock and calendar", "", "clock");
        });
        self.card(|p| {
            p.toggle("Keep clipboard history", "Spotlight → Clipboard (needs wl-clipboard and cliphist). Turn off to stop recording what you copy", Bar, "clipHistory", true);
            p.toggle("Paste after choosing", "Insert the chosen clipboard entry or emoji into the focused app (Shift+Return only copies)", Bar, "clipAutoPaste", true);
        });
        self.header("Screenshots");
        self.card(|p| {
            p.toggle("Save to a folder", "Press Print to select an area. Turn off to only copy it to the clipboard", Bar, "screenshotSave", true);
            let dir = p.v.t(Bar, "screenshotDir", "");
            let e = field(200.0, 24.0, dir.clone(), "~/Pictures/Screenshots", true, |t| Do::Set(Bar, "screenshotDir", t.into()));
            p.row(&tr("Save location"), &tr("Leave empty for ~/Pictures/Screenshots"), vec![e, button("Choose…", Do::ShotDir)]);
            const DIRS: [&str; 4] = ["~/Pictures/Screenshots", "~/Pictures", "~/Desktop", "~/Downloads"];
            let d = dir.trim_end_matches('/');
            let cur = if d.is_empty() { Some(0) } else { DIRS.iter().position(|x| *x == d) };
            p.row(&tr("Quick folders"), "", seg(&["Screenshots", "Pictures", "Desktop", "Downloads"], 84.0, cur, |i| Do::Set(Bar, "screenshotDir", DIRS[i].into())));
            p.toggle("Copy to clipboard", "", Bar, "screenshotClipboard", true);
            p.toggle("Show a notification", "", Bar, "screenshotNotify", true);
        });
        self.label(&tr("Bind the Print key:  bind = , Print, exec, qs -c MacShell ipc call screenshot region.  Choose… needs zenity, kdialog or yad; otherwise type the path. Screenshots need grim.").replace("qs -c MacShell ipc call", "macbar-rs call"));
        self.label(&tr("Accent color, appearance and font are in Appearance. Commands (terminal, launcher, files, clipboard) can be edited in ~/.config/macbar/settings.json."));
    }
    /// pinned applications that are installed: position in the list, name, icon
    fn pinned(&self) -> Vec<(usize, String, String)> {
        let mut seen = vec![];
        self.s.pins.iter().enumerate().filter_map(|(i, v)| {
            let a = self.m.find.apps.iter().find(|a| a.id == super::dock::pin_id(v))?;
            if seen.contains(&&a.id) { return None; }
            seen.push(&a.id);
            Some((i, a.name.clone(), a.icon.clone()))
        }).collect()
    }
    fn dock(&mut self) {
        let (v, l) = (self.v, self.l);
        let n = |k: &str, d: f64| v.n(Dock, k, d) as f32;
        // a small Dock on a coloured ground
        let y = self.next();
        let c = |s: &str| hex(s);
        let cut = [0.0, y, self.w, 150.0];
        self.put(cut, Paint::Fade(10.0, vec![(0.0, c("#4158D0")), (0.55, c("#9B59D0")), (1.0, c("#F3805A"))]));
        self.put(cut, Paint::Rect(10.0, Color::TRANSPARENT, Some((1.0, l.card_border))));
        let from = self.items.len();
        let (base, gap) = (n("iconSize", 52.0) * 0.5, n("spacing", 6.0) * 0.5);
        let apps: Vec<_> = self.pinned().into_iter().take(6).collect();
        let k = apps.len() as f32;
        let row = (k * base + (k - 1.0) * gap).max(0.0);
        let bottom = y + 150.0 - 10.0 - n("margin", 6.0) * 0.5;
        let a = n("glassOpacity", 0.42);
        self.rect([(self.w - row - 16.0) / 2.0, bottom - base - 14.0, row + 16.0, base + 14.0], n("cornerRadius", 18.0) * 0.6, rgba(0.10, 0.10, 0.11, a), Some(rgba(1.0, 1.0, 1.0, 0.18)));
        let mag = if v.b(Dock, "magnificationEnabled", true) { n("magnification", 1.7) } else { 1.0 };
        let mid = 2.min(apps.len().saturating_sub(1));
        for (i, (_, _, icon)) in apps.into_iter().enumerate() {
            let s = base * (1.0 + (mag - 1.0) * match i.abs_diff(mid) { 0 => 1.0, 1 => 0.5, 2 => 0.12, _ => 0.0 });
            let cx = (self.w - row) / 2.0 + i as f32 * (base + gap) + base / 2.0;
            self.put([cx - s / 2.0, bottom - 7.0 - s, s, s], Paint::Pic(Src::Icon(icon), if v.b(Dock, "iconTint", false) { 1.0 } else { 0.0 }));
        }
        for i in &mut self.items[from..] { i.clip = Some(cut); }
        self.y += 150.0;
        self.card(|p| {
            p.slide("Size", "", Dock, "iconSize", [32.0, 128.0, 1.0, 52.0], ("Small", "Large"), true);
            p.toggle("Magnification", "Enlarge icons as the pointer moves over them", Dock, "magnificationEnabled", true);
            let on = v.b(Dock, "magnificationEnabled", true);
            let s = slider(1.1, 2.5, 0.05, v.n(Dock, "magnification", 1.7), 1.7, ("Min", "Max"), Rc::new(|v| Do::Set(Dock, "magnification", json!(v))));
            p.row_of(&tr("Magnification amount"), "", "", 8.0, on, vec![s]);
        });
        self.header("Icon Tint");
        self.card(|p| {
            p.toggle("Tint Dock icons", "Re-colours every icon with one colour. Works with any icon pack.", Dock, "iconTint", false);
            let (on, now) = (v.b(Dock, "iconTint", false), v.colour(Dock, "iconTintColor"));
            let all = ["#0a84ff", "#bf5af2", "#ff375f", "#ff453a", "#ff9f0a", "#ffd60a", "#30d158", "#40c8e0", "#8e8e93", "#ffffff", "#1c1c1e"];
            let mut c: Vec<Ctl> = all.iter().map(|c| Ctl::Dot { d: 18.0, c: hex(c), line: if now == *c { (2.0, l.text) } else { (1.0, l.card_border) }, ring: None, act: Do::Set(Dock, "iconTintColor", (*c).into()) }).collect();
            c.push(Ctl::Field { size: [74.0, 22.0], pad: 7.0, text: now, hint: String::new(), live: false, max: 7, act: Rc::new(|t| if t.len() == 7 && t.starts_with('#') && t[1..].bytes().all(|c| c.is_ascii_hexdigit()) { Do::Set(Dock, "iconTintColor", t.to_lowercase().into()) } else { Do::Nothing }) });
            p.row_of(&tr("Colour"), "", "", 6.0, on, c);
            let s = slider(0.1, 1.0, 0.05, v.n(Dock, "iconTintStrength", 1.0), 1.0, ("Subtle", "Full"), Rc::new(|v| Do::Set(Dock, "iconTintStrength", json!((v * 100.0).round() / 100.0))));
            p.row_of(&tr("Strength"), &tr("Lower values keep some of the original icon colours"), "", 8.0, on, vec![s]);
        });
        self.card(|p| {
            p.slide("Icon spacing", "", Dock, "spacing", [0.0, 20.0, 1.0, 6.0], ("Tight", "Loose"), true);
            p.slide("Distance from screen edge", "", Dock, "margin", [0.0, 40.0, 1.0, 6.0], ("Flush", "Floating"), true);
            p.slide("Corner radius", "", Dock, "cornerRadius", [0.0, 32.0, 1.0, 18.0], ("Square", "Round"), true);
        });
        self.label(&tr("Changes apply to the Dock immediately."));
    }
    fn behavior(&mut self) {
        let hide = self.v.t(Dock, "hideMode", "smart");
        self.card(|p| {
            let sub = match hide.as_str() { "smart" => tr("Hides only while a tiled window needs the space"), "always" => "Always hidden until the pointer touches the screen edge".into(), _ => tr("Always visible and reserves screen space") };
            let c = choice(p, Dock, "hideMode", "smart", &["smart", "always", "never"], &["Smart", "Always", "Never"], 64.0);
            p.row(&tr("Automatically hide and show the Dock"), &sub, c);
            if hide != "never" { p.slide("Hide delay", "", Dock, "hideDelay", [0.0, 1500.0, 50.0, 450.0], ("Instant", "1.5 s"), true); }
        });
        self.card(|p| {
            let one = p.m.prefs.mons.first().map(|m| m.name.clone()).unwrap_or_default();
            let cur = !p.v.t(Dock, "monitor", "").is_empty() as usize;
            p.row(&tr("Show Dock on"), "", seg(&["All Displays", "Primary Only"], 96.0, Some(cur), move |i| Do::Set(Dock, "monitor", if i == 0 { "".into() } else { one.as_str().into() })));
        });
        self.card(|p| {
            p.toggle("Show labels", "Display an app's name when you hover its icon", Dock, "showLabels", true);
            p.toggle("Show window previews", "Open windows appear as live previews next to the Trash, each with its app's icon", Dock, "showThumbs", true);
            p.toggle("Live window capture", "Capture open windows for the previews. Turn off and the previews show the app icon instead (Liquid Glass is not affected)", Dock, "windowCapture", true);
            p.toggle("Show indicators for open applications", "", Dock, "showIndicators", true);
            p.toggle("Animate opening applications", "Icons bounce while an app is launching", Dock, "bounceOnLaunch", true);
            p.toggle("Show Trash in the Dock", "", Dock, "showTrash", true);
        });
    }
    fn appearance(&mut self) {
        let v = self.v;
        let liquid = v.t(Dock, "dockStyle", "blur") == "liquid";
        self.card(|p| {
            let now = v.t(Bar, "appearanceMode", if p.m.set.dark { "dark" } else { "light" });
            let c = [("Light", "light"), ("Dark", "dark"), ("Auto", "auto")].map(|(t, id)| Ctl::Theme { dark: id == "dark", split: id == "auto", sel: now == id, label: tr(t), act: Do::Appearance(id) });
            p.row_of(&tr("Appearance"), &tr("Light, Dark, or Auto for everything: Dock, Menu Bar, menus, Spotlight, Settings and About. The Control Center tile and the Dark Mode menu item use this same setting."), "", 14.0, true, c.to_vec());
        });
        self.card(|p| {
            let now = v.colour(Dock, "accent");
            let c = ["#0a84ff", "#bf5af2", "#ff375f", "#ff453a", "#ff9f0a", "#ffd60a", "#30d158", "#8e8e93"].map(|c| Ctl::Dot { d: 18.0, c: hex(c), line: (1.0, rgba(0.0, 0.0, 0.0, 0.18)), ring: Some(if now == c { p.l.text3 } else { Color::TRANSPARENT }), act: Do::Look("accent", c.into()) });
            p.row_of(&tr("Accent color"), &tr("Highlights in the Dock menu and this window"), "", 6.0, true, c.to_vec());
        });
        self.card(|p| p.row(&tr("Dock style"), &tr("Blur of the desktop, or refracting Liquid Glass"), seg(&["Normal Blur", "Apple Liquid Glass"], 128.0, Some(liquid as usize), |i| Do::Set(Dock, "dockStyle", ["blur", "liquid"][i].into()))));
        if liquid { self.card(|p| {
            let s = slider(0.0, 80.0, 1.0, v.n(Dock, "glassBlur", 5.0), 5.0, ("Sharp", "Very blurry"), Rc::new(|v| Do::Look("glassBlur", json!(v.round() as i64))));
            p.row(&tr("Blur"), &tr("How strongly the glass blurs what's behind it"), vec![s]);
            let s = slider(0.5, 2.5, 0.05, v.n(Dock, "glassLiquid", 1.0), 1.0, ("Subtle", "Very liquid"), Rc::new(|v| Do::Look("glassLiquid", json!(v))));
            p.row(&tr("Liquid strength"), &tr("Refraction, magnification and colour fringing of the glass"), vec![s]);
        }); }
        self.card(|p| {
            const F: [&str; 3] = ["Open Runde", "Noto Sans", "sans-serif"];
            let cur = match v.t(Dock, "fontFamily", F[0]).as_str() { "Open Runde" => 0, "Noto Sans" => 1, _ => 2 };
            p.row(&tr("Font"), &tr("Used for labels and menus"), seg(&["Open Runde", "Noto Sans", "System"], 76.0, Some(cur), |i| Do::Look("fontFamily", F[i].into())));
        });
        if liquid { self.card(|p| p.toggle("Real-time glass", "Windows behind the Dock stream live (every frame); workspace switches, new windows and wallpaper changes show through at once", Dock, "glassLive", true)); }
        self.label(&tr(if liquid { "Liquid Glass refracts the wallpaper and windows behind the Dock in real time. Corner radius also shapes the glass." } else { "The blur behind the Dock comes from your Hyprland layer rule." }));
    }
    fn apps(&mut self) {
        self.header("Kept in Dock");
        let all = self.pinned();
        self.card(|p| {
            if all.is_empty() { p.row(&tr("No apps are kept in the Dock"), &tr("Right-click a running app and choose Keep in Dock."), vec![]); }
            for (i, name, icon) in all {
                let id = super::dock::pin_id(&p.s.pins[i]).to_owned();
                let rest = p.s.pins.iter().filter(|v| !super::dock::pin_id(v).eq_ignore_ascii_case(&id)).cloned().collect();
                p.row_of(&name, "", if icon.is_empty() { apps::NONE } else { &icon }, 8.0, true, vec![button("Remove", Do::Pins(rest))]);
            }
        });
        self.label(&tr("Drag icons in the Dock to reorder them. Pins are saved to ~/.config/macdock/pinned.json."));
        self.card(|p| p.row(&tr("Reset Dock Items"), &tr("Go back to the default set of apps"), vec![button("Reset", Do::DefaultPins)]));
    }
    fn controls(&mut self) {
        self.label(&tr("Choose which controls appear in Control Center. You can also drag them around in Control Center → Edit Controls."));
        let on = self.v.list("ccControls", &model::CC_DEFAULT);
        self.card(|p| for (id, t) in [("wifi", "Wi-Fi"), ("bluetooth", "Bluetooth"), ("airplane", "Airplane Mode"), ("focus", "Focus"), ("nightshift", "Night Shift"), ("keepawake", "Keep Awake"), ("darkmode", "Dark Mode"), ("gaming", "Game Mode"), ("record", "Screen Recording"), ("nowplaying", "Now Playing"), ("display", "Display"), ("sound", "Sound")] {
            p.row(&tr(t), "", vec![Ctl::Switch(on.iter().any(|c| c == id), Rc::new(move |v| Do::Control(id, v)))]);
        });
    }
    fn widgets(&mut self) {
        let (v, s) = (self.v, self.s);
        let k = widgets::scale(&v.wid);
        self.card(|p| {
            let t = if s.editing { "Editing is on: drag a widget to move it, use the − badge to remove it, then click Stop Editing." } else { "Drag a widget to move it (it snaps to the grid). Use the − badge on a widget to remove it." };
            p.row(&tr("Arrange widgets"), &tr(t), vec![button(if s.editing { "Stop Editing" } else { "Edit on Desktop" }, Do::Edit)]);
            let c = slider(0.6, 1.5, 0.05, k, 1.0, ("Small", "Large"), Rc::new(|v| Do::Set(Wid, "widgetScale", json!((v * 100.0).round() / 100.0))));
            p.row(&tr("Widget size"), &format!("{}{}%)", tr("Makes every desktop widget smaller or larger ("), (k * 100.0).round()), vec![c]);
        });
        self.header("Add a Widget");
        let all = widgets::placed(&v.wid);
        self.card(|p| for (n, (id, name, hint, styles)) in KINDS.iter().enumerate() {
            let on = all.iter().filter(|w| w[1] == *id).count();
            let (count, less) = (format!("{on}{}", tr(" on desktop")), Ctl::Button { text: "−".into(), act: Do::DropLast(id), danger: false, faint: false });
            let bw = p.f.line(&count, 12.0, false, 0.0).width + 8.0 + less.size(p.f).0;
            let (w, th) = (p.w - 28.0, tall(p.f, 13.0, true, 1));
            // the badge keeps its room when it isn't shown
            let nw = w - bw - 12.0;
            let hint = lines(p.f, &tr(hint), 12.0, false, nw, 9);
            let head = (th + 2.0 + tall(p.f, 12.0, false, hint.len())).max(24.0);
            // the controls wrap when the window is narrow
            let mut c = vec![];
            if styles.len() > 1 { c.push(seg(&styles.iter().map(|s| s.1).collect::<Vec<_>>(), 88.0, Some(s.style[n]), move |i| Do::Style(n, i)).remove(0)); }
            c.push(seg(&["Small", "Medium", "Large"], 64.0, Some(s.size[n].unwrap_or(1)), move |i| Do::Size(n, i)).remove(0));
            c.push(Ctl::Button { text: format!("+ {}", tr("Add")), act: Do::AddWidget(n), danger: false, faint: false });
            let (mut at, mut x, mut y, mut high) = (vec![], 0.0, 0.0, 0f32);
            for c in &c {
                let z = c.size(p.f);
                if x > 0.0 && x + z.0 > w { (x, y, high) = (0.0, y + high + 10.0, 0.0); }
                at.push((x, y));
                (x, high) = (x + z.0 + 10.0, high.max(z.1));
            }
            let y0 = p.part(12.0 + head + 10.0 + y + high + 14.0) + 12.0;
            p.line(&tr(name), 13.0, true, 14.0, y0, nw, p.l.text);
            let hh = tall(p.f, 12.0, false, hint.len());
            p.put([14.0, y0 + th + 2.0, nw, hh], Paint::Text(hint, 12.0, false, 0, p.l.text2));
            if on > 0 {
                let x = p.w - 14.0 - bw;
                p.line(&count, 12.0, false, x, y0 + (24.0 - tall(p.f, 12.0, false, 1)) / 2.0, bw, p.l.text2);
                let z = less.size(p.f).0;
                p.ctl(id, less, p.w - 14.0 - z, y0);
            }
            for (c, (x, y)) in c.into_iter().zip(at) { p.ctl(id, c, 14.0 + x, y0 + head + 10.0 + y); }
        });
        if !self.m.prefs.trouble.is_empty() { let c = self.l.danger; self.label_of(&self.m.prefs.trouble, false, 0.0, c); }
        self.label(&tr("Image widgets open a file picker (needs zenity, kdialog or yad). To change a picture later, use Edit on Desktop and press Choose Image on the widget."));
        self.header("On Your Desktop");
        self.card(|p| {
            if all.is_empty() { p.row(&tr("No widgets yet"), &tr("Add one above and it appears on the desktop."), vec![]); }
            for [id, kind, style, size] in &all {
                let t = KINDS.iter().find(|k| k.0 == kind).map_or(kind.as_str(), |k| k.1);
                let z = match size.as_str() { "small" => "Small", "medium" => "Medium", "large" => "Large", s => s };
                let y = match style.as_str() { "liquid" => "Liquid Glass", "normal" => "Normal", "light" => "Light", "dark" => "Dark", s => s };
                p.row(t, &format!("{z}  ·  {y}"), vec![button("Remove", Do::DropWidget(id.clone()))]);
            }
            if all.len() > 1 { p.row(&tr("Remove all widgets"), "", vec![button("Remove All", Do::DropAll)]); }
        });
        self.header("Weather");
        self.card(|p| {
            let c = choice(p, Wid, "tempUnit", "C", &["C", "F"], &["°C", "°F"], 56.0);
            p.row(&tr("Temperature unit"), &tr("Used by the Weather widget"), c);
            let c = choice(p, Wid, "locMode", "auto", &["auto", "city"], &["Automatic", "City"], 80.0);
            p.row(&tr("Location"), &tr("Automatic uses your IP address; or type a city name"), c);
            if v.t(Wid, "locMode", "auto") == "city" {
                p.row(&tr("City"), &tr("For example: Riyadh, Dubai, London"), vec![field(210.0, 26.0, v.t(Wid, "cityName", ""), "", false, |t| Do::Set(Wid, "cityName", t.into()))]);
            }
        });
    }
    fn displays(&mut self) {
        let (v, m, l, s) = (self.v, self.m, self.l, self.s);
        self.card(|p| {
            p.row(&tr("Brightness"), "", vec![slider(0.0, 1.0, 0.0, m.bright as f64, 0.5, ("", ""), Rc::new(|v| Do::Bright(v as f32)))]);
            p.toggle("Night Shift", "Warmer colours to reduce blue light", Bar, "nightOn", false);
            if v.b(Bar, "nightOn", false) {
                let now = 1.0 - (v.n(Bar, "nightTemp", 4000.0) - 2500.0) / 3500.0;
                p.row(&tr("Colour Temperature"), "", vec![slider(0.0, 1.0, 0.0, now, 0.571, ("Less Warm", "More Warm"), Rc::new(|v| Do::Set(Bar, "nightTemp", json!((2500.0 + (1.0 - v) * 3500.0).round() as i64))))]);
            }
        });
        self.header("Displays");
        if let Some(t) = &s.trial {
            let y = self.next();
            let c = |a: f32| rgba(l.accent.red(), l.accent.green(), l.accent.blue(), a);
            self.rect([0.0, y, self.w, 64.0], 10.0, c(0.22), Some(c(0.6)));
            let left = t.end.saturating_duration_since(Instant::now()).as_secs_f32().ceil();
            let say = lines(self.f, &format!("{}{left} s.", tr("Keep these display settings? Reverting in ")), 13.0, true, self.w - 220.0, 4);
            let h = tall(self.f, 13.0, true, say.len());
            self.put([14.0, y + (64.0 - h) / 2.0, self.w - 220.0, h], Paint::Text(say, 13.0, true, 0, l.text));
            let (a, b) = (button("Revert", Do::Revert), button("Keep Changes", Do::Keep));
            let (wa, wb) = (a.size(self.f).0, b.size(self.f).0);
            self.ctl("trial", a, self.w - 12.0 - wb - 8.0 - wa, y + 20.0);
            self.ctl("trial", b, self.w - 12.0 - wb, y + 20.0);
            self.y += 64.0;
        }
        let mons = &m.prefs.mons;
        if mons.len() > 1 { self.card(|p| {
            let now = Some(m.prefs.main.clone()).filter(|n| !n.is_empty()).unwrap_or(v.t(Dock, "monitor", ""));
            let names: Vec<String> = mons.iter().map(|m| m.name.clone()).collect();
            let n = names.clone();
            p.row(&tr("Main display"), &tr("The Dock, the lock screen controls and new widgets go here"), vec![Ctl::Seg { cur: names.iter().position(|n| *n == now), model: names, each: 96.0, act: Rc::new(move |i| Do::Main(n[i].clone())) }]);
        }); }
        for m in mons { self.card(|p| {
            let t = m.desc.trim_end();
            let t = match t.rfind('(').filter(|_| t.ends_with(')')) { Some(i) => t[..i].trim_end(), None => t };
            p.row(if t.is_empty() { &m.name } else { t }, &format!("{} · {} × {} @ {}{}{}", m.name, m.w, m.h, m.hz.round(), tr(" Hz · Scale "), m.scale), vec![]);
            let sel = s.res.get(&m.name).cloned().unwrap_or(format!("{}x{}", m.w, m.h));
            let all = m.resolutions();
            let names = all.iter().map(|r| format!("{} × {}{}", r.0, r.1, if r.2 { "  (current)" } else { "" })).collect();
            let cur = all.iter().position(|r| format!("{}x{}", r.0, r.1) == sel).unwrap_or(0);
            let mm = m.clone();
            p.row(&tr("Resolution"), "", vec![Ctl::Pop { model: names, cur, act: Rc::new(move |i| { let r = all[i]; if r.2 { Do::Nothing } else { let res = format!("{}x{}", r.0, r.1); Do::Mode(mm.name.clone(), format!("{res}@{:.2}", mm.best(&res, mm.hz))) } }) }]);
            let rates = m.rates(&sel);
            let cur = rates.iter().position(|r| *r == m.hz.round() as i64).unwrap_or(0);
            let mm = m.clone();
            p.row(&tr("Refresh rate"), "", vec![Ctl::Pop { model: rates.iter().map(|h| format!("{h} Hz")).collect(), cur, act: Rc::new(move |i| Do::Mode(mm.name.clone(), format!("{sel}@{:.2}", mm.best(&sel, rates[i] as f64)))) }]);
        }); }
    }
    fn notifications(&mut self) {
        self.card(|p| {
            let on = !p.v.b(Bar, "notifDnd", false);
            p.row(&tr("Show notification banners"), &tr("Off = Do Not Disturb: notifications still go to Notification Center, without banners"), vec![Ctl::Switch(on, Rc::new(|v| Do::Set(Bar, "notifDnd", (!v).into())))]);
            p.toggle("Play sound for notifications", "", Bar, "uiSounds", true);
            p.toggle("Screenshot notifications", "", Bar, "screenshotNotify", true);
        });
        self.buttons(vec![button("Send Test Notification", run(&["notify-send", "-a", &tr("Settings"), &tr("Test notification"), &tr("Notifications are working")])), button("Clear Notification Center", Do::ClearNotes)]);
    }
    fn sound(&mut self) {
        let m = self.m;
        self.card(|p| p.toggle("Play user interface sound effects", "", Bar, "uiSounds", true));
        let device = |p: &mut Self, d: &model::Device, now: &str, act: fn(String) -> AudioTo| {
            let on = d.name == now;
            p.row(&d.desc, &if on { tr("Selected") } else { String::new() }, vec![button(if on { "In Use" } else { "Use" }, Do::Audio(act(d.name.clone())))]);
        };
        self.header("Output");
        self.card(|p| {
            let v = if m.volume.1 { 0.0 } else { m.volume.0 };
            p.row(&tr("Output volume"), "", vec![slider(0.0, 1.0, 0.0, v as f64, 0.5, ("", ""), Rc::new(|v| Do::Audio(AudioTo::Out(v as f32))))]);
            p.row(&tr("Mute"), "", vec![Ctl::Switch(m.volume.1, Rc::new(|v| Do::Audio(AudioTo::Mute(v))))]);
            for d in &m.sound.outputs { device(p, d, &m.sound.sink, AudioTo::Sink); }
        });
        self.header("Input");
        self.card(|p| {
            p.row(&tr("Input volume"), "", vec![slider(0.0, 1.0, 0.0, m.sound.mic.0 as f64, 1.0, ("", ""), Rc::new(|v| Do::Audio(AudioTo::Mic(v as f32))))]);
            for d in &m.sound.inputs { device(p, d, &m.sound.source, AudioTo::Source); }
        });
    }
    fn lock(&mut self) {
        let (v, l) = (self.v, self.l);
        self.card(|p| {
            p.row(&tr("Now Playing position"), &tr("You can also drag it on the lock screen"), seg(&["Under Clock", "Above Password"], 110.0, Some(p.m.prefs.low as usize), |i| Do::Slot(i == 1)));
            p.toggle("Album background when the cover is enlarged", "", Bar, "lockArtBackground", true);
            p.toggle("24-hour clock", "Shared with the menu bar clock", Bar, "use24h", true);
        });
        self.label_of(&tr("Clock"), true, 6.0, l.text2);
        // a change by hand leaves the presets
        let own = |k: &'static str, x: Value| Do::All(vec![Do::Set(Bar, k, x), Do::Set(Bar, "lockClockStyle", "custom".into())]);
        self.card(|p| {
            let y = p.part(132.0);
            let now = v.t(Bar, "lockClockStyle", "glass");
            let h = 98.0 + tall(p.f, 12.0, false, 1);
            for (n, (id, ..)) in PRESETS.iter().enumerate() { p.ctl("clock", Ctl::Clock { n, sel: now == *id, act: Do::Preset(id) }, (p.w - 500.0) / 2.0 + 102.0 * n as f32, y + (132.0 - h) / 2.0); }
            let ids = ["rounded", "serif", "inter"];
            let cur = ids.iter().position(|i| *i == v.t(Bar, "lockClockFont", "rounded")).unwrap_or(0);
            p.row(&tr("Font"), "", vec![Ctl::Pop { model: ["Rounded", "Serif", "Default"].map(String::from).to_vec(), cur, act: Rc::new(move |i| own("lockClockFont", ids[i].into())) }]);
            let short = |c: Ctl| if let Ctl::Slider(s) = c { Ctl::Slider(Rc::new(Slide { w: 220.0, ..(*s).clone() })) } else { c };
            p.row(&tr("Weight"), "", vec![short(slider(100.0, 1000.0, 10.0, v.n(Bar, "lockClockWeight", 680.0), 680.0, ("Thin", "Heavy"), Rc::new(move |x| own("lockClockWeight", json!(x.round() as i64)))))]);
            let solid = v.t(Bar, "lockClockMaterial", "glass") == "solid";
            p.row(&tr("Style"), &tr("Solid glows with a hint of the wallpaper; Glass is Liquid Glass that catches the light"), seg(&["Solid", "Glass"], 80.0, Some(!solid as usize), move |i| own("lockClockMaterial", ["solid", "glass"][i].into())));
            let ends = if solid { ("Subtle", "Bright") } else { ("Clear", "Frosted") };
            p.row(&tr(if solid { "Brightness" } else { "Glass" }), "", vec![short(slider(0.0, 1.0, 0.0, v.n(Bar, "lockClockIntensity", 0.6), 0.6, ends, Rc::new(move |x| own("lockClockIntensity", json!(x)))))]);
            let now = v.t(Bar, "lockClockTint", "#FFFFFF").to_uppercase();
            let c = ["#FFFFFF", "#FFE7C2", "#FFC2D6", "#D9C8FF", "#BFE3FF", "#C6F2D6", "#FFF3A8"].map(|c| Ctl::Dot { d: 22.0, c: hex(c), line: if now == c { (2.5, l.accent) } else { (1.0, rgba(0.0, 0.0, 0.0, 0.2)) }, ring: None, act: Do::Set(Bar, "lockClockTint", c.into()) });
            p.row(&tr("Color"), "", c.to_vec());
            p.row(&tr("Date"), "", seg(&["Friday, October 16", "Fri Oct 16"], 130.0, Some((v.t(Bar, "lockClockDate", "long") == "short") as usize), move |i| own("lockClockDate", ["long", "short"][i].into())));
        });
        let cfg = json!({"f": v.t(Bar, "lockClockFont", "rounded"), "w": v.n(Bar, "lockClockWeight", 680.0) as i64, "m": v.t(Bar, "lockClockMaterial", "glass"), "i": v.n(Bar, "lockClockIntensity", 0.6), "c": v.t(Bar, "lockClockTint", "#FFFFFF"), "d": v.t(Bar, "lockClockDate", "long")});
        self.buttons(vec![button("Preview", run(&["sh", "-c", "MACLOCK_PREVIEW=1 MACLOCK_CLOCK=\"$1\" timeout 6 qs -c MacLock >/dev/null 2>&1", "sh", &cfg.to_string()])), button("Lock Screen Now", Do::Lock)]);
    }
    fn users(&mut self) {
        self.gap = 14.0;
        let y = self.next();
        let (l, w, m) = (self.l, self.w, self.m);
        let r = [(w - 84.0) / 2.0, y, 84.0, 84.0];
        self.rect(r, 42.0, l.ctrl, None);
        self.put(r, Paint::Pic(Src::File(face(m.prefs.face)), 42.0));
        self.text(&m.prefs.user, 17.0, true, 0.0, y + 92.0, w, 1, l.text);
        self.y += 120.0;
        self.card(|p| {
            let env = |k: &str| std::env::var(k).unwrap_or_default();
            for (t, s) in [("Full name", m.prefs.user.clone()), ("Account name", env("USER")), ("Home folder", env("HOME"))] { p.row(&tr(t), "", vec![Ctl::Text(s, l.text2, 13.0)]); }
            p.row(&tr("Picture"), &tr("Used on the lock screen and here"), vec![button("Change…", Do::Picture)]);
        });
    }
    fn wallpaper(&mut self) {
        let (v, m, l, s) = (self.v, self.m, self.l, self.s);
        let set = &m.set.wall;
        let now = if set.video.is_empty() { &set.path } else { &set.video };
        let name = |p: &str| { let n = &p[p.rfind('/').map_or(0, |i| i + 1)..]; n[..n.rfind('.').filter(|i| *i > 0).unwrap_or(n.len())].to_owned() };
        self.card(|p| {
            let y = p.part(190.0);
            let r = [14.0, y + 14.0, 256.0, 160.0];
            p.rect(r, 10.0, l.ctrl, None);
            if !set.path.is_empty() { p.put(r, Paint::Pic(Src::File(set.path.clone()), 10.0)); }
            p.put(r, Paint::Rect(10.0, Color::TRANSPARENT, Some((1.0, l.card_border))));
            let (x, w) = (288.0, p.w - 288.0 - 14.0);
            let video = !set.video.is_empty();
            let more = if video { lines(p.f, &tr("Plays on every display and pauses behind fullscreen windows. The Liquid Glass and the lock screen use it too."), 11.0, false, w, 9) } else { vec![] };
            let (a, b, c) = (tall(p.f, 15.0, true, 1), tall(p.f, 12.0, false, 1), tall(p.f, 11.0, false, more.len()));
            let mut ty = r[1] + (160.0 - (a + 6.0 + b + if video { 6.0 + c } else { 0.0 } + 6.0 + 28.0)) / 2.0;
            p.line(&if now.is_empty() { tr("No wallpaper") } else { name(now) }, 15.0, true, x, ty, w, l.text);
            ty += a + 6.0;
            p.line(&tr(if video { "Animated wallpaper" } else { "Picture" }), 12.0, false, x, ty, w, l.text2);
            ty += b + 6.0;
            if video { p.put([x, ty, w, c], Paint::Text(more, 11.0, false, 0, l.text3)); ty += c + 6.0; }
            let open = button("Open Folder", Do::Run(vec!["xdg-open".into(), wall::folder(&m.set)]));
            let ow = open.size(p.f).0;
            p.ctl("current", open, x, ty + 4.0);
            p.ctl("current", button("Refresh", Do::WallScan), x + ow + 8.0, ty + 4.0);
        });
        if !set.video.is_empty() || v.b(Bar, "liveWallGlass", false) {
            self.card(|p| p.toggle("Animated wallpaper in glass", "Play the animated wallpaper inside the Liquid Glass in real time. Off by default: the glass refracts a still frame and uses no video memory.", Bar, "liveWallGlass", false));
        }
        if !set.pair.0.is_empty() && !set.pair.1.is_empty() {
            const MODES: [&str; 4] = ["auto", "light", "dark", "dynamic"];
            let sub = match set.mode.as_str() { "auto" => "Follows Light / Dark Mode", "dynamic" => "Changes through the day: light by day, dark at night, blending at sunrise and sunset", "light" => "Always the light version", _ => "Always the dark version" };
            self.card(|p| p.row(&tr("Appearance"), sub, seg(&["Automatic", "Light", "Dark", "Dynamic"], 78.0, MODES.iter().position(|x| *x == set.mode), |i| Do::Set(Bar, "wallpaperAppearance", MODES[i].into()))));
        }
        let y = self.next();
        self.y += 30.0;
        let h = tall(self.f, 12.0, true, 1);
        self.line(&tr("Wallpapers"), 12.0, true, 4.0, y + (30.0 - h) / 2.0, 196.0, l.text2);
        let c = seg(&["All", "Pictures", "Animated", "★ Favourites"], 88.0, Some(s.filter), Do::Filter).remove(0);
        self.ctl("filter", c, self.w - 356.0, y + 1.0);
        let y = self.next();
        self.y += 36.0;
        self.ctl("find", Ctl::Find(self.w, s.find.clone()), 0.0, y);
        let shown = self.pictures();
        if !shown.is_empty() {
            let y = self.next();
            let g = grid(self.w, shown.len());
            self.y += g.high;
            self.over = g.over();
            let cut = [0.0, y, self.w, g.high];
            let top = s.grid.clamp(0.0, g.over());
            for (i, file) in shown.iter().enumerate() {
                let (x, ty) = ((i % 3) as f32 * g.cw, y + (i / 3) as f32 * g.ch - top);
                if ty + g.ch <= y || ty >= y + g.high { continue; }
                let cur = if file.video { set.video == file.path } else { set.video.is_empty() && set.path == file.path };
                let id = format!("wall {}", file.path);
                self.items.push(Item { r: [x + 5.0, ty + 5.0, g.cw - 10.0, g.ch - 32.0], a: 1.0, off: false, clip: Some(cut), p: Paint::Ctl(id, Ctl::Tile { w: g.cw - 10.0, h: g.ch - 32.0, file: file.clone(), cur }) });
                let th = tall(self.f, 11.0, false, 1);
                self.put([x + 5.0, ty + g.ch - th, g.cw - 10.0, th], Paint::Text(vec![middle(self.f, &file.name, 11.0, g.cw - 10.0)], 11.0, false, 1, if cur { l.text } else { l.text2 }));
                if let Some(i) = self.items.last_mut() { i.clip = Some(cut); }
            }
            if g.over() > 0.0 {
                self.rect([self.w - 6.0, y, 6.0, g.high], 3.0, rgba(l.card_border.red(), l.card_border.green(), l.card_border.blue(), l.card_border.alpha() * 0.45), None);
                let (a, b) = (g.high / g.all, top / g.all);
                self.rect([self.w - 4.0, y + 2.0 + b * (g.high - 4.0), 2.0, a * (g.high - 4.0)], 1.0, l.text3, None);
            }
        } else {
            let t = if !s.find.trim().is_empty() { format!("{}{}”.", tr("No wallpapers match “"), s.find) } else if s.filter == 2 { format!("No animated wallpapers yet. Drop .mp4 / .webm videos into {}", wall::folder(&m.set)) } else { tr("Nothing here yet.") };
            self.label(&t);
        }
        self.label(&tr("Tip: Ctrl+Alt+W opens the quick wallpaper picker, which shows animated wallpapers too."));
    }
    fn pictures(&self) -> Vec<wall::File> {
        let q = self.s.find.trim().to_lowercase();
        wall::files(&self.m.walls, &self.m.set.wall.favs).into_iter().filter(|f| match self.s.filter { 1 => !f.video, 2 => f.video, 3 => f.fav, _ => true } && f.name.to_lowercase().contains(&q)).collect()
    }
    fn about(&mut self) {
        let l = self.l;
        let file = |s: &str| Src::File(config_dir().join("quickshell/MacShell").join(s).to_string_lossy().into_owned());
        self.card(|p| {
            let y = p.part(176.0);
            p.put([(p.w - 84.0) / 2.0, y + 16.0, 84.0, 84.0], Paint::Pic(file("assets/macshell-logo.png"), 0.0));
            p.text("macshell", 21.0, true, 0.0, y + 108.0, p.w, 1, l.text);
            // no longer true of this one
            p.text(&tr("Version 0.4.3 • Hyprland • Quickshell").replace("Quickshell", "Rust"), 12.0, false, 0.0, y + 138.0, p.w, 1, l.text2);
        });
        self.card(|p| {
            p.row(&tr("Configuration"), "", vec![Ctl::Text("~/.config/macdock".into(), l.text2, 13.0)]);
            p.row(&tr("Open configuration folder"), "", vec![button("Open", run(&["xdg-open", &config_dir().join("macdock").to_string_lossy()]))]);
        });
        self.card(|p| {
            let inst = format!("{}/.local/share/macshell/install.sh", std::env::var("HOME").unwrap_or_default());
            let act = run(&["sh", "-c", &format!("{} -e sh -c '\"$0\" --deps-only; echo; echo Press Enter to close; read x' \"$1\"", p.m.set.terminal), "sh", &inst]);
            p.row(&tr("Install dependencies"), &tr("Installs everything MacShell uses (Quickshell, awww, mpvpaper, ffmpeg, wf-recorder, fonts, icons…) with your package manager, in a terminal"), vec![button("Install…", act)]);
        });
        self.card(|p| {
            let on = p.s.armed.is_some_and(|t| t > Instant::now());
            p.row(&tr("Reset MacShell"), &tr("Restore every setting to its default (appearance, Dock, Menu Bar, widgets, lock screen, input). Pinned apps and your widgets' layout are kept."),
                vec![Ctl::Button { text: tr(if on { "Click to Confirm" } else { "Reset…" }), act: if on { Do::Reset } else { Do::Arm }, danger: true, faint: false }]);
        });
        self.header("Credits");
        self.card(|p| for (img, name, gh, role) in [
            ("assets/credits/0-ss.jpg", "Rickky", "0-ss", "Owner — the menu bar, the Dock, the Liquid Glass the widgets and more... The one who actually knew what he was doing"),
            ("assets/credits/vsoultann.png", "vSuol", "vsoultann", "Contributors — improved the Settings app, and most of the bugs you would find"),
        ] {
            let y = p.part(72.0);
            let r = [14.0, y + 14.0, 44.0, 44.0];
            p.put(r, Paint::Pic(file(img), 22.0));
            p.put(r, Paint::Rect(22.0, Color::TRANSPARENT, Some((1.0, l.card_border))));
            let w = p.w - 160.0;
            let t = lines(p.f, &tr(role), 11.0, false, w, 4);
            let (a, b) = (tall(p.f, 13.0, true, 1), tall(p.f, 11.0, false, t.len()));
            let ty = y + (72.0 - a - 2.0 - b) / 2.0;
            p.line(name, 13.0, true, 70.0, ty, w, l.text);
            p.put([70.0, ty + a + 2.0, w, b], Paint::Text(t, 11.0, false, 0, l.text2));
            let c = Ctl::Link(format!("@{gh}"), run(&["xdg-open", &format!("https://github.com/{gh}")]));
            let z = c.size(p.f);
            p.ctl("credits", c, p.w - 14.0 - z.0, y + (72.0 - z.1) / 2.0);
        });
        let y = self.next() + 4.0;
        self.y = y + self.text(&tr("Designed by Apple in California.\nRebuilt on Linux by two people who could not afford the Mac."), 11.0, false, 0.0, y, self.w, 1, l.text3);
        self.next();
        self.y += 900.0;
        self.card(|p| {
            let y = p.part(214.0);
            p.put([(p.w - 36.0) / 2.0, y + 16.0, 36.0, 36.0], Paint::Pic(file(if l.dark { "apple-logo-white.svg" } else { "apple-logo-black.svg" }), 0.0));
            p.text(&tr("Protect your MacShell with AppleCare+"), 17.0, true, 0.0, y + 64.0, p.w, 1, l.text);
            p.text(&tr("Unlimited repairs for accidental damage, 24/7 priority access to Apple experts, and battery service coverage. Same price as for a MacBook Pro."), 12.0, false, 30.0, y + 90.0, p.w - 60.0, 1, l.text2);
            p.text(&tr("$279.00 for 3 years or $99.99/yr."), 13.0, false, 0.0, y + 136.0, p.w, 1, l.text);
            p.ctl("care", Ctl::Care, (p.w - 150.0) / 2.0, y + 166.0);
        });
    }
}
type Kind = (&'static str, &'static str, &'static str, &'static [(&'static str, &'static str)]);
const KINDS: [Kind; 5] = [
    ("weather", "Weather", "Current conditions, hourly and daily forecast", &[("liquid", "Liquid Glass"), ("normal", "Normal")]),
    ("calendar", "Calendar", "Today's date and the month", &[("liquid", "Liquid Glass"), ("normal", "Normal")]),
    ("clock", "Clock", "Analog clock face", &[("liquid", "Liquid Glass"), ("light", "Light"), ("dark", "Dark")]),
    ("player", "Player", "Now Playing with controls and lyrics", &[("liquid", "Liquid Glass"), ("light", "Light"), ("dark", "Dark")]),
    ("image", "Image", "Your own picture (you choose the file)", &[("normal", "Photo")]),
];
/// font, weight, material, strength, date; name on its tile, weight there, outlined
#[allow(clippy::type_complexity)]
pub const PRESETS: [(&str, &str, i64, &str, f64, &str, &str, f32, bool); 5] = [
    ("glass", "rounded", 680, "glass", 0.6, "long", "Glass", 680.0, false), ("classic", "rounded", 600, "solid", 0.8, "long", "Classic", 640.0, false),
    ("serif", "serif", 560, "solid", 0.85, "short", "Serif", 560.0, false), ("liquid", "rounded", 560, "glass", 0.12, "short", "Liquid", 560.0, true), ("thin", "rounded", 200, "solid", 0.6, "short", "Thin", 220.0, true),
];
/// the picture of the user; the number makes a new one count as another file
pub fn face(n: u32) -> String { format!("{}/.face?{n}", std::env::var("HOME").unwrap_or_default()) }

pub struct Grid { pub cw: f32, pub ch: f32, pub all: f32, pub high: f32 }
impl Grid { pub fn over(&self) -> f32 { (self.all - self.high).max(0.0) } }
pub fn grid(w: f32, n: usize) -> Grid {
    let cw = ((w - 20.0) / 3.0).floor();
    let ch = (cw * 0.625).round() + 32.0;
    let all = n.div_ceil(3) as f32 * ch;
    Grid { cw, ch, all, high: all.min(ch * 3.0) }
}
/// shortened in the middle
fn middle(f: &Fonts, s: &str, px: f32, w: f32) -> String {
    let fits = |s: &str| f.line(s, px, false, 0.0).width <= w;
    if fits(s) { return s.into(); }
    let c: Vec<char> = s.chars().take(300).collect();
    let cut = |n: usize| format!("{}…{}", c[..n.div_ceil(2)].iter().collect::<String>(), c[c.len() - n / 2..].iter().collect::<String>());
    (0..c.len()).rev().map(cut).find(|s| fits(s)).unwrap_or_default()
}
impl Mon {
    /// the largest first; true: the current one, which the display doesn't list
    fn resolutions(&self) -> Vec<(i64, i64, bool)> {
        let mut v: Vec<_> = vec![];
        for m in &self.modes { if !v.contains(&(m.0, m.1, false)) { v.push((m.0, m.1, false)); } }
        v.sort_by_key(|r| -(r.0 * r.1));
        if !v.contains(&(self.w, self.h, false)) { v.insert(0, (self.w, self.h, true)); }
        v
    }
    fn of<'a>(&'a self, res: &'a str) -> impl Iterator<Item = f64> + 'a { self.modes.iter().filter(move |m| format!("{}x{}", m.0, m.1) == res).map(|m| m.2) }
    fn rates(&self, res: &str) -> Vec<i64> {
        let mut v: Vec<i64> = self.of(res).map(|h| h.round() as i64).collect();
        v.sort_by_key(|h| -h);
        v.dedup();
        if v.is_empty() { v.push(self.hz.round() as i64); }
        v
    }
    fn best(&self, res: &str, hz: f64) -> f64 { self.of(res).min_by(|a, b| (a - hz).abs().total_cmp(&(b - hz).abs())).unwrap_or(hz) }
}

// ── asking the system ──

fn sh_out(script: &str, args: &[&str]) -> String {
    let o = Command::new("sh").args(["-c", script, "sh"]).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}
fn ports() -> Vec<Port> {
    let t = sh_out("nmcli -t -f DEVICE,TYPE,STATE,CONNECTION dev 2>/dev/null | grep -vE ':(loopback|wifi-p2p|bridge):' | while IFS=: read -r d t s c; do ip=$(ip -4 -o addr show \"$d\" 2>/dev/null | awk '{print $4}' | head -1); printf '%s\\t%s\\t%s\\t%s\\t%s\\t%s\\n' \"$d\" \"$t\" \"$s\" \"$c\" \"$ip\" \"$(cat /sys/class/net/$d/speed 2>/dev/null)\"; done", &[]);
    t.lines().filter_map(|l| {
        let mut f = l.split('\t').map(String::from);
        Some(Port { dev: f.next().filter(|d| !d.is_empty())?, kind: f.next()?, state: f.next()?, con: f.next()?, ip: f.next()?, speed: f.next()? })
    }).collect()
}
pub fn monitors(v: &Value) -> Vec<Mon> {
    v.as_array().into_iter().flatten().map(|m| {
        let n = |k: &str| m[k].as_i64().unwrap_or(0);
        let mut modes = vec![];
        for s in m["availableModes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let Some((res, hz)) = s.trim_end_matches("Hz").split_once('@') else { continue };
            if let (Some((w, h)), Ok(hz)) = (res.split_once('x'), hz.parse::<f64>()) {
                if let (Ok(w), Ok(h)) = (w.parse(), h.parse()) { if !modes.contains(&(w, h, hz)) { modes.push((w, h, hz)); } }
            }
        }
        Mon { name: m["name"].as_str().unwrap_or("").into(), desc: m["description"].as_str().unwrap_or("").into(), w: n("width"), h: n("height"), hz: m["refreshRate"].as_f64().unwrap_or(0.0), scale: m["scale"].as_f64().unwrap_or(1.0), at: (n("x"), n("y")), modes }
    }).collect()
}
fn displays_file() -> std::path::PathBuf { config_dir().join("macshell/displays.json") }
fn displays() -> Value { std::fs::read(displays_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(Value::is_object).unwrap_or(json!({})) }
fn store_displays(k: &str, v: Value) {
    if !model::SAVE.load(Ordering::Relaxed) { return; }
    let mut d = displays();
    if k.is_empty() { d["primary"] = v } else {
        if !d["modes"].is_object() { d["modes"] = json!({}); }
        d["modes"][k] = v;
    }
    let _ = std::fs::create_dir_all(config_dir().join("macshell"));
    let _ = std::fs::write(displays_file(), serde_json::to_vec_pretty(&d).unwrap_or_default());
}
fn lua(s: &str) -> String { serde_json::to_string(s).unwrap_or_default() }
fn mode_command(out: &str, mode: &str, m: Option<&Mon>) -> Vec<String> {
    let (at, scale) = m.map_or(("auto".into(), 1.0), |m| (format!("{}x{}", m.at.0, m.at.1), m.scale));
    vec!["hyprctl".into(), "eval".into(), format!("hl.monitor({{ output = {}, mode = {}, position = \"{at}\", scale = {scale} }})", lua(out), lua(mode))]
}
pub fn input_command(v: &Value) -> Vec<String> {
    let (n, b) = (|k: &str, d: f64| v[k].as_f64().unwrap_or(d), |k: &str, d: bool| v[k].as_bool().unwrap_or(d));
    vec!["hyprctl".into(), "eval".into(), format!("hl.config({{ input = {{ repeat_rate = {}, repeat_delay = {}, sensitivity = {:.2}, natural_scroll = {}, touchpad = {{ natural_scroll = {}, tap_to_click = {}, disable_while_typing = {}, scroll_factor = {:.2} }} }} }})",
        n("kbRepeatRate", 35.0).round(), n("kbRepeatDelay", 250.0).round(), n("mouseSens", 0.0), b("mouseNatural", false), b("tpNatural", true), b("tpTap", true), b("tpDwt", true), n("tpScroll", 0.7))]
}
/// at start: the user's name, display modes that were kept
pub fn start(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        let user = sh_out("n=$(getent passwd \"$USER\" | cut -d: -f5 | cut -d, -f1); printf '%s' \"${n:-$USER}\"", &[]);
        let d = displays();
        let mons = json("monitors").map(|v| monitors(&v)).unwrap_or_default();
        if model::SAVE.load(Ordering::Relaxed) {
            for (out, mode) in d["modes"].as_object().into_iter().flatten() {
                // the original went back to scale 1 here
                let m = mons.iter().find(|m| m.name == *out);
                if let (Some(m), Some(mode)) = (m, mode.as_str()) { if m.mode() != mode { spawn(mode_command(out, mode, Some(m))); } }
            }
        }
        s.update(|m| (m.prefs.user, m.prefs.mons, m.prefs.main) = (user.trim().into(), mons, d["primary"].as_str().unwrap_or("").into()));
    });
}
impl Mon { pub fn mode(&self) -> String { format!("{}x{}@{:.2}", self.w, self.h, self.hz) } }
/// keeps what a page shows up to date until another one is opened
pub fn follow(pane: &'static str, s: &Shared, turn: &Arc<AtomicU32>) {
    let me = turn.fetch_add(1, Ordering::Relaxed) + 1;
    let (s, turn) = (s.clone(), turn.clone());
    std::thread::spawn(move || {
        let here = || turn.load(Ordering::Relaxed) == me;
        for n in 0.. {
            match pane {
                "wifi" | "network" => {
                    if n == 0 && pane == "wifi" { net::wifi_state(&s); net::wifi_scan(&s); }
                    let p = ports();
                    if here() { s.update(|m| m.prefs.ports = p); }
                }
                "bluetooth" => { net::bt_state(&s); if n == 0 { net::bt_scan(&s); } }
                "battery" => {
                    let left = macshelld::bus::battery_left().unwrap_or(0);
                    let p = (n == 0).then(|| sys::run("powerprofilesctl", &["get"])).flatten().map(|b| String::from_utf8_lossy(&b).trim().to_owned());
                    s.update(|m| { m.prefs.left = left; if let Some(p) = p { m.prefs.profile = p; } });
                }
                "displays" | "dock" => { let v = json("monitors").map(|v| monitors(&v)); s.update(|m| if let Some(v) = v { m.prefs.mons = v }); if pane == "dock" { return; } }
                "lockscreen" => {
                    let v = std::fs::read(config_dir().join("maclock/settings.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                    return s.update(|m| m.prefs.low = v.is_some_and(|v| v["mediaSlot"] == "bottom"));
                }
                "wallpaper" => return wall::scan(&s),
                _ => return,
            }
            for _ in 0..16 { if !here() { return; } std::thread::sleep(Duration::from_millis(250)); }
        }
    });
}
/// ask whether there is a newer MacShell; `tell`: with a window if so
pub fn check_update(s: &Shared, tell: bool) {
    if s.get().prefs.update.checking { return; }
    s.update(|m| m.prefs.update.checking = true);
    let s = s.clone();
    std::thread::spawn(move || {
        let f = config_dir().join("quickshell/MacShell/assets/check-update.sh");
        let t = sys::run("sh", &[&f.to_string_lossy()]).unwrap_or_default();
        let v: Value = String::from_utf8_lossy(&t).trim().lines().last().and_then(|l| serde_json::from_str(l).ok()).unwrap_or(Value::Null);
        s.update(|m| {
            let u = &mut m.prefs.update;
            u.checking = false;
            // it is opened in the browser
            if let Some(l) = v["url"].as_str().filter(|l| l.starts_with("https://")) { u.url = l.into(); }
            u.state = match v["status"].as_str() { Some(s @ ("available" | "uptodate")) => s, _ => "error" }.into();
            let l = v["latest"].as_str().unwrap_or("");
            u.version = l.strip_prefix('v').filter(|r| r.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(l).into();
            u.dialog = u.state == "available" && (tell || u.dialog);
        });
    });
}

const PICK: &str = "t=$1; if command -v zenity >/dev/null 2>&1; then zenity --file-selection $2 --title=\"$t\" ${3:+--file-filter=\"$3\"} 2>/dev/null; elif command -v kdialog >/dev/null 2>&1; then if [ -n \"$2\" ]; then kdialog --getexistingdirectory \"$HOME\"; else kdialog --getopenfilename \"$HOME/Pictures\" 'image/png image/jpeg image/webp image/gif image/bmp image/svg+xml'; fi 2>/dev/null; elif command -v yad >/dev/null 2>&1; then yad --file $2 --title=\"$t\" 2>/dev/null; else echo '!none'; fi";
/// the system's file dialog; `Info::chosen` gets the answer
fn pick(s: &Shared, what: &'static str, title: &str, dir: bool, done: impl FnOnce(String) -> Option<String> + Send + 'static) {
    static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let (s, title) = (s.clone(), title.to_owned());
    std::thread::spawn(move || {
        let Ok(_one) = OPEN.try_lock() else { return };
        let r = sh_out(PICK, &[&title, if dir { "--directory" } else { "" }, if dir { "" } else { "Images | *.png *.jpg *.jpeg *.webp *.gif *.bmp *.svg" }]);
        let r = r.trim_end_matches('\n');
        if r == "!none" { return s.update(|m| m.prefs.trouble = "no file chooser (install zenity, kdialog or yad)".into()); }
        if r.is_empty() { return; }
        if let Some(r) = done(r.into()) { s.update(|m| { m.prefs.trouble.clear(); m.prefs.chosen = (what, r, m.prefs.chosen.2 + 1); }); }
    });
}

// ── carrying out ──

/// logical size of the screen widgets are on
fn room(m: &Model) -> (i64, i64) { m.prefs.mons.first().map_or((1920, 1080), |m| ((m.w as f64 / m.scale).round() as i64, (m.h as f64 / m.scale).round() as i64)) }

impl Local {
    /// the part of an action that is only settings: (file, key, value) to store. The rest is for `act`.
    pub fn change(&mut self, d: &Do, v: &Vals, m: &Model) -> Vec<(File, &'static str, Value)> {
        let words = |k: &str, d: &[&str], id: &str, on: bool| { let mut l = v.list(k, d); l.retain(|w| w != id); if on { l.push(id.into()); } Value::from(l) };
        match d {
            Do::All(all) => all.iter().flat_map(|d| self.change(d, v, m)).collect(),
            // Do Not Disturb has two names in the file
            Do::Set(Bar, "notifDnd", x) => vec![(Bar, "notifDnd", x.clone()), (Bar, "dnd", x.clone())],
            Do::Set(f, k, x) => vec![(*f, k, x.clone())],
            Do::Look(k, x) => vec![(Dock, k, x.clone()), (Bar, k, x.clone())],
            Do::Appearance(mode) => {
                let dark = if *mode == "auto" { auto_dark() } else { *mode == "dark" };
                [Bar, Dock].into_iter().flat_map(|f| [(f, "appearanceMode", Value::from(*mode)), (f, "darkMode", dark.into())]).collect()
            }
            Do::BarWidget(id, on) => vec![(Bar, "barWidgets", words("barWidgets", &model::WIDGETS, id, *on))],
            Do::Control(id, on) => vec![(Bar, "ccControls", words("ccControls", &model::CC_DEFAULT, id, *on))],
            Do::Preset(id) => PRESETS.iter().find(|p| p.0 == *id).map(|p| vec![(Bar, "lockClockStyle", p.0.into()), (Bar, "lockClockFont", p.1.into()), (Bar, "lockClockWeight", p.2.into()), (Bar, "lockClockMaterial", p.3.into()), (Bar, "lockClockIntensity", p.4.into()), (Bar, "lockClockDate", p.5.into())]).unwrap_or_default(),
            Do::AddWidget(n) if KINDS[*n].0 != "image" => self.added(v, m, *n, ""),
            Do::DropWidget(id) => vec![(Wid, "widgets", widgets::without(&v.wid, id))],
            Do::DropLast(k) => vec![(Wid, "widgets", widgets::without_last(&v.wid, k))],
            Do::DropAll => vec![(Wid, "widgets", json!([]))],
            Do::Main(n) => vec![(Dock, "monitor", n.as_str().into())],
            Do::Filter(i) => { (self.filter, self.grid) = (*i, 0.0); vec![] }
            Do::Find(t) => { (self.find, self.grid) = (t.clone(), 0.0); vec![] }
            Do::Style(n, i) => { self.style[*n] = *i; vec![] }
            Do::Size(n, i) => { self.size[*n] = Some(*i); vec![] }
            Do::Edit => { self.editing ^= true; vec![] }
            Do::Arm => { self.armed = Some(Instant::now() + Duration::from_secs(3)); vec![] }
            Do::Reset => { self.armed = None; defaults(self, v, m) }
            _ => vec![],
        }
    }
    pub fn added(&self, v: &Vals, m: &Model, n: usize, src: &str) -> Vec<(File, &'static str, Value)> {
        let size = widgets::SIZES[self.size[n].unwrap_or(1)];
        widgets::add(&v.wid, room(m), KINDS[n].0, KINDS[n].3[self.style[n]].0, size, src).map(|l| (Wid, "widgets", l)).into_iter().collect()
    }
}
/// after the size of the widgets was changed
pub fn snapped(v: &Vals, m: &Model) -> Value { widgets::snapped(&v.wid, room(m)) }
pub fn auto_dark() -> bool { let h: u32 = super::list::strf("%H", None).trim().parse().unwrap_or(12); !(7..19).contains(&h) }

fn defaults(l: &mut Local, v: &Vals, m: &Model) -> Vec<(File, &'static str, Value)> {
    let (bar, dock) = (json!({
        "barEnabled": true, "darkMode": true, "appearanceMode": "dark", "accent": "#0a84ff", "fontFamily": "Open Runde", "glassOpacity": 0.42, "glassBlur": 5, "barBgOpacity": 0.10, "glassRealtime": false, "liveWallGlass": false,
        "barStyle": "liquid", "use24h": true, "showDate": true, "showSeconds": false, "showBatteryPercent": true, "showTray": true, "showSearch": true, "spotlightEnabled": true, "ccEnabled": true, "notificationsEnabled": true,
        "clockAppEnabled": true, "ccStyle": "tiles", "barLogoMode": "arch", "barCustomLogoPath": "", "barWidgets": model::WIDGETS, "ccControls": model::CC_DEFAULT, "uiScaleAuto": true, "uiScaleManual": 1.0,
        "uiSounds": true, "gamingMode": false, "gamingAuto": true, "lockArtBackground": true, "wallpaperAppearance": "auto", "notifDnd": false, "dnd": false, "nightOn": false, "keepAwake": false,
        "kbRepeatRate": 35, "kbRepeatDelay": 250, "mouseSens": 0, "mouseNatural": false, "tpNatural": true, "tpTap": true, "tpDwt": true, "tpScroll": 0.7}), json!({
        "dockEnabled": true, "settingsEnabled": true, "iconSize": 52, "magnification": 1.7, "magnificationEnabled": true, "spacing": 6, "margin": 6, "cornerRadius": 18, "darkMode": true, "appearanceMode": "dark",
        "glassOpacity": 0.42, "glassBlur": 5, "glassLiquid": 1.0, "dockStyle": "blur", "accent": "#0a84ff", "fontFamily": "Open Runde", "iconTint": false, "iconTintColor": "#0a84ff", "iconTintStrength": 1.0,
        "hideMode": "smart", "hideDelay": 450, "monitor": "", "showTrash": true, "showLabels": true, "showIndicators": true, "bounceOnLaunch": true, "showThumbs": true, "windowCapture": true, "glassLive": true}));
    let wid = json!({"tempUnit": "C", "locMode": "auto", "cityName": "", "widgetScale": 1.0});
    let mut out = vec![];
    for (f, o) in [(Bar, bar), (Dock, dock), (Wid, wid)] {
        // the names live as long as the program: there are about ninety, once per reset
        for (k, x) in o.as_object().into_iter().flatten() { out.push((f, &*Box::leak(k.clone().into_boxed_str()), x.clone())); }
    }
    out.extend(l.change(&Do::Preset("glass"), v, m));
    out
}

/// a copy, so that the widget survives when the original is moved
fn own_copy(f: String) -> Option<String> {
    let d = config_dir().join("macwidgets/images");
    std::fs::create_dir_all(&d).ok()?;
    let name: String = std::path::Path::new(&f).file_name()?.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let to = d.join(format!("{}-{name}", control::now_ms() / 1000));
    std::fs::copy(&f, &to).ok()?;
    Some(to.to_string_lossy().into_owned())
}
/// another picture for a widget: `Info::chosen` is its name, a line break and the file
pub fn repaint(s: &Shared, id: String) { pick(s, "desk", "Choose a picture", false, move |f| Some(format!("{id}\n{}", own_copy(f)?))); }

/// what isn't a setting. Returns what only the program itself can do.
pub fn act(d: Do, s: &Shared, m: &Model, l: &mut Local) -> Option<Do> {
    match d {
        Do::All(v) => { for d in v { act(d, s, m, l); } }
        Do::Bright(v) => { s.update(|m| m.bright = v); control::set_brightness(s, v.max(0.01)); }
        Do::Wifi(on) => net::wifi_power(s, on),
        Do::Scan => { let s = s.clone(); std::thread::spawn(move || net::wifi_scan(&s)); }
        Do::Connect(n) => net::wifi_connect(s, n, String::new()),
        Do::Bt(on) => net::bt_power(s, on),
        Do::BtScan => net::bt_scan(s),
        Do::BtConnect(mac, on) => net::bt_connect(s, mac, on),
        Do::Profile(p) => { s.update(|m| m.prefs.profile = p.into()); spawn(vec!["powerprofilesctl".into(), "set".into(), p.into()]); }
        Do::Mode(out, mode) => {
            let mon = m.prefs.mons.iter().find(|m| m.name == out)?;
            let before = l.trial.take().filter(|t| t.out == out).map_or_else(|| mon.mode(), |t| t.before);
            l.res.insert(out.clone(), mode.split('@').next().unwrap_or("").into());
            spawn(mode_command(&out, &mode, Some(mon)));
            l.trial = Some(Trial { out, mode, before, end: Instant::now() + Duration::from_secs(15) });
            look_again(s);
        }
        Do::Keep => if let Some(t) = l.trial.take() { store_displays(&t.out, t.mode.into()); },
        Do::Revert => if let Some(t) = l.trial.take() {
            spawn(mode_command(&t.out, &t.before, m.prefs.mons.iter().find(|m| m.name == t.out)));
            l.res.remove(&t.out);
            look_again(s);
        },
        Do::Main(n) => { store_displays("", n.as_str().into()); s.update(|m| m.prefs.main = n); }
        Do::Slot(low) => {
            s.update(|m| m.prefs.low = low);
            if model::SAVE.load(Ordering::Relaxed) {
                let _ = std::fs::create_dir_all(config_dir().join("maclock"));
                let _ = std::fs::write(config_dir().join("maclock/settings.json"), format!("{{\n  \"mediaSlot\": \"{}\"\n}}\n", if low { "bottom" } else { "top" }));
            }
        }
        Do::Reset => if model::SAVE.load(Ordering::Relaxed) { let _ = std::fs::remove_file(config_dir().join("maclock/settings.json")); },
        Do::Run(v) => spawn(v),
        Do::AddWidget(n) if KINDS[n].0 == "image" => pick(s, "widget", "Choose a picture", false, own_copy),
        Do::ShotDir => pick(s, "shots", "Screenshot folder", true, Some),
        Do::Picture => pick(s, "face", "Choose a picture", false, |f| {
            let to = format!("{}/.face", std::env::var("HOME").ok()?);
            sys::run("magick", &[&f, "-resize", "512x512^", "-gravity", "center", "-extent", "512x512", &to])?;
            Some(to)
        }),
        Do::WallScan => wall::scan(s),
        Do::Fav(p) => wall::favourite(s, &p),
        Do::CheckUpdate => check_update(s, false),
        Do::OpenUpdate => { let u = &m.prefs.update.url; spawn(vec!["xdg-open".into(), if u.is_empty() { "https://github.com/0-ss/MacShell/releases/latest".into() } else { u.clone() }]); }
        Do::CloseDialog => s.update(|m| m.prefs.update.dialog = false),
        d @ (Do::Audio(_) | Do::Join(_) | Do::Pins(_) | Do::DefaultPins | Do::Lock | Do::ClearNotes | Do::Wall(_)) => return Some(d),
        _ => {}
    }
    None
}
fn look_again(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        if let Some(v) = json("monitors") { s.update(|m| m.prefs.mons = monitors(&v)); }
    });
}
/// what changed settings mean for the rest of the system
pub fn effects(keys: &[(File, &'static str)], v: &Vals, set: &Settings) {
    if !model::SAVE.load(Ordering::Relaxed) { return; }
    let has = |k: &str| keys.iter().any(|x| x.0 == Bar && x.1 == k);
    if ["kbRepeatRate", "kbRepeatDelay", "mouseSens", "mouseNatural", "tpNatural", "tpTap", "tpDwt", "tpScroll"].into_iter().any(has) { spawn(input_command(&v.bar)); }
    if has("darkMode") { spawn(["gsettings", "set", "org.gnome.desktop.interface", "color-scheme", if set.dark { "prefer-dark" } else { "prefer-light" }].map(String::from).to_vec()); }
}
