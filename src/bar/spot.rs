//! Spotlight: ports of `spot` and its panels (results, clipboard, emoji, applications) in MacBar.qml.
//! Everything is laid out in the coordinates of the unscaled 1:1 item and scaled about its centre, as there.

use super::canvas::Canvas;
use super::apps;
use super::cc::{Sub, blit, about, mix, within};
use super::field::{Field, Key, window};
use super::find::{self, Clip, ClipKind, Item, Run};
use super::glass::{Backdrop, PAD, Slab};
use super::glyph::{self, rrect};
use super::lang::tr;
use super::model::{Model, Pic, Settings};
use super::morph::Morph;
use super::panel::{Curve, Ease, Pal, border, centre, corner_border, fill, framed, menu_border, palette, rgba};
use super::sources::Behind;
use super::text::{Fonts, Line};
use resvg::tiny_skia::{Color, FillRule, FilterQuality, Mask, Pixmap, PixmapPaint, Transform};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub const W: f32 = 640.0;
const ROW: f32 = 46.0;
const LIST: f32 = 60.0;
const CLIP: f32 = 56.0;
const CELL: f32 = 50.0;
const COLS: usize = 12;
const GRID_Y: f32 = 106.0;
const EMOJI_H: f32 = 452.0;
const NAV: [(&str, &str); 5] = [("appstore", "Apps"), ("folder", "Files"), ("layers", "Actions"), ("clipboard", "Clipboard"), ("smile", "Emoji")];
const TABS: [&str; 10] = ["🕘", "😀", "🧑", "🐻", "🍔", "✈️", "⚽", "💡", "🔣", "🏳️"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Home,
    Actions,
    Apps,
    Clip,
    Emoji,
}
impl Mode {
    fn full(self) -> bool {
        matches!(self, Mode::Apps | Mode::Clip | Mode::Emoji)
    }
}
#[derive(Clone, PartialEq, Debug)]
enum Over {
    Field,
    Erase,
    Nav(usize),
    Row(usize),
    Clip(usize),
    Dots,
    Menu(usize),
    /// anywhere else while the clipboard's menu is open
    MenuOff,
    Tab(usize),
    Emoji(usize),
    More(&'static str),
    App(usize, usize),
    Bar,
}
/// what is left for the owner to do
#[derive(Clone, PartialEq, Debug)]
pub enum Out {
    Nothing,
    Close,
    /// close, then do this
    Run(Run),
    Delete(u64),
    Clear,
    AutoPaste(bool),
    LoadClips,
    Recents,
    Files(String),
}

/// a clipboard entry on its way out of the window
struct Ghost {
    clip: Clip,
    x: Ease,
    y: Ease,
    home: (f32, f32),
    zoom: Ease,
    op: Ease,
    start: Instant,
    /// let go outside: grows, fades and opens
    out: Option<bool>,
}

pub struct Spot {
    pub mode: Mode,
    pub field: Field,
    query: String,
    sel: usize,
    armed: Option<String>,
    expanded: HashSet<&'static str>,
    menu: bool,
    cat: usize,
    calm: bool,
    label: &'static str,
    /// when the pointer left the buttons
    off: Option<Instant>,
    screen: (f32, f32),
    pub ps: f32,
    pub opening: bool,

