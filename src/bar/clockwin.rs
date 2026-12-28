//! The Clock app's window and the banner of a ringing alarm (port of ClockApp.qml): layout, drawing and what the pointer
//! does. `clock.rs` has the alarms and timers themselves, `appwin.rs` the Wayland side.

use super::canvas::Canvas;
use super::cards::Date;
use super::cc::{about, mix, within};
use super::clock::{self, Run, State};
use super::field::{Field, Key, window};
use super::lang::tr;
use super::model::Model;
use super::panel::{Curve, Ease, Pal, border, fill, framed, palette, rgba};
use super::panes::{Look, tall};
use super::prefs::{Anim, Env, Out, SW0, SWT, SWW, darker, faded, free, say, segments, shape, stroke, switch};
use super::spot;
use super::text::Fonts;
use resvg::tiny_skia::{Color, LineCap, PathBuilder, Pixmap, Stroke, Transform};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const W: f32 = 780.0;
pub const H: f32 = 540.0;
pub const MIN: (f32, f32) = (640.0, 460.0);
/// the toolbar
const TOP: f32 = 52.0;
const ROW: f32 = 36.0;
const TABS: [&str; 4] = ["World Clock", "Alarms", "Stopwatch", "Timers"];
pub const NAMES: [&str; 4] = ["world", "alarms", "stopwatch", "timers"];

const fn ms(n: u64) -> Duration { Duration::from_millis(n) }
fn rgb8(v: u32) -> Color { Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, v as u8, 255) }
fn grey(a: f32) -> Color { rgba(0.5, 0.5, 0.5, a) }
fn orange() -> Color { rgb8(0xFF9F0A) }
fn green() -> Color { rgb8(0x30D158) }
fn red() -> Color { rgb8(0xFF453A) }

struct Tone { dark: bool, bg: Color, bar: Color, card: Color, text: Color, text2: Color, text3: Color, sep: Color, ctrl: Color, sel: Color, border: Color, off: Color }
impl Tone {
    fn new(dark: bool) -> Tone {
        let h = |d: u32, l: u32| rgb8(if dark { d } else { l });
        let g = |d: f32, l: f32| if dark { rgba(1.0, 1.0, 1.0, d) } else { rgba(0.0, 0.0, 0.0, l) };
        Tone { dark, bg: h(0x1C1C1E, 0xF2F2F7), bar: h(0x2A2A2C, 0xE8E8ED), card: h(0x2C2C2E, 0xFFFFFF), text: h(0xF5F5F7, 0x1D1D1F), text2: g(0.55, 0.5), text3: g(0.3, 0.28), sep: g(0.09, 0.09), ctrl: g(0.10, 0.06), sel: h(0x636366, 0xFFFFFF), border: g(0.16, 0.2), off: g(0.2, 0.15) }
    }
}

pub const CITIES: [(&str, &str); 52] = [
    ("Abu Dhabi", "Asia/Dubai"), ("Al Ain", "Asia/Dubai"), ("Amsterdam", "Europe/Amsterdam"), ("Athens", "Europe/Athens"), ("Auckland", "Pacific/Auckland"), ("Bangkok", "Asia/Bangkok"), ("Barcelona", "Europe/Madrid"), ("Beijing", "Asia/Shanghai"),
    ("Berlin", "Europe/Berlin"), ("Buenos Aires", "America/Argentina/Buenos_Aires"), ("Cairo", "Africa/Cairo"), ("Cape Town", "Africa/Johannesburg"), ("Chicago", "America/Chicago"), ("Cupertino", "America/Los_Angeles"), ("Delhi", "Asia/Kolkata"),
    ("Denver", "America/Denver"), ("Doha", "Asia/Qatar"), ("Dubai", "Asia/Dubai"), ("Dublin", "Europe/Dublin"), ("Hong Kong", "Asia/Hong_Kong"), ("Honolulu", "Pacific/Honolulu"), ("Istanbul", "Europe/Istanbul"), ("Jakarta", "Asia/Jakarta"),
    ("Jeddah", "Asia/Riyadh"), ("Karachi", "Asia/Karachi"), ("Kuwait City", "Asia/Kuwait"), ("Lagos", "Africa/Lagos"), ("Lisbon", "Europe/Lisbon"), ("London", "Europe/London"), ("Los Angeles", "America/Los_Angeles"), ("Madrid", "Europe/Madrid"),
    ("Manila", "Asia/Manila"), ("Mexico City", "America/Mexico_City"), ("Moscow", "Europe/Moscow"), ("Mumbai", "Asia/Kolkata"), ("Nairobi", "Africa/Nairobi"), ("New York", "America/New_York"), ("Paris", "Europe/Paris"), ("Riyadh", "Asia/Riyadh"),
    ("Rome", "Europe/Rome"), ("San Francisco", "America/Los_Angeles"), ("São Paulo", "America/Sao_Paulo"), ("Seoul", "Asia/Seoul"), ("Singapore", "Asia/Singapore"), ("Stockholm", "Europe/Stockholm"), ("Sydney", "Australia/Sydney"),
    ("Tehran", "Asia/Tehran"), ("Tokyo", "Asia/Tokyo"), ("Toronto", "America/Toronto"), ("Vancouver", "America/Vancouver"), ("Vienna", "Europe/Vienna"), ("Zurich", "Europe/Zurich"),
];

#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Close, Mini, Full, Strip, Edge(u8), Tabs, Add,
    City(usize), DropCity(usize), Alarm(String), DropAlarm(String), Switch(String),
    Lap, Start, Hold, Cancel, Begin, Recent(usize), Wheel(usize), Text(usize),
    Veil, Sheet, Day(i32), Discard, Save, Pick(usize),
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Page { Alarm, City }

/// a picker wheel: five rows, the middle one counts
struct Roll { n: usize, at: Ease }
impl Roll {
    fn new(n: usize, v: usize) -> Roll { Roll { n, at: Ease::still(v.min(n - 1) as f32) } }
    fn value(&self) -> usize { (self.at.goal().round().max(0.0) as usize).min(self.n - 1) }
    fn go(&mut self, now: Instant, v: f32) { self.at.go(now, v.round().clamp(0.0, self.n as f32 - 1.0), 260.0, Curve::InOutQuad); }
}
struct Down { hit: Hit, x: f32, y: f32, last: (f32, f32), v: (f32, f32), grab: f32, drag: bool }

pub struct Ui {
    pub size: (f32, f32),
    pub active: bool,
    pub tab: usize,
    pages: [(Ease, Ease); 4],
    sheet: Option<Page>,
    /// what is seen while it leaves
    kind: Page,
    veil: Ease,
    drop: Ease,
    editing: Option<String>,
    days: Vec<i32>,
    /// the timer's three, then the alarm's
    rolls: [Roll; 6],
    /// labels of timer and alarm, search for cities
    fields: [Field; 3],
    focus: Option<usize>,
    /// cities, alarms, laps, search results: where they are and how far they go
    scroll: [(Ease, f32); 4],
    eases: HashMap<(u8, String), Ease>,
    anims: HashMap<String, Anim>,
    hits: Vec<([f32; 4], Hit)>,
    mouse: (f32, f32),
    down: Option<Down>,
    blink: Instant,
    pub border: [f32; 3],
    pub out: Vec<Out>,
    /// the state was changed here
    pub changed: bool,
    /// only the time has gone on since the last picture, which is kept while something runs
    pub ticked: bool,
    last: Option<Pixmap>,
    /// draw only this part of the stopwatch: 1 the time, 2 the first lap
    only: u8,
}

fn parts(total: i64) -> [usize; 3] { [(total / 3_600_000) as usize, (total / 60_000 % 60) as usize, (total / 1000 % 60) as usize] }
fn found(q: &str) -> Vec<usize> {
    let q = q.to_lowercase();
    (0..CITIES.len()).filter(|i| CITIES[*i].0.to_lowercase().contains(&q)).collect()
}

