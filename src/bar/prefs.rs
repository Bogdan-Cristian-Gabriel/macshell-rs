//! The Settings window (port of `prefsWindow` in MacDock.qml): its frame, sidebar and toolbar, how the controls look
//! and what the pointer and the keyboard do. `panes.rs` has the pages, `prefwin.rs` the Wayland side.
//! Everything is in the units of the original; the UI scale is part of the transform.

use super::cc::{Sub, about, blit, mix, within};
use super::field::{Field, Key, window};
use super::glass::{Backdrop, PAD, Slab};
use super::glyph::{self, paint, rrect};
use super::lang::tr;
use super::model::{Model, SAVE};
use super::panel::{Curve, Ease, Knob, Pal, border, corner_border, fill, framed, gradient, rgba};
use super::panes::{self, Ctl, Do, File, Info, Item, Local, Look, PANES, Page, Paint, Slide, Src, USERS, Vals, tall};
use super::sources::Shared;
use super::spot;
use super::text::Fonts;
use super::wall::{self, Preview};
use resvg::tiny_skia::{Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, PathBuilder, Pixmap, PixmapPaint, Point, Stroke, Transform};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const W: f32 = 800.0;
pub const H: f32 = 880.0;
pub const MIN: (f32, f32) = (560.0, 380.0);
/// where the page begins; its content is 22 further right
const PX: f32 = 234.0;
const PY: f32 = 59.0;
const SIDE: f32 = 232.0;

const fn ms(n: u64) -> Duration { Duration::from_millis(n) }

// ── pictures ──

type Art = (Src, u32, u32, u32);
#[derive(Default)]
struct Pics { have: HashMap<Art, Option<Arc<Pixmap>>>, want: Vec<Art>, busy: usize }
static PICS: LazyLock<Mutex<Pics>> = LazyLock::new(Default::default);
fn pics() -> std::sync::MutexGuard<'static, Pics> { PICS.lock().unwrap_or_else(|e| e.into_inner()) }
fn fetch((src, w, h, r): &Art) -> Option<Arc<Pixmap>> {
    match src {
        Src::Icon(n) => super::apps::picture(n, *w).map(Arc::new),
        Src::File(p) => {
            // "?n" only tells one version from the next
            let p = match p.rfind("/.face?") { Some(i) => &p[..i + 6], None => p };
            if *r > 0 { return wall::load(p, (*w, *h, *r as f32 / 16.0)).map(|p| p.0); }
            let big = super::tray::picture_in(std::fs::read(p).ok()?, w * 4, h * 4, false)?;
            // drawings come in their own proportions
            let k = (*w as f32 / big.width() as f32).min(*h as f32 / big.height() as f32);
            let small = glyph::resize(&big, (big.width() as f32 * k).round() as u32, (big.height() as f32 * k).round() as u32)?;
            let mut o = Pixmap::new(*w, *h)?;
            blit(&mut o, &small, ((*w as i32 - small.width() as i32) / 2, (*h as i32 - small.height() as i32) / 2), 1.0);
            Some(Arc::new(o))
        }
    }
}
/// a picture that is there, or will be soon
fn art(a: Art, s: Option<&Shared>) -> Option<Arc<Pixmap>> {
    let mut l = pics();
    if let Some(p) = l.have.get(&a) { return p.clone(); }
    let Some(s) = s else {
        // for a single picture there is time
        drop(l);
        let p = fetch(&a);
        pics().have.insert(a, p.clone());
        return p;
    };
    if l.want.contains(&a) { return None; }
    l.want.push(a);
    if l.busy < 3 {
        l.busy += 1;
        let s = s.clone();
        std::thread::spawn(move || {
            loop {
                let mut l = pics();
                // what was asked for last is what is seen now
                let Some(a) = l.want.last().cloned() else { l.busy -= 1; break };
                l.want.pop();
                l.have.entry(a.clone()).or_insert(None);
                drop(l);
                let p = fetch(&a);
                if p.is_some() {
                    pics().have.insert(a, p);
                    s.update(|m| m.prefs.pics = m.prefs.pics.wrapping_add(1));
                }
            }
            unsafe { libc::malloc_trim(0) };
        });
    }
    None
}

// ── state ──

#[derive(Clone, PartialEq, Debug)]
pub enum Spot {
    Close, Mini, Full, Query, Erase, Account, Nav(usize), Back, Forward,
    /// a control and its part: 1 = reset, 2 = star, 3 = erase
    Ctl(String, u8),
    Row(usize), Menu, Say(usize), Modal,
    /// edges to pull at: 1 top, 2 bottom, 4 left, 8 right
    Edge(u8),
    Strip,
}
/// what the window has to do for it
#[derive(Clone, PartialEq, Debug)]
pub enum Out { Do(Do), Close, Full, Move, Resize(u8) }

pub struct Anim {
    pub l: Ease, pub r: Ease, pub press: Ease, hover: Ease, knob: Knob, lines: Vec<Ease>,
    /// glass through the slide
    pub hold: Option<Instant>,
    /// go back when the change didn't happen by then
    pub refuse: Option<Instant>,
    /// last known state
    pub was: Option<usize>,
}
impl Anim {
    pub fn new(was: Option<usize>, l: f32, r: f32) -> Anim {
        Anim { l: Ease::still(l), r: Ease::still(r), press: Ease::still(0.0), hover: Ease::still(0.0), knob: Knob::new(), lines: vec![], hold: None, refuse: None, was }
    }
    /// the leading edge goes first
    pub fn settle(&mut self, now: Instant, l: f32, r: f32) {
        let up = l + r >= self.l.at(now) + self.r.at(now);
        let (lead, trail) = if up { (&mut self.r, &mut self.l) } else { (&mut self.l, &mut self.r) };
        let (a, b) = if up { (r, l) } else { (l, r) };
        lead.go(now, a, 300.0, Curve::OutBack(1.7));
        trail.go(now, b, 440.0, Curve::OutBack(0.9));
    }
    pub fn stop(&mut self, l: f32, r: f32) { (self.l, self.r) = (Ease::still(l), Ease::still(r)); }
    pub fn moving(&self, now: Instant) -> bool {
        [&self.l, &self.r, &self.press, &self.hover].into_iter().chain(&self.lines).any(|e| !e.done(now)) || self.knob.moving(now)
    }
}
struct Down { spot: Spot, x: f32, y: f32, last: f32, vx: f32, grab: f32, drag: bool }
struct Menu { id: String, model: Vec<String>, cur: usize, r: [f32; 4], scroll: f32, open: Ease, size: Ease, closing: bool }
struct Typing { id: String, f: Field, before: String }