    items: Vec<Item>,
    clips: Vec<Clip>,
    emoji: Vec<usize>,
    sections: Vec<(&'static str, Vec<usize>)>,
    seen: Option<(Mode, String, usize, super::find::Finds, Settings)>,

    vis: Ease,
    scale: Ease,
    y: Ease,
    pill: Ease,
    pill_a: Ease,
    nav_a: Ease,
    row_a: Ease,
    res_a: Ease,
    res_h: Ease,
    /// last row count that wasn't 0: the card keeps it while it fades
    keep: usize,
    /// when the results appeared
    entered: Instant,
    sel_y: Ease,
    erase_a: Ease,
    panels: [(Ease, Ease); 3],
    clip_h: Ease,
    scroll: Ease,
    /// scrolled a moment ago
    awake: Option<Instant>,
    opened: Instant,
    glow: [Ease; 6],
    press: HashMap<usize, Ease>,
    on: [Ease; 5],
    hint: Morph,
    rows: HashMap<u64, Ease>,
    typed: Instant,

    over: Option<Over>,
    down: Option<(Over, (f32, f32))>,
    at: (f32, f32),
    /// grab point on the scroll bar's thumb
    grab: Option<f32>,
    ghost: Option<Ghost>,

    pub white: bool,
    border: [f32; 3],
    pub backdrop: Option<Backdrop>,
    slabs: HashMap<&'static str, (Slab, [f32; 5], Pixmap)>,
}

pub fn text(pm: &mut Pixmap, f: &Fonts, l: &Line, x: f32, y: f32, h: f32, c: Color, t: Transform) {
    f.draw(pm, l, x, y + (h - l.height.ceil()) / 2.0 + l.ascent, c, t);
}
/// the original (so its address stays taken) and its smaller copy
type Kept = (Pic, Option<Pixmap>);
pub fn picture(pm: &mut Pixmap, p: &Pic, x: f32, y: f32, d: f32, t: Transform) {
    let k = d / p.0.width().max(p.0.height()) as f32;
    let (dx, dy) = ((d - p.0.width() as f32 * k) / 2.0, (d - p.0.height() as f32 * k) / 2.0);
    // the size it will have on screen: averaging there beats sampling
    let n = (d * t.sx.abs()).round().max(1.0);
    let small = p.0.width() == p.0.height() && n < p.0.width() as f32;
    // at rest the same few sizes come back every frame
    thread_local!(static KEPT: std::cell::RefCell<HashMap<(usize, u32), Kept>> = Default::default());
    let scaled = if small { KEPT.with_borrow_mut(|c| {
        if c.len() > 400 { c.clear(); }
        c.entry((std::sync::Arc::as_ptr(&p.0) as usize, n as u32)).or_insert_with(|| (p.clone(), glyph::resize(&p.0, n as u32, n as u32))).1.clone()
    }) } else { None };
    let pp = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
    match scaled {
        Some(s) => pm.draw_pixmap(0, 0, s.as_ref(), &pp, t.pre_translate(x, y).pre_scale(d / n, d / n), None),
        None => pm.draw_pixmap(0, 0, (*p.0).as_ref(), &pp, t.pre_translate(x + dx, y + dy).pre_scale(k, k), None),
    }
}
/// contourglow.frag: a light line inside the outline, brightest near the pointer
#[allow(clippy::too_many_arguments)]
fn contour(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, at: (f32, f32), amount: f32, c: Color, t: Transform) {
    if amount < 0.005 { return; }
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let k = t.sx;
    let (x0, y0) = (t.tx + x * k, t.ty + y * k);
    let smooth = |a: f32, b: f32, v: f32| { let q = ((v - a) / (b - a)).clamp(0.0, 1.0); q * q * (3.0 - 2.0 * q) };
    let spread = 40f32.max(w.min(h) * 0.9);
    let data = pm.data_mut();
    for py in (y0 as i32 - 1).max(0)..((y0 + h * k) as i32 + 2).min(ph) {
        for px in (x0 as i32 - 1).max(0)..((x0 + w * k) as i32 + 2).min(pw) {
            let (u, v) = ((px as f32 + 0.5 - x0) / k, (py as f32 + 0.5 - y0) / k);
            let (qx, qy) = ((u - w / 2.0).abs() - w / 2.0 + r, (v - h / 2.0).abs() - h / 2.0 + r);
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            if d > 0.6 { continue; }
            let inside = 1.0 - smooth(-0.3, 0.6, d);
            let near = (-(u - at.0 + x).hypot(v - at.1 + y) / spread).exp();
            let a = ((-(-d).max(0.0)).exp() * inside * 0.95 + (d.min(0.0) / 5.0).exp() * 0.14 * inside) * (0.18 + 0.82 * near) * amount;
            let o = &mut data[((py * pw + px) * 4) as usize..][..4];
            for (i, s) in [c.red(), c.green(), c.blue(), 1.0].into_iter().enumerate() {
                o[i] = (s * a * 255.0 + o[i] as f32 * (1.0 - a)).round().min(255.0) as u8;
            }
        }
    }
}

impl Spot {
    pub fn new(mode: Mode, m: &Model, screen: (f32, f32), ps: f32) -> Spot {
        let now = Instant::now();
        let s = Ease::still(0.0);
        let mut p = Spot {
            mode: Mode::Home, field: Field::default(), query: String::new(), sel: 0, armed: None, expanded: HashSet::new(), menu: false, cat: 0,
            calm: matches!(mode, Mode::Clip | Mode::Emoji), label: "", off: None, screen, ps, opening: true,
            items: vec![], clips: vec![], emoji: vec![], sections: vec![], seen: None,
            vis: s, scale: Ease::still(1.0), y: s, pill: Ease::still(340.0), pill_a: Ease::still(1.0), nav_a: Ease::still(1.0), row_a: Ease::still(1.0), res_a: s, res_h: Ease::still(LIST + ROW + 8.0), keep: 1, entered: now,
            sel_y: s, erase_a: s, panels: [(s, Ease::still(0.96)); 3], clip_h: Ease::still(182.0), scroll: s, awake: None, opened: now, glow: [s; 6], press: HashMap::new(), on: [s; 5], hint: Morph::default(), rows: HashMap::new(), typed: now,
            over: None, down: None, at: (-1e4, -1e4), grab: None, ghost: None,
            white: m.set.dark, border: [0.541, 0.604, 0.710], backdrop: None, slabs: HashMap::new(),
        };
        p.set_mode(mode, m);
        p.scale = Ease::still(if p.calm { 0.98 } else { 0.97 });
        p
    }
    /// what is behind it is known: appear
    pub fn start(&mut self, b: Behind, set: &Settings, liquid: bool) {
        // the search field decides, not the whole picture
        self.white = if set.auto_contrast { super::sources::pick_tone(0, b.tone.0, b.tone.1, set.dark) == -1 } else { set.dark };
        self.border = super::panel::edge_colour(b.accent, set.dark);
        self.backdrop = b.shot.filter(|_| liquid).map(|mut s| { s.soften(1.0); s });
        let now = Instant::now();
        let ms = if set.reduce_motion { 0.0 } else { 220.0 };
        (self.opened, self.typed) = (now, now);
        if !self.items.is_empty() { self.entered = now; }
        self.vis.go(now, 1.0, ms, Curve::OutCubic);
        self.scale.go(now, 1.0, ms, Curve::OutCubic);
    }
    /// part of the screen it can cover, with room for the refraction
    pub fn behind_rect(&self) -> [i32; 4] {
        let [x, y, w, h] = self.bounds();
        [x as i32 - 60, y as i32 - 60, w as i32 + 120, h as i32 + 120]
    }
    pub fn close(&mut self, set: &Settings) {
        let now = Instant::now();
        let ms = if set.reduce_motion { 0.0 } else { 160.0 };
        self.opening = false;
        self.vis.go(now, 0.0, ms, Curve::InCubic);
        self.scale.go(now, 0.98, ms, Curve::InCubic);
    }
    pub fn gone(&self, now: Instant) -> bool {
        !self.opening && self.vis.done(now)
    }
    /// jump to the end of every animation
    pub fn settle(&mut self) {
        let end = |e: &mut Ease| *e = Ease::still(e.goal());
        for e in [&mut self.vis, &mut self.scale, &mut self.y, &mut self.pill, &mut self.pill_a, &mut self.nav_a, &mut self.row_a, &mut self.res_a, &mut self.res_h, &mut self.sel_y, &mut self.erase_a, &mut self.clip_h, &mut self.scroll] { end(e); }
        self.panels.iter_mut().for_each(|p| { end(&mut p.0); end(&mut p.1); });
        self.on.iter_mut().for_each(end);
        self.rows.values_mut().for_each(end);
        let ago = Instant::now().checked_sub(Duration::from_secs(5)).unwrap_or_else(Instant::now);
        (self.opened, self.entered) = (ago, ago);
    }
    pub fn set_mode(&mut self, mode: Mode, m: &Model) -> Out {
        (self.mode, self.sel, self.armed, self.menu, self.label) = (mode, 0, None, false, "");
        self.query.clear();
        self.field.set("");
        self.scroll = Ease::still(0.0);
        self.typed = Instant::now();
        if mode == Mode::Emoji { self.cat = m.set.emoji_recent.is_empty() as usize; }
        self.update(m);
        if mode == Mode::Clip { Out::LoadClips } else { Out::Nothing }
    }
    /// the text has changed
    fn edited(&mut self, m: &Model) -> Out {
        self.typed = Instant::now();
        if self.query == self.field.text { return Out::Nothing; }
        self.query = self.field.text.clone();
        (self.sel, self.armed) = (0, None);
        self.scroll = Ease::still(0.0);
        self.update(m);
        match find::file_query(&self.query).filter(|_| !self.mode.full()) {
            Some("") => Out::Recents,
            Some(q) => Out::Files(q.into()),
            None => Out::Nothing,
        }
    }
    pub fn type_text(&mut self, s: &str, m: &Model) -> Out {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if s.is_empty() { return Out::Nothing; }
        self.field.insert(&s);
        self.edited(m)
    }
    pub fn cut(&mut self, m: &Model) -> Out {
        self.field.insert("");
        self.edited(m)
    }
    fn count(&self) -> usize {
        match self.mode { Mode::Clip => self.clips.len(), Mode::Emoji => self.emoji.len(), Mode::Apps => 0, _ => self.items.len() }
    }
    /// recompute the results if anything they depend on has changed
    pub fn update(&mut self, m: &Model) {
        let key = (self.mode, self.query.clone(), self.cat, m.find.clone(), m.set.clone());
        if self.seen.as_ref() == Some(&key) { return; }
        self.seen = Some(key);
        let had = !self.items.is_empty();
        (self.items, self.clips, self.emoji, self.sections) = (vec![], vec![], vec![], vec![]);
        let q = &self.query;
        match self.mode {
            Mode::Home => self.items = find::home(q, &m.find, &m.set),
            Mode::Actions => self.items = find::actions(q),
            Mode::Clip => self.clips = find::filter(m.find.clips.as_ref().map_or(&[], |c| &c[..]), q),
            Mode::Emoji => self.emoji = find::emoji_items(find::emoji(), &m.set.emoji_recent, q, self.cat),
            Mode::Apps if q.trim().is_empty() => self.sections = apps::sections(&m.find.apps, &m.set.usage),
            Mode::Apps => {
                let r = apps::search(&m.find.apps, &m.set.usage, q);
                if !r.is_empty() { self.sections = vec![("Top Hits", r)]; }
            }
        }
        if !self.items.is_empty() {
            self.keep = self.items.len();
            if !had && self.res_a.at(Instant::now()) < 0.5 { self.entered = Instant::now(); }
        }
        let over = self.scroll_range();
        if self.scroll.goal() > over { self.scroll = Ease::still(over); }
    }

    // ── geometry ──