/// the three round buttons of a window, 14 px at a scale of .93; `on`: those that do something
pub fn lights(pm: &mut Pixmap, (x, y): (f32, f32), on: [bool; 3], lit: bool, hover: bool, cross: f32, off: Color, dark: bool, t: Transform) {
    let t = t.pre_translate(x, y).pre_scale(0.93, 0.93);
    let ink = rgba(0.0, 0.0, 0.0, 0.58);
    for (i, c) in [0xFF5F57, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
        let q = t.pre_translate(22.0 * i as f32, 0.0);
        if !on[i] || !(lit || hover) { fill(pm, 0.0, 0.0, 14.0, 14.0, 7.0, off, q); continue; }
        framed(pm, [0.0, 0.0, 14.0, 14.0], 7.0, rgb8(c), darker(rgb8(c), if dark { 1.12 } else { 1.22 }), q);
        if !hover { continue; }
        match i {
            0 => { stroke(pm, &[4.9, 4.9, 9.1, 9.1], cross, ink, q); stroke(pm, &[9.1, 4.9, 4.9, 9.1], cross, ink, q); }
            1 => stroke(pm, &[3.5, 7.0, 10.5, 7.0], 1.2, ink, q),
            _ => { shape(pm, &[6.0, 4.0, 10.0, 4.0, 10.0, 8.0], ink, q); shape(pm, &[8.0, 10.0, 4.0, 10.0, 4.0, 6.0], ink, q); }
        }
    }
}
/// white by day, black by night; `t` has its corner at the origin
fn face(pm: &mut Pixmap, f: &Fonts, w: f32, d: &Date, night: bool, seconds: bool, t: Transform) {
    let (c, ink) = if night { (rgb8(0x1C1C1E), Color::WHITE) } else { (rgb8(0xF5F5F7), Color::BLACK) };
    // Qt puts nothing under a see-through edge
    let e = night as u8 as f32;
    fill(pm, e, e, w - 2.0 * e, w - 2.0 * e, w / 2.0 - e, c, t);
    if night { border(pm, 0.0, 0.0, w, w, w / 2.0, 1.0, rgba(1.0, 1.0, 1.0, 0.12), t); }
    let m = w / 2.0;
    let turn = |a: f32| t.pre_concat(Transform::from_rotate_at(a, m, m));
    for i in 0..12 {
        if w < 100.0 {
            let b = (w * 0.016).max(1.5);
            fill(pm, m - b / 2.0, w * 0.06, b, w * 0.07, 1.0f32.min(b / 2.0), faded(ink, 0.85), turn(i as f32 * 30.0));
        } else {
            let a = (i + 1) as f32 * std::f32::consts::PI / 6.0;
            let l = f.line(&(i + 1).to_string(), (w * 0.105).round(), false, 0.0);
            let h = l.height.ceil();
            spot::text(pm, f, &l, m + a.sin() * w * 0.33 - l.width / 2.0, m - a.cos() * w * 0.33 - h / 2.0, h, ink, t);
        }
    }
    let mut hand = |a: f32, b: f32, y: f32, h: f32, r: f32, c: Color| fill(pm, m - b / 2.0, w * y, b, w * h, r, c, turn(a));
    let (h, n, s) = (d.hour as f32, d.min as f32, d.sec.floor());
    let b = (w * 0.035).max(3.0);
    hand(h % 12.0 * 30.0 + n * 0.5, b, 0.24, 0.28, b / 2.0, ink);
    let b = (w * 0.025).max(2.0);
    hand(n * 6.0 + s * 0.1, b, 0.1, 0.42, b / 2.0, ink);
    if seconds { hand(s * 6.0, (w * 0.01).max(1.0), 0.08, 0.52, 0.0, orange()); }
    let r = w * 0.05;
    fill(pm, m - r / 2.0, m - r / 2.0, r, r, r / 2.0, orange(), t);
}
/// part of a circle from the top
fn ring(pm: &mut Pixmap, [x, y, w]: [f32; 3], frac: f32, lw: f32, c: Color, t: Transform) {
    let (r, m) = (w / 2.0 - lw / 2.0, w / 2.0);
    let sweep = std::f32::consts::TAU * frac.clamp(0.0001, 1.0);
    let n = (sweep * 40.0).ceil().max(1.0) as usize;
    let mut b = PathBuilder::new();
    for i in 0..=n {
        let a = sweep * i as f32 / n as f32;
        let p = (x + m + a.sin() * r, y + m - a.cos() * r);
        if i == 0 { b.move_to(p.0, p.1) } else { b.line_to(p.0, p.1) }
    }
    if let Some(p) = b.finish() { pm.stroke_path(&p, &super::glyph::paint(c), &Stroke { width: lw, line_cap: LineCap::Round, ..Default::default() }, t, None); }
}

impl Ui {
    pub fn new(s: &State) -> Ui {
        let p = parts(s.timer.total);
        let page = |on: bool| (Ease::still(on as u8 as f32), Ease::still(if on { 1.0 } else { 0.985 }));
        Ui {
            size: (W, H), active: true, tab: 1, pages: std::array::from_fn(|i| page(i == 1)), sheet: None, kind: Page::Alarm, veil: Ease::still(0.0), drop: Ease::still(40.0), editing: None, days: vec![],
            rolls: [Roll::new(24, p[0]), Roll::new(60, p[1]), Roll::new(60, p[2]), Roll::new(24, 0), Roll::new(60, 0), Roll::new(2, 0)],
            fields: Default::default(), focus: None, scroll: [(Ease::still(0.0), 0.0); 4], eases: HashMap::new(), anims: HashMap::new(), hits: vec![], mouse: (-1.0, -1.0), down: None, blink: Instant::now(), border: [0.541, 0.604, 0.710], out: vec![], changed: false, ticked: false, last: None, only: 0,
        }
    }
    pub fn show(&mut self, tab: usize, now: Instant) {
        self.tab = tab;
        for (i, p) in self.pages.iter_mut().enumerate() {
            p.0.go(now, (i == tab) as u8 as f32, 260.0, Curve::OutCubic);
            p.1.go(now, if i == tab { 1.0 } else { 0.985 }, 420.0, Curve::OutQuint);
        }
    }
    /// for single pictures: with this sheet
    pub fn demo(&mut self, sheet: &str, s: &State, now: Instant) {
        self.editing = s.alarms.first().filter(|_| sheet == "edit").map(|a| a.id.clone());
        match sheet { "city" => self.open(Page::City, s, now), "alarm" | "edit" => self.open(Page::Alarm, s, now), _ => {} }
        self.focus = None;
    }
    /// the wheels show the timer's length again
    fn wind(&mut self, s: &State) { let p = parts(s.timer.total); for (r, v) in self.rolls.iter_mut().zip(p) { r.at = Ease::still(v as f32); } }
    fn open(&mut self, p: Page, s: &State, now: Instant) {
        (self.sheet, self.kind) = (Some(p), p);
        self.veil.go(now, 1.0, 220.0, Curve::Linear);
        self.drop.go(now, 70.0, 420.0, Curve::OutQuint);
        if p == Page::City {
            self.fields[2].set("");
            (self.focus, self.blink, self.scroll[3]) = (Some(2), now, (Ease::still(0.0), 0.0));
            return;
        }
        let a = self.editing.as_ref().and_then(|id| s.alarms.iter().find(|a| a.id == *id));
        let d = Date::now();
        let (h, m) = a.map_or((d.hour, d.min), |a| (a.h, a.m));
        self.rolls[3] = if s.h24 { Roll::new(24, h as usize) } else { Roll::new(12, h as usize % 12) };
        self.rolls[4] = Roll::new(60, m as usize);
        self.rolls[5] = Roll::new(2, a.is_some_and(|a| a.h >= 12) as usize);
        self.days = a.map(|a| a.days.clone()).unwrap_or_default();
        self.fields[1].set(a.map_or("", |a| &a.label));
        self.focus = None;
        self.eases.retain(|k, _| k.0 != b'd');
    }
    fn shut(&mut self, now: Instant) {
        (self.sheet, self.focus) = (None, None);
        self.veil.go(now, 0.0, 220.0, Curve::Linear);
        self.drop.go(now, 40.0, 420.0, Curve::OutQuint);
    }
    fn ease(&mut self, kind: u8, id: &str, to: f32, len: f32, c: Curve, now: Instant) -> f32 {
        let e = self.eases.entry((kind, id.into())).or_insert_with(|| Ease::still(to));
        e.go(now, to, len, c);
        e.at(now)
    }
    pub fn moving(&self, now: Instant) -> bool {
        self.pages.iter().flat_map(|p| [&p.0, &p.1]).chain([&self.veil, &self.drop]).chain(self.rolls.iter().map(|r| &r.at)).chain(self.scroll.iter().map(|s| &s.0)).chain(self.eases.values()).any(|e| !e.done(now)) || self.anims.values().any(|a| a.moving(now))
    }
    /// when the picture changes by itself
    pub fn next(&self, s: &State, now: Instant, unix: i64) -> Option<Instant> {
        let second = ms((1000 - unix.rem_euclid(1000)) as u64 + 1);
        let caret = self.focus.is_some().then(|| ms(500 - now.duration_since(self.blink).as_millis() as u64 % 500));
        let tab = match self.tab {
            0 => Some(second),
            2 if s.watch.running => Some(ms(33)),
            // the ring moves by a quarter of a pixel
            3 if s.timer.state == Run::Running => Some(second.min(ms((s.timer.total / 3600).max(33) as u64))),
            // when it would end
            3 if s.timer.state == Run::Paused => Some(second),
            _ => None,
        };
        let held = self.anims.values().flat_map(|a| [a.hold, a.refuse]).flatten().min().map(|t| t.saturating_duration_since(now) + ms(1));
        [caret, tab, held].into_iter().flatten().min().map(|d| now + d)
    }