pub struct Prefs {
    /// in design units
    pub size: (f32, f32),
    pub active: bool,
    pub cur: usize,
    back: Vec<usize>,
    fwd: Vec<usize>,
    query: Field,
    /// the search in the sidebar has the keyboard
    searching: bool,
    typing: Option<Typing>,
    scroll: Ease,
    nav: Ease,
    grid: Ease,
    /// how far the wallpapers can be scrolled
    over_grid: f32,
    fade: Ease,
    bar: Ease,
    scrolled: Option<Instant>,
    mouse: (f32, f32),
    pub over: Option<Spot>,
    down: Option<Down>,
    menu: Option<Menu>,
    anims: HashMap<String, Anim>,
    held: Option<(String, f64, Option<Instant>)>,
    items: Vec<Item>,
    height: f32,
    /// nothing but the scrolling changed since the last picture
    still: bool,
    /// window and scale it was laid out for
    laid: [f32; 3],
    /// the whole page, while it scrolls: picture, its height above the page
    whole: Option<Pixmap>,
    /// frame and sidebar, and what they show
    side: Option<(String, Pixmap)>,
    pub local: Local,
    pub vals: Vals,
    changed: Vec<(File, &'static str)>,
    save_at: Option<Instant>,
    times: [Option<SystemTime>; 3],
    movie: Option<Preview>,
    blink: Instant,
    chosen: u32,
    /// colour of the glass' edges
    pub border: [f32; 3],
    pub out: Vec<Out>,
    pub shared: Option<Shared>,
}

/// put these keys into a file and leave the rest of it alone
pub fn store(path: &std::path::Path, keys: &[&str], from: &Value) -> std::io::Result<()> {
    let mut v = match std::fs::read(path) {
        // never replace a file that can't be understood
        Ok(b) => serde_json::from_slice::<Value>(&b).ok().filter(Value::is_object).ok_or(std::io::Error::other("damaged"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    for k in keys { v[*k] = from[*k].clone(); }
    if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
    let tmp = path.with_extension("json.new");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v)?)?;
    std::fs::rename(&tmp, path)
}
fn stamps() -> [Option<SystemTime>; 3] { [File::Bar, File::Dock, File::Wid].map(|f| std::fs::metadata(f.path()).and_then(|m| m.modified()).ok()) }
fn sel(active: bool, l: &Look) -> Color { if active { l.accent } else { l.sel } }
pub fn faded(c: Color, a: f32) -> Color { rgba(c.red(), c.green(), c.blue(), c.alpha() * a) }
pub fn darker(c: Color, k: f32) -> Color { rgba(c.red() / k, c.green() / k, c.blue() / k, c.alpha()) }

impl Prefs {
    pub fn new(shared: Option<Shared>) -> Prefs {
        let now = Instant::now();
        let mut p = Prefs {
            size: (W, H), active: true, cur: 0, back: vec![], fwd: vec![], query: Field::default(), searching: false, typing: None, scroll: Ease::still(0.0), nav: Ease::still(0.0), grid: Ease::still(0.0), over_grid: 0.0,
            fade: Ease::still(1.0), bar: Ease::still(0.0), scrolled: None, mouse: (-1.0, -1.0), over: None, down: None, menu: None, anims: HashMap::new(), held: None, items: vec![], height: 0.0, still: false, laid: [0.0; 3], whole: None, side: None,
            local: Local { ui: 1.0, ..Default::default() }, vals: Vals::load(), changed: vec![], save_at: None, times: stamps(), movie: None, blink: now, chosen: 0, border: [0.55, 0.6, 0.7], out: vec![], shared,
        };
        p.local.pins = super::dock::files().1;
        p
    }
    pub fn id(&self) -> &'static str { PANES[self.cur].id }
    /// shown again: as it was, only the page starts anew
    pub fn opened(&mut self, now: Instant) {
        self.reload();
        (self.mouse, self.over, self.down, self.menu, self.searching, self.active) = ((-1.0, -1.0), None, None, None, false, true);
        self.enter(now);
    }
    /// closed: what is being typed counts, the pictures can go
    pub fn closed(&mut self) {
        self.blur();
        (self.over, self.down, self.menu, self.movie, self.held) = (None, None, None, None, None);
        self.anims.clear();
        self.items.clear();
        (self.whole, self.side) = (None, None);
        let mut l = pics();
        l.have.clear();
        l.want.clear();
    }
    fn enter(&mut self, now: Instant) {
        self.still = false;
        (self.scroll, self.grid, self.local.grid, self.held) = (Ease::still(0.0), Ease::still(0.0), 0.0, None);
        self.fade = Ease::still(0.0);
        self.fade.go(now, 1.0, 160.0, Curve::Linear);
        self.anims.clear();
        self.typing = None;
        self.movie = None;
    }
    fn go(&mut self, i: usize, now: Instant) {
        if i == self.cur { return; }
        self.blur();
        self.back.push(self.cur);
        self.fwd.clear();
        self.cur = i;
        self.enter(now);
    }
    pub fn show(&mut self, id: &str, now: Instant) { if let Some(i) = PANES.iter().position(|p| p.id == id) { self.go(i, now); } }
    fn step(&mut self, forward: bool, now: Instant) {
        self.blur();
        let (from, to) = if forward { (&mut self.fwd, &mut self.back) } else { (&mut self.back, &mut self.fwd) };
        if let Some(i) = from.pop() { to.push(self.cur); self.cur = i; self.enter(now); }
    }
    fn found(&self) -> Vec<usize> {
        let q = self.query.text.trim().to_lowercase();
        (0..PANES.len()).filter(|i| q.is_empty() || format!("{} {}", PANES[*i].name, PANES[*i].keys).to_lowercase().contains(&q)).collect()
    }

    // settings

    /// somebody else wrote the files
    pub fn reload(&mut self) -> bool {
        if self.save_at.is_some() { return false; }
        let t = stamps();
        if t == self.times { return false; }
        self.times = t;
        self.vals = Vals::load();
        true
    }
    /// an action of a control: what it changes is in `vals` afterwards. Returns the changed keys.
    pub fn carry_out(&mut self, d: &Do, m: &Model, now: Instant) -> Vec<(File, &'static str)> {
        let c = self.local.change(d, &self.vals, m);
        self.keep(c, now)
    }
    pub fn keep(&mut self, c: Vec<(File, &'static str, Value)>, now: Instant) -> Vec<(File, &'static str)> {
        let mut keys = vec![];
        for (f, k, v) in c {
            self.vals.set(f, k, v);
            keys.push((f, k));
            if !self.changed.contains(&(f, k)) { self.changed.push((f, k)); }
        }
        if !keys.is_empty() { self.save_at = Some(now + ms(400)); }
        keys
    }
    /// write what changed, and only that
    pub fn save(&mut self, m: &Model) {
        self.save_at = None;
        if self.changed.contains(&(File::Wid, "widgetScale")) {
            self.vals.set(File::Wid, "widgets", panes::snapped(&self.vals, m));
            self.changed.push((File::Wid, "widgets"));
        }
        let keys = std::mem::take(&mut self.changed);
        if !SAVE.load(std::sync::atomic::Ordering::Relaxed) { return; }
        for f in [File::Bar, File::Dock, File::Wid] {
            let keys: Vec<_> = keys.iter().filter(|k| k.0 == f).collect();
            if keys.is_empty() { continue; }
            let keys: Vec<_> = keys.iter().map(|k| k.1).collect();
            if let Err(e) = store(&f.path(), &keys, self.vals.of(f)) { eprintln!("macbar-rs: {}: {e}, not saved", f.path().display()); }
        }
        self.times = stamps();
    }

    // time

    /// something it shows was changed from outside
    pub fn again(&mut self) { self.still = false; }
    /// things that happen by themselves
    pub fn tick(&mut self, m: &Model, now: Instant) {
        self.still = false;
        if self.save_at.is_some_and(|t| now >= t) { self.save(m); }
        if self.local.trial.as_ref().is_some_and(|t| now >= t.end) { self.out.push(Out::Do(Do::Revert)); }
        if self.local.armed.is_some_and(|t| now >= t) { self.local.armed = None; }
        if self.held.as_ref().is_some_and(|h| h.2.is_some_and(|t| now >= t)) { self.held = None; }
        if self.menu.as_ref().is_some_and(|m| m.closing && m.open.done(now)) { self.menu = None; }
        let (what, path, n) = &m.prefs.chosen;
        if *n != self.chosen {
            self.chosen = *n;
            match *what {
                "shots" => self.out.push(Out::Do(Do::Set(File::Bar, "screenshotDir", path.as_str().into()))),
                "face" => if let Some(s) = &self.shared { s.update(|m| m.prefs.face += 1); },
                "widget" => { let c = self.local.added(&self.vals, m, 4, path); self.keep(c, now); }
                _ => {}
            }
        }
    }
    pub fn moving(&self, now: Instant) -> bool {
        [&self.scroll, &self.nav, &self.grid, &self.fade, &self.bar].iter().any(|e| !e.done(now)) || self.anims.values().any(|a| a.moving(now)) || self.menu.as_ref().is_some_and(|m| !m.open.done(now) || !m.size.done(now))
    }
    /// when to look again although nothing moves; `shown`: the window is open
    pub fn next(&self, now: Instant, shown: bool) -> Option<Instant> {
        let mut v = vec![self.save_at, self.local.armed];
        if let Some(t) = &self.local.trial {
            // the countdown
            let left = t.end.saturating_duration_since(now);
            v.push(Some(now + ms((left.as_millis() as u64 % 1000).max(20))));
        }
        if shown {
            v.push(self.held.as_ref().and_then(|h| h.2));
            v.push(self.scrolled.map(|t| t + ms(160)));
            v.push(self.movie.as_ref().map(|m| m.due));
            for a in self.anims.values() { v.push(a.hold); v.push(a.refuse); }
            if self.active && (self.searching || self.typing.is_some()) {
                let since = now.duration_since(self.blink).as_millis() as u64;
                v.push(Some(now + ms(500 - since % 500)));
            }
            if self.menu.as_ref().is_some_and(|m| m.closing) { v.push(Some(now)); }
        }
        v.into_iter().flatten().min()
    }

    pub fn height(&self) -> f32 { self.height }

    // where things are

    fn view(&self) -> (f32, f32) { (self.size.0 - PX - 1.0, self.size.1 - 2.0) }
    fn range(&self) -> f32 { (self.height + 88.0 - self.view().1).max(0.0) }
    fn nav_top(&self) -> f32 { if self.query.text.is_empty() { 150.0 } else { 92.0 } }
    /// page, top of its row, inside the list
    fn nav_rows(&self) -> (Vec<(usize, f32)>, f32) {
        let l = self.found();
        let mut y = 0.0;
        let rows: Vec<_> = l.iter().enumerate().map(|(n, i)| {
            if n > 0 { y += 2.0; if PANES[l[n - 1]].sec != PANES[*i].sec { y += 12.0; } }
            y += 34.0;
            (*i, y - 34.0)
        }).collect();
        (rows, y)
    }
    fn nav_range(&self) -> f32 { (self.nav_rows().1 - (self.size.1 - 2.0 - self.nav_top() - 8.0)).max(0.0) }
    fn place(&self, i: &Item, now: Instant) -> [f32; 4] { [PX + 22.0 + i.r[0], PY + i.r[1] - self.scroll.at(now), i.r[2], i.r[3]] }
    fn ctl_of(&self, id: &str) -> Option<(&Item, &Ctl)> { self.items.iter().find_map(|i| match &i.p { Paint::Ctl(n, c) if n == id => Some((i, c)), _ => None }) }
    fn dialog(&self) -> [f32; 4] { [((self.size.0 - 300.0) / 2.0).round(), ((self.size.1 - 176.0) / 2.0).round(), 300.0, 176.0] }
    fn answers(&self, f: &Fonts) -> [[f32; 4]; 2] {
        let d = self.dialog();
        let w = ["Update", "Close"].map(|s| f.line(&tr(s), 13.0, false, 0.0).width + 26.0);
        let x = d[0] + (300.0 - w[0] - w[1] - 10.0) / 2.0;
        [[x, d[1] + 132.0, w[0], 24.0], [x + w[0] + 10.0, d[1] + 132.0, w[1], 24.0]]
    }
    fn spot(&self, f: &Fonts, info: &Info, x: f32, y: f32) -> Option<Spot> {
        let now = Instant::now();
        let (w, h) = self.size;
        if x < 0.0 || y < 0.0 || x >= w || y >= h { return None; }
        if let Some(m) = self.menu.as_ref().filter(|m| !m.closing) {
            if !within(m.r, x, y) { return None; }
            let n = ((y - m.r[1] - 6.0 + m.scroll) / 26.0).floor();
            return Some(if n >= 0.0 && (n as usize) < m.model.len() && x >= m.r[0] + 6.0 && x < m.r[0] + m.r[2] - 6.0 && y >= m.r[1] + 6.0 && y < m.r[1] + m.r[3] - 6.0 { Spot::Row(n as usize) } else { Spot::Menu });
        }
        let edge = {
            let near = |d: f32| {
                let e = (y < d) as u8 | ((y >= h - d) as u8) << 1 | ((x < d) as u8) << 2 | ((x >= w - d) as u8) << 3;
                if (e & 3 != 0) && (e & 12 != 0) { e } else if d > 6.0 { 0 } else { e }
            };
            if near(12.0) != 0 { near(12.0) } else { near(6.0) }
        };
        if edge != 0 { return Some(Spot::Edge(edge)); }
        if info.update.dialog { return Some(self.answers(f).iter().position(|r| within(*r, x, y)).map_or(Spot::Modal, Spot::Say)); }
        // the toolbar
        if within([PX + 14.0, 12.0, 26.0, 28.0], x, y) { return Some(Spot::Back); }
        if within([PX + 42.0, 12.0, 26.0, 28.0], x, y) { return Some(Spot::Forward); }
        if x < SIDE + 1.0 {
            let (sx, sy) = (x - 1.0, y - 1.0);
            if within([17.0, 14.0, 58.0, 14.0], sx, sy) { return Some(if sx < 39.0 { Spot::Close } else if sx < 61.0 { Spot::Mini } else { Spot::Full }); }
            if within([12.0, 50.0, SIDE - 24.0, 28.0], sx, sy) { return Some(if !self.query.text.is_empty() && within([SIDE - 33.0, 57.0, 14.0, 14.0], sx, sy) { Spot::Erase } else { Spot::Query }); }
            if self.query.text.is_empty() && within([10.0, 90.0, SIDE - 20.0, 52.0], sx, sy) { return Some(Spot::Account); }
            let top = self.nav_top();
            if within([10.0, top, SIDE - 20.0, h - 2.0 - top - 8.0], sx, sy) {
                let y = sy - top + self.nav.at(now);
                if let Some((i, _)) = self.nav_rows().0.into_iter().find(|r| y >= r.1 && y < r.1 + 34.0) { return Some(Spot::Nav(i)); }
            }
            return (y < 52.0).then_some(Spot::Strip);
        }
        let (vw, vh) = self.view();
        if within([PX, 1.0, vw, vh], x, y) {
            for i in self.items.iter().rev() {
                let Paint::Ctl(id, c) = &i.p else { continue };
                if i.off || c.still() { continue; }
                let r = self.place(i, now);
                if let Some(cut) = i.clip { if !within([PX + 22.0 + cut[0], PY + cut[1] - self.scroll.at(now), cut[2], cut[3]], x, y) { continue; } }
                let more = match c { Ctl::Switch(..) => 5.0, Ctl::Seg { .. } => 3.0, _ => 0.0 };
                if !within([r[0] - more, r[1] - more, r[2] + 2.0 * more, r[3] + 2.0 * more], x, y) { continue; }
                let part = match c {
                    Ctl::Slider(s) if s.can_reset(self.shown(id, s)) && within(self.reset_link(f, r), x, y) => 1,
                    Ctl::Tile { .. } if within([r[0] + r[2] - 33.0, r[1] + 7.0, 26.0, 26.0], x, y) => 2,
                    Ctl::Find(..) if !self.text_of(id, c).is_empty() && x >= r[0] + r[2] - 34.0 => 3,
                    _ => 0,
                };
                return Some(Spot::Ctl(id.clone(), part));
            }
        }
        (y < 52.0).then_some(Spot::Strip)
    }
    fn reset_link(&self, f: &Fonts, r: [f32; 4]) -> [f32; 4] {
        let l = f.line(&tr("Reset to default"), 11.0, false, 0.0);
        [r[0] + (r[2] - l.width) / 2.0 - 5.0, r[1] + 20.0, l.width + 10.0, l.height.ceil() + 10.0]
    }
    /// a slider shows where it is held, whatever the system says
    fn shown(&self, id: &str, s: &Slide) -> f64 { self.held.as_ref().filter(|h| h.0 == id).map_or(s.value, |h| h.1) }
    fn text_of<'a>(&'a self, id: &str, c: &'a Ctl) -> &'a str {
        if let Some(t) = self.typing.as_ref().filter(|t| t.id == id) { return &t.f.text; }
        match c { Ctl::Field { text, .. } | Ctl::Find(_, text) => text, _ => "" }
    }
    pub fn cursor(&self) -> &'static str {
        match &self.over {
            Some(Spot::Query) => "text",
            Some(Spot::Edge(e)) => match e { 1 | 2 => "ns", 4 | 8 => "ew", 5 | 10 => "nwse", _ => "nesw" },
            Some(Spot::Ctl(id, part)) => match self.ctl_of(id).map(|c| c.1) {
                Some(Ctl::Field { .. } | Ctl::Find(..)) if *part == 0 => "text",
                Some(Ctl::Switch(..) | Ctl::Seg { .. } | Ctl::Pop { .. } | Ctl::Tile { .. } | Ctl::Care | Ctl::Link(..) | Ctl::Clock { .. }) => "hand",
                Some(Ctl::Slider(_)) if *part == 1 => "hand",
                _ => "arrow",
            },
            _ => "arrow",
        }
    }

    // pointer

    /// true: something looks different now
    pub fn motion(&mut self, f: &Fonts, info: &Info, x: f32, y: f32) -> bool {
        self.mouse = (x, y);
        self.still &= self.down.is_none();
        let now = Instant::now();
        if let Some(mut d) = self.down.take() {
            let did = self.pull(&mut d, f, x, y, now);
            d.vx = d.vx * 0.5 + (x - d.last) * 0.5;
            d.last = x;
            self.down = Some(d);
            return did;
        }
        let o = self.spot(f, info, x, y);
        let new = o != self.over;
        self.over = o;
        self.still &= !new;
        new
    }
    fn pull(&mut self, d: &mut Down, f: &Fonts, x: f32, y: f32, now: Instant) -> bool {
        match d.spot.clone() {
            Spot::Strip => if !d.drag && (x - d.x).hypot(y - d.y) > 8.0 { d.drag = true; self.out.push(Out::Move); },
            Spot::Query => { let i = self.query.nearest(f, 13.0, x - 43.0 + self.query.shift(f, 13.0, SIDE - 78.0)); self.query.go(i, true); return true; }
            Spot::Ctl(id, 0) => {
                let Some((i, c)) = self.ctl_of(&id) else { return false };
                let (r, c) = (self.place(i, now), c.clone());
                match &c {
                    Ctl::Slider(s) => self.slide(&id, s, x - r[0]),
                    Ctl::Switch(..) | Ctl::Seg { .. } => {
                        d.drag |= (x - d.x).abs() > 3.0;
                        let Some(a) = self.anims.get_mut(&id).filter(|_| d.drag) else { return false };
                        if let Ctl::Seg { model, each, .. } = &c {
                            let w = a.r.at(now) - a.l.at(now);
                            let (lo, hi) = (2.0 + w / 2.0, 2.0 + model.len() as f32 * each - w / 2.0);
                            let c = (x - r[0] - d.grab).clamp(lo.min(hi), hi.max(lo));
                            a.stop(c - w / 2.0, c + w / 2.0);
                        } else {
                            let p = ((x - r[0] - d.grab - SW0 - SWW / 2.0) / SWT).clamp(0.0, 1.0);
                            a.stop(p, p);
                        }
                    }
                    Ctl::Field { .. } | Ctl::Find(..) => self.caret(f, r, &c, x, true),
                    _ => return false,
                }
                return true;
            }
            _ => {}
        }
        false
    }
    fn slide(&mut self, id: &str, s: &Slide, x: f32) {
        let v = s.at(x);
        if self.held.as_ref().is_some_and(|h| h.0 == id && h.1 == v && h.2.is_none()) { return; }
        self.held = Some((id.into(), v, None));
        if !s.late { self.out.push(Out::Do((s.act)(v))); }
    }
    fn caret(&mut self, f: &Fonts, r: [f32; 4], c: &Ctl, x: f32, more: bool) {
        let (from, w) = match c { Ctl::Find(w, _) => (38.0, w - 72.0), Ctl::Field { pad, size, .. } => (*pad, size[0] - 2.0 * pad), _ => return };
        self.blink = Instant::now();
        if let Some(t) = &mut self.typing { let i = t.f.nearest(f, 12.0, x - r[0] - from + t.f.shift(f, 12.0, w)); t.f.go(i, more); }
    }
    pub fn leave(&mut self) -> bool { self.still = false; self.mouse = (-1.0, -1.0); self.down.is_none() && self.over.take().is_some() }

    pub fn press(&mut self, f: &Fonts, info: &Info, x: f32, y: f32) {
        self.motion(f, info, x, y);
        self.still = false;
        let now = Instant::now();
        if let Some(m) = self.menu.as_mut().filter(|m| !m.closing) {
            // a click beside it only closes it
            if self.over.is_none() { shut(m, now); return; }
        }
        let Some(spot) = self.over.clone() else { return self.blur() };
        let mut d = Down { spot: spot.clone(), x, y, last: x, vx: 0.0, grab: 0.0, drag: false };
        match &spot {
            Spot::Query => {
                self.blur();
                (self.searching, self.blink) = (true, now);
                let i = self.query.nearest(f, 13.0, x - 43.0 + self.query.shift(f, 13.0, SIDE - 78.0));
                self.query.go(i, false);
            }
            Spot::Edge(e) => return self.out.push(Out::Resize(*e)),
            Spot::Ctl(id, part) => {
                let Some((i, c)) = self.ctl_of(id) else { return };
                let (r, c) = (self.place(i, now), c.clone());
                let text = matches!(c, Ctl::Field { .. } | Ctl::Find(..));
                if !text || self.typing.as_ref().is_some_and(|t| t.id != *id) { self.blur(); }
                match &c {
                    Ctl::Slider(s) if *part == 0 => self.slide(id, s, x - r[0]),
                    Ctl::Switch(..) => if let Some(a) = self.anims.get_mut(id) {
                        let p = (a.l.at(now) + a.r.at(now)) / 2.0;
                        a.stop(p, p);
                        a.hold = None;
                        d.grab = x - r[0] - (SW0 + SWW / 2.0 + p * SWT);
                    },
                    Ctl::Seg { .. } => if let Some(a) = self.anims.get_mut(id) {
                        let (l, z) = (a.l.at(now), a.r.at(now));
                        a.stop(l, z);
                        a.hold = None;
                        d.grab = x - r[0] - (l + z) / 2.0;
                    },
                    Ctl::Field { text, .. } | Ctl::Find(_, text) if *part == 0 => {
                        self.searching = false;
                        if self.typing.is_none() {
                            let mut f = Field::default();
                            f.set(text);
                            self.typing = Some(Typing { id: id.clone(), f, before: text.clone() });
                        }
                        self.caret(f, r, &c, x, false);
                    }
                    _ => {}
                }
            }
            // text keeps the keyboard, as in Qt
            _ => {}
        }
        self.down = Some(d);
    }
    pub fn release(&mut self, f: &Fonts, info: &Info, x: f32, y: f32) {
        let now = Instant::now();
        self.still = false;
        let Some(d) = self.down.take() else { return };
        let at = self.spot(f, info, x, y);
        let same = at.as_ref() == Some(&d.spot);
        self.over = at;
        match &d.spot {
            Spot::Ctl(id, part) => {
                let Some((i, c)) = self.ctl_of(id) else { return };
                let (r, c) = (self.place(i, now), c.clone());
                match &c {
                    Ctl::Slider(s) if *part == 0 => {
                        if let Some(h) = self.held.as_mut() {
                            h.2 = Some(now + ms(400));
                            if s.late { let v = h.1; self.out.push(Out::Do((s.act)(v))); }
                        }
                    }
                    Ctl::Switch(on, act) => if let Some(a) = self.anims.get_mut(id) {
                        let p = (a.l.at(now) + a.r.at(now)) / 2.0;
                        let v = if !d.drag { !on } else if d.vx.abs() > 4.0 { d.vx > 0.0 } else { p > 0.5 };
                        a.hold = Some(now + ms(480));
                        a.settle(now, v as u8 as f32, v as u8 as f32);
                        if v != *on { a.refuse = Some(now + ms(1200)); self.out.push(Out::Do(act(v))); }
                    },
                    Ctl::Seg { model, each, cur, act } => if let Some(a) = self.anims.get_mut(id) {
                        let c = if d.drag { (a.l.at(now) + a.r.at(now)) / 2.0 + if d.vx.abs() > 4.0 { d.vx * 3.0 } else { 0.0 } } else { x - r[0] };
                        let i = (((c - 2.0) / each).floor().max(0.0) as usize).min(model.len().saturating_sub(1));
                        a.hold = Some(now + ms(480));
                        a.settle(now, 2.0 + i as f32 * each, 2.0 + (i + 1) as f32 * each);
                        if Some(i) != *cur { a.refuse = Some(now + ms(1200)); self.out.push(Out::Do(act(i))); }
                    },
                    _ if !same => {}
                    Ctl::Slider(s) => if let Some(v) = s.reset { self.held = Some((id.clone(), v, Some(now + ms(400)))); self.out.push(Out::Do((s.act)(v))); },
                    Ctl::Button { act, .. } | Ctl::Dot { act, .. } | Ctl::Theme { act, .. } | Ctl::Clock { act, .. } | Ctl::Link(_, act) => self.out.push(Out::Do(act.clone())),
                    Ctl::Pop { model, cur, .. } => {
                        let (w, h) = (r[2].max(180.0), (model.len() as f32 * 26.0 + 12.0).min(self.size.1 - 16.0));
                        let x = (r[0] + r[2] - w).clamp(8.0, (self.size.0 - 8.0 - w).max(8.0));
                        let y = (r[1] - 6.0 - *cur as f32 * 26.0).clamp(8.0, (self.size.1 - 8.0 - h).max(8.0));
                        let over = (model.len() as f32 * 26.0 + 12.0 - h).max(0.0);
                        let (mut open, mut size) = (Ease::still(0.0), Ease::still(0.94));
                        open.go(now, 1.0, 220.0, Curve::OutCubic);
                        size.go(now, 1.0, 320.0, Curve::OutQuint);
                        self.menu = Some(Menu { id: id.clone(), model: model.clone(), cur: *cur, r: [x, y, w, h], scroll: ((*cur as f32 - 2.0) * 26.0).clamp(0.0, over), open, size, closing: false });
                    }
                    Ctl::Tile { file, .. } => self.out.push(Out::Do(if *part == 2 { Do::Fav(file.path.clone()) } else { Do::Wall(file.path.clone()) })),
                    Ctl::Find(..) if *part == 3 => {
                        self.typing = Some(Typing { id: id.clone(), f: Field::default(), before: String::new() });
                        (self.searching, self.blink) = (false, now);
                        self.out.push(Out::Do(Do::Find(String::new())));
                    }
                    _ => {}
                }
            }
            _ if !same => {}
            Spot::Close => self.out.push(Out::Close),
            Spot::Full => self.out.push(Out::Full),
            Spot::Erase => { self.query.set(""); self.nav = Ease::still(0.0); }
            Spot::Account => self.go(USERS, now),
            Spot::Nav(i) => self.go(*i, now),
            Spot::Back => self.step(false, now),
            Spot::Forward => self.step(true, now),
            Spot::Row(n) => {
                let Some(m) = &mut self.menu else { return };
                shut(m, now);
                let (id, was) = (m.id.clone(), m.cur);
                if let Some((_, Ctl::Pop { act, .. })) = self.ctl_of(&id).filter(|_| *n != was) { let a = act(*n); self.out.push(Out::Do(a)); }
            }
            Spot::Say(n) => self.out.push(Out::Do(if *n == 0 { Do::OpenUpdate } else { Do::CloseDialog })),
            _ => {}
        }
        let (mx, my) = self.mouse;
        if mx >= 0.0 && self.menu.is_none() { self.over = self.spot(f, info, mx, my); }
    }
    pub fn wheel(&mut self, dy: f32) {
        let now = Instant::now();
        self.still &= self.menu.is_none() && self.grid.done(now);
        let (x, y) = self.mouse;
        if let Some(m) = self.menu.as_mut().filter(|m| !m.closing) {
            m.scroll = (m.scroll + dy).clamp(0.0, (m.model.len() as f32 * 26.0 + 12.0 - m.r[3]).max(0.0));
            return;
        }
        let go = |e: &mut Ease, max: f32| { let to = (e.goal() + dy).clamp(0.0, max); let new = to != e.goal(); e.go(now, to, 130.0, Curve::OutQuad); new };
        if x < SIDE + 1.0 { let max = self.nav_range(); go(&mut self.nav, max); return; }
        // the wallpapers scroll by themselves until they are at the end
        if let Some((_, over)) = self.grid_box(now).filter(|g| within(g.0, x, y)) { if go(&mut self.grid, over) { self.still = false; return; } }
        let max = self.range();
        if go(&mut self.scroll, max) { self.scrolled = Some(now); }
    }
    fn grid_box(&self, now: Instant) -> Option<([f32; 4], f32)> {
        let i = self.items.iter().find(|i| matches!(i.p, Paint::Ctl(_, Ctl::Tile { .. })))?;
        let r = i.clip?;
        Some(([PX + 22.0 + r[0], PY + r[1] - self.scroll.at(now), r[2], r[3]], self.over_grid))
    }
}
fn shut(m: &mut Menu, now: Instant) {
    m.closing = true;
    m.open.go(now, 0.0, 180.0, Curve::OutCubic);
    m.size.go(now, 0.97, 180.0, Curve::OutCubic);
}

// ── keyboard ──

impl Prefs {
    /// the text that has the keyboard
    fn field(&mut self) -> Option<&mut Field> { if self.searching { Some(&mut self.query) } else { self.typing.as_mut().map(|t| &mut t.f) } }
    pub fn editing(&self) -> bool { self.searching || self.typing.is_some() }
    /// the text changed
    fn edited(&mut self) {
        self.still = false;
        self.blink = Instant::now();
        if self.searching { self.nav = Ease::still(0.0); return; }
        let Some(t) = &mut self.typing else { return };
        let (id, text) = (t.id.clone(), t.f.text.clone());
        let d = match self.ctl_of(&id).map(|c| c.1) {
            Some(Ctl::Find(..)) => Do::Find(text),
            Some(Ctl::Field { live: true, act, .. }) => act(text),
            _ => return,
        };
        self.out.push(Out::Do(d));
    }
    /// typing is over: fields that wait for the end take effect
    fn blur(&mut self) {
        self.searching = false;
        let Some(t) = self.typing.take() else { return };
        if t.f.text == t.before { return; }
        if let Some((_, Ctl::Field { live: false, act, .. })) = self.ctl_of(&t.id) { let d = act(t.f.text); self.out.push(Out::Do(d)); }
    }
    pub fn key(&mut self, k: Key, ctrl: bool, shift: bool) {
        self.still = false;
        let now = Instant::now();
        match k {
            Key::Esc => match self.menu.as_mut().filter(|m| !m.closing) { Some(m) => shut(m, now), None => self.out.push(Out::Close) },
            Key::Enter => if !self.searching { self.blur() },
            _ => {
                self.blink = now;
                let Some(f) = self.field() else { return };
                let before = f.text.len();
                f.key(k, ctrl, shift);
                if f.text.len() != before { self.edited(); }
            }
        }
    }
    pub fn type_text(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let max = self.typing.as_ref().and_then(|t| match self.ctl_of(&t.id)?.1 { Ctl::Field { max, .. } if *max > 0 => Some(*max), _ => None });
        let Some(f) = self.field() else { return };
        let room = max.map_or(usize::MAX, |m| (m + f.selected().chars().count()).saturating_sub(f.text.chars().count()));
        let s: String = s.chars().take(room).collect();
        if s.is_empty() { return; }
        f.insert(&s);
        self.edited();
    }
    pub fn select_all(&mut self) { self.still = false; if let Some(f) = self.field() { f.select_all(); } }
    pub fn selected(&mut self) -> String { self.field().map(|f| f.selected().to_owned()).unwrap_or_default() }
    pub fn cut(&mut self) { if let Some(f) = self.field().filter(|f| !f.selected().is_empty()) { f.insert(""); self.edited(); } }
}

// ── drawing ──

/// the switch: 46 x 21, its knob 27 x 17
pub const SW0: f32 = 2.0;
pub const SWW: f32 = 27.0;
pub const SWT: f32 = 46.0 - 2.0 * SW0 - SWW;

pub struct Env<'a> { pub m: &'a Model, pub f: &'a Fonts, pub l: Look, pub now: Instant, pub glass: bool, pub pal: Pal }

/// a text in a box, vertically centred; 0 left, 1 centre, 2 right
pub fn say(pm: &mut Pixmap, f: &Fonts, s: &str, px: f32, bold: bool, r: [f32; 4], align: u8, c: Color, t: Transform) {
    let l = f.fit(s, px, bold, r[2] + 0.5);
    let x = r[0] + match align { 0 => 0.0, 1 => (r[2] - l.width) / 2.0, _ => r[2] - l.width };
    spot::text(pm, f, &l, x, r[1], r[3], c, t);
}
/// the same without a limit
pub fn free(pm: &mut Pixmap, f: &Fonts, s: &str, px: f32, bold: bool, x: f32, y: f32, h: f32, c: Color, t: Transform) { spot::text(pm, f, &f.line(s, px, bold, 0.0), x, y, h, c, t); }
pub fn stroke(pm: &mut Pixmap, pts: &[f32], w: f32, c: Color, t: Transform) {
    let mut b = PathBuilder::new();
    for (i, p) in pts.chunks_exact(2).enumerate() { if i == 0 { b.move_to(p[0], p[1]) } else { b.line_to(p[0], p[1]) } }
    if let Some(p) = b.finish() { pm.stroke_path(&p, &paint(c), &Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() }, t, None); }
}
pub fn shape(pm: &mut Pixmap, pts: &[f32], c: Color, t: Transform) {
    let mut b = PathBuilder::new();
    for (i, p) in pts.chunks_exact(2).enumerate() { if i == 0 { b.move_to(p[0], p[1]) } else { b.line_to(p[0], p[1]) } }
    b.close();
    if let Some(p) = b.finish() { pm.fill_path(&p, &paint(c), FillRule::Winding, t, None); }
}
/// down a rectangle
pub fn wash(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, st: &[(f32, Color)], t: Transform) {
    let st = st.iter().map(|s| GradientStop::new(s.0, s.1)).collect();
    if let (Some(g), Some(p)) = (gradient(Point::from_xy(x, y), Point::from_xy(x, y + h), st), rrect(x, y, w, h, r)) { pm.fill_path(&p, &g, FillRule::Winding, t, None); }
}
pub struct Lens { r: [f32; 4], rad: f32, thick: f32, strength: f32, alpha: f32 }
/// a held knob: glass over what `under` paints. `r` in the control's coordinates, `kt` puts the knob's own corner in its place
pub fn lens(pm: &mut Pixmap, e: &Env, edge: [f32; 3], g: Lens, kt: Transform, k: f32, under: impl Fn(&mut Pixmap, Transform)) {
    const M: f32 = 22.0;
    let [x, y, w, h] = g.r;
    let (bw, bh) = (((w + 2.0 * M) * 2.0).ceil(), ((h + 2.0 * M) * 2.0).ceil());
    let Some(mut b) = Pixmap::new(bw as u32, bh as u32) else { return };
    b.fill(e.l.card);
    under(&mut b, Transform::from_scale(2.0, 2.0).pre_translate(M - x, M - y));
    let bd = Backdrop { x: x - M, y: y - M, w: bw as usize, h: bh as usize, px: b.data().chunks_exact(4).map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]).collect(), k: 2.0, id: super::glass::fresh(), todo: None, ready: Default::default() };
    let q = k * 2.0;
    let Some(mut l) = Pixmap::new(((w + 2.0 * PAD) * q + 1.0).ceil() as u32, ((h + 2.0 * PAD) * q + 1.0).ceil() as u32) else { return };
    let lt = Transform::from_scale(q, q).pre_translate(PAD, PAD);
    let set = &e.m.set;
    let slab = Slab { w, h, x, y, radius: g.rad, thickness: g.thick, strength: set.glass_liquid * g.strength, tint: set.glass_opacity, rim: set.glass_rim * 0.25, grain: set.glass_grain, shadow: 0.5, flat_inner: 1.0, ring: 0.0, dark: e.l.dark, split: 1.3, dock: false };
    if let Some(s) = slab.render(&bd, q, (0.0, 0.0)) { blit(&mut l, &s, (0, 0), 1.0); }
    corner_border(&mut l, [0.0, 0.0, w, h], g.rad, edge, e.l.dark, lt);
    let (a, z) = if e.l.dark { (0.12, 0.04) } else { (0.2, 0.08) };
    let c = |a| rgba(1.0, 1.0, 1.0, a);
    wash(&mut l, [0.0, 0.0, w, h], g.rad, &[(0.0, c(a)), (0.5, c(0.02)), (1.0, c(z))], lt);
    let pp = PixmapPaint { opacity: g.alpha.clamp(0.0, 1.0), quality: FilterQuality::Bilinear, ..Default::default() };
    pm.draw_pixmap(0, 0, l.as_ref(), &pp, kt.pre_translate(-PAD, -PAD).pre_scale(1.0 / q, 1.0 / q), None);
}
/// `knob`: its colour at rest
pub fn switch(a: &mut Anim, held: bool, edge: [f32; 3], pm: &mut Pixmap, e: &Env, on: bool, knob: Color, t: Transform) {
    let (now, v) = (e.now, on as u8 as f32);
    if !held && a.was != Some(on as usize) { a.was = Some(on as usize); a.settle(now, v, v); }
    if a.refuse.is_some_and(|r| now >= r) { a.refuse = None; if !held { a.settle(now, v, v); } }
    a.hold = a.hold.filter(|h| *h > now);
    let glass = held || a.hold.is_some();
    a.press.go(now, glass as u8 as f32, if glass { 420.0 } else { 320.0 }, Curve::OutBack(2.4));
    let (l, r, p) = (a.l.at(now), a.r.at(now), a.press.at(now));
    let c = mix(e.l.off, glyph_green(), ((l + r) / 2.0).clamp(0.0, 1.0));
    fill(pm, 0.0, 0.0, 46.0, 21.0, 10.5, c, t);
    let grow = 21.0 * 0.14 * p;
    let kh = 17.0 + 21.0 * 0.07 * p;
    let kx = SW0 + l * SWT - grow / 2.0;
    let kw = (SW0 + SWW + r * SWT + grow / 2.0 - kx).max(kh);
    let ky = (21.0 - kh) / 2.0;
    let kt = t.pre_translate(kx, ky);
    let solid = if e.glass { (1.0 - p * 1.4).clamp(0.0, 1.0) } else { 1.0 };
    if solid > 0.0 { framed(pm, [0.0, 0.0, kw, kh], kh / 2.0, faded(knob, solid), rgba(0.0, 0.0, 0.0, 0.08 * solid), kt); }
    if e.glass && p > 0.02 {
        lens(pm, e, edge, Lens { r: [kx, ky, kw, kh], rad: kh / 2.0, thick: 19.0, strength: 0.85, alpha: p * 1.6 }, kt, t.sx, |b, q| fill(b, 0.0, 0.0, 46.0, 21.0, 10.5, faded(c, 0.28), q));
    }
}
/// `at`: left and right end of every choice
pub fn segments(a: &mut Anim, held: bool, edge: [f32; 3], pm: &mut Pixmap, e: &Env, (model, px, at): (&[String], f32, &[(f32, f32)]), cur: Option<usize>, t: Transform) {
    let now = e.now;
    let Some(last) = at.last() else { return };
    let (w, first) = (last.1 + 2.0, at[cur.unwrap_or(0).min(at.len() - 1)]);
    if !held && a.was != cur {
        a.was = cur;
        if let Some(c) = cur { let (l, r) = at[c]; a.hold = Some(now + ms(480)); a.settle(now, l, r); }
    }
    if a.refuse.is_some_and(|r| now >= r) { a.refuse = None; if let Some(c) = cur.filter(|_| !held) { let (l, r) = at[c]; a.settle(now, l, r); } }
    // the number of choices changed
    if cur.is_some() && !held && a.refuse.is_none() && a.l.done(now) && a.r.done(now) && (a.r.goal() - first.1).abs() > 0.1 { a.stop(first.0, first.1); }
    a.hold = a.hold.filter(|h| *h > now);
    let glass = held || a.hold.is_some();
    a.press.go(now, glass as u8 as f32, if glass { 420.0 } else { 320.0 }, Curve::OutBack(2.4));
    let shown = cur.is_some() || a.refuse.is_some();
    let goal = shown.then(|| { let g = a.l.goal(); (0..at.len()).min_by(|i, j| (at[*i].0 - g).abs().total_cmp(&(at[*j].0 - g).abs())).unwrap_or(0) });
    framed(pm, [0.0, 0.0, w, 28.0], 14.0, e.l.ctrl, if e.l.dark { rgba(1.0, 1.0, 1.0, 0.12) } else { rgba(0.0, 0.0, 0.0, 0.07) }, t);
    let line = if e.l.dark { rgba(1.0, 1.0, 1.0, 0.20) } else { rgba(0.0, 0.0, 0.0, 0.14) };
    let see = |i: usize| (goal != Some(i) && goal != Some(i + 1)) as u8 as f32;
    a.lines.resize_with(model.len().saturating_sub(1), || Ease::still(-1.0));
    for (i, l) in a.lines.iter_mut().enumerate() {
        if l.goal() < 0.0 { *l = Ease::still(see(i)); }
        l.go(now, see(i), 200.0, Curve::Linear);
        fill(pm, at[i].1.round(), 7.0, 1.0, 14.0, 0.0, faded(line, l.at(now)), t);
    }
    let (l, r, p) = (a.l.at(now), a.r.at(now), a.press.at(now));
    let grow = 28.0 * 0.14 * p;
    let kh = 24.0 + 28.0 * 0.07 * p;
    let (kx, kw, ky) = (l - grow / 2.0, (r - l + grow).max(kh), (28.0 - kh) / 2.0);
    let solid = if !shown { 0.0 } else if e.glass { (1.0 - p * 1.4).clamp(0.0, 1.0) } else { 1.0 };
    if solid > 0.0 {
        let c = if e.l.dark { rgba(1.0, 1.0, 1.0, 0.08 * solid) } else { rgba(0.0, 0.0, 0.0, 0.10 * solid) };
        fill(pm, kx, ky, kw, kh, kh / 2.0, faded(e.l.ctrl_sel, solid), t);
        border(pm, kx, ky, kw, kh, kh / 2.0, 1.0, c, t);
    }
    let words = |pm: &mut Pixmap, t: Transform| for (i, s) in model.iter().enumerate() {
        let ln = e.f.line(s, px, true, 0.0);
        spot::text(pm, e.f, &ln, at[i].0 + (at[i].1 - at[i].0 - ln.width) / 2.0, 2.0, 24.0, e.l.text, t);
    };
    words(pm, t);
    if shown && e.glass && p > 0.02 {
        let c = e.l.ctrl;
        lens(pm, e, edge, Lens { r: [kx, ky, kw, kh], rad: kh / 2.0, thick: 17.0, strength: 0.2, alpha: p * 1.6 }, t.pre_translate(kx, ky), t.sx, |b, q| { fill(b, 0.0, 0.0, w, 28.0, 14.0, c, q); words(b, q); });
    }
}
impl Prefs {
    fn held_down(&self, id: &str) -> bool { matches!(&self.down, Some(Down { spot: Spot::Ctl(n, 0), .. }) if n == id) }
    /// pressed, and still on it
    fn pushed(&self, id: &str) -> bool { self.held_down(id) && matches!(&self.over, Some(Spot::Ctl(n, 0)) if n == id) }
    fn hovered(&self, id: &str) -> bool { matches!(&self.over, Some(Spot::Ctl(n, _)) if n == id) }