    fn max_rows(&self) -> usize {
        if find::file_query(&self.query).is_some() { 5 } else { 99 }
    }
    fn joined(&self) -> bool {
        !self.mode.full() && !self.items.is_empty()
    }
    fn shown(&self, s: &(&'static str, Vec<usize>)) -> usize {
        if !self.query.trim().is_empty() || self.expanded.contains(s.0) { s.1.len() } else { s.1.len().min(5) }
    }
    fn apps_col(&self) -> f32 {
        if self.sections.is_empty() { return if self.query.trim().is_empty() { 0.0 } else { 90.0 }; }
        self.sections.iter().map(|s| 49.0 + self.shown(s).div_ceil(5) as f32 * 96.0).sum()
    }
    fn clip_goal(&self) -> f32 {
        64.0 + if self.clips.is_empty() { 118.0 } else { self.clips.len().min(7) as f32 * CLIP + 14.0 }
    }
    /// height of the list's window and of its contents
    fn list(&self) -> (f32, f32) {
        match self.mode {
            Mode::Apps => ((64.0 + self.apps_col() + 14.0).min(520.0) - 70.0, self.apps_col() + 8.0),
            Mode::Clip => (self.clips.len().min(7) as f32 * CLIP, self.clips.len() as f32 * CLIP),
            Mode::Emoji => (6.0 * CELL, self.emoji.len().div_ceil(COLS) as f32 * CELL),
            _ => (self.items.len().min(self.max_rows()) as f32 * ROW, self.items.len() as f32 * ROW),
        }
    }
    fn scroll_range(&self) -> f32 {
        let (h, all) = self.list();
        (all - h).max(0.0)
    }
    fn panel_h(&self, mode: Mode, now: Instant) -> f32 {
        match mode { Mode::Apps => if self.mode == Mode::Apps { (78.0 + self.apps_col()).min(520.0) } else { 78.0 }, Mode::Clip => self.clip_h.at(now), _ => EMOJI_H }
    }
    /// height of the whole item, which it is centred and scaled by
    fn height(&self, now: Instant) -> f32 {
        if self.mode.full() { self.panel_h(self.mode, now) } else if self.res_a.at(now) > 0.0 { self.res_h.at(now) - 8.0 } else { 48.0 }
    }
    /// item → screen
    fn place(&self, now: Instant) -> Transform {
        let x = ((self.screen.0 - W) / 2.0).round();
        about(Transform::identity(), [x, self.y.at(now), W, self.height(now)], self.ps * self.scale.at(now)).pre_translate(x, self.y.at(now))
    }
    /// the part of the screen its surface covers
    pub fn bounds(&self) -> [f32; 4] {
        if self.ghost.is_some() { return [0.0, 0.0, self.screen.0, self.screen.1]; }
        let (mid, k) = (self.screen.1 * 0.4, self.ps);
        let (top, end) = (mid - 262.0 * k - 16.0, (mid + 262.0 * k).max(mid + 194.0 + 230.0 * k) + 16.0);
        let half = (W / 2.0 + 8.0) * k + 16.0;
        let (x0, y0) = ((self.screen.0 / 2.0 - half).max(0.0).floor(), top.max(0.0).floor());
        [x0, y0, (self.screen.0 / 2.0 + half).min(self.screen.0).ceil() - x0, end.min(self.screen.1).ceil() - y0]
    }
    /// bring every animation up to date with the state
    fn tick(&mut self, m: &Model, now: Instant) {
        let q = |ms: f32| if m.set.reduce_motion { 0.0 } else { ms };
        let (full, joined) = (self.mode.full(), self.joined());
        let h = match self.mode { Mode::Clip => self.clip_goal(), Mode::Home | Mode::Actions => 48.0, x => self.panel_h(x, now) };
        let y = (self.screen.1 * 0.4 - h / 2.0).round();
        if self.vis.at(now) > 0.99 { self.y.go(now, y, 150.0, Curve::OutCubic) } else { self.y = Ease::still(y) }
        let c = Curve::OutCubic;
        self.row_a.go(now, !full as u8 as f32, 150.0, c);
        self.pill.go(now, if joined { W } else { W - 300.0 }, q(200.0), c);
        self.pill_a.go(now, !joined as u8 as f32, q(160.0), c);
        self.nav_a.go(now, !joined as u8 as f32, q(140.0), c);
        self.res_a.go(now, joined as u8 as f32, q(160.0), c);
        self.res_h.go(now, LIST + self.keep.min(self.max_rows()) as f32 * ROW + 8.0, q(220.0), c);
        self.sel_y.go(now, self.sel.min(self.items.len().saturating_sub(1)) as f32 * ROW, q(120.0), c);
        self.erase_a.go(now, (!full && !self.field.text.is_empty()) as u8 as f32, q(140.0), c);
        self.clip_h.go(now, self.clip_goal(), 220.0, c);
        for (i, mode) in [Mode::Apps, Mode::Clip, Mode::Emoji].into_iter().enumerate() {
            let on = self.mode == mode;
            self.panels[i].0.go(now, on as u8 as f32, 240.0, c);
            self.panels[i].1.go(now, if on { 1.0 } else { 0.96 }, 200.0, c);
        }
        for i in 0..5 {
            let on = match i { 0 => self.mode == Mode::Apps, 1 => self.mode == Mode::Home && find::file_query(&self.query).is_some(), 2 => self.mode == Mode::Actions, 3 => self.mode == Mode::Clip, _ => self.mode == Mode::Emoji };
            self.on[i].go(now, on as u8 as f32, 320.0, c);
            self.glow[i].go(now, (self.over == Some(Over::Nav(i))) as u8 as f32, 320.0, c);
        }
        let on_pill = matches!(self.over, Some(Over::Field | Over::Erase)) && !joined && !full;
        self.glow[5].go(now, on_pill as u8 as f32, 320.0, c);
        let held = match self.down { Some((Over::Nav(i), _)) => Some(i), Some((Over::Dots, _)) => Some(9), _ => None };
        for i in (0..5).chain([9]) {
            let e = self.press.entry(i).or_insert(Ease::still(1.0));
            e.go(now, if held == Some(i) { 0.88 } else { 1.0 }, 230.0, Curve::OutBack(3.2));
        }
        if self.off.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(350)) { (self.off, self.label) = (None, ""); }
        if let Some(g) = &self.ghost { if g.out == Some(false) && g.x.done(now) { self.ghost = None; } }
    }
    pub fn moving(&self, now: Instant) -> bool {
        let run = |e: &Ease| !e.done(now);
        [&self.vis, &self.scale, &self.y, &self.pill, &self.pill_a, &self.nav_a, &self.row_a, &self.res_a, &self.res_h, &self.sel_y, &self.erase_a, &self.clip_h, &self.scroll].into_iter().any(run)
            || self.panels.iter().any(|p| run(&p.0) || run(&p.1)) || self.glow.iter().any(run) || self.on.iter().any(run) || self.press.values().any(run) || self.rows.values().any(run)
            || self.hint.moving(now) || self.ghost.is_some() || now.duration_since(self.opened) < Duration::from_millis(320)
            || (self.joined() && now.duration_since(self.entered) < Duration::from_millis(280))
            || self.awake.is_some_and(|a| (900..1320).contains(&now.duration_since(a).as_millis()))
    }
    /// something changes by then without anybody moving: the caret, the hint, the scroll bar
    pub fn next(&self, now: Instant) -> Instant {
        let e = now.duration_since(self.typed).as_millis() as u64;
        let mut t = now + Duration::from_millis(500 - e % 500);
        if let Some(o) = self.off { t = t.min(o + Duration::from_millis(350)); }
        if let Some(a) = self.awake.filter(|a| now.duration_since(*a) < Duration::from_millis(900)) { t = t.min(a + Duration::from_millis(900)); }
        t
    }

    // ── input ──