    // ── pointer and keyboard ──

    fn at(&self, x: f32, y: f32) -> Option<Hit> { self.hits.iter().rev().find(|h| within(h.0, x, y)).map(|h| h.1.clone()) }
    fn over(&self) -> Option<Hit> { if self.down.as_ref().is_some_and(|d| d.drag) { None } else { self.at(self.mouse.0, self.mouse.1) } }
    fn place(&self, h: &Hit) -> [f32; 4] { self.hits.iter().rev().find(|i| i.1 == *h).map_or([0.0; 4], |i| i.0) }
    pub fn cursor(&self) -> &'static str {
        match self.down.as_ref().map(|d| d.hit.clone()).or_else(|| self.over()) {
            Some(Hit::Tabs | Hit::Switch(_) | Hit::Lap | Hit::Start | Hit::Hold | Hit::Cancel | Hit::Begin) => "hand",
            Some(Hit::Text(_)) => "text",
            Some(Hit::Edge(2)) => "ns", Some(Hit::Edge(8)) => "ew", Some(Hit::Edge(_)) => "nwse",
            _ => "arrow",
        }
    }
    pub fn leave(&mut self) { self.mouse = (-1.0, -1.0); }
    fn spans(f: &Fonts) -> (Vec<String>, Vec<(f32, f32)>) {
        let l: Vec<String> = TABS.iter().map(|s| tr(s)).collect();
        let mut x = 2.0;
        let at = l.iter().map(|s| { let w = f.line(s, 13.0, true, 0.0).width + 32.0; x += w; (x - w, x) }).collect();
        (l, at)
    }
    /// text box of a field: right edge or left edge, width
    fn caret(&mut self, f: &Fonts, n: usize, x: f32, more: bool) {
        let r = self.place(&Hit::Text(n));
        let l = f.line(&self.fields[n].text, 13.0, false, 0.0).width;
        let e = &mut self.fields[n];
        let from = if n == 2 { r[0] - e.shift(f, 13.0, r[2]) } else if l + 1.0 < r[2] { r[0] + r[2] - l - 1.0 } else { r[0] - e.shift(f, 13.0, r[2]) };
        let i = e.nearest(f, 13.0, x - from);
        e.go(i, more);
        self.blink = Instant::now();
    }
    pub fn press(&mut self, f: &Fonts, x: f32, y: f32) {
        let now = Instant::now();
        self.mouse = (x, y);
        let Some(hit) = self.at(x, y) else { return };
        let r = self.place(&hit);
        let mut grab = 0.0;
        match &hit {
            Hit::Edge(e) => return self.out.push(Out::Resize(*e)),
            Hit::Tabs => if let Some(a) = self.anims.get_mut("tabs") { let (l, r) = (a.l.at(now), a.r.at(now)); a.stop(l, r); a.hold = None; grab = x - (l + r) / 2.0; },
            Hit::Switch(id) => if let Some(a) = self.anims.get_mut(id) { let p = (a.l.at(now) + a.r.at(now)) / 2.0; a.stop(p, p); a.hold = None; grab = x - r[0] - 5.0 - (SW0 + SWW / 2.0 + p * SWT); },
            Hit::Wheel(n) => { let v = self.rolls[*n].at.at(now); grab = v; }
            Hit::Text(n) => { self.focus = Some(*n); self.caret(f, *n, x, false); }
            _ => {}
        }
        self.down = Some(Down { hit, x, y, last: (x, y), v: (0.0, 0.0), grab, drag: false });
    }
    pub fn motion(&mut self, f: &Fonts, x: f32, y: f32) -> bool {
        let before = self.over();
        self.mouse = (x, y);
        let Some(mut d) = self.down.take() else { return before != self.over() };
        let now = Instant::now();
        let far = match d.hit { Hit::Strip | Hit::Wheel(_) => 8.0, _ => 3.0 };
        let new = !d.drag && (x - d.x).hypot(y - d.y) > far;
        d.drag |= new;
        if d.drag { match &d.hit {
            Hit::Strip => if new { self.out.push(Out::Move) },
            Hit::Text(n) => self.caret(f, *n, x, true),
            Hit::Wheel(n) => { let r = &mut self.rolls[*n]; r.at = Ease::still((d.grab - (y - d.y) / ROW).clamp(0.0, r.n as f32 - 1.0)); }
            Hit::Tabs => if let Some(a) = self.anims.get_mut("tabs") {
                let (_, at) = Ui::spans(f);
                let w = a.r.at(now) - a.l.at(now);
                let c = (x - d.grab).clamp(at[0].0 + w / 2.0, (at[3].1 - w / 2.0).max(at[0].0 + w / 2.0));
                a.stop(c - w / 2.0, c + w / 2.0);
            },
            Hit::Switch(id) => {
                let r = self.place(&d.hit);
                if let Some(a) = self.anims.get_mut(id) { let p = ((x - r[0] - 5.0 - d.grab - SW0 - SWW / 2.0) / SWT).clamp(0.0, 1.0); a.stop(p, p); }
            }
            _ => {}
        } }
        d.v = (d.v.0 * 0.5 + (x - d.last.0) * 0.5, d.v.1 * 0.5 + (y - d.last.1) * 0.5);
        d.last = (x, y);
        self.down = Some(d);
        true
    }
    pub fn release(&mut self, f: &Fonts, x: f32, y: f32, s: &mut State, unix: i64) {
        let now = Instant::now();
        self.mouse = (x, y);
        let Some(d) = self.down.take() else { return };
        let same = self.at(x, y).as_ref() == Some(&d.hit);
        match &d.hit {
            Hit::Tabs => {
                let left = self.place(&d.hit)[0] + 3.0;
                let (_, at) = Ui::spans(f);
                let Some(a) = self.anims.get_mut("tabs") else { return };
                let c = if d.drag { (a.l.at(now) + a.r.at(now)) / 2.0 + if d.v.0.abs() > 4.0 { d.v.0 * 3.0 } else { 0.0 } } else { x - left };
                let i = at.iter().position(|p| c < p.1).unwrap_or(at.len() - 1);
                a.hold = Some(now + ms(480));
                a.settle(now, at[i].0, at[i].1);
                a.was = Some(i);
                self.focus = None;
                return self.show(i, now);
            }
            Hit::Switch(id) => {
                let (Some(a), Some(al)) = (self.anims.get_mut(id), s.alarms.iter_mut().find(|a| a.id == *id)) else { return };
                let v = if !d.drag { !al.on } else if d.v.0.abs() > 4.0 { d.v.0 > 0.0 } else { (a.l.at(now) + a.r.at(now)) / 2.0 > 0.5 };
                a.hold = Some(now + ms(480));
                a.settle(now, v as u8 as f32, v as u8 as f32);
                a.was = Some(v as usize);
                self.changed |= v != al.on;
                al.on = v;
                return;
            }
            Hit::Wheel(n) if d.drag => { let r = &mut self.rolls[*n]; let v = r.at.at(now) - if d.v.1.abs() > 2.0 { d.v.1 * 6.0 / ROW } else { 0.0 }; return r.go(now, v); }
            // the row that was clicked
            Hit::Wheel(n) => { let r = self.place(&d.hit); let k = ((y - r[1]) / ROW).floor() - 2.0; let w = &mut self.rolls[*n]; let v = w.at.goal().round() + k; if v >= 0.0 && v < w.n as f32 { w.go(now, v); } return; }
            _ => {}
        }
        if !same || d.drag && matches!(d.hit, Hit::Strip | Hit::Text(_)) { return; }
        let was = s.timer.clone();
        match d.hit {
            Hit::Close => self.out.push(Out::Close),
            Hit::Full => self.out.push(Out::Full),
            Hit::Add => { self.editing = None; self.open(if self.tab == 0 { Page::City } else { Page::Alarm }, s, now); return; }
            Hit::Alarm(id) => { self.editing = Some(id); self.open(Page::Alarm, s, now); return; }
            Hit::DropCity(i) => if i < s.cities.len() { s.cities.remove(i); },
            Hit::DropAlarm(id) => s.alarms.retain(|a| a.id != id),
            Hit::Lap => if s.watch.running { s.lap(unix) } else { s.watch = Default::default() },
            Hit::Start => if s.watch.running { s.stop_watch(unix) } else { s.start_watch(unix) },
            Hit::Hold => s.hold_timer(unix),
            Hit::Cancel => s.cancel_timer(),
            Hit::Begin => {
                let v: i64 = self.rolls[..3].iter().zip([3600, 60, 1]).map(|(r, k)| r.value() as i64 * k).sum();
                s.start_timer(v * 1000, self.fields[0].text.clone(), unix);
            }
            Hit::Recent(i) => if let Some(v) = s.recents.get(i).copied() { s.start_timer(v, String::new(), unix) },
            Hit::Veil | Hit::Discard => return self.shut(now),
            Hit::Day(i) => { match self.days.iter().position(|d| *d == i) { Some(p) => { self.days.remove(p); } None => self.days.push(i) } return; }
            Hit::Save => {
                let h = self.rolls[3].value() as i32 + if !s.h24 && self.rolls[5].value() == 1 { 12 } else { 0 };
                s.put_alarm(self.editing.as_deref(), h, self.rolls[4].value() as i32, self.fields[1].text.clone(), self.days.clone(), unix);
                self.shut(now);
            }
            Hit::Pick(i) => { let c = CITIES[i]; s.cities.push(clock::City { name: c.0.into(), tz: c.1.into() }); self.shut(now); }
            _ => return,
        }
        if s.timer != was { self.focus = None; self.wind(s); }
        self.changed |= !matches!(self.out.last(), Some(Out::Close | Out::Full));
    }
    /// `dy` in pixels, `notch` its direction
    pub fn wheel(&mut self, dy: f32, notch: f32) {
        let now = Instant::now();
        let (x, y) = self.mouse;
        if let Some((_, Hit::Wheel(n))) = self.hits.iter().rev().find(|h| within(h.0, x, y)) {
            if notch != 0.0 { let r = &mut self.rolls[*n]; let v = r.at.goal() + notch; r.go(now, v); }
            return;
        }
        let i = match (self.sheet, self.tab) { (Some(Page::City), _) => 3, (Some(_), _) | (_, 3) => return, (None, t) => t };
        let (e, max) = &mut self.scroll[i];
        let to = (e.goal() + dy).clamp(0.0, *max);
        e.go(now, to, 130.0, Curve::OutQuad);
    }
    pub fn field(&mut self) -> Option<&mut Field> { let i = self.focus?; self.blink = Instant::now(); if i == 2 { self.scroll[3].0 = Ease::still(0.0); } Some(&mut self.fields[i]) }
    pub fn key(&mut self, k: Key, ctrl: bool, shift: bool) { if let Some(f) = self.field() { f.key(k, ctrl, shift); } }

    // ── drawing ──

    fn target(&mut self, r: [f32; 4], h: Hit) { self.hits.push((r, h)); }
    /// keep this picture if the next one will differ only in the time
    pub fn keep(&mut self, pm: Pixmap, s: &State) { self.last = (self.tab == 2 && s.watch.running || self.tab == 3 && s.timer.state == Run::Running).then_some(pm); }
    /// the last picture with what has changed since, and the places of that
    pub fn tick(&mut self, s: &State, m: &Model, f: &Fonts, t: Transform, now: Instant, unix: i64) -> Option<(&Pixmap, Vec<[i32; 4]>)> {
        if !std::mem::take(&mut self.ticked) || self.sheet.is_some() || self.veil.at(now) > 0.0 || self.moving(now) { return None; }
        let mut pm = self.last.take().filter(|p| p.width() == (self.size.0 * t.sx).round() as u32 && p.height() == (self.size.1 * t.sy).round() as u32)?;
        let (w, h) = (self.size.0, self.size.1 - TOP);
        let parts = match self.tab {
            2 if s.watch.running => {
                let y = TOP + h * 0.12;
                let px = (w / 6.2).min(96.0).floor();
                let b = tall(f, px, false, 1);
                let z = (px * 6.4).min(w - 4.0);
                // the lap that runs is the topmost
                vec![[(w - z) / 2.0, y, z, b], [(w - (w - 48.0).min(460.0)) / 2.0 - 2.0, y + b + 128.0, (w - 48.0).min(460.0) + 4.0, if self.scroll[2].0.at(now) == 0.0 { 44.0f32.min(h * 0.88 - b - 142.0) } else { 0.0 }]]
            }
            3 if s.timer.state == Run::Running => { let d = (h - 140.0).min(300.0); vec![[(w - d) / 2.0 - 2.0, TOP + 20.0, d + 4.0, d + 4.0]] }
            _ => return None,
        };
        let c = Tone::new(m.set.dark);
        let l = Look::new(c.dark, m.set.accent);
        let pal = Pal { fg: c.text2, accent: l.accent, ..palette(&m.set, c.dark) };
        let e = Env { m, f, l, now, glass: false, pal };
        let hits = std::mem::take(&mut self.hits);
        let mut at = vec![];
        for (i, r) in parts.into_iter().enumerate().filter(|r| r.1[3] >= 1.0) {
            self.only = i as u8 + 1;
            let Some(mut p) = window(t, r) else { continue };
            fill(&mut p.pm, r[0] - 2.0, r[1] - 2.0, r[2] + 4.0, r[3] + 4.0, 0.0, c.bg, p.t);
            let q = p.t;
            if self.tab == 2 { self.watch(&mut p.pm, s, &e, &c, q, unix) } else { self.timers(&mut p.pm, s, &e, &c, q, unix) }
            at.push([p.at.0, p.at.1, p.pm.width() as i32, p.pm.height() as i32]);
            p.put(&mut pm, 1.0);
        }
        self.only = 0;
        self.hits = hits;
        self.last = Some(pm);
        self.last.as_ref().map(|p| (p, at))
    }
    pub fn draw(&mut self, pm: &mut Pixmap, s: &State, m: &Model, f: &Fonts, t: Transform, now: Instant, unix: i64) {
        let c = Tone::new(m.set.dark);
        let mut l = Look::new(c.dark, m.set.accent);
        l.card = c.bar;
        let pal = Pal { fg: c.text2, accent: l.accent, ..palette(&m.set, c.dark) };
        let mut e = Env { m, f, l, now, glass: !m.gaming(), pal };
        let (w, h) = self.size;
        self.anims.retain(|k, _| k == "tabs" || s.alarms.iter().any(|a| a.id == *k));
        for a in self.anims.values_mut() { a.refuse = None; }
        // where the pointer is, by the places of the last picture
        let hover = self.over();
        self.hits.clear();
        framed(pm, [0.0, 0.0, w, h], 12.0, c.bg, c.border, t);
        for i in 0..4 {
            let (a, z) = (self.pages[i].0.at(now), self.pages[i].1.at(now));
            if a <= 0.0 { continue; }
            let r = [0.0, TOP, w, h - TOP];
            let Some(mut p) = window(t, r) else { continue };
            let q = about(p.t, r, z);
            let n = self.hits.len();
            match i { 0 => self.world(&mut p.pm, s, &e, &c, q, unix, &hover), 1 => { e.l.card = c.card; self.alarms(&mut p.pm, s, &e, &c, q, &hover); e.l.card = c.bar; } 2 => self.watch(&mut p.pm, s, &e, &c, q, unix), _ => self.timers(&mut p.pm, s, &e, &c, q, unix) }
            // one that leaves takes no clicks
            if i != self.tab { self.hits.truncate(n); } else { for h in &mut self.hits[n..] { let b = (h.0[1] + h.0[3]).min(self.size.1); h.0[1] = h.0[1].max(TOP); h.0[3] = (b - h.0[1]).max(0.0); } }
            p.put(pm, a);
        }
        self.toolbar(pm, &e, &c, t, &hover);
        self.target([w - 5.0, 10.0, 5.0, h - 20.0], Hit::Edge(8));
        self.target([10.0, h - 5.0, w - 20.0, 5.0], Hit::Edge(2));
        self.target([w - 8.0, h - 8.0, 8.0, 8.0], Hit::Edge(10));
        let a = self.veil.at(now);
        if a > 0.0 {
            fill(pm, 0.0, 0.0, w, h, 0.0, rgba(0.0, 0.0, 0.0, 0.35 * a), t);
            if self.sheet.is_some() { self.target([0.0, 0.0, w, h], Hit::Veil); }
            let (y, n) = (self.drop.at(now), self.hits.len());
            let x = (w - 360.0) / 2.0;
            let tall = if self.kind == Page::City { 400.0 } else { 360.0 };
            if let Some(mut p) = super::cc::Sub::new(t, [x, y, 360.0, tall], 46.0) {
                let q = p.t;
                shade(&mut p.pm, [x, y, 360.0, tall], 14.0, 1.0, 10.0, 0.4, q);
                framed(&mut p.pm, [x, y, 360.0, tall], 14.0, c.card, c.sep, q);
                self.target([x, y, 360.0, tall], Hit::Sheet);
                match self.kind { Page::City => self.city_sheet(&mut p.pm, &e, &c, (x, y), q, &hover), Page::Alarm => self.alarm_sheet(&mut p.pm, s, &e, &c, (x, y), q) }
                if self.sheet.is_none() { self.hits.truncate(n); }
                p.put(pm, a);
            }
        }
    }
    fn toolbar(&mut self, pm: &mut Pixmap, e: &Env, c: &Tone, t: Transform, over: &Option<Hit>) {
        let w = self.size.0;
        fill(pm, 0.0, 0.0, w, TOP, 0.0, c.bar, t);
        fill(pm, 0.0, TOP - 1.0, w, 1.0, 0.0, c.sep, t);
        self.target([0.0, 0.0, w, TOP], Hit::Strip);
        lights(pm, (17.0, 17.0), [true, false, true], self.active, matches!(over, Some(Hit::Close | Hit::Mini | Hit::Full)), 1.1, c.off, c.dark, t);
        for (r, h) in [([17.0, 17.0, 22.0, 14.0], Hit::Close), ([39.0, 17.0, 22.0, 14.0], Hit::Mini), ([61.0, 17.0, 14.0, 14.0], Hit::Full)] { self.target(r, h); }
        let (names, at) = Ui::spans(e.f);
        let sw = at[3].1 + 2.0;
        let x = (w - sw) / 2.0;
        let held = matches!(&self.down, Some(Down { hit: Hit::Tabs, .. }));
        let a = self.anims.entry("tabs".into()).or_insert_with(|| Anim::new(Some(self.tab), at[self.tab].0, at[self.tab].1));
        segments(a, held, self.border, pm, e, (&names, 13.0, &at), Some(self.tab), t.pre_translate(x, 12.0));
        self.target([x - 3.0, 9.0, sw + 6.0, 34.0], Hit::Tabs);
        if self.tab < 2 {
            let x = w - 44.0;
            let down = matches!(&self.down, Some(Down { hit: Hit::Add, .. }));
            if down { fill(pm, x, 13.0, 30.0, 26.0, 7.0, c.ctrl, t); } else if *over == Some(Hit::Add) { fill(pm, x, 13.0, 30.0, 26.0, 7.0, grey(0.15), t); }
            say(pm, e.f, "+", 22.0, false, [x, 12.0, 30.0, 26.0], 1, c.text, t);
            self.target([x, 13.0, 30.0, 26.0], Hit::Add);
        }
    }
    /// the most this list can be scrolled, and where it is
    fn room(&mut self, i: usize, all: f32, seen: f32, now: Instant) -> f32 {
        let s = &mut self.scroll[i];
        s.1 = (all - seen).max(0.0);
        if s.0.goal() > s.1 { s.0 = Ease::still(s.1); }
        s.0.at(now)
    }
    fn world(&mut self, pm: &mut Pixmap, s: &State, e: &Env, c: &Tone, t: Transform, unix: i64, over: &Option<Hit>) {
        let (w, h) = (self.size.0, self.size.1 - TOP);
        if s.cities.is_empty() { let l = tall(e.f, 22.0, false, 1); say(pm, e.f, &tr("No World Clocks"), 22.0, false, [0.0, TOP + (48.0 - l) / 2.0, w, l], 1, c.text3, t); return; }
        let n = (((w - 48.0 + 18.0) / 178.0).floor() as usize).max(1);
        let rows = s.cities.len().div_ceil(n) as f32;
        let top = TOP - self.room(0, rows * 232.0 - 18.0 + 48.0, h, e.now);
        let here = clock::here(unix);
        for (i, city) in s.cities.iter().enumerate() {
            let (x, y) = (24.0 + (i % n) as f32 * 178.0, top + 24.0 + (i / n) as f32 * 232.0);
            let off = e.m.zones.get(&city.tz).copied().unwrap_or(here);
            let d = Date::away(unix, off);
            let on = matches!(over, Some(Hit::City(k) | Hit::DropCity(k)) if *k == i);
            let a = self.ease(b'c', &format!("{i} {}", city.name), on as u8 as f32, 160.0, Curve::Linear, e.now);
            self.target([x, y, 160.0, 214.0], Hit::City(i));
            if on { self.target([x + 6.0, y + 2.0, 22.0, 22.0], Hit::DropCity(i)); }
            if y > self.size.1 || y + 214.0 < TOP { continue; }
            face(pm, e.f, 136.0, &d, !(6..18).contains(&d.hour), true, t.pre_translate(x + 12.0, y));
            let mut yy = y + 148.0;
            for (text, px, bold, col) in [(city.name.clone(), 15.0, true, c.text), (clock::day_text(unix, off, here), 11.0, false, c.text2), (s.hma(d.hour, d.min), 13.0, false, c.text2)] {
                let th = tall(e.f, px, bold, 1);
                let l = e.f.line(&text, px, bold, 0.0);
                spot::text(pm, e.f, &l, x + (160.0 - l.width) / 2.0, yy, th, col, t);
                yy += th + 2.0;
            }
            if a > 0.0 {
                fill(pm, x + 6.0, y + 2.0, 22.0, 22.0, 11.0, faded(red(), a), t);
                bold(pm, e.f, "−", 16.0, [x + 6.0, y + 1.0, 22.0, 22.0], rgba(1.0, 1.0, 1.0, a), t);
            }
        }
    }
    fn alarms(&mut self, pm: &mut Pixmap, s: &State, e: &Env, c: &Tone, t: Transform, over: &Option<Hit>) {
        let (w, h) = (self.size.0, self.size.1 - TOP);
        if s.alarms.is_empty() {
            let (a, b) = (tall(e.f, 22.0, false, 1), tall(e.f, 13.0, false, 1));
            let y = TOP + (h - a - 8.0 - b) / 2.0;
            say(pm, e.f, &tr("No Alarms"), 22.0, false, [0.0, y, w, a], 1, c.text3, t);
            say(pm, e.f, &tr("Click + to add an alarm."), 13.0, false, [0.0, y + a + 8.0, w, b], 1, c.text3, t);
            return;
        }
        let top = TOP + 12.0 - self.room(1, s.alarms.len() as f32 * 92.0 + 24.0, h, e.now);
        let (x, w) = (24.0, w - 48.0);
        for (i, a) in s.alarms.iter().enumerate() {
            let y = top + i as f32 * 92.0;
            // the switch lets the pointer through to the row
            let row = matches!(over, Some(Hit::Alarm(id) | Hit::Switch(id)) if *id == a.id);
            let on = row || matches!(over, Some(Hit::DropAlarm(id)) if *id == a.id);
            let seen = self.ease(b'x', &a.id, on as u8 as f32, 160.0, Curve::Linear, e.now);
            let lit = self.ease(b'l', &a.id, a.on as u8 as f32, 220.0, Curve::Linear, e.now);
            let (sx, sy) = (x + w - 12.0 - 46.0, y + (92.0 - 21.0) / 2.0);
            self.target([x, y, w, 92.0], Hit::Alarm(a.id.clone()));
            if on { self.target([sx - 42.0, y + 33.0, 26.0, 26.0], Hit::DropAlarm(a.id.clone())); }
            self.target([sx - 5.0, sy - 5.0, 56.0, 31.0], Hit::Switch(a.id.clone()));
            if y > self.size.1 || y + 92.0 < TOP { continue; }
            if row { fill(pm, x, y + 2.0, w, 88.0, 10.0, grey(0.08), t); }
            if i + 1 < s.alarms.len() { fill(pm, x + 12.0, y + 91.0, w - 24.0, 1.0, 0.0, c.sep, t); }
            let l = e.f.line(&s.hm(a.h, a.m), 50.0, false, 0.0);
            e.f.draw(pm, &l, x + 12.0, y + 10.0 + l.ascent, mix(c.text3, c.text, lit), t);
            free(pm, e.f, s.half(a.h), 26.0, false, x + 16.0 + l.width, y + 10.0 + l.ascent - e.f.line("X", 26.0, false, 0.0).ascent, tall(e.f, 26.0, false, 1), if a.on { c.text } else { c.text3 }, t);
            let r = clock::repeats(&a.days);
            let text = format!("{}{}{r}", if a.label.is_empty() { "Alarm" } else { &a.label }, if r.is_empty() { "" } else { ", " });
            free(pm, e.f, &text, 13.0, false, x + 13.0, y + 66.0, tall(e.f, 13.0, false, 1), if a.on { c.text2 } else { c.text3 }, t);
            if seen > 0.0 {
                let col = if matches!(over, Some(Hit::DropAlarm(_))) { red() } else { grey(0.22) };
                fill(pm, sx - 42.0, y + 33.0, 26.0, 26.0, 13.0, faded(col, seen), t);
                bold(pm, e.f, "✕", 11.0, [sx - 42.0, y + 33.0, 26.0, 26.0], rgba(1.0, 1.0, 1.0, seen), t);
            }
            let held = matches!(&self.down, Some(Down { hit: Hit::Switch(id), .. }) if *id == a.id);
            let v = a.on as u8 as f32;
            let k = self.anims.entry(a.id.clone()).or_insert_with(|| Anim::new(Some(a.on as usize), v, v));
            switch(k, held, self.border, pm, e, a.on, rgba(0.863, 0.867, 0.855, 1.0), t.pre_translate(sx, sy));
        }
    }
    /// 78 px, with a gap and a line of its own colour inside the edge
    fn round(&mut self, pm: &mut Pixmap, e: &Env, c: &Tone, (x, y): (f32, f32), label: &str, (back, ink): (Color, Color), on: bool, hit: Hit, t: Transform) {
        let down = matches!(&self.down, Some(d) if d.hit == hit);
        let z = self.ease(b'r', &format!("{hit:?}"), if down { 0.94 } else { 1.0 }, 160.0, Curve::OutQuint, e.now);
        let a = if on { 1.0 } else { 0.45 };
        let q = about(t, [x, y, 78.0, 78.0], z);
        fill(pm, x + 2.0, y + 2.0, 74.0, 74.0, 37.0, faded(back, a), q);
        border(pm, x, y, 78.0, 78.0, 39.0, 2.0, faded(c.bg, a), q);
        border(pm, x + 3.0, y + 3.0, 72.0, 72.0, 36.0, 1.5, faded(back, a), q);
        say(pm, e.f, label, 15.0, false, [x, y, 78.0, 78.0], 1, faded(ink, a), q);
        if on { self.target([x, y, 78.0, 78.0], hit); }
    }
    fn watch(&mut self, pm: &mut Pixmap, s: &State, e: &Env, c: &Tone, t: Transform, unix: i64) {
        let (w, h) = (self.size.0, self.size.1 - TOP);
        let r = &s.watch;
        let px = (w / 6.2).min(96.0).floor();
        let l = e.f.figures(&clock::exact(r.elapsed(unix)), px, false, 0.0);
        let y = h * 0.12;
        if self.only < 2 { e.f.draw(pm, &l, (w - l.width) / 2.0, TOP + y + l.ascent, c.text, t); }
        if self.only == 1 { return; }
        let y = y + l.height.ceil();
        let gap = w * 0.32;
        let x = (w - 156.0 - gap) / 2.0;
        if self.only == 0 {
        let (first, second) = if r.running { (tr("Lap"), "Stop".into()) } else { (tr("Reset"), tr("Start")) };
        self.round(pm, e, c, (x, TOP + y + 26.0), &first, (grey(0.25), c.text), r.active(), Hit::Lap, t);
        self.round(pm, e, c, (x + 78.0 + gap, TOP + y + 26.0), &second, if r.running { (rgba(1.0, 0.27, 0.23, 0.28), red()) } else { (rgba(0.19, 0.82, 0.35, 0.28), green()) }, true, Hit::Start, t);
        }
        let v = r.times(unix);
        let (y, lw) = (y + 130.0, (w - 48.0).min(460.0));
        let (x, seen) = ((w - lw) / 2.0, h - y - 12.0);
        let top = if self.only == 2 { 0.0 } else { self.room(2, v.len() as f32 * 40.0, seen, e.now) };
        let seen = if self.only == 2 { seen.min(42.0) } else { seen };
        let Some(mut p) = window(t, [x, TOP + y, lw, seen]) else { return };
        let q = p.t;
        let done = &v[(r.active() as usize).min(v.len())..];
        let (best, worst) = if done.len() > 1 { (done.iter().min().copied(), done.iter().max().copied()) } else { (None, None) };
        for (i, n) in v.iter().enumerate() {
            let yy = TOP + y + i as f32 * 40.0 - top;
            if yy > TOP + y + seen || yy + 40.0 < TOP + y { continue; }
            let past = i > 0 || !r.active();
            let col = if past && Some(*n) == best { green() } else if past && Some(*n) == worst { red() } else { c.text };
            fill(&mut p.pm, x, yy, lw, 1.0, 0.0, c.sep, q);
            free(&mut p.pm, e.f, &format!("{}{}", tr("Lap "), v.len() - i), 15.0, false, x, yy, 40.0, col, q);
            let l = e.f.figures(&clock::exact(*n), 15.0, false, 0.0);
            spot::text(&mut p.pm, e.f, &l, x + lw - l.width, yy, 40.0, col, q);
        }
        p.put(pm, 1.0);
    }
    /// five rows of 36, `align` as for `say`
    #[allow(clippy::too_many_arguments)]
    fn roll(&mut self, pm: &mut Pixmap, e: &Env, n: usize, [x, y, w]: [f32; 3], px: f32, align: u8, label: impl Fn(usize) -> String, ink: Color, t: Transform) {
        let r = [x, y, w, 5.0 * ROW];
        self.target(r, Hit::Wheel(n));
        let at = self.rolls[n].at.at(e.now);
        let Some(mut p) = window(t, r) else { return };
        for i in 0..self.rolls[n].n {
            let d = i as f32 - at;
            if d.abs() > 3.0 { continue; }
            let row = [x, y + (2.0 + d) * ROW, w, ROW];
            let l = e.f.figures(&label(i), px, false, 0.0);
            let lx = x + match align { 1 => (w - l.width) / 2.0, _ => w - l.width };
            let q = about(p.t, row, (1.0 - d.abs() * 0.06).max(0.8));
            spot::text(&mut p.pm, e.f, &l, lx, row[1], ROW, faded(ink, (1.0 - d.abs() * 0.36).max(0.12)), q);
        }
        p.put(pm, 1.0);
    }
    /// a line to type in: its name on the left, the text on the right
    fn entry(&mut self, pm: &mut Pixmap, e: &Env, c: &Tone, n: usize, [x, y, w, h]: [f32; 4], room: f32, hint: &str, t: Transform) {
        fill(pm, x, y, w, h, 8.0, c.ctrl, t);
        free(pm, e.f, &tr("Label"), 13.0, false, x + 12.0, y, h, c.text, t);
        let r = [x + w - 12.0 - room, y, room, h];
        self.target(r, Hit::Text(n));
        let l = e.f.line(&self.fields[n].text, 13.0, false, 0.0).width;
        let text = (l + 1.0).min(room);
        if self.fields[n].text.is_empty() { say(pm, e.f, hint, 13.0, false, r, 2, c.text3, t); }
        let caret = self.caret_on(n, e.now);
        self.fields[n].draw(pm, e.f, (r[0] + room - text, y, text, h), 13.0, &e.pal, caret, t);
    }
    fn caret_on(&self, n: usize, now: Instant) -> bool { self.focus == Some(n) && self.active && now.duration_since(self.blink).as_millis() % 1000 < 500 }
    fn timers(&mut self, pm: &mut Pixmap, s: &State, e: &Env, c: &Tone, t: Transform, unix: i64) {
        let (w, h) = (self.size.0, self.size.1 - TOP);
        let on = s.timer.state != Run::Idle;
        let idle = self.ease(b't', "idle", !on as u8 as f32, 260.0, Curve::Linear, e.now);
        let run = self.ease(b't', "run", on as u8 as f32, 300.0, Curve::Linear, e.now);
        let size = self.ease(b't', "size", if on { 1.0 } else { 0.94 }, 520.0, Curve::OutQuint, e.now);
        let page = [0.0, TOP, w, h];
        let n = self.hits.len();
        if let Some(mut p) = window(t, page).filter(|_| idle > 0.0) {
            let (out, q) = (&mut *pm, p.t);
            let pm = &mut p.pm;
            let x = (w - 330.0) / 2.0;
            fill(pm, x - 12.0, TOP + 108.0, 354.0, 36.0, 8.0, c.ctrl, q);
            for (i, u) in ["hours", "min", "sec"].into_iter().enumerate() {
                let x = x + i as f32 * 112.0;
                self.roll(pm, e, i, [x, TOP + 36.0, 56.0], 24.0, 2, |i| i.to_string(), c.text, q);
                free(pm, e.f, u, 15.0, true, x + 60.0, TOP + 36.0, 180.0, c.text, q);
            }
            self.entry(pm, e, c, 0, [(w - 300.0) / 2.0, TOP + 230.0, 300.0, 34.0], 200.0, "Timer", q);
            self.round(pm, e, c, ((w - 78.0) / 2.0, TOP + 282.0), &tr("Start"), (rgba(0.19, 0.82, 0.35, 0.28), green()), true, Hit::Begin, q);
            if !s.recents.is_empty() {
                let l: Vec<_> = s.recents.iter().map(|r| e.f.line(&clock::length(*r), 12.0, false, 0.0)).collect();
                let head = e.f.line(&tr("Recents"), 12.0, true, 0.0);
                let mut x = (w - head.width - l.iter().map(|l| l.width + 32.0).sum::<f32>()) / 2.0;
                let y = self.size.1 - 44.0;
                spot::text(pm, e.f, &head, x, y, 26.0, c.text2, q);
                x += head.width + 10.0;
                for (i, l) in l.iter().enumerate() {
                    let r = [x, y, l.width + 22.0, 26.0];
                    let down = matches!(&self.down, Some(d) if d.hit == Hit::Recent(i));
                    fill(pm, r[0], y, r[2], 26.0, 13.0, if down { c.sel } else { c.ctrl }, q);
                    spot::text(pm, e.f, l, x + 11.0, y, 26.0, c.text, q);
                    self.target(r, Hit::Recent(i));
                    x += r[2] + 10.0;
                }
            }
            p.put(out, idle);
        }
        if on { self.hits.truncate(n); }
        let n = self.hits.len();
        // ring and buttons
        let d = (h - 140.0).min(300.0);
        let part = [(w - d.max(236.0)) / 2.0 - 4.0, TOP, d.max(236.0) + 8.0, (d + 126.0).min(h)];
        if let Some(mut p) = window(t, part).filter(|_| run > 0.0) {
            let (out, q) = (&mut *pm, about(p.t, page, size));
            let pm = &mut p.pm;
            let r = &s.timer;
            let left = r.left(unix);
            // the arc follows a second behind, so that it moves evenly
            let frac = if r.total <= 0 { 0.0 } else if r.state == Run::Running { ((left + 1000) as f32 / r.total as f32).min(1.0) } else { left as f32 / r.total as f32 };
            let (x, y) = ((w - d) / 2.0, TOP + 22.0);
            ring(pm, [x, y, d], 1.0, 9.0, grey(0.22), q);
            ring(pm, [x, y, d], frac, 9.0, orange(), q);
            let big = e.f.figures(&clock::length(left), (d / 5.0).floor(), false, 0.0);
            let (a, b, z) = (if r.label.is_empty() { 0.0 } else { tall(e.f, 15.0, false, 1) + 4.0 }, big.height.ceil(), tall(e.f, 14.0, false, 1));
            let mut yy = y + (d - a - b - 4.0 - z) / 2.0;
            if a > 0.0 { say(pm, e.f, &r.label, 15.0, false, [x + 20.0, yy, d - 40.0, a - 4.0], 1, c.text2, q); }
            yy += a;
            spot::text(pm, e.f, &big, (w - big.width) / 2.0, yy, b, c.text, q);
            let end = Date::at(unix + left);
            say(pm, e.f, &format!("🔔 {}", s.hma(end.hour, end.min)), 14.0, false, [x, yy + b + 4.0, d, z], 1, if r.state == Run::Paused { c.text3 } else { c.text2 }, q);
            let gap = (d - 160.0).max(80.0);
            let (x, y) = ((w - 156.0 - gap) / 2.0, y + d + 22.0);
            self.round(pm, e, c, (x, y), &tr("Cancel"), (grey(0.25), c.text), true, Hit::Cancel, q);
            let (label, look) = if r.state == Run::Running { (tr("Pause"), (rgba(1.0, 0.62, 0.04, 0.26), orange())) } else { (tr("Resume"), (rgba(0.19, 0.82, 0.35, 0.28), green())) };
            self.round(pm, e, c, (x + 78.0 + gap, y), &label, look, true, Hit::Hold, q);
            p.put(out, run);
        }
        if !on { self.hits.truncate(n); }
    }
    fn alarm_sheet(&mut self, pm: &mut Pixmap, s: &State, e: &Env, c: &Tone, (x, y): (f32, f32), t: Transform) {
        let title = tr(if self.editing.is_some() { "Edit Alarm" } else { "Add Alarm" });
        free(pm, e.f, &title, 15.0, true, x + 20.0, y + 16.0, tall(e.f, 15.0, true, 1), c.text, t);
        let colon = e.f.line(":", 26.0, false, 0.0);
        let w = 144.0 + colon.width + if s.h24 { 0.0 } else { 58.0 };
        let x0 = x + (360.0 - w) / 2.0;
        fill(pm, x0 - 10.0, y + 118.0, w + 20.0, 36.0, 8.0, c.ctrl, t);
        let h24 = s.h24;
        self.roll(pm, e, 3, [x0, y + 46.0, 70.0], 26.0, 1, |i| if h24 { format!("{i:02}") } else if i == 0 { "12".into() } else { i.to_string() }, c.text, t);
        spot::text(pm, e.f, &colon, x0 + 72.0, y + 46.0, 180.0, c.text, t);
        self.roll(pm, e, 4, [x0 + 74.0 + colon.width, y + 46.0, 70.0], 26.0, 1, |i| format!("{i:02}"), c.text, t);
        if !h24 { self.roll(pm, e, 5, [x0 + 146.0 + colon.width, y + 46.0, 56.0], 20.0, 1, |i| ["AM", "PM"][i].into(), c.text, t); }
        for (i, d) in ["S", "M", "T", "W", "T", "F", "S"].into_iter().enumerate() {
            let r = [x + 50.0 + i as f32 * 38.0, y + 240.0, 32.0, 32.0];
            let on = self.days.contains(&(i as i32));
            let a = self.ease(b'd', &i.to_string(), on as u8 as f32, 160.0, Curve::Linear, e.now);
            fill(pm, r[0], r[1], 32.0, 32.0, 16.0, mix(c.ctrl, orange(), a), t);
            say(pm, e.f, d, 13.0, true, r, 1, if on { Color::BLACK } else { c.text }, t);
            self.target(r, Hit::Day(i as i32));
        }
        self.entry(pm, e, c, 1, [x + 20.0, y + 284.0, 320.0, 32.0], 220.0, "Alarm", t);
        for (i, (n, h)) in [("Cancel", Hit::Discard), ("Save", Hit::Save)].into_iter().enumerate() {
            let r = [x + 168.0 + i as f32 * 92.0, y + 318.0, 84.0, 28.0];
            fill(pm, r[0], r[1], r[2], r[3], 7.0, if i == 1 { e.l.accent } else { c.ctrl }, t);
            say(pm, e.f, &tr(n), 13.0, false, r, 1, if i == 1 { Color::WHITE } else { c.text }, t);
            self.target(r, h);
        }
    }
    fn city_sheet(&mut self, pm: &mut Pixmap, e: &Env, c: &Tone, (x, y): (f32, f32), t: Transform, over: &Option<Hit>) {
        fill(pm, x + 14.0, y + 14.0, 332.0, 30.0, 8.0, c.ctrl, t);
        let r = [x + 24.0, y + 14.0, 312.0, 30.0];
        self.target(r, Hit::Text(2));
        if self.fields[2].text.is_empty() { say(pm, e.f, &tr("Search cities"), 13.0, false, r, 0, c.text3, t); }
        let caret = self.caret_on(2, e.now);
        self.fields[2].draw(pm, e.f, (r[0], r[1], r[2], r[3]), 13.0, &Pal { fg: c.text, ..e.pal }, caret, t);
        let list = found(&self.fields[2].text);
        let (y, h) = (y + 54.0, 336.0);
        let top = self.room(3, list.len() as f32 * 32.0, h, e.now);
        let Some(mut p) = window(t, [x + 6.0, y, 348.0, h]) else { return };
        for (n, i) in list.into_iter().enumerate() {
            let yy = y + n as f32 * 32.0 - top;
            if yy + 32.0 <= y || yy >= y + h { continue; }
            let on = *over == Some(Hit::Pick(i));
            if on { fill(&mut p.pm, x + 6.0, yy, 348.0, 32.0, 6.0, e.l.accent, p.t); }
            free(&mut p.pm, e.f, CITIES[i].0, 13.0, false, x + 18.0, yy, 32.0, if on { Color::WHITE } else { c.text }, p.t);
            let (a, b) = (yy.max(y), (yy + 32.0).min(y + h));
            self.target([x + 6.0, a, 348.0, b - a], Hit::Pick(i));
        }
        p.put(pm, 1.0);
    }
}
/// the shadow of Qt's MultiEffect; `k`: its shadowBlur
fn shade(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, k: f32, dy: f32, a: f32, t: Transform) {
    // measured on the original: how dark it is this far outside the edge
    const AT: [(f32, f32); 14] = [(22.0, 0.0), (18.0, 0.015), (15.0, 0.03), (12.5, 0.048), (10.0, 0.08), (7.5, 0.11), (5.0, 0.175), (2.5, 0.25), (0.0, 0.40), (-2.5, 0.585), (-5.0, 0.71), (-7.5, 0.79), (-10.0, 0.84), (-15.0, 0.95)];
    let mut had = 0.0;
    for i in 0..26 {
        let d = 20.0 - i as f32 * 1.35;
        let n = AT.windows(2).find(|p| d >= p[1].0).map_or(0.95, |p| p[1].1 + (p[0].1 - p[1].1) * (d - p[1].0) / (p[0].0 - p[1].0));
        let step = ((a * n - had) / (1.0 - had)).max(0.0);
        had = a * n;
        let d = d * k;
        fill(pm, x - d, y - d + dy, w + 2.0 * d, h + 2.0 * d, (r + d).max(1.0), rgba(0.0, 0.0, 0.0, step), t);
    }
}
/// semibold, thickened as Qt does it
pub fn bold(pm: &mut Pixmap, f: &Fonts, s: &str, px: f32, r: [f32; 4], c: Color, t: Transform) {
    let l = f.line(s, px, true, 0.0);
    f.draw_thick(pm, &l, r[0] + (r[2] - l.width) / 2.0, r[1] + (r[3] - l.height.ceil()) / 2.0 + l.ascent, c, t, px * 0.023);
}