    fn switch(&mut self, pm: &mut Pixmap, e: &Env, id: &str, on: bool, t: Transform) {
        let (held, v) = (self.held_down(id), on as u8 as f32);
        let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(Some(on as usize), v, v));
        switch(a, held, self.border, pm, e, on, if e.l.dark { rgba(0.863, 0.867, 0.855, 1.0) } else { Color::WHITE }, t);
    }
    fn segments(&mut self, pm: &mut Pixmap, e: &Env, id: &str, model: &[String], each: f32, cur: Option<usize>, t: Transform) {
        let held = self.held_down(id);
        let at: Vec<_> = (0..model.len()).map(|i| (2.0 + i as f32 * each, 2.0 + (i + 1) as f32 * each)).collect();
        let Some(first) = at.get(cur.unwrap_or(0)) else { return };
        let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(cur, first.0, first.1));
        segments(a, held, self.border, pm, e, (model, 12.0, &at), cur, t);
    }
    fn slider(&mut self, pm: &mut Pixmap, e: &Env, id: &str, s: &Slide, t: Transform) {
        let now = e.now;
        let v = self.shown(id, s);
        let (pos, track, held, over) = (s.pos(v), s.w - 28.0, self.held_down(id), self.hovered(id));
        let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(None, 0.0, 0.0));
        let kn = &mut a.knob;
        kn.hover.go(now, (over || held) as u8 as f32, 220.0, Curve::OutBack(2.2));
        kn.press.go(now, held as u8 as f32, if held { 420.0 } else { 300.0 }, Curve::OutBack(3.0));
        kn.moved(now, pos, track);
        kn.step(now);
        let (ht, p, jig) = (kn.hover.at(now), kn.press.at(now), kn.jig);
        let link = &mut a.l;
        let can = s.can_reset(v);
        link.go(now, can as u8 as f32, 150.0, Curve::Linear);
        let link = link.at(now);
        let bar = |pm: &mut Pixmap, t: Transform| { fill(pm, 14.0, 9.0, track, 4.0, 2.0, e.l.track, t); fill(pm, 14.0, 9.0, pos * track, 4.0, 2.0, e.l.accent, t); };
        bar(pm, t);
        let lh = tall(e.f, 11.0, false, 1);
        if !s.ends.0.is_empty() { free(pm, e.f, &s.ends.0, 11.0, false, 0.0, 25.0, lh, e.l.text2, t); }
        if !s.ends.1.is_empty() { let l = e.f.line(&s.ends.1, 11.0, false, 0.0); spot::text(pm, e.f, &l, s.w - l.width, 25.0, lh, e.l.text2, t); }
        if s.reset.is_some() && link > 0.0 { say(pm, e.f, &tr("Reset to default"), 11.0, false, [0.0, 25.0, s.w, lh], 1, faded(e.l.accent, link), t); }
        let (kw, kh) = ((21.0 + 4.8 * p) * 1.2, (14.0 + 2.4 * p) * 1.2);
        let (kx, ky) = (14.0 + pos * track - kw / 2.0 - jig * 3.0, 11.0 - kh / 2.0);
        let j = jig.abs().min(1.5);
        let sc = 1.0 + 0.08 * ht.min(1.3);
        let kt = t.pre_translate(kx + kw / 2.0, ky + kh / 2.0).pre_scale(1.0 + 0.32 * j, 1.0 - 0.16 * j).pre_concat(Transform::from_rotate(jig * 7.0)).pre_scale(sc, sc).pre_translate(-kw / 2.0, -kh / 2.0);
        let rad = (8.0 + 3.0 * p).min(kh / 2.0).max(2.0);
        let solid = if e.glass { (1.0 - p * 1.4).clamp(0.0, 1.0) } else { 1.0 };
        if solid > 0.0 {
            fill(pm, 0.0, 0.0, kw, kh, rad, rgba(1.0, 1.0, 1.0, solid), kt);
            border(pm, 0.0, 0.0, kw, kh, rad, 1.0, rgba(0.0, 0.0, 0.0, 0.08 * solid), kt);
        }
        if e.glass && p > 0.02 { lens(pm, e, self.border, Lens { r: [kx, ky, kw, kh], rad, thick: 16.0, strength: 0.85, alpha: p * 1.6 }, kt, t.sx, bar); }
    }
    fn image(&self, pm: &mut Pixmap, src: &Src, [x, y, w, h]: [f32; 4], r: f32, t: Transform, a: f32) -> bool {
        let q = |v: f32| (v * t.sx).round().max(1.0) as u32;
        let size = match src { Src::Icon(_) => (q(w).max(q(h)), q(w).max(q(h)), 0), _ => (q(w), q(h), (r * t.sx * 16.0).round() as u32) };
        let Some(p) = art((src.clone(), size.0, size.1, size.2), self.shared.as_ref()) else { return false };
        blit(pm, &p, ((t.tx + x * t.sx).round() as i32, (t.ty + y * t.sy).round() as i32), a);
        true
    }
    fn entry(&self, pm: &mut Pixmap, e: &Env, id: &str, text: &str, hint: &str, [x, y, w, h]: [f32; 4], px: f32, t: Transform) {
        let typing = self.typing.as_ref().filter(|t| t.id == id).map(|t| &t.f);
        if self.text_of(id, &Ctl::Care).is_empty() && text.is_empty() || typing.is_some_and(|t| t.text.is_empty()) { say(pm, e.f, hint, px, false, [x, y, w, h], 0, e.l.text3, t); }
        match typing {
            Some(f) => f.draw(pm, e.f, (x, y, w, h), px, &e.pal, self.caret_on(e.now), t),
            None => if let Some(mut s) = window(t, [x, y, w, h]) {
                let q = s.t;
                free(&mut s.pm, e.f, text, px, false, x, y, h, e.l.text, q);
                s.put(pm, 1.0);
            },
        }
    }
    fn caret_on(&self, now: Instant) -> bool { self.active && now.duration_since(self.blink).as_millis() % 1000 < 500 }

    fn control(&mut self, pm: &mut Pixmap, e: &Env, id: &str, c: &Ctl, [x, y, w, h]: [f32; 4], t: Transform) {
        let (l, f, o) = (&e.l, e.f, t.pre_translate(x, y));
        match c {
            Ctl::Switch(on, _) => self.switch(pm, e, id, *on, o),
            Ctl::Slider(s) => self.slider(pm, e, id, s, o),
            Ctl::Seg { model, each, cur, .. } => self.segments(pm, e, id, model, *each, *cur, o),
            Ctl::Button { text, danger, faint, .. } => {
                framed(pm, [x, y, w, h], 6.0, if self.pushed(id) { l.pressed } else { l.button }, l.button_border, t);
                let c = if *danger { l.danger } else { l.text };
                say(pm, f, text, 13.0, false, [x, y, w, h], 1, if *faint { faded(c, 0.5) } else { c }, t);
            }
            Ctl::Pop { model, cur, .. } => {
                let open = self.menu.as_ref().is_some_and(|m| m.id == id);
                let over = self.hovered(id) || open;
                let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(None, 0.0, 0.0));
                a.hover.go(e.now, over as u8 as f32, 160.0, Curve::Linear);
                fill(pm, x, y, w, h, 6.0, faded(l.hover, a.hover.at(e.now)), t);
                say(pm, f, model.get(*cur).map_or("", |s| s), 13.0, false, [x + w - 22.0 - (w - 30.0), y, w - 30.0, h], 2, l.text, t);
                let c = o.pre_translate(w - 15.0, 7.0);
                stroke(pm, &[1.0, 4.2, 4.0, 1.2, 7.0, 4.2], 1.4, l.text2, c);
                stroke(pm, &[1.0, 7.8, 4.0, 10.8, 7.0, 7.8], 1.4, l.text2, c);
            }
            Ctl::Field { pad, text, hint, .. } => {
                framed(pm, [x, y, w, h], 6.0, l.ctrl, l.card_border, t);
                self.entry(pm, e, id, text, hint, [x + pad, y, w - 2.0 * pad, h], 12.0, t);
            }
            Ctl::Find(_, text) => {
                let on = self.typing.as_ref().is_some_and(|t| t.id == id);
                framed(pm, [x, y, w, h], 10.0, l.ctrl, if on { l.accent } else { l.card_border }, t);
                free(pm, f, "⌕", 19.0, false, x + 12.0, y, h, l.text3, t);
                self.entry(pm, e, id, text, &if on { String::new() } else { tr("Search wallpapers") }, [x + 38.0, y, w - 72.0, h], 12.0, t);
                if !self.text_of(id, c).is_empty() { say(pm, f, "×", 18.0, false, [x + w - 30.0, y, 22.0, h], 1, l.text2, t); }
            }
            Ctl::Dot { d, c, line, ring, .. } => {
                if let Some(r) = ring { border(pm, x, y, 26.0, 26.0, 13.0, 2.0, *r, t); }
                let i = (w - d) / 2.0;
                fill(pm, x + i, y + i, *d, *d, d / 2.0, *c, t);
                if line.0 > 0.0 { border(pm, x + i, y + i, *d, *d, d / 2.0, line.0, line.1, t); }
            }
            Ctl::Theme { dark, split, sel, label, .. } => {
                small_desk(pm, *dark && !split, o);
                if *split { if let Some(mut s) = window(o, [42.0, 0.0, 42.0, 56.0]) { let q = s.t; small_desk(&mut s.pm, true, q); s.put(pm, 1.0); } }
                border(pm, x, y, 84.0, 56.0, 8.0, if *sel { 3.0 } else { 1.0 }, if *sel { l.accent } else { l.sep }, t);
                say(pm, f, label, 12.0, false, [x - 20.0, y + 60.0, 124.0, tall(f, 12.0, false, 1)], 1, l.text, t);
            }
            Ctl::Clock { n, sel, .. } => {
                let p = &panes::PRESETS[*n];
                let col = |r: u8, g: u8, b: u8| Color::from_rgba8(r, g, b, 255);
                wash(pm, [x, y, 92.0, 92.0], 14.0, &[(0.0, col(0x8C, 0x7A, 0x6B)), (1.0, col(0x3E, 0x35, 0x30))], t);
                let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(None, *sel as u8 as f32 * 3.0, 0.0));
                a.l.go(e.now, *sel as u8 as f32 * 3.0, 160.0, Curve::Linear);
                let b = a.l.at(e.now);
                if b > 0.05 { border(pm, x, y, 92.0, 92.0, 14.0, b, l.accent, t); }
                let ln = f.line("9:41", 30.0, p.7 >= 600.0, 0.0);
                let (tx, ty) = (x + (92.0 - ln.width) / 2.0, y + (92.0 - ln.height.ceil()) / 2.0 + ln.ascent);
                if p.8 { f.draw_thick(pm, &ln, tx, ty, rgba(1.0, 1.0, 1.0, 0.22), t, 1.6); }
                f.draw(pm, &ln, tx, ty, rgba(1.0, 1.0, 1.0, if p.8 { 0.22 } else { 0.78 }), t);
                say(pm, f, &tr(p.6), 12.0, *sel, [x, y + 98.0, 92.0, tall(f, 12.0, false, 1)], 1, if *sel { l.accent } else { l.text }, t);
            }
            Ctl::Text(s, c, px) => free(pm, f, s, *px, false, x, y, h, *c, t),
            Ctl::Charge(v, c) => { fill(pm, x, y, w, h, 5.0, l.track, t); fill(pm, x, y, (w * v).max(10.0), h, 5.0, *c, t); }
            Ctl::Glyph(k) => glyph::draw(pm, o, 18.0, k, 1.0, false, l.text),
            Ctl::Link(s, _) => {
                free(pm, f, s, 12.0, false, x, y, h, l.accent, t);
                if self.hovered(id) { fill(pm, x, y + h - 2.0, w, 1.0, 0.0, l.accent, t); }
            }
            Ctl::Care => {
                let p = self.pushed(id);
                let a = self.anims.entry(id.into()).or_insert_with(|| Anim::new(None, 1.0, 0.0));
                a.l.go(e.now, if p { 0.96 } else { 1.0 }, 180.0, Curve::OutQuint);
                let q = about(t, [x, y, w, h], a.l.at(e.now));
                fill(pm, x, y, w, h, 16.0, if p { darker(l.accent, 1.15) } else { l.accent }, q);
                say(pm, f, &tr("Add AppleCare+"), 13.0, true, [x, y, w, h], 1, Color::WHITE, q);
            }
            Ctl::Tile { file, cur, .. } => {
                let q = if self.pushed(id) { about(t, [x, y, w, h], 0.98) } else { t };
                fill(pm, x, y, w, h, 9.0, l.ctrl, q);
                let src = Src::File(if file.video { file.thumb.clone() } else { file.path.clone() });
                self.image(pm, &src, [x, y, w, h], 9.0, t, 1.0);
                let over = self.hovered(id);
                if over && file.video && !file.preview.is_empty() {
                    if self.movie.as_ref().is_none_or(|m| m.path != file.preview) { self.movie = Preview::open(&file.preview); }
                    if let Some(m) = &mut self.movie {
                        m.step(((w * t.sx).round() as u32, (h * t.sy).round() as u32, 9.0 * t.sx), e.now);
                        if let Some(p) = &m.pic { blit(pm, p, ((t.tx + x * t.sx).round() as i32, (t.ty + y * t.sy).round() as i32), 1.0); }
                    }
                }
                if file.video {
                    let s = tr("▶  Animated");
                    let bw = f.line(&s, 9.0, true, 0.0).width + 12.0;
                    fill(pm, x + 6.0, y + 6.0, bw, 18.0, 9.0, rgba(0.0, 0.0, 0.0, 0.5), q);
                    say(pm, f, &s, 9.0, true, [x + 6.0, y + 6.0, bw, 18.0], 1, Color::WHITE, q);
                }
                if *cur { border(pm, x - 3.0, y - 3.0, w + 6.0, h + 6.0, 12.0, 2.5, l.accent, q); } else { border(pm, x, y, w, h, 9.0, 1.0, l.card_border, q); }
                if file.fav || over {
                    let on = matches!(&self.over, Some(Spot::Ctl(n, 2)) if n == id);
                    let r = [x + w - 33.0, y + 7.0, 26.0, 26.0];
                    fill(pm, r[0], r[1], 26.0, 26.0, 13.0, rgba(0.0, 0.0, 0.0, if on { 0.72 } else { 0.52 }), q);
                    say(pm, f, if file.fav { "★" } else { "☆" }, 16.0, false, r, 1, if file.fav { Color::from_rgba8(0xFF, 0xD6, 0x0A, 255) } else { Color::WHITE }, q);
                }
            }
        }
    }

    /// `t`: from design units to pixels
    pub fn draw(&mut self, pm: &mut Pixmap, m: &Model, f: &Fonts, t: Transform, now: Instant) {
        let l = Look::new(m.set.dark, m.set.accent);
        let pal = Pal { fg: l.text, accent: l.accent, ..super::panel::palette(&m.set, l.dark) };
        let e = Env { m, f, l, now, glass: !m.gaming(), pal };
        let (w, _) = self.size;
        let laid = [self.size.0, self.size.1, t.sx];
        self.still &= self.laid == laid;
        self.laid = laid;
        // a picture of the page as it is can be moved around
        let calm = self.still && self.down.is_none() && self.typing.is_none() && self.fade.done(now) && self.grid.done(now) && self.movie.is_none() && !self.anims.values().any(|a| a.moving(now));
        if !calm {
            self.whole = None;
            // the wallpapers' place may have been reset
            if (self.local.grid - self.grid.at(now)).abs() > 0.5 && self.grid.done(now) { self.grid = Ease::still(self.local.grid); }
            self.local.grid = self.grid.at(now);
            let mut p = Page::new(f, &e.l, &self.vals, m, &self.local, w - PX - 1.0 - 44.0);
            p.build(PANES[self.cur].id);
            (self.height, self.over_grid) = (p.height(), p.over);
            let items = std::mem::take(&mut p.items);
            self.items = items;
        }
        self.still = true;
        self.grid.go(now, self.grid.goal().min(self.over_grid), 0.0, Curve::Linear);
        if self.scroll.goal() > self.range() { self.scroll = Ease::still(self.range()); }
        if self.nav.goal() > self.nav_range() { self.nav = Ease::still(self.nav_range()); }
        if self.scrolled.is_some_and(|s| now.duration_since(s) >= ms(160)) && self.scroll.done(now) { self.scrolled = None; }
        self.bar.go(now, self.scrolled.is_some() as u8 as f32, 300.0, Curve::Linear);

        self.frame(pm, &e, t);
        let (vw, vh) = self.view();
        let top = self.scroll.at(now);
        let items = std::mem::take(&mut self.items);
        let high = self.height + 88.0;
        if calm && self.whole.is_none() && !self.scroll.done(now) && high > vh && high * t.sy < 6000.0 {
            // with its ground, so that it only has to be copied
            if let Some(mut s) = window(t, [PX, 1.0, vw - 11.0, high]) {
                s.pm.fill(e.l.content);
                let q = s.t.pre_translate(PX + 22.0, PY);
                self.rows(&mut s.pm, &e, &items, 0.0, (0.0, high), q);
                self.whole = s.pm.finish();
            }
        }
        if let Some(p) = &self.whole {
            let row = |y: f32| (t.ty + y * t.sy).round() as usize;
            let (w, first) = (p.width() as usize * 4, row(1.0));
            let (x, from) = ((t.tx + PX * t.sx).round() as usize * 4, (top * t.sy).round() as usize);
            let to = pm.width() as usize * 4;
            // the smooth edge at the top and the rounded corner at the bottom are drawn over what is there
            for y in row(4.0)..row(1.0 + vh - 11.0).min((p.height() as usize + first).saturating_sub(from)) {
                pm.data_mut()[y * to + x..][..w].copy_from_slice(&p.data()[(from + y - first) * w..][..w]);
            }
            for r in [[PX, 1.0, vw, 3.0], [PX, 1.0 + vh - 11.0, vw, 11.0]] {
                let Some(mut s) = window(t, r) else { continue };
                let q = s.t.pre_translate(PX + 22.0, PY - top);
                self.rows(&mut s.pm, &e, &items, top, (r[1], r[1] + r[3]), q);
                s.put(pm, 1.0);
            }
        } else if let Some(mut s) = window(t, [PX, 1.0, vw, vh]) {
            let q = s.t.pre_translate(PX + 22.0, PY - top);
            self.rows(&mut s.pm, &e, &items, top, (0.0, vh), q);
            // the original means to dissolve it under the toolbar, but its mask lets everything through
            s.put(pm, self.fade.at(now));
        }
        self.items = items;
        if !self.hovering_movie() { self.movie = None; }
        let (all, bar) = (self.height + 88.0, self.bar.at(now));
        if all > vh + 1.0 && bar > 0.0 { fill(pm, w - 8.0, 52.0 + top / all * (vh - 52.0), 4.0, (vh / all * (vh - 52.0)).max(28.0), 2.0, faded(e.l.text3, bar), t); }
        self.toolbar(pm, &e, t);
        // where the page may have covered it
        self.edges(pm, &e, t);
        if m.prefs.update.dialog { self.ask(pm, &e, t); }
        self.popup(pm, &e, t);
    }
    fn edges(&self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let (w, h) = self.size;
        border(pm, 0.0, 0.0, w, h, 12.0, 1.0, rgba(1.0, 1.0, 1.0, 0.5), t);
        border(pm, 1.0, 1.0, w - 2.0, h - 2.0, 11.0, 1.0, rgba(1.0, 1.0, 1.0, if e.l.dark { 0.14 } else { 0.65 }), t);
    }
    /// the ground and the sidebar: they seldom change
    fn frame(&mut self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let (w, h) = self.size;
        let over = self.over.as_ref().filter(|o| matches!(o, Spot::Close | Spot::Mini | Spot::Full | Spot::Account | Spot::Nav(_)));
        let blink = self.searching && self.caret_on(e.now);
        let key = format!("{:?}", (over, self.cur, self.active, &self.query.text, self.query.cur, self.query.range(), (self.searching, blink), self.nav.at(e.now), (w, h, t.sx, t.tx, t.ty), (e.l.dark, e.m.set.accent), (&e.m.prefs.user, e.m.prefs.face, e.m.prefs.pics), (&e.m.set.font, &e.m.set.language)));
        if self.side.as_ref().is_none_or(|s| s.0 != key || (s.1.width(), s.1.height()) != (pm.width(), pm.height())) {
            let Some(mut p) = Pixmap::new(pm.width(), pm.height()) else { return };
            // the sidebar lets what is behind the window through
            if let Some(mut s) = window(t, [1.0, 1.0, SIDE, h - 2.0]) { let q = s.t; fill(&mut s.pm, 1.0, 1.0, SIDE + 30.0, h - 2.0, 11.0, e.l.side, q); s.put(&mut p, 1.0); }
            fill(&mut p, PX - 1.0, 1.0, w - PX, h - 2.0, 11.0, e.l.content, t);
            fill(&mut p, PX - 1.0, 1.0, 12.0, h - 2.0, 0.0, e.l.content, t);
            self.sidebar(&mut p, e, t);
            self.side = Some((key, p));
        }
        if let Some((_, p)) = &self.side { pm.data_mut().copy_from_slice(p.data()); }
    }
    fn rows(&mut self, pm: &mut Pixmap, e: &Env, items: &[Item], top: f32, seen: (f32, f32), q: Transform) {
        for i in items {
            let [_, y, _, ih] = i.r;
            if PY + y + ih - top < seen.0 - 10.0 || PY + y - top > seen.1 + 10.0 { continue; }
            if let Some(mut c) = i.clip.and_then(|c| window(q, c)) { let q = c.t; self.item(&mut c.pm, e, i, q); c.put(pm, 1.0); } else { self.item(pm, e, i, q); }
        }
    }
    fn hovering_movie(&self) -> bool { matches!(&self.over, Some(Spot::Ctl(id, _)) if matches!(self.ctl_of(id), Some((_, Ctl::Tile { file, .. })) if file.video)) }
    fn item(&mut self, pm: &mut Pixmap, e: &Env, i: &Item, t: Transform) {
        if i.a < 1.0 {
            // as a whole
            if let Some(mut s) = Sub::new(t, i.r, 6.0) { let q = s.t; self.item(&mut s.pm, e, &Item { a: 1.0, ..i.clone() }, q); s.put(pm, i.a); }
            return;
        }
        let [x, y, w, h] = i.r;
        match &i.p {
            Paint::Rect(r, c, line) => match line {
                Some((lw, lc)) if *lw == 1.0 && w > 2.0 && h > 2.0 => framed(pm, i.r, *r, *c, *lc, t),
                Some((lw, lc)) => { fill(pm, x, y, w, h, *r, *c, t); border(pm, x, y, w, h, *r, *lw, *lc, t); }
                None => fill(pm, x, y, w, h, *r, *c, t),
            },
            Paint::Fade(r, st) => wash(pm, i.r, *r, st, t),
            Paint::Text(l, px, bold, align, c) => {
                let lh = tall(e.f, *px, *bold, 1);
                for (n, s) in l.iter().enumerate() {
                    let mut ln = e.f.line(s, *px, *bold, 0.0);
                    // a text that is cut off runs on: its last line gets the …
                    if n + 1 == l.len() && *align == 0 && ln.width > w + 1.0 { ln = e.f.fit(s, *px, *bold, w); }
                    let dx = match align { 0 => 0.0, 1 => (w - ln.width) / 2.0, _ => w - ln.width };
                    e.f.draw(pm, &ln, x + dx, y + n as f32 * lh + ln.ascent, *c, t);
                }
            }
            Paint::Pic(src, r) => {
                // the small Dock shows its icons tinted
                if matches!(src, Src::Icon(_)) && *r > 0.0 { return self.tinted(pm, src, i.r, t); }
                self.image(pm, src, i.r, *r, t, 1.0);
            }
            Paint::Ctl(id, c) => self.control(pm, e, id, c, i.r, t),
        }
    }
    fn tinted(&self, pm: &mut Pixmap, src: &Src, [x, y, w, _]: [f32; 4], t: Transform) {
        let n = (w * t.sx).round().max(1.0) as u32;
        let Some(p) = art((src.clone(), n, n, 0), self.shared.as_ref()) else { return };
        let d = &self.vals.dock;
        let c = super::model::rgb(d["iconTintColor"].as_str().unwrap_or("#0a84ff")).unwrap_or([0.04, 0.52, 1.0]);
        let s = d["iconTintStrength"].as_f64().unwrap_or(1.0) as f32;
        let mut o = (*p).clone();
        for p in o.data_mut().chunks_exact_mut(4) {
            let a = p[3] as f32 / 255.0;
            let v = [p[0], p[1], p[2]].map(|v| v as f32 / 255.0);
            let g = (v[0] * 0.299 + v[1] * 0.587 + v[2] * 0.114 + 0.14 * s * a).min(a);
            for i in 0..3 { p[i] = ((v[i] * (1.0 - s) + g * c[i] * s).min(a) * 255.0).round() as u8; }
        }
        blit(pm, &o, ((t.tx + x * t.sx).round() as i32, (t.ty + y * t.sy).round() as i32), 1.0);
    }
    fn toolbar(&mut self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let (l, f) = (&e.l, e.f);
        let base = if l.dark { [0.235, 0.235, 0.251] } else { [0.984, 0.984, 0.992] };
        let r = [PX + 8.0, 8.0, 66.0, 36.0];
        if e.glass {
            let set = &e.m.set;
            let bd = Backdrop { x: 0.0, y: 0.0, w: 106, h: 76, px: vec![base; 106 * 76], k: 1.0, id: super::glass::fresh(), todo: None, ready: Default::default() };
            let s = Slab { w: 66.0, h: 36.0, x: 20.0, y: 20.0, radius: 18.0, thickness: 14.0, strength: set.glass_liquid * 0.6, tint: set.glass_opacity, rim: set.glass_rim * 0.25, grain: set.glass_grain, shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark: l.dark, split: 1.3, dock: false };
            super::osd::painted(pm, &s, &bd, t.pre_translate(r[0], r[1]));
        } else { fill(pm, r[0], r[1], 66.0, 36.0, 18.0, if l.dark { rgba(0.10, 0.10, 0.11, e.m.set.glass_opacity) } else { rgba(1.0, 1.0, 1.0, e.m.set.glass_opacity * 0.55) }, t); }
        corner_border(pm, r, 18.0, self.border, l.dark, t);
        for (n, (s, ok, spot)) in [("‹", !self.back.is_empty(), Spot::Back), ("›", !self.fwd.is_empty(), Spot::Forward)].into_iter().enumerate() {
            let b = [PX + 14.0 + 28.0 * n as f32, 12.0, 26.0, 28.0];
            let a = self.anims.entry(s.into()).or_insert_with(|| Anim::new(None, 1.0, 0.0));
            a.hover.go(e.now, (ok && self.over.as_ref() == Some(&spot)) as u8 as f32, 200.0, Curve::OutCubic);
            a.l.go(e.now, if ok && self.down.as_ref().is_some_and(|d| d.spot == spot) { 0.86 } else { 1.0 }, 230.0, Curve::OutBack(3.2));
            fill(pm, b[0], b[1], 26.0, 28.0, 13.0, rgba(1.0, 1.0, 1.0, if l.dark { 0.07 } else { 0.5 } * a.hover.at(e.now)), t);
            let q = about(t, [b[0], b[1] - 2.0, b[2], b[3]], a.l.at(e.now));
            say(pm, f, s, 28.0, false, [b[0], b[1] - 2.0, b[2], b[3]], 1, if ok { l.text } else { faded(l.text3, 0.5) }, q);
        }
        say(pm, f, &tr(PANES[self.cur].name), 15.0, true, [PX + 90.0, 0.0, (self.size.0 - PX - 100.0).max(0.0), 52.0], 0, l.text, t);
    }
    fn sidebar(&mut self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let (l, f, h) = (&e.l, e.f, self.size.1);
        fill(pm, SIDE, 1.0, 1.0, h - 2.0, 0.0, l.sep, t);
        let t = t.pre_translate(1.0, 1.0);
        // traffic lights
        let near = matches!(self.over, Some(Spot::Close | Spot::Mini | Spot::Full));
        for (i, (c, on)) in [([0xFFu8, 0x5F, 0x57], true), ([0xFE, 0xBC, 0x2E], false), ([0x28, 0xC8, 0x40], true)].into_iter().enumerate() {
            let q = t.pre_translate(17.0, 14.0).pre_scale(0.93, 0.93).pre_translate(22.0 * i as f32, 0.0);
            let lit = on && (self.active || near);
            let c = if lit { Color::from_rgba8(c[0], c[1], c[2], 255) } else { l.light_off };
            fill(pm, 0.0, 0.0, 14.0, 14.0, 7.0, c, q);
            if lit { border(pm, 0.0, 0.0, 14.0, 14.0, 7.0, 1.0, darker(c, if l.dark { 1.12 } else { 1.22 }), q); }
            let ink = rgba(0.0, 0.0, 0.0, 0.58);
            if near && i == 0 { stroke(pm, &[4.9, 4.9, 9.1, 9.1], 1.1, ink, q); stroke(pm, &[9.1, 4.9, 4.9, 9.1], 1.1, ink, q); }
            if near && i == 2 { shape(pm, &[6.0, 4.0, 10.0, 4.0, 10.0, 8.0], ink, q); shape(pm, &[8.0, 10.0, 4.0, 10.0, 4.0, 6.0], ink, q); }
        }
        // search
        let (sw, erase) = (SIDE - 24.0, !self.query.text.is_empty());
        fill(pm, 12.0, 50.0, sw, 28.0, 7.0, l.field, t);
        if self.searching && self.active { border(pm, 10.0, 48.0, sw + 4.0, 32.0, 9.0, 3.0, faded(l.accent, 0.5), t); }
        border(pm, 21.0, 57.0, 9.0, 9.0, 4.5, 2.0, l.text3, t);
        let q = t.pre_translate(29.0, 66.8).pre_concat(Transform::from_rotate(45.0));
        fill(pm, 0.0, -0.8, 5.0, 1.6, 0.8, l.text3, q);
        if erase {
            self.query.draw(pm, f, (42.0, 50.0, sw - 54.0, 28.0), 13.0, &e.pal, self.searching && self.caret_on(e.now), t);
            fill(pm, 12.0 + sw - 21.0, 57.0, 14.0, 14.0, 7.0, l.text3, t);
            say(pm, f, "×", 12.0, true, [12.0 + sw - 23.0, 56.5, 18.0, 14.0], 1, l.sidebar, t);
        } else {
            free(pm, f, &tr("Search"), 13.0, false, 42.0, 50.0, 28.0, l.text3, t);
            if self.searching && self.caret_on(e.now) { fill(pm, 42.0, 56.0, 1.0, 16.0, 0.0, l.text, t); }
        }
        // account
        if !erase {
            let on = self.cur == USERS;
            let c = if on { sel(self.active, l) } else if self.over == Some(Spot::Account) { l.hover } else { Color::TRANSPARENT };
            fill(pm, 10.0, 90.0, SIDE - 20.0, 52.0, 10.0, c, t);
            fill(pm, 16.0, 97.0, 38.0, 38.0, 19.0, l.ctrl, t);
            self.image(pm, &Src::File(panes::face(e.m.prefs.face)), [16.0, 97.0, 38.0, 38.0], 19.0, t, 1.0);
            let white = on && self.active;
            let (a, b) = (tall(f, 13.0, true, 1), tall(f, 11.0, false, 1));
            let y = 90.0 + (52.0 - a - b) / 2.0;
            say(pm, f, &e.m.prefs.user, 13.0, true, [62.0, y, SIDE - 76.0, a], 0, if white { Color::WHITE } else { l.text }, t);
            say(pm, f, &tr("Local Account"), 11.0, false, [62.0, y + a, SIDE - 76.0, b], 0, if white { rgba(1.0, 1.0, 1.0, 0.8) } else { l.text2 }, t);
        }
        // pages
        let top = self.nav_top();
        let vh = h - 2.0 - top - 8.0;
        let (rows, _) = self.nav_rows();
        if rows.is_empty() { say(pm, f, &tr("No Results"), 12.0, false, [10.0, top + 14.0, SIDE - 20.0, tall(f, 12.0, false, 1)], 1, l.text2, t); }
        let off = self.nav.at(e.now);
        let Some(mut s) = window(t, [10.0, top, SIDE - 20.0, vh]) else { return };
        let q = s.t.pre_translate(10.0, top - off);
        for (i, y) in rows {
            if y + 34.0 < off || y > off + vh { continue; }
            let (p, on) = (&PANES[i], self.cur == i);
            let c = if on { sel(self.active, l) } else if self.over == Some(Spot::Nav(i)) { l.hover } else { Color::TRANSPARENT };
            fill(&mut s.pm, 0.0, y, SIDE - 20.0, 34.0, 8.0, c, q);
            badge(&mut s.pm, f, p, q.pre_translate(8.0, y + 5.0));
            say(&mut s.pm, f, &tr(p.name), 14.0, false, [42.0, y, SIDE - 68.0, 34.0], 0, if on && self.active { Color::WHITE } else { l.text }, q);
        }
        s.put(pm, 1.0);
    }
    fn ask(&mut self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let (l, f, (w, h)) = (&e.l, e.f, self.size);
        fill(pm, 0.0, 0.0, w, h, 12.0, rgba(0.0, 0.0, 0.0, if l.dark { 0.45 } else { 0.25 }), t);
        let r = self.dialog();
        framed(pm, r, 14.0, l.content, l.button_border, t);
        say(pm, f, &format!("{}{}", tr("New update "), e.m.prefs.update.version), 17.0, true, [r[0], r[1] + 28.0, 300.0, tall(f, 17.0, true, 1)], 1, l.text, t);
        for (n, s) in panes::lines(f, &tr("A new version of MacShell is available."), 13.0, false, 260.0, 4).iter().enumerate() {
            let lh = tall(f, 13.0, false, 1);
            say(pm, f, s, 13.0, false, [r[0] + 20.0, r[1] + 62.0 + n as f32 * lh, 260.0, lh], 1, l.text2, t);
        }
        for (n, (b, s)) in self.answers(f).into_iter().zip(["Update", "Close"]).enumerate() {
            let held = self.down.as_ref().is_some_and(|d| d.spot == Spot::Say(n)) && self.over == Some(Spot::Say(n));
            framed(pm, b, 6.0, if held { l.pressed } else { l.button }, l.button_border, t);
            say(pm, f, &tr(s), 13.0, false, b, 1, l.text, t);
        }
    }
    fn popup(&mut self, pm: &mut Pixmap, e: &Env, t: Transform) {
        let Some(m) = &self.menu else { return };
        let (l, f, r) = (&e.l, e.f, m.r);
        let Some(mut s) = Sub::new(t, r, 34.0) else { return };
        let q = about(s.t, r, m.size.at(e.now));
        soft_shadow(&mut s.pm, r, 10.0, 22.0, 6.0, 0.35, q);
        let g = |d: f32, w: f32| if l.dark { rgba(1.0, 1.0, 1.0, d) } else { rgba(0.0, 0.0, 0.0, w) };
        framed(&mut s.pm, r, 10.0, if l.dark { rgba(0.16, 0.16, 0.18, 0.985) } else { rgba(0.98, 0.98, 0.99, 0.99) }, g(0.13, 0.10), q);
        let inner = [r[0] + 6.0, r[1] + 6.0, r[2] - 12.0, r[3] - 12.0];
        if let Some(mut c) = window(q, inner) {
            let q = c.t.pre_translate(inner[0], inner[1] - m.scroll);
            for (n, s) in m.model.iter().enumerate() {
                let y = n as f32 * 26.0;
                if y + 26.0 < m.scroll || y > m.scroll + inner[3] { continue; }
                let on = self.over == Some(Spot::Row(n));
                if on { fill(&mut c.pm, 0.0, y, inner[2], 26.0, 6.0, l.accent, q); }
                let ink = if on { Color::WHITE } else { l.text };
                if n == m.cur { free(&mut c.pm, f, "✓", 12.0, true, 8.0, y, 26.0, ink, q); }
                say(&mut c.pm, f, s, 13.0, false, [26.0, y, inner[2] - 34.0, 26.0], 0, ink, q);
            }
            c.put(&mut s.pm, 1.0);
        }
        let a = m.open.at(e.now);
        s.put(pm, a);
    }
}
fn glyph_green() -> Color { Color::from_rgba8(0x30, 0xD1, 0x58, 255) }
/// RectangularShadow
pub fn soft_shadow(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, blur: f32, dy: f32, a: f32, t: Transform) {
    // a stack of outlines, each a little larger and fainter
    let n = 22;
    let mut had = 0.0;
    for i in 0..n {
        let d = blur * (1.0 - 2.0 * (i as f32 + 0.5) / n as f32) * 0.9;
        let u = 0.5 - 0.5 * (d / blur * 1.1).clamp(-1.0, 1.0);
        let goal = a * u * u * (3.0 - 2.0 * u);
        let step = ((goal - had) / (1.0 - had)).max(0.0);
        had = goal;
        fill(pm, x - d, y - d + dy, w + 2.0 * d, h + 2.0 * d, (r + d).max(1.0), rgba(0.0, 0.0, 0.0, step), t);
    }
}
/// the miniature desktop of an appearance
fn small_desk(pm: &mut Pixmap, dark: bool, t: Transform) {
    let c = |d: u32, l: u32| { let v = if dark { d } else { l }; Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, v as u8, 255) };
    fill(pm, 0.0, 0.0, 84.0, 56.0, 8.0, c(0x141416, 0xD9DDE6), t);
    fill(pm, 14.0, 9.0, 56.0, 32.0, 4.0, c(0x2C2C2E, 0xFFFFFF), t);
    fill(pm, 14.0, 9.0, 15.0, 32.0, 4.0, c(0x3A3A3C, 0xE9E9EE), t);
    fill(pm, 34.0, 16.0, 28.0, 3.0, 1.5, c(0x5A5A5E, 0xC8C8CE), t);
    fill(pm, 34.0, 23.0, 20.0, 3.0, 1.5, c(0x48484A, 0xDADADF), t);
    fill(pm, 34.0, 30.0, 24.0, 3.0, 1.5, c(0x48484A, 0xDADADF), t);
    fill(pm, 26.0, 46.0, 32.0, 6.0, 3.0, rgba(1.0, 1.0, 1.0, if dark { 0.28 } else { 0.75 }), t);
}
/// a page's sign in the sidebar
fn badge(pm: &mut Pixmap, f: &Fonts, p: &panes::Pane, t: Transform) {
    let [a, b] = p.c.map(|c| super::model::rgb(c).map_or(Color::BLACK, |c| rgba(c[0], c[1], c[2], 1.0)));
    wash(pm, [0.0, 0.0, 24.0, 24.0], 6.0, &[(0.0, a), (1.0, b)], t);
    border(pm, 0.0, 0.0, 24.0, 24.0, 6.0, 1.0, rgba(0.0, 0.0, 0.0, 0.14), t);
    let (t, w) = (t.pre_translate(4.0, 4.0), Color::WHITE);
    let Some(kind) = p.glyph.strip_prefix('+') else { return glyph::draw(pm, t, 16.0, p.glyph, if p.glyph == "speaker" { 2.0 } else { 1.0 }, false, w) };
    let mut r = |x: f32, y: f32, w: f32, h: f32, r: f32, c: Color| fill(pm, x, y, w, h, r, c, t);
    match kind {
        "dock" => { r(1.0, 11.0, 14.0, 4.0, 2.0, w); for x in [2.0, 6.3, 10.6] { r(x, 4.5, 3.4, 3.4, 1.0, w); } }
        "appearance" => {
            border(pm, 1.5, 1.5, 13.0, 13.0, 6.5, 2.0, w, t);
            if let Some(mut s) = window(t, [8.0, 1.5, 6.5, 13.0]) { let q = s.t; fill(&mut s.pm, 1.5, 1.5, 13.0, 13.0, 6.5, w, q); s.put(pm, 1.0); }
        }
        "behavior" => {
            r(1.0, 2.0, 14.0, 5.5, 2.75, w);
            r(10.2, 3.2, 3.1, 3.1, 1.55, b);
            r(2.7, 10.7, 3.1, 3.1, 1.55, w);
            border(pm, 1.0, 9.5, 14.0, 5.5, 2.75, 1.0, w, t);
        }
        "widgets" | "apps" => {
            for (x, y) in [(1.5, 1.5), (8.9, 1.5), (1.5, 8.9)] { r(x, y, 5.6, 5.6, 1.6, w); }
            if kind == "apps" { r(8.9, 8.9, 5.6, 5.6, 1.6, w); } else { border(pm, 8.9, 8.9, 5.6, 5.6, 1.6, 1.2, w, t); }
        }
        "menubar" => { r(1.0, 2.0, 14.0, 4.5, 1.5, w); r(2.5, 3.4, 4.0, 1.6, 0.8, b); border(pm, 1.0, 8.5, 14.0, 6.5, 2.0, 1.0, w, t); }
        "wallpaper" => {
            r(9.5, 4.6, 2.8, 2.8, 1.4, w);
            border(pm, 1.0, 2.5, 14.0, 11.0, 2.0, 1.5, w, t);
            shape(pm, &[2.5, 12.5, 6.2, 7.6, 9.2, 11.0, 10.8, 9.4, 13.5, 12.5], w, t);
        }
        _ => { border(pm, 1.0, 1.0, 14.0, 14.0, 7.0, 2.0, w, t); say(pm, f, "i", 10.0, true, [0.0, 0.0, 16.0, 16.0], 1, w, t); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    struct T { p: Prefs, m: Model, f: Fonts, pm: Pixmap }
    impl T {
        /// without the shell's fonts there is nothing to lay out
        fn new(pane: &str) -> Option<T> {
            let f = Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell"))?;
            let mut m = Model::new();
            m.set = super::super::model::Settings::read(&json!({}));
            let mut p = Prefs::new(None);
            p.vals = Vals { bar: json!({"accent": "#ff0000", "other": 7}), dock: json!({}), wid: json!({}) };
            p.show(pane, Instant::now());
            let mut t = T { p, m, f, pm: Pixmap::new(800, 880)? };
            t.draw();
            Some(t)
        }
        /// long after every animation
        fn draw(&mut self) { self.at(5000); }
        fn at(&mut self, after: u64) {
            self.pm.fill(Color::TRANSPARENT);
            self.p.draw(&mut self.pm, &self.m, &self.f, Transform::identity(), Instant::now() + ms(after));
        }
        fn ctl(&self, want: impl Fn(&Ctl) -> bool) -> (String, [f32; 4]) {
            let i = self.p.items.iter().find(|i| matches!(&i.p, Paint::Ctl(_, c) if want(c))).expect("no such control");
            let Paint::Ctl(id, _) = &i.p else { unreachable!() };
            (id.clone(), self.p.place(i, Instant::now() + ms(5000)))
        }
        fn press(&mut self, x: f32, y: f32) { self.p.press(&self.f, &self.m.prefs, x, y); }
        fn motion(&mut self, x: f32, y: f32) { self.p.motion(&self.f, &self.m.prefs, x, y); }
        fn release(&mut self, x: f32, y: f32) -> Vec<Out> { self.p.release(&self.f, &self.m.prefs, x, y); std::mem::take(&mut self.p.out) }
        fn click(&mut self, x: f32, y: f32) -> Vec<Out> { self.press(x, y); self.release(x, y) }
        fn click_on(&mut self, r: [f32; 4]) -> Vec<Out> { self.click(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0) }
        fn carry_out(&mut self, o: &[Out]) -> Vec<(File, &'static str)> {
            let [Out::Do(d)] = o else { panic!("{o:?}") };
            self.p.carry_out(d, &self.m, Instant::now())
        }
    }
    macro_rules! page { ($p:expr) => { match T::new($p) { Some(t) => t, None => return } } }

    #[test]
    fn every_page_is_drawn_and_its_controls_are_distinct() {
        for p in PANES {
            let mut t = page!(p.id);
            assert_eq!(t.p.id(), p.id);
            let mut ids: Vec<_> = t.p.items.iter().filter_map(|i| if let Paint::Ctl(id, c) = &i.p { (!c.still()).then_some(id) } else { None }).collect();
            let n = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), n, "{}", p.id);
            assert!(t.p.items.iter().all(|i| i.r.iter().all(|v| v.is_finite())), "{}", p.id);
            // the smallest window and a very wide one
            for s in [MIN, (2400.0, 300.0)] { t.p.size = s; t.draw(); }
        }
    }
    #[test]
    fn switches_click_and_drag() {
        let mut t = page!("menubar");
        let (id, r) = t.ctl(|c| matches!(c, Ctl::Switch(..)));
        let on = |t: &T| matches!(t.p.ctl_of(&id), Some((_, Ctl::Switch(true, _))));
        let was = on(&t);
        let o = t.click_on(r);
        let keys = t.carry_out(&o);
        assert_eq!(keys.len(), 1);
        t.draw();
        assert_eq!(on(&t), !was);
        // dragged to where it already is: nothing happens
        let y = r[1] + r[3] / 2.0;
        let end = if on(&t) { 60.0 } else { -60.0 };
        t.press(r[0] + 23.0, y);
        for i in 1..=10 { t.motion(r[0] + 23.0 + end * i as f32 / 10.0, y); }
        assert_eq!(t.release(r[0] + 23.0 + end, y), []);
        // and to the other side
        t.draw();
        t.press(r[0] + 23.0, y);
        for i in 1..=10 { t.motion(r[0] + 23.0 - end * i as f32 / 10.0, y); }
        assert_eq!(t.release(r[0] + 23.0 - end, y).len(), 1);
    }
    #[test]
    fn segments_and_sliders_follow_the_pointer() {
        let mut t = page!("menubar");
        let (id, r) = t.ctl(|c| matches!(c, Ctl::Seg { .. }));
        let now = |t: &T| match t.p.ctl_of(&id) { Some((_, Ctl::Seg { cur, .. })) => cur.unwrap(), _ => panic!() };
        let y = r[1] + 14.0;
        let other = 1 - now(&t);
        let o = t.click(r[0] + r[2] * (0.25 + 0.5 * other as f32), y);
        t.carry_out(&o);
        t.draw();
        assert_eq!(now(&t), other);
        // drag it back
        let (a, b) = (r[0] + r[2] * (0.25 + 0.5 * other as f32), r[0] + r[2] * (0.75 - 0.5 * other as f32));
        t.press(a, y);
        for i in 1..=20 { t.motion(a + (b - a) * i as f32 / 20.0, y); }
        assert_eq!(t.release(b, y).len(), 1);
        let (_, r) = t.ctl(|c| matches!(c, Ctl::Slider(s) if !s.late));
        t.press(r[0] + r[2] / 2.0, r[1] + 11.0);
        assert_eq!(t.p.out.len(), 1);
        let n = t.p.out.len();
        t.motion(r[0] + r[2] * 0.9, r[1] + 300.0);
        assert!(t.p.out.len() > n, "keeps following outside");
        t.p.out.clear();
        t.release(r[0] + r[2] * 0.9, r[1] + 300.0);
        assert!(t.p.down.is_none());
    }
    #[test]
    fn a_menu_chooses_and_closes() {
        let mut t = page!("lockscreen");
        let (id, r) = t.ctl(|c| matches!(c, Ctl::Pop { .. }));
        let cur = |t: &T| match t.p.ctl_of(&id) { Some((_, Ctl::Pop { cur, .. })) => *cur, _ => panic!() };
        assert_eq!(t.click_on(r), []);
        t.draw();
        let m = t.p.menu.as_ref().unwrap();
        let (q, n) = (m.r, (cur(&t) + 1) % m.model.len());
        let o = t.click(q[0] + 40.0, q[1] + 6.0 + 26.0 * n as f32 + 13.0 - t.p.menu.as_ref().unwrap().scroll);
        t.carry_out(&o);
        t.draw();
        assert_eq!(cur(&t), n);
        // Escape closes the menu first, then the window
        t.p.menu = None;
        t.click_on(r);
        t.p.key(Key::Esc, false, false);
        assert!(t.p.out.is_empty() && t.p.menu.as_ref().unwrap().closing);
        t.p.key(Key::Esc, false, false);
        assert_eq!(t.p.out, [Out::Close]);
    }
    #[test]
    fn pages_history_and_search() {
        let mut t = page!("menubar");
        t.p.show("about", Instant::now());
        t.draw();
        t.click(PX + 27.0, 26.0);
        assert_eq!(t.p.id(), "menubar");
        t.draw();
        t.click(PX + 55.0, 26.0);
        assert_eq!(t.p.id(), "about");
        t.draw();
        t.click(100.0, 65.0);
        assert!(t.p.searching);
        t.p.type_text("batt");
        t.draw();
        let found = t.p.found();
        assert!(found.iter().any(|i| PANES[*i].id == "battery") && found.len() < PANES.len());
        let (i, y) = t.p.nav_rows().0[0];
        let top = t.p.nav_top();
        t.click(60.0, 1.0 + top + y + 17.0);
        assert_eq!(t.p.cur, i);
        // the buttons of the window
        assert_eq!(t.click(25.0, 22.0), [Out::Close]);
        t.press(1.0, 1.0);
        assert_eq!(t.p.out, [Out::Resize(5)]);
    }
    #[test]
    fn resetting_needs_two_clicks() {
        let mut t = page!("about");
        let danger = |t: &T| t.ctl(|c| matches!(c, Ctl::Button { danger: true, .. })).1;
        let r = danger(&t);
        let o = t.click_on(r);
        assert_eq!(t.carry_out(&o), []);
        assert!(t.p.local.armed.is_some());
        t.draw();
        let r = danger(&t);
        let o = t.click_on(r);
        assert!(t.carry_out(&o).len() > 40);
        assert_eq!((&t.p.vals.bar["accent"], &t.p.vals.bar["other"]), (&json!("#0a84ff"), &json!(7)));
        // too late: it has to be armed again
        t.p.local.armed = Some(Instant::now());
        t.p.tick(&t.m, Instant::now() + ms(1));
        assert!(t.p.local.armed.is_none());
    }
    #[test]
    fn scrolled_pictures_are_the_page_itself() {
        for (pane, scale) in [("menubar", 1.0), ("dock", 1.25), ("wallpaper", 1.0)] {
            let mut t = page!(pane);
            // laid out anew for another size
            let narrow = if pane == "menubar" { 640.0 } else { 700.0 };
            t.p.size = (narrow, 500.0);
            let tr = Transform::from_scale(scale, scale);
            let now = Instant::now();
            let mut a = Pixmap::new((narrow * scale) as u32, (500.0 * scale) as u32).unwrap();
            let mut b = a.clone();
            t.p.draw(&mut a, &t.m, &t.f, tr, now + ms(5000));
            // whole pixels, or the text of one is smoothed differently
            t.p.scroll = Ease::still(0.0);
            t.p.scroll.go(now + ms(5000), 80.0, 1000.0, Curve::Linear);
            let at = now + ms(5500);
            a.fill(Color::TRANSPARENT);
            t.p.draw(&mut a, &t.m, &t.f, tr, at);
            assert_eq!(t.p.whole.is_some(), t.p.range() > 0.0, "{pane}");
            (t.p.still, t.p.whole, t.p.side) = (false, None, None);
            b.fill(Color::TRANSPARENT);
            t.p.draw(&mut b, &t.m, &t.f, tr, at);
            assert_eq!(a.data().len(), b.data().len());
            let worst = a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 2, "{pane}: {worst}");
        }
    }
    #[test]
    fn only_changed_keys_reach_the_file() {
        let d = std::env::temp_dir().join(format!("macbar-rs-prefs-{}", std::process::id()));
        let f = d.join("new/settings.json");
        let v = json!({"a": 1, "b": 2});
        store(&f, &["a"], &v).unwrap();
        std::fs::write(&f, r#"{"z": [1], "a": 5, "b": 9}"#).unwrap();
        store(&f, &["a"], &v).unwrap();
        let got: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(got, json!({"z": [1], "a": 1, "b": 9}));
        std::fs::write(&f, "{\"z\": ").unwrap();
        assert!(store(&f, &["a"], &v).is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"{\"z\": ");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