    fn inner(&self, x: f32, y: f32) -> (f32, f32) {
        let t = self.place(Instant::now());
        ((x - t.tx) / t.sx, (y - t.ty) / t.sy)
    }
    /// left end, size and window of the text field of this mode
    fn field_box(&self, f: &Fonts) -> (f32, f32, f32, f32) {
        let after = |s: &str| 20.0 + 46.0 + f.line(&tr(s), 24.0, false, 0.0).width + 14.0;
        match self.mode {
            Mode::Apps => (64.0, 24.0, 504.0, 64.0),
            Mode::Clip => { let x = after("Clipboard"); (x, 24.0, 620.0 - x - 48.0, 64.0) }
            Mode::Emoji => { let x = after("Emoji"); (x, 24.0, 620.0 - x, 64.0) }
            _ => (46.0, 17.0, self.pill.at(Instant::now()) - 90.0, 48.0),
        }
    }
    /// thumb of the results' scroll bar: top and height, if there is one
    fn thumb(&self, h: f32) -> Option<(f32, f32)> {
        let (win, all) = self.list();
        let track = h - LIST - 8.0 - LIST - 4.0 - 6.0;
        (all > win + 0.5 && !self.mode.full()).then(|| {
            let th = (win / all * track).max(18.0);
            ((self.scroll.goal() / (all - win)).clamp(0.0, 1.0) * (track - th), th)
        })
    }
    fn hit(&self, f: &Fonts, sx: f32, sy: f32) -> Option<Over> {
        let now = Instant::now();
        let (x, y) = self.inner(sx, sy);
        let scroll = self.scroll.at(now);
        let (win, _) = self.list();
        let (fx, _, fw, fh) = self.field_box(f);
        let field = within([fx, (fh - 30.0) / 2.0, fw, 30.0], x, y).then_some(Over::Field);
        match self.mode {
            Mode::Home | Mode::Actions => {
                let w = self.pill.at(now);
                if !self.field.text.is_empty() && within([w - 36.0, 13.0, 22.0, 22.0], x, y) { return Some(Over::Erase); }
                if field.is_some() { return field; }
                if !self.joined() { return (0..5).find(|i| within([w + 12.0 + *i as f32 * 60.0, 0.0, 48.0, 48.0], x, y)).map(Over::Nav); }
                if self.thumb(self.res_h.at(now)).is_some() && within([628.0, 52.0 + LIST + 4.0, 10.0, win - LIST - 10.0], x, y) { return Some(Over::Bar); }
                (within([0.0, 52.0, W, win], x, y)).then(|| ((y - 52.0 + scroll) / ROW) as usize).filter(|i| *i < self.items.len()).map(Over::Row)
            }
            Mode::Clip => {
                if self.menu {
                    let i = (y - 64.0) / 40.0;
                    return Some(if within([376.0, 64.0, 238.0, 120.0], x, y) { Over::Menu(i as usize) } else if within([0.0, 0.0, W, self.clip_h.at(now)], x, y) { Over::MenuOff } else { return None });
                }
                if within([586.0, 15.0, 34.0, 34.0], x, y) { return Some(Over::Dots); }
                if field.is_some() { return field; }
                within([8.0, 64.0, 624.0, win], x, y).then(|| ((y - 64.0 + scroll) / CLIP) as usize).filter(|i| *i < self.clips.len()).map(Over::Clip)
            }
            Mode::Emoji => {
                if field.is_some() { return field; }
                if within([20.0, 64.0, 600.0, 36.0], x, y) { return Some(Over::Tab(((x - 20.0) / 60.0) as usize)); }
                within([20.0, GRID_Y, 600.0, win], x, y).then(|| ((y - GRID_Y + scroll) / CELL) as usize * COLS + ((x - 20.0) / CELL) as usize).filter(|i| *i < self.emoji.len()).map(Over::Emoji)
            }
            Mode::Apps => {
                if within([582.0, 15.0, 34.0, 34.0], x, y) { return Some(Over::Dots); }
                if field.is_some() { return field; }
                if !within([0.0, 64.0, W, win], x, y) { return None; }
                let mut top = 64.0 - scroll;
                for (n, s) in self.sections.iter().enumerate() {
                    let k = self.shown(s);
                    let more = s.1.len() > 5 && self.query.trim().is_empty();
                    if more && within([520.0, top + 6.0, 102.0, 27.0], x, y) { return Some(Over::More(s.0)); }
                    let (cx, cy) = ((x - 24.0) / 118.4, (y - top - 39.0) / 96.0);
                    let i = cy.max(0.0) as usize * 5 + cx.max(0.0) as usize;
                    if (0.0..5.0).contains(&cx) && cy >= 0.0 && i < k { return Some(Over::App(n, i)); }
                    top += 49.0 + k.div_ceil(5) as f32 * 96.0;
                }
                None
            }
        }
    }
    /// scroll just far enough that the selected entry is visible
    fn reveal(&mut self, set: &Settings) {
        let (top, h) = match self.mode { Mode::Clip => (self.sel as f32 * CLIP, CLIP), Mode::Emoji => ((self.sel / COLS) as f32 * CELL, CELL), Mode::Apps => return, _ => (self.sel as f32 * ROW, ROW) };
        let (win, s) = (self.list().0, self.scroll.goal());
        let to = if top < s { top } else if top + h > s + win { top + h - win } else { return };
        // the panels' lists jump, the results glide
        self.scroll_to(to, if self.mode.full() || set.reduce_motion { 0.0 } else { 120.0 });
    }
    fn scroll_to(&mut self, to: f32, ms: f32) {
        let now = Instant::now();
        self.awake = Some(now);
        self.scroll.go(now, to.clamp(0.0, self.scroll_range()), ms, Curve::OutCubic);
    }
    pub fn wheel(&mut self, d: f32) {
        if self.menu { return; }
        self.scroll_to(self.scroll.goal() + d, 120.0);
    }
    pub fn key(&mut self, k: Key, ctrl: bool, shift: bool, m: &Model) -> Out {
        let n = self.count();
        let last = n.saturating_sub(1);
        self.typed = Instant::now();
        match k {
            Key::Esc => {
                if self.menu { self.menu = false } else if !self.query.is_empty() {
                    self.field.set("");
                    return self.edited(m);
                } else if self.mode != Mode::Home { return self.set_mode(Mode::Home, m) } else { return Out::Close }
            }
            Key::Left | Key::Right | Key::Up | Key::Down if self.mode == Mode::Emoji => if n > 0 {
                let s = self.sel.min(last) as i64 + match k { Key::Left => -1, Key::Right => 1, Key::Up => -(COLS as i64), _ => COLS as i64 };
                self.sel = s.clamp(0, last as i64) as usize;
                self.reveal(&m.set);
            },
            Key::Tab | Key::BackTab => if self.mode == Mode::Emoji && self.query.trim().is_empty() {
                (self.cat, self.sel) = ((self.cat + if k == Key::Tab { 1 } else { 9 }) % 10, 0);
                self.scroll = Ease::still(0.0);
                self.update(m);
            },
            Key::Up | Key::Down => if n > 0 {
                self.sel = (self.sel.min(last) + if k == Key::Down { 1 } else { n - 1 }) % n;
                self.reveal(&m.set);
            },
            Key::Delete if self.mode == Mode::Clip => if let Some(c) = self.clips.get(self.sel.min(last)) { return Out::Delete(c.id) },
            Key::Enter => return match self.mode {
                Mode::Clip => self.clips.get(self.sel.min(last)).map_or(Out::Nothing, |c| Out::Run(Run::Clip(c.id, m.set.clip_paste && !shift))),
                Mode::Apps => match self.sections.first() { Some(("Top Hits", v)) => Out::Run(Run::App(m.find.apps[v[0]].id.clone())), _ => Out::Nothing },
                Mode::Emoji => self.emoji.get(self.sel.min(last)).map_or(Out::Nothing, |i| Out::Run(Run::Emoji(find::emoji()[*i].ch.clone()))),
                _ => self.choose(self.sel.min(last)),
            },
            _ => {
                self.field.key(k, ctrl, shift);
                return self.edited(m);
            }
        }
        Out::Nothing
    }
    fn choose(&mut self, i: usize) -> Out {
        let Some(it) = self.items.get(i) else { return Out::Nothing };
        if it.confirm && self.armed.as_deref() != Some(&it.title) {
            self.armed = Some(it.title.clone());
            return Out::Nothing;
        }
        Out::Run(it.run.clone())
    }
    /// pointer at a place on screen; true = something looks different
    pub fn motion(&mut self, x: f32, y: f32, f: &Fonts) -> bool {
        let old = self.over.clone();
        self.at = self.inner(x, y);
        if let Some(g) = &mut self.ghost {
            if g.out.is_none() { (g.x, g.y) = (Ease::still(x), Ease::still(y)); }
            return true;
        }
        match self.down.clone() {
            Some((Over::Field, _)) => {
                let (fx, px, w, _) = self.field_box(f);
                let to = self.field.nearest(f, px, self.at.0 - fx + self.field.shift(f, px, w));
                self.field.go(to, true);
                return true;
            }
            Some((Over::Bar, _)) => {
                self.drag_bar();
                return true;
            }
            Some((Over::Clip(i), from)) if (x - from.0).abs() + (y - from.1).abs() > 14.0 => {
                if let Some(c) = self.clips.get(i) {
                    let now = Instant::now();
                    self.ghost = Some(Ghost { clip: c.clone(), x: Ease::still(x), y: Ease::still(y), home: (x, y), zoom: Ease::still(1.06), op: Ease::still(1.0), start: now, out: None });
                    return true;
                }
            }
            _ => {}
        }
        self.over = self.hit(f, x, y);
        if let Some(Over::Nav(i)) = self.over {
            (self.label, self.off) = (NAV[i].1, None);
        } else if matches!(old, Some(Over::Nav(_))) {
            self.off = Some(Instant::now());
        }
        if let Some(Over::Row(i) | Over::Clip(i) | Over::Emoji(i)) = self.over {
            // pointing at a row never scrolls the list
            if old != self.over { self.sel = i; }
        }
        old != self.over || matches!(self.over, Some(Over::Field | Over::Erase | Over::Nav(_)))
    }
    pub fn leave(&mut self) {
        if matches!(self.over, Some(Over::Nav(_))) { self.off = Some(Instant::now()); }
        if self.ghost.is_none() && self.down.is_none() { self.over = None; }
    }
    fn drag_bar(&mut self) {
        let (h, grab) = (self.res_h.at(Instant::now()), self.grab.unwrap_or(0.0));
        let Some((_, th)) = self.thumb(h) else { return };
        let track = h - LIST - 8.0 - LIST - 10.0;
        let v = (self.at.1 - 52.0 - LIST - 4.0 - grab) / (track - th).max(1.0);
        self.scroll_to(v.clamp(0.0, 1.0) * self.scroll_range(), 0.0);
    }
    pub fn press(&mut self, x: f32, y: f32, left: bool, f: &Fonts) -> Out {
        self.motion(x, y, f);
        // between the controls there is nothing: that closes it, like a click outside
        let Some(o) = self.hit(f, x, y).filter(|_| left) else { return if left || self.hit(f, x, y).is_none() { Out::Close } else { Out::Nothing } };
        self.typed = Instant::now();
        match &o {
            Over::Field => {
                let (fx, px, w, _) = self.field_box(f);
                let to = self.field.nearest(f, px, self.at.0 - fx + self.field.shift(f, px, w));
                self.field.go(to, false);
            }
            Over::Bar => if let Some((t, h)) = self.thumb(self.res_h.at(Instant::now())) {
                let y = self.at.1 - 52.0 - LIST - 4.0;
                self.grab = Some(if (t..=t + h).contains(&y) { y - t } else { h / 2.0 });
                self.drag_bar();
            },
            _ => {}
        }
        self.down = Some((o, (x, y)));
        Out::Nothing
    }
    pub fn release(&mut self, x: f32, y: f32, f: &Fonts, m: &Model) -> Out {
        let Some((d, _)) = self.down.take() else { return Out::Nothing };
        self.grab = None;
        let (now, at) = (Instant::now(), self.inner(x, y));
        if let Some(g) = self.ghost.as_mut().filter(|g| g.out.is_none()) {
            let out = !within([0.0, 0.0, W, self.clip_h.at(now)], at.0, at.1);
            g.out = Some(out);
            if out {
                g.zoom.go(now, 2.2, 460.0, Curve::OutQuint);
                g.op.go(now, 0.0, 460.0, Curve::OutCubic);
            } else {
                g.x.go(now, g.home.0, 380.0, Curve::OutQuint);
                g.y.go(now, g.home.1, 380.0, Curve::OutQuint);
                g.op.go(now, 0.0, 380.0, Curve::InCubic);
            }
            return Out::Nothing;
        }
        if self.hit(f, x, y) != Some(d.clone()) { return Out::Nothing; }
        match d {
            Over::Erase => { self.field.set(""); return self.edited(m); }
            Over::Nav(1) => {
                let was = find::file_query(&self.field.text).is_some();
                if self.mode != Mode::Home { self.set_mode(Mode::Home, m); }
                self.field.set(if was { "" } else { "file " });
                return self.edited(m);
            }
            Over::Nav(i) => {
                let to = [Mode::Apps, Mode::Home, Mode::Actions, Mode::Clip, Mode::Emoji][i];
                return self.set_mode(if self.mode == to { Mode::Home } else { to }, m);
            }
            Over::Row(i) => return self.choose(i),
            Over::Clip(i) => if let Some(c) = self.clips.get(i) { return Out::Run(Run::Clip(c.id, m.set.clip_paste)) },
            Over::Dots if self.mode == Mode::Apps => return self.set_mode(Mode::Home, m),
            Over::Dots => self.menu = true,
            Over::MenuOff => self.menu = false,
            Over::Menu(0) => return Out::AutoPaste(!m.set.clip_paste),
            Over::Menu(1) => {
                self.menu = false;
                if let Some(c) = self.clips.get(self.sel.min(self.clips.len().saturating_sub(1))) { return Out::Delete(c.id); }
            }
            Over::Menu(_) => if self.armed.take().as_deref() == Some("clipclear") {
                self.menu = false;
                return Out::Clear;
            } else { self.armed = Some("clipclear".into()) },
            Over::Tab(i) => {
                self.field.set("");
                self.edited(m);
                (self.cat, self.sel, self.scroll) = (i.min(9), 0, Ease::still(0.0));
                self.update(m);
            }
            Over::Emoji(i) => if let Some(e) = self.emoji.get(i) { return Out::Run(Run::Emoji(find::emoji()[*e].ch.clone())) },
            Over::More(s) => {
                if !self.expanded.remove(s) { self.expanded.insert(s); }
                let r = self.scroll_range();
                if self.scroll.goal() > r { self.scroll = Ease::still(r); }
            }
            Over::App(s, i) => return Out::Run(Run::App(m.find.apps[self.sections[s].1[i]].id.clone())),
            Over::Field | Over::Bar => {}
        }
        Out::Nothing
    }
    /// a clipboard entry has finished flying out: open it
    pub fn landed(&mut self) -> Option<Clip> {
        let now = Instant::now();
        let g = self.ghost.take_if(|g| g.out == Some(true) && g.zoom.done(now))?;
        Some(g.clip)
    }