// ── the banner ──

/// 372 x 96, its card at 8, 4
pub const BANNER: (f32, f32) = (372.0, 96.0);
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Say { Stop, Other }
pub struct Banner { pub ring: clock::Ring, on: Ease, x: Ease, pub down: Option<Say> }
impl Banner {
    pub fn new(ring: clock::Ring) -> Banner { let mut b = Banner { ring, on: Ease::still(0.0), x: Ease::still(60.0), down: None }; b.go(true); b }
    pub fn go(&mut self, on: bool) {
        let now = Instant::now();
        self.on.go(now, on as u8 as f32, 320.0, Curve::OutCubic);
        self.x.go(now, if on { 0.0 } else { 60.0 }, 520.0, Curve::OutQuint);
    }
    /// where it comes to rest, at once
    pub fn settle(&mut self) { (self.on, self.x) = (Ease::still(self.on.goal()), Ease::still(self.x.goal())); }
    pub fn leaving(&self) -> bool { self.on.goal() == 0.0 }
    pub fn gone(&self, now: Instant) -> bool { self.leaving() && self.on.done(now) }
    pub fn moving(&self, now: Instant) -> bool { !self.on.done(now) || !self.x.done(now) }
    pub fn hit(x: f32, y: f32) -> Option<Say> {
        let q = |i: f32| within([274.0, 13.0 + i * 34.0, 78.0, 28.0], x, y);
        if q(0.0) { Some(Say::Other) } else if q(1.0) { Some(Say::Stop) } else { None }
    }
    pub fn draw(&self, c: &mut Canvas, f: &Fonts, dark: bool, t: Transform, now: Instant, date: Date) {
        let Some(mut p) = window(t, [0.0, 0.0, BANNER.0, BANNER.1]) else { return };
        let q = p.t.pre_translate(8.0 + self.x.at(now), 4.0);
        let pm = &mut p.pm;
        shade(pm, [0.0, 0.0, 356.0, 80.0], 20.0, 0.8, 6.0, 0.35, q);
        // .92 and .94 in the original, which its MultiEffect lowers to this
        let (back, line, fg, fg2) = if dark { (rgba(0.17, 0.17, 0.18, 0.86), rgba(1.0, 1.0, 1.0, 0.14), Color::WHITE, rgba(1.0, 1.0, 1.0, 0.6)) } else { (rgba(0.97, 0.97, 0.98, 0.90), rgba(0.0, 0.0, 0.0, 0.10), rgb8(0x1D1D1F), rgba(0.0, 0.0, 0.0, 0.55)) };
        framed(pm, [0.0, 0.0, 356.0, 80.0], 20.0, back, line, q);
        face(pm, f, 40.0, &date, true, false, q.pre_translate(14.0, 20.0));
        let r = &self.ring;
        let (a, b) = (tall(f, 14.0, true, 1), tall(f, 13.0, false, 1));
        let y = (80.0 - a - 1.0 - b) / 2.0;
        free(pm, f, &tr(if r.timer { "Timer" } else { "Alarm" }), 14.0, true, 66.0, y, a, fg, q);
        let text = if r.timer { if r.label == "Timer" { tr("Done") } else { r.label.clone() } } else if r.label.is_empty() || r.label == "Alarm" { r.time.clone() } else { format!("{} · {}", r.time, r.label) };
        say(pm, f, &text, 13.0, false, [66.0, y + a + 1.0, 196.0, b], 0, fg2, q);
        for (i, (n, w)) in [(if r.timer { "Repeat" } else { "Snooze" }, Say::Other), ("Stop", Say::Stop)].into_iter().enumerate() {
            let s = [266.0, 9.0 + i as f32 * 34.0, 78.0, 28.0];
            fill(pm, s[0], s[1], s[2], s[3], 14.0, if w == Say::Stop { orange() } else { grey(if self.down == Some(w) { 0.45 } else { 0.28 }) }, q);
            say(pm, f, &tr(n), 13.0, true, s, 1, if w == Say::Stop { Color::BLACK } else { fg }, q);
        }
        p.put(c, self.on.at(now));
    }
}