    // ── drawing ──

    /// GGlass + MenuBorder; without Liquid Glass the Dock's plain pane over the compositor's blur
    #[allow(clippy::too_many_arguments)]
    fn pane(&mut self, pm: &mut Canvas, key: &'static str, [x, y, w, h]: [f32; 4], r: f32, (thick, mul, shadow, flat): (f32, f32, f32, f32), set: &Settings, t: Transform, at: Transform) {
        let k = t.sx;
        match self.backdrop.as_ref() {
            Some(b) => {
                // screen → item coordinates, where the shader works
                let o = [(b.x - at.tx) / at.sx, (b.y - at.ty) / at.sy];
                let slab = Slab { w, h, x, y, radius: r, thickness: thick, strength: mul * set.glass_liquid, tint: set.glass_opacity, rim: set.glass_rim, grain: set.glass_grain, shadow, flat_inner: flat, ring: 0.9, dark: set.dark, split: 1.3, dock: false };
                let glass = pm.glass(&slab, b, [o[0], o[1], b.w as f32 / at.sx, b.h as f32 / at.sy], (t.tx + x * k, t.ty + y * k), k);
                let (ox, oy) = (t.tx + (x - PAD) * k, t.ty + (y - PAD) * k);
                let off = [k, ox - ox.floor(), oy - oy.floor(), o[0], o[1]];
                let old = self.slabs.get(key).is_some_and(|s| s.0 == slab && s.1.iter().zip(&off).all(|(a, b)| (a - b).abs() < 1e-3));
                if glass { self.slabs.remove(key); } else if !old {
                    if let Some(b) = &mut self.backdrop {
                        let keep = (b.x, b.y, b.k);
                        (b.x, b.y, b.k) = (o[0], o[1], at.sx);
                        let p = slab.render(b, k, (off[1], off[2]));
                        (b.x, b.y, b.k) = keep;
                        if let Some(p) = p { self.slabs.insert(key, (slab, off, p)); }
                    }
                }
                if let Some(s) = self.slabs.get(key).filter(|_| !glass) { blit(pm, &s.2, (ox.floor() as i32, oy.floor() as i32), 1.0); }
            }
            None => {
                let (c, e) = if set.dark { (rgba(0.10, 0.10, 0.11, set.glass_opacity), rgba(0.0, 0.0, 0.0, 0.45)) } else { (rgba(1.0, 1.0, 1.0, set.glass_opacity * 0.55), rgba(0.0, 0.0, 0.0, 0.12)) };
                framed(pm, [x, y, w, h], r, c, e, t);
            }
        }
        // the small round buttons in the headers have the Control Center's outline
        if matches!(key, "dots" | "adots") { corner_border(pm, [x, y, w, h], r, self.border, set.dark, t); }
        else { menu_border(pm, w, h, r, self.border, set.dark, 1.0, t.pre_translate(x, y)); }
    }
    /// CCBtn of diameter `d`
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, pm: &mut Canvas, key: &'static str, (x, y, d): (f32, f32, f32), kind: &str, on: f32, over: bool, press: f32, set: &Settings, pal: &Pal, t: Transform, at: Transform) {
        let t = about(t, [x, y, d, d], press);
        self.pane(pm, key, [x, y, d, d], d / 2.0, (14.0, 0.6, 0.0, 1.0), set, t, at);
        let rest = rgba(1.0, 1.0, 1.0, if over { if set.dark { 0.04 } else { 0.09 } } else { 0.0 });
        fill(pm, x, y, d, d, d / 2.0, mix(rest, Color::WHITE, on), t);
        let g = d * 0.46;
        glyph::draw(pm, t.pre_translate(x + (d - g) / 2.0, y + (d - g) / 2.0), g, kind, 3.0, false, mix(pal.fg, pal.accent, on));
    }
    fn draw_field(&self, pm: &mut Pixmap, f: &Fonts, pal: &Pal, t: Transform, now: Instant) {
        let (x, px, w, h) = self.field_box(f);
        self.field.draw(pm, f, (x, 0.0, w, h), px, pal, self.opening && now.duration_since(self.typed).as_millis() / 500 % 2 == 0, t);
    }

    /// `out`: screen → buffer
    pub fn draw(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, out: Transform, now: Instant) {
        self.update(m);
        self.tick(m, now);
        let set = &m.set;
        let pal = palette(set, self.white);
        let at = self.place(now);
        let t = out.pre_concat(at);
        let vis = self.vis.at(now);
        let res = self.res_a.at(now);
        if res > 0.0 && !self.mode.full() { self.draw_results(pm, m, f, t, at, now, &pal, res); }
        let row = self.row_a.at(now);
        if row > 0.0 { self.draw_row(pm, m, f, t, at, now, &pal, row); }
        for (i, mode) in [Mode::Apps, Mode::Clip, Mode::Emoji].into_iter().enumerate() {
            let (a, k) = (self.panels[i].0.at(now), self.panels[i].1.at(now));
            if a <= 0.0 { continue; }
            let h = self.panel_h(mode, now);
            let Some(mut l) = Sub::new(t, [0.0, 0.0, W, h], 12.0).map(|s| s.on(pm)) else { continue };
            // grows from its top edge
            let up = |t: Transform| t.pre_translate(W / 2.0, 0.0).pre_scale(k, k).pre_translate(-W / 2.0, 0.0);
            let q = up(l.t);
            let key = ["apps", "clip", "emoji"][i];
            self.pane(&mut l.pm, key, [0.0, 0.0, W, h], 32.0, (34.0, 1.0, 0.22, 0.0), set, q, up(at));
            match mode {
                Mode::Apps => self.draw_apps(&mut l.pm, m, f, q, up(at), now, &pal, h),
                Mode::Clip => self.draw_clips(&mut l.pm, m, f, q, up(at), now, &pal),
                _ => self.draw_emoji(&mut l.pm, m, f, q, now, &pal),
            }
            l.lay(pm, a);
        }
        pm.fade(vis);
        self.draw_ghost(pm, f, out, now, set);
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_row(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, t: Transform, at: Transform, now: Instant, pal: &Pal, row: f32) {
        let set = &m.set;
        let glow = if set.dark { Color::WHITE } else { pal.accent };
        let (w, joined) = (self.pill.at(now), self.joined());
        let a = self.pill_a.at(now) * row;
        if a > 0.0 {
            if let Some(mut l) = Sub::new(t, [0.0, 0.0, w, 48.0], 12.0).map(|s| s.on(pm)) {
                let q = l.t;
                self.pane(&mut l.pm, "pill", [0.0, 0.0, w, 48.0], 24.0, (22.0, 1.0, 0.0, 1.0), set, q, at);
                contour(&mut l.pm, [0.0, 0.0, w, 48.0], 24.0, self.at, self.glow[5].at(now), glow, q);
                l.lay(pm, a);
            }
        }
        if let Some(mut l) = Sub::new(t, [0.0, 0.0, w, 48.0], 12.0).map(|s| s.on(pm)) {
            let q = l.t;
            glyph::draw(&mut l.pm, q.pre_translate(18.0, 15.0), 18.0, "search", 3.0, false, pal.fg2);
            let hint = &tr(if self.label.is_empty() { "Spotlight Search" } else { self.label });
            if self.field.text.is_empty() {
                let h = f.line("X", 17.0, false, 0.0).height.ceil();
                self.hint.draw(&mut l.pm, f, hint, (17.0, false), (49.0, (48.0 - h) / 2.0, w - 90.0, 0.0), pal.fg2, q, now, (460.0, 48.0));
            }
            if !self.mode.full() { self.draw_field(&mut l.pm, f, pal, q, now); }
            let e = self.erase_a.at(now);
            if e > 0.0 {
                let r = [w - 36.0, 13.0, 22.0, 22.0];
                let q = about(q, r, 0.8 + 0.2 * e);
                let on = self.over == Some(Over::Erase);
                let v = if set.dark { rgba(1.0, 1.0, 1.0, if on { 0.24 } else { 0.14 } * e) } else { rgba(0.0, 0.0, 0.0, if on { 0.16 } else { 0.09 } * e) };
                fill(&mut l.pm, r[0], r[1], 22.0, 22.0, 11.0, v, q);
                let mut c = pal.fg2;
                c.apply_opacity(e);
                glyph::draw(&mut l.pm, q.pre_translate(r[0] + 4.0, r[1] + 4.0), 14.0, "close", 3.0, false, c);
            }
            l.lay(pm, row);
        }
        let nav = self.nav_a.at(now) * row;
        if nav <= 0.0 { return; }
        let since = now.duration_since(self.opened).as_secs_f32() * 1000.0;
        for (i, (kind, _)) in NAV.into_iter().enumerate() {
            let e = if self.calm || set.reduce_motion { 1.0 } else { 1.0 - (1.0 - ((since - i as f32 * 24.0) / 200.0).clamp(0.0, 1.0)).powi(3) };
            let x = w + 12.0 + i as f32 * 60.0;
            let r = [x, 0.0, 48.0, 48.0];
            let Some(mut l) = Sub::new(t, r, 12.0).map(|s| s.on(pm)) else { continue };
            // enters rising and growing
            let q = about(l.t.pre_translate(0.0, (1.0 - e) * 4.0), r, 0.88 + 0.12 * e);
            let press = self.press.get(&i).map_or(1.0, |p| p.at(now));
            let over = self.over == Some(Over::Nav(i)) && !joined;
            let on = self.on[i].at(now);
            self.button(&mut l.pm, ["n0", "n1", "n2", "n3", "n4"][i], (x, 0.0, 48.0), kind, on, over, press, set, pal, q, at);
            contour(&mut l.pm, r, 24.0, self.at, self.glow[i].at(now), glow, about(q, r, press));
            l.lay(pm, nav * e);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_results(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, t: Transform, at: Transform, now: Instant, pal: &Pal, a: f32) {
        let h = self.res_h.at(now);
        let Some(mut l) = Sub::new(t, [-8.0, -8.0, W + 16.0, h], 12.0).map(|s| s.on(pm)) else { return };
        let q = l.t;
        self.pane(&mut l.pm, "results", [-8.0, -8.0, W + 16.0, h], 32.0, (30.0, 1.0, 0.14, 0.0), &m.set, q, at);
        let win = h - LIST - 8.0;
        if let (false, Some(mut c)) = (self.items.is_empty(), window(q, [0.0, 52.0, W, win])) {
            let s = self.scroll.at(now);
            let q = c.t.pre_translate(0.0, 52.0 - s);
            let sel = self.sel.min(self.items.len() - 1);
            let armed = |i: &Item| i.confirm && self.armed.as_deref() == Some(&i.title);
            let red = Color::from_rgba8(0xFF, 0x45, 0x3A, 255);
            fill(&mut c.pm, 0.0, self.sel_y.at(now), W, ROW, 16.0, if armed(&self.items[sel]) { red } else { pal.accent }, q);
            let since = now.duration_since(self.entered).as_secs_f32() * 1000.0;
            for (i, it) in self.items.iter().enumerate() {
                let y = i as f32 * ROW;
                if y + ROW < s || y > s + win { continue; }
                let e = if m.set.reduce_motion { 1.0 } else { 1.0 - (1.0 - ((since - i.min(7) as f32 * 16.0) / 160.0).clamp(0.0, 1.0)).powi(3) };
                if e <= 0.0 { continue; }
                let q = q.pre_translate(0.0, y + (1.0 - e) * 4.0);
                let dim = |mut c: Color| { c.apply_opacity(e); c };
                let (fg, fg2) = if i == sel { (Color::WHITE, rgba(1.0, 1.0, 1.0, 0.8)) } else { (pal.fg, pal.fg2) };
                match if it.icon.is_empty() { None } else { apps::icon(&it.icon) } {
                    Some(p) => picture(&mut c.pm, &p, 12.0, 8.0, 30.0, q),
                    None if it.icon.is_empty() => glyph::draw(&mut c.pm, q.pre_translate(17.0, 13.0), 20.0, it.glyph, 3.0, false, dim(fg)),
                    None => {}
                }
                let title = if armed(it) { &tr("Press Return again to confirm") } else { &it.title };
                if it.path {
                    text(&mut c.pm, f, &f.fit(title, 14.0, false, W - 70.0), 54.0, -8.0, ROW, dim(fg), q);
                    text(&mut c.pm, f, &middle(f, &it.sub, 11.0, W - 70.0), 54.0, 9.0, ROW, dim(fg2), q);
                } else {
                    let sub = f.fit(&it.sub, 12.0, false, W * 0.4);
                    text(&mut c.pm, f, &f.fit(title, 14.0, false, W - 82.0 - sub.width), 54.0, 0.0, ROW, dim(fg), q);
                    text(&mut c.pm, f, &sub, W - 16.0 - sub.width, 0.0, ROW, dim(fg2), q);
                }
            }
            if let Some((y, th)) = self.thumb(h) {
                let hot = self.over == Some(Over::Bar) || self.grab.is_some();
                let e = self.awake.map_or(1e9, |a| now.duration_since(a).as_secs_f32() * 1000.0);
                let o = if hot { 1.0 } else { 0.6 + 0.4 * (1.0 - ((e - 900.0) / 420.0).clamp(0.0, 1.0)) };
                let ink = if m.set.dark { 1.0 } else { 0.0 };
                let w = if hot { 6.0 } else { 3.0 };
                let q = c.t.pre_translate(0.0, 52.0 + LIST + 4.0);
                fill(&mut c.pm, 636.0 - w, y, w, th, w / 2.0, rgba(ink, ink, ink, if hot { 0.12 } else { 0.42 } * o), q);
                if hot { border(&mut c.pm, 636.0 - w, y, w, th, w / 2.0, 1.0, rgba(1.0, 1.0, 1.0, 0.8), q); }
            }
            c.put(&mut l.pm, 1.0);
        }
        l.lay(pm, a);
    }
    #[allow(clippy::too_many_arguments)]
    fn header(&self, pm: &mut Pixmap, f: &Fonts, kind: &str, name: &str, pal: &Pal, t: Transform, now: Instant, mine: bool) {
        fill(pm, 20.0, 15.0, 34.0, 34.0, 10.0, pal.accent, t);
        glyph::draw(pm, t.pre_translate(27.0, 22.0), 20.0, kind, 3.0, false, Color::WHITE);
        text(pm, f, &f.line(&tr(name), 24.0, false, 0.0), 66.0, 0.0, 64.0, pal.fg, t);
        if mine { self.draw_field(pm, f, pal, t, now); }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_clips(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, t: Transform, at: Transform, now: Instant, pal: &Pal) {
        let set = &m.set;
        let mine = self.mode == Mode::Clip;
        self.header(pm, f, "clipboard", "Clipboard", pal, t, now, mine);
        let press = self.press.get(&9).map_or(1.0, |p| p.at(now));
        let over = self.over == Some(Over::Dots);
        self.button(pm, "dots", (586.0, 15.0, 34.0), "dots", self.menu as u8 as f32, over, press, set, pal, t, at);
        let soft = if set.dark { rgba(1.0, 1.0, 1.0, 0.10) } else { rgba(0.0, 0.0, 0.0, 0.06) };
        if self.clips.is_empty() {
            let loading = m.find.clips.is_none();
            let (a, b) = if m.find.clip_missing { ("Clipboard history isn't set up", "Install cliphist and wl-clipboard, then open this tab again") }
                else if !set.clip_history { ("Clipboard history is off", "Turn it on in System Settings → Menu Bar") }
                else if loading { ("Loading…", "") }
                else if !self.query.trim().is_empty() { ("No Results", "") }
                else { ("Nothing copied yet", "Copy some text or an image and it will show up here") };
            let l = f.line(a, 15.0, false, 0.0);
            f.draw(pm, &l, (W - l.width) / 2.0, 94.0 + l.ascent, pal.fg, t);
            let y = 94.0 + l.height.ceil() + 6.0;
            let l = f.line(b, 12.0, false, 0.0);
            f.draw(pm, &l, (W - l.width) / 2.0, y + l.ascent, pal.fg2, t);
        } else if let Some(mut c) = window(t, [8.0, 64.0, 624.0, self.list().0]) {
            let s = self.scroll.at(now);
            let sel = self.sel.min(self.clips.len() - 1);
            for (i, cl) in self.clips.iter().enumerate() {
                let y = i as f32 * CLIP;
                let e = self.rows.entry(cl.id).or_insert(Ease::still((i == sel) as u8 as f32));
                e.go(now, (i == sel) as u8 as f32, 90.0, Curve::Linear);
                if y + CLIP < s || y > s + self.clips.len().min(7) as f32 * CLIP { continue; }
                let q = c.t.pre_translate(8.0, 64.0 + y - s);
                let pm = &mut c.pm;
                let on = i == sel;
                let mut ac = pal.accent;
                ac.apply_opacity(e.at(now));
                fill(pm, 0.0, 2.0, 624.0, CLIP - 4.0, 16.0, ac, q);
                match cl.kind {
                    ClipKind::Text | ClipKind::Url => {
                        fill(pm, 14.0, 10.0, 36.0, 36.0, 10.0, if on { rgba(1.0, 1.0, 1.0, 0.22) } else { soft }, q);
                        glyph::draw(pm, q.pre_translate(22.0, 18.0), 20.0, if cl.kind == ClipKind::Url { "link" } else { "doc" }, 3.0, false, if on { Color::WHITE } else { pal.fg2 });
                    }
                    ClipKind::Color([r, g, b]) => {
                        framed(pm, [14.0, 10.0, 36.0, 36.0], 10.0, rgba(r, g, b, 1.0), rgba(0.0, 0.0, 0.0, 0.25), q);
                    }
                    ClipKind::Image => {
                        fill(pm, 14.0, 10.0, 36.0, 36.0, 10.0, soft, q);
                        if let Some(p) = find::thumb(cl.id) { rounded(pm, &p, [14.0, 10.0, 36.0, 36.0], 10.0, q); }
                    }
                }
                let l = f.fit(&cl.title, 14.0, false, 506.0);
                f.draw(pm, &l, 62.0, 9.0 + l.ascent, if on { Color::WHITE } else { pal.fg }, q);
                let l = f.fit(&cl.sub, 12.0, false, 506.0);
                f.draw(pm, &l, 62.0, 31.0 + l.ascent, if on { rgba(1.0, 1.0, 1.0, 0.8) } else { pal.fg2 }, q);
                if on { glyph::draw(pm, q.pre_translate(588.0, 19.0), 18.0, "return", 3.0, false, Color::WHITE); }
            }
            c.put(pm, 1.0);
        }
        if self.menu {
            self.pane(pm, "menu", [370.0, 58.0, 250.0, 132.0], 20.0, (26.0, 1.0, 0.26, 0.0), set, t, at);
            let red = Color::from_rgba8(0xFF, 0x45, 0x3A, 255);
            for i in 0..3 {
                let (y, on) = (64.0 + i as f32 * 40.0, self.over == Some(Over::Menu(i)));
                let armed = i == 2 && self.armed.as_deref() == Some("clipclear");
                if on { fill(pm, 376.0, y, 238.0, 40.0, 14.0, if armed { red } else { pal.accent }, t); }
                let c = if on { Color::WHITE } else if i == 2 { red } else { pal.fg };
                if i == 0 && set.clip_paste { glyph::draw(pm, t.pre_translate(388.0, y + 12.0), 16.0, "check", 3.0, false, c); }
                let s = match i { 0 => &tr("Paste Automatically") as &str, 1 => "Delete Selected", _ if armed => "Click again to confirm", _ => "Clear History" };
                text(pm, f, &f.line(s, 14.0, false, 0.0), 414.0, y, 40.0, c, t);
            }
        }
    }
    fn draw_emoji(&mut self, pm: &mut Pixmap, m: &Model, f: &Fonts, t: Transform, now: Instant, pal: &Pal) {
        let list = find::emoji();
        let mine = self.mode == Mode::Emoji;
        self.header(pm, f, "smile", "Emoji", pal, t, now, mine);
        let plain = self.query.trim().is_empty();
        let a = if plain { 1.0 } else { 0.35 };
        for (i, e) in TABS.into_iter().enumerate() {
            let x = 20.0 + i as f32 * 60.0;
            let on = if self.cat == i && plain { 0.9 } else if self.over == Some(Over::Tab(i)) { 0.25 } else { 0.0 };
            let mut c = pal.accent;
            c.apply_opacity(on * a);
            if on > 0.0 { fill(pm, x + 6.0, 66.0, 48.0, 32.0, 12.0, c, t); }
            f.emoji(pm, e, 22.0, x + 30.0, 82.0, a, t);
        }
        let sel = self.sel.min(self.emoji.len().saturating_sub(1));
        if self.emoji.is_empty() {
            let l = f.line(&tr(if plain { "No recently used emoji" } else { "No Results" }), 14.0, false, 0.0);
            text(pm, f, &l, (W - l.width) / 2.0, GRID_Y, 300.0, pal.fg2, t);
        } else if let Some(mut c) = window(t, [20.0, GRID_Y, 600.0, 300.0]) {
            let s = self.scroll.at(now);
            let row = (s / CELL) as usize * COLS;
            f.warm(self.emoji.iter().skip(row).take(7 * COLS).map(|e| list[*e].ch.as_str()), 36.0 * t.sx.abs());
            for (i, e) in self.emoji.iter().enumerate() {
                let (x, y) = ((i % COLS) as f32 * CELL, (i / COLS) as f32 * CELL - s);
                if y + CELL <= 0.0 || y >= 300.0 { continue; }
                let q = c.t.pre_translate(20.0 + x, GRID_Y + y);
                if i == sel { fill(&mut c.pm, 2.0, 2.0, 46.0, 46.0, 14.0, pal.accent, q); }
                f.emoji(&mut c.pm, &list[*e].ch, 36.0, 25.0, 25.0, 1.0, q);
            }
            c.put(pm, 1.0);
        }
        fill(pm, 20.0, EMOJI_H - 46.0, 600.0, 1.0, 0.0, pal.sep, t);
        if let Some(e) = self.emoji.get(sel) {
            text(pm, f, &f.fit(&format!("{}  {}", list[*e].ch, list[*e].name), 13.0, false, 420.0), 24.0, EMOJI_H - 46.0, 46.0, pal.fg2, t);
        }
        let l = f.line(&tr(if m.set.clip_paste { "Return to insert" } else { "Return to copy" }), 12.0, false, 0.0);
        text(pm, f, &l, 616.0 - l.width, EMOJI_H - 46.0, 46.0, pal.fg3, t);
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_apps(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, t: Transform, at: Transform, now: Instant, pal: &Pal, h: f32) {
        glyph::draw(pm, t.pre_translate(24.0, 20.0), 24.0, "appstore", 3.0, false, pal.fg2);
        if self.field.text.is_empty() { text(pm, f, &f.line(&tr("Applications"), 24.0, false, 0.0), 67.0, 0.0, 64.0, pal.fg3, t); }
        if self.mode == Mode::Apps { self.draw_field(pm, f, pal, t, now); }
        let press = self.press.get(&9).map_or(1.0, |p| p.at(now));
        let over = self.over == Some(Over::Dots);
        self.button(pm, "adots", (582.0, 15.0, 34.0), "dots", 0.0, over, press, &m.set, pal, t, at);
        if h <= 78.0 { return; }
        let Some(mut c) = window(t, [0.0, 64.0, W, h - 70.0]) else { return };
        let mut y = 64.0 - self.scroll.at(now);
        let q = c.t;
        let plain = self.query.trim().is_empty();
        if self.sections.is_empty() && !plain {
            let l = f.line(&tr("No Results"), 14.0, false, 0.0);
            text(&mut c.pm, f, &l, (W - l.width) / 2.0, y, 90.0, pal.fg2, q);
        }
        for (n, s) in self.sections.iter().enumerate() {
            let k = self.shown(s);
            let end = y + 49.0 + k.div_ceil(5) as f32 * 96.0;
            if end < 64.0 || y > h { y = end; continue; }
            fill(&mut c.pm, 24.0, y, 592.0, 1.0, 0.0, pal.sep, q);
            let bold = |pm: &mut Pixmap, s: &str, px: f32, right: bool, col: Color| {
                let l = f.line(s, px, true, 0.0);
                f.draw_thick(pm, &l, if right { 616.0 - l.width } else { 24.0 }, y + 1.0 + (38.0 - l.height.ceil()) / 2.0 + l.ascent, col, q, 0.3);
            };
            bold(&mut c.pm, &tr(s.0), 13.0, false, pal.fg);
            if plain && s.1.len() > 5 { bold(&mut c.pm, &tr(if self.expanded.contains(s.0) { "Show Less" } else { "Show More" }), 12.0, true, pal.accent); }
            for (i, a) in s.1[..k].iter().enumerate() {
                let (x, y) = (24.0 + (i % 5) as f32 * 118.4, y + 39.0 + (i / 5) as f32 * 96.0);
                if y + 96.0 < 64.0 || y > h { continue; }
                let Some(a) = m.find.apps.get(*a) else { continue };
                if self.over == Some(Over::App(n, i)) { fill(&mut c.pm, x + 2.0, y + 2.0, 114.4, 92.0, 16.0, pal.hover, q); }
                if let Some(p) = apps::icon(&a.icon) { picture(&mut c.pm, &p, x + 31.2, y + 10.0, 56.0, q); }
                let l = f.fit(&a.name, 12.0, false, 110.4);
                f.draw(&mut c.pm, &l, x + 4.0 + centre(110.4, l.width), y + 72.0 + l.ascent, pal.fg, q);
            }
            y = end;
        }
        c.put(pm, 1.0);
    }
    fn draw_ghost(&self, pm: &mut Pixmap, f: &Fonts, out: Transform, now: Instant, set: &Settings) {
        let Some(g) = &self.ghost else { return };
        let image = g.clip.kind == ClipKind::Image;
        let (w, h) = (220.0, if image { 150.0 } else { 64.0 });
        let wob = if g.out.is_none() { 3.0 * (now.duration_since(g.start).as_secs_f32() / 0.36 * std::f32::consts::TAU).sin() } else { 0.0 };
        let k = g.zoom.at(now);
        let t = out.pre_translate(g.x.at(now), g.y.at(now)).pre_concat(Transform::from_rotate(wob)).pre_scale(k, k).pre_translate(-w / 2.0, -h / 2.0);
        let a = g.op.at(now);
        let fade = |mut c: Color| { c.apply_opacity(a); c };
        framed(pm, [0.0, 0.0, w, h], 14.0, fade(if set.dark { rgba(0.16, 0.16, 0.18, 0.92) } else { rgba(0.97, 0.97, 0.98, 0.95) }), fade(rgba(1.0, 1.0, 1.0, 0.18)), t);
        if image {
            if let Some(p) = find::thumb(g.clip.id) {
                // the middle of the square thumbnail
                let k = 208.0 / p.0.width() as f32;
                if let (Some(mut mask), Some(r)) = (Mask::new(pm.width(), pm.height()), rrect(6.0, 6.0, 208.0, 138.0, 0.1)) {
                    mask.fill_path(&r, FillRule::Winding, true, t);
                    pm.draw_pixmap(0, 0, (*p.0).as_ref(), &PixmapPaint { opacity: a, quality: FilterQuality::Bilinear, ..Default::default() }, t.pre_translate(6.0, 6.0 - 35.0).pre_scale(k, k), Some(&mask));
                }
            }
        } else {
            for (i, l) in super::notif::lines(f, &g.clip.text, 13.0, false, w - 24.0, 2).iter().enumerate() {
                let l = f.fit(l, 13.0, false, w - 24.0);
                f.draw(pm, &l, 12.0, 12.0 + l.height * i as f32 + l.ascent, fade(if self.white { Color::WHITE } else { Color::from_rgba8(0x1d, 0x1d, 0x1f, 255) }), t);
            }
        }
    }
}
/// a square picture with rounded corners
fn rounded(pm: &mut Pixmap, p: &Pic, [x, y, w, h]: [f32; 4], r: f32, t: Transform) {
    let Some(mut l) = Sub::new(t, [x, y, w, h], 1.0) else { return };
    picture(&mut l.pm, p, x, y, w, l.t);
    if let (Some(mut mask), Some(path)) = (Mask::new(l.pm.width(), l.pm.height()), rrect(x, y, w, h, r)) {
        mask.fill_path(&path, FillRule::Winding, true, l.t);
        l.pm.apply_mask(&mask);
    }
    l.put(pm, 1.0);
}
/// shortened with … in the middle
fn middle(f: &Fonts, s: &str, px: f32, w: f32) -> Line {
    let l = f.line(s, px, false, 0.0);
    if l.width <= w { return l; }
    let c: Vec<char> = s.chars().collect();
    let cut = |keep: usize| c[..keep.div_ceil(2)].iter().chain(['…'].iter()).chain(&c[c.len() - keep / 2..]).collect::<String>();
    let (mut lo, mut hi) = (0, c.len());
    while lo + 1 < hi {
        let n = (lo + hi) / 2;
        if f.line(&cut(n), px, false, 0.0).width <= w { lo = n } else { hi = n }
    }
    f.line(&cut(lo), px, false, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::find::Finds;
    use std::sync::Arc;
    fn model() -> Model {
        let mut m = Model::new();
        let app = |n: &str| apps::App { id: n.into(), name: n.into(), exec: vec!["x".into()], ..Default::default() };
        m.find = Finds { apps: Arc::new(["Alpha", "Beta", "Gamma", "Delta", "Eps", "Zeta", "Eta"].map(app).to_vec()), clips: Some(Arc::new(vec![])), ..Default::default() };
        (m.set.usage, m.set.emoji_recent, m.set.clip_paste) = (Default::default(), vec!["😀".into()], true);
        m
    }
    fn fonts() -> Option<Fonts> { Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell")) }
    #[test]
    fn keys_drive_it() {
        let m = model();
        let mut s = Spot::new(Mode::Home, &m, (1600.0, 900.0), 0.8333);
        assert_eq!(s.key(Key::Esc, false, false, &m), Out::Close);
        s.type_text("alp", &m);
        assert_eq!(s.key(Key::Enter, false, false, &m), Out::Run(Run::App("Alpha".into())));
        s.key(Key::Up, false, false, &m);
        assert!(matches!(s.key(Key::Enter, false, false, &m), Out::Run(Run::Web(_))));
        assert_eq!(s.key(Key::Esc, false, false, &m), Out::Nothing);
        assert!(s.field.text.is_empty());
        assert_eq!(s.type_text("file ", &m), Out::Recents);
        assert_eq!(s.type_text("Ab", &m), Out::Files("Ab".into()));
        // dangerous actions need a second Return
        s.set_mode(Mode::Actions, &m);
        s.type_text("shut", &m);
        assert_eq!(s.key(Key::Enter, false, false, &m), Out::Nothing);
        assert_eq!(s.key(Key::Enter, false, false, &m), Out::Run(Run::Sh("systemctl poweroff")));
        s.set_mode(Mode::Emoji, &m);
        assert_eq!(s.key(Key::Enter, false, false, &m), Out::Run(Run::Emoji("😀".into())));
        s.key(Key::BackTab, false, false, &m);
        assert_eq!(s.cat, 9);
        for _ in 0..40 { s.key(Key::Down, false, false, &m); }
        assert_eq!(s.sel, s.emoji.len() - 1);
        assert_eq!(s.scroll.goal(), s.scroll_range());
        assert_eq!(s.key(Key::Esc, false, false, &m), Out::Nothing);
        assert_eq!(s.mode, Mode::Home);
    }
    #[test]
    fn pointer_finds_things() {
        let (m, Some(f)) = (model(), fonts()) else { return };
        let mut pm = Canvas::new(1600, 900, None).unwrap();
        let mut s = Spot::new(Mode::Home, &m, (1600.0, 900.0), 0.8333);
        let mut draw = |s: &mut Spot| { for _ in 0..2 { s.draw(&mut pm, &m, &f, Transform::identity(), Instant::now()); s.settle(); } };
        let at = |s: &Spot, x: f32, y: f32| { let mut p = [resvg::tiny_skia::Point::from_xy(x, y)]; s.place(Instant::now()).map_points(&mut p); (p[0].x, p[0].y) };
        draw(&mut s);
        let (x, y) = at(&s, 340.0 + 12.0 + 24.0, 24.0);
        assert_eq!(s.press(x, y, true, &f), Out::Nothing);
        s.release(x, y, &f, &m);
        assert_eq!(s.mode, Mode::Apps);
        draw(&mut s);
        // seven applications, five shown
        let (x, y) = at(&s, 600.0, 84.0);
        s.press(x, y, true, &f);
        s.release(x, y, &f, &m);
        // "Suggestions" holds five, so only "Utilities" can be unfolded
        assert!(s.expanded.is_empty());
        let (x, y) = at(&s, 24.0 + 60.0, 64.0 + 39.0 + 40.0);
        s.press(x, y, true, &f);
        assert!(matches!(s.release(x, y, &f, &m), Out::Run(Run::App(_))));
        let (x, y) = at(&s, 300.0, -30.0);
        assert_eq!(s.press(x, y, true, &f), Out::Close);
        let [bx, by, bw, bh] = s.bounds();
        let (x, y) = at(&s, 0.0, 0.0);
        let (x1, y1) = at(&s, W, s.height(Instant::now()));
        assert!(x >= bx && y >= by && x1 <= bx + bw && y1 <= by + bh);
    }
}
