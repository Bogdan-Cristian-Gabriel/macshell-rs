//! What is on the desktop widgets: ports of WeatherWidget, CalendarWidget, ClockWidget, PlayerWidget (with PlayerArt,
//! PlayerBtn, PlayerGlyph and MarqueeText) and ImageWidget. A card draws itself on a canvas; `desktop.rs` puts it on the screen.

use super::canvas::{Canvas, Look};
use super::cc::blit;
use super::glass::{self, Backdrop, Slab, fresh};
use super::glyph::{paint, rrect};
use super::gpu::{Gpu, Pass, Prog, Tex};
use super::lang::tr;
use super::lyrics::{Line as Verse, State as Words};
use super::model::{Pic, Player};
use super::osd;
use super::panel::{Curve, Ease, border, corner_border, fill, gradient, rgba};
use super::text::{Fonts, Line};
use super::weather::Weather;
use resvg::tiny_skia::{BlendMode, Color, FillRule, GradientStop, LineCap, LineJoin, Mask, MaskType, Paint, PathBuilder, Pixmap, PixmapPaint, Point, Stroke, Transform};
use std::f32::consts::PI;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Weather, Calendar, Clock, Player, Image }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style { Liquid, Normal, Light, Dark }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Size { Small, Medium, Large }

/// one widget as the settings have it
#[derive(Clone, PartialEq, Debug)]
pub struct Spec {
    pub id: String,
    pub kind: Kind,
    pub style: Style,
    pub size: Size,
    /// calendar: always light or always dark
    pub dark: Option<bool>,
    pub src: String,
    /// place on the screen
    pub at: [i32; 4],
    /// the "Widget size" slider
    pub scale: f32,
}
impl Spec {
    /// small and medium ones are a little larger than their design
    pub fn s(&self) -> f32 { self.scale * match self.size { Size::Small => 168.0 / 158.0, Size::Medium => 358.0 / 338.0, Size::Large => 1.0 } }
    pub fn radius(&self) -> f32 { 28.0 * self.s() }
}

/// the look all of them share: the Dock's sliders, the wallpaper, its colour
#[derive(Clone)]
pub struct Skin {
    pub dark: bool,
    pub opacity: f32,
    pub blur: f32,
    pub liquid: f32,
    pub rim: f32,
    pub grain: f32,
    pub edge: [f32; 3],
    /// the screen's wallpaper, half as large as the screen
    pub wall: Option<Arc<Pixmap>>,
}

/// local time
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Date { pub year: i32, pub month: i32, pub day: i32, pub weekday: i32, pub hour: i32, pub min: i32, pub sec: f32 }
pub fn unix_ms() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }
impl Date {
    pub fn now() -> Date { Date::at(unix_ms()) }
    /// of a moment (Unix time in ms)
    pub fn at(ms: i64) -> Date {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&ms.div_euclid(1000), &mut tm); }
        Date::of(&tm, ms)
    }
    /// in a zone so many minutes east of UTC
    pub fn away(ms: i64, off: i32) -> Date {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::gmtime_r(&(ms.div_euclid(1000) + off as i64 * 60), &mut tm); }
        Date::of(&tm, ms)
    }
    fn of(tm: &libc::tm, ms: i64) -> Date {
        Date { year: tm.tm_year + 1900, month: tm.tm_mon, day: tm.tm_mday, weekday: tm.tm_wday, hour: tm.tm_hour, min: tm.tm_min, sec: tm.tm_sec as f32 + ms.rem_euclid(1000) as f32 / 1000.0 }
    }
}
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// everything the cards show
pub struct Data<'a> {
    pub skin: &'a Skin,
    pub weather: &'a Weather,
    pub player: Option<&'a Player>,
    pub words: &'a Words,
    /// None: still loading
    pub image: Option<&'a Option<Pic>>,
    pub now: Date,
    /// nobody can see the desktop
    pub hidden: bool,
}

/// what a click on a player means
#[derive(Clone, PartialEq, Debug)]
pub enum Do { Play, Next, Previous, Shuffle, Loop, Seek(f32), Lyrics(bool) }

enum Still { Cpu(Pixmap), Gpu(Rc<Tex>) }
impl Still {
    fn of(mut c: Canvas) -> Option<Still> { if c.on_chip() { c.texture().map(Still::Gpu) } else { c.finish().map(Still::Cpu) } }
    fn put(&self, c: &mut Canvas) {
        match self {
            Still::Cpu(p) => blit(c, p, (0, 0), 1.0),
            Still::Gpu(t) => { let (w, h) = (c.width() as f32, c.height() as f32); c.picture(t, [0.0, 0.0, w, h], 1.0) }
        }
    }
}

pub struct Card {
    pub spec: Spec,
    /// the card itself, and everything on it that doesn't move by itself
    back: Option<Still>,
    still: Option<Still>,
    /// the wallpaper is a playing video: what lies on the glass is kept apart from it
    film: bool,
    /// number of the picture behind its glass while that plays
    wall: u64,
    words: Option<Still>,
    /// where in its buffer the pictures above belong
    drawn_at: [f32; 3],
    ticks: Option<Ticks>,
    pub deck: Deck,
}

// ── small helpers ──

pub fn white(dark: bool, a: f32) -> Color { if dark { rgba(1.0, 1.0, 1.0, a) } else { rgba(0.0, 0.0, 0.0, a) } }
fn hex(v: u32) -> Color { Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, v as u8, 255) }
/// a rounded rectangle that changes its colour from top to bottom
fn shaded(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, stops: &[(f32, Color)], t: Transform) {
    let stops = stops.iter().map(|s| GradientStop::new(s.0, s.1)).collect();
    if let (Some(p), Some(e)) = (rrect(x, y, w, h, r), gradient(Point::from_xy(0.0, y), Point::from_xy(0.0, y + h), stops)) { pm.fill_path(&p, &e, FillRule::Winding, t, None); }
}
/// QML: font sizes are whole pixels
fn px(v: f32) -> f32 { v.round().max(1.0) }
/// JavaScript's Math.round
fn whole(v: f32) -> f32 { (v + 0.5).floor() }
/// QML: `anchors.verticalCenter` stays on whole pixels
fn middle(v: f32) -> f32 { ((v as i32 + 1) / 2) as f32 }
#[derive(Clone, Copy)]
struct Pen<'a> { f: &'a Fonts, t: Transform }
impl Pen<'_> {
    /// a line with its top at `y`; aligned within `w`: 0 left, 1 in the middle, 2 right
    #[allow(clippy::too_many_arguments)]
    fn text(&self, pm: &mut Pixmap, s: &str, size: f32, bold: bool, [x, y, w]: [f32; 3], align: u8, c: Color) {
        let l = if w > 0.0 { self.f.fit(s, px(size), bold, w) } else { self.f.line(s, px(size), bold, 0.0) };
        self.f.draw(pm, &l, x + match align { 0 => 0.0, 1 => (w - l.width) / 2.0, _ => w - l.width }, y + l.ascent, c, self.t);
    }
    /// Qt makes the semibold face bolder when it is asked for bold
    #[allow(clippy::too_many_arguments)]
    fn bold(&self, pm: &mut Pixmap, l: &Line, size: f32, x: f32, y: f32, c: Color) { self.f.draw_thick(pm, l, x, y, c, self.t, size * 0.023); }
    fn high(&self, size: f32, bold: bool) -> f32 { self.f.line("X", px(size), bold, 0.0).height.ceil() }
}
/// something drawn on a picture of its own, then faded and blurred. `max`: MultiEffect's blurMax
fn layer(c: &mut Canvas, alpha: f32, blur: f32, max: f32, k: f32, draw: impl FnOnce(&mut Canvas)) {
    if alpha <= 0.004 { return; }
    let Some(mut o) = c.other(c.width(), c.height()) else { return };
    draw(&mut o);
    if blur > 0.01 { o.soften(blur, k * max / 48.0); }
    if o.on_chip() { return c.lay(o, Look { alpha: alpha.min(1.0), ..Default::default() }); }
    blit(c, &o, (0, 0), alpha);
}
pub fn rounded(p: &mut Pixmap, r: f32) {
    let (w, h) = (p.width(), p.height());
    if let (Some(mut m), Some(q)) = (Mask::new(w, h), rrect(0.0, 0.0, w as f32, h as f32, r)) {
        m.fill_path(&q, FillRule::Winding, true, Transform::identity());
        p.apply_mask(&m);
    }
}

// ── the card ──

impl Card {
    pub fn new(spec: Spec) -> Card { Card { spec, back: None, still: None, film: false, wall: 0, words: None, drawn_at: [0.0; 3], ticks: None, deck: Deck::new() } }
    /// what it shows has changed
    pub fn stale(&mut self) { (self.still, self.words) = (None, None); }
    /// only the wallpaper has
    pub fn next_wall(&mut self) { (self.back, self.still, self.film) = (None, None, true); }
    /// so has what it lies on
    pub fn bare(&mut self) { (self.back, self.still, self.words, self.ticks, self.deck.strip) = (None, None, None, None, None); }
    fn dark(&self, d: &Skin) -> bool {
        match (self.spec.kind, self.spec.style) {
            (Kind::Clock | Kind::Player, Style::Light) => false,
            (Kind::Clock | Kind::Player, Style::Dark) => true,
            (Kind::Calendar, _) => self.spec.dark.unwrap_or(d.dark),
            _ => d.dark,
        }
    }
    /// `t`: the card's own corner → buffer. `at`: where it is on the screen
    fn ground(&mut self, c: &mut Canvas, d: &Data, t: Transform, at: (f32, f32)) {
        let (s, dark) = (d.skin, self.dark(d.skin));
        let [_, _, w, h] = self.spec.at.map(|v| v as f32);
        let r = self.spec.radius();
        let all = [0.0, 0.0, w, h];
        let kind = self.spec.kind;
        match self.spec.style {
            _ if kind == Kind::Image => {}
            Style::Normal => shaded(c, all, r, &if dark { [(0.0, hex(0x3A3A3D)), (1.0, hex(0x2A2A2D))] } else { [(0.0, hex(0xFFFFFF)), (1.0, hex(0xEFEFF3))] }, t),
            Style::Light | Style::Dark => {
                let tint = d.player.filter(|_| kind == Kind::Player).and_then(|p| p.tint);
                let face = |l: f32, m: f32, plain: u32| tint.map_or(hex(plain), |(h, s)| hsl(h, (s * m).min(0.7), l));
                shaded(c, all, r, &if dark { [(0.0, face(0.29, 0.75, 0x38393D)), (0.55, face(0.23, 0.75, 0x303135)), (1.0, face(0.15, 0.75, 0x242529))] }
                    else { [(0.0, face(0.92, 0.85, 0xE9EAEB)), (0.55, face(0.88, 0.85, 0xDFE0E2)), (1.0, face(0.83, 0.85, 0xD6D7DA))] }, t);
            }
            Style::Liquid => match s.wall.as_ref().and_then(|p| match c.chip().filter(|_| self.film) {
                Some(g) => { let b = behind_on(g, p, [at.0, at.1, w, h], s.blur + 11.0, self.wall)?; self.wall = b.id; Some(b) }
                None => behind(p, [at.0, at.1, w, h], s.blur + 11.0),
            }) {
                Some(b) => {
                    // light: the original has 0.45 + 0.9 * opacity, which is nearly plain white; here it stays glass
                    let tint = if dark { 0.06 + s.opacity * 0.5 } else { 0.29 + s.opacity * 0.5 }.min(0.92);
                    // the thickness, lens, colour split, tint and grain of the widgets' shader, in the units of `Slab`
                    let m = (90.0 / h).min(1.0);
                    let g = Slab { w, h, x: at.0, y: at.1, radius: r, thickness: 18.75 / m, strength: s.liquid * m, tint: tint / 0.55, rim: s.rim, grain: s.grain * 0.75, shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark, split: 1.0 / m, dock: false };
                    osd::slab(c, &g, &b, t);
                }
                None => {
                    let g = |r: f32, g: f32, b: f32, a: f32| rgba(r, g, b, a);
                    shaded(c, all, r, &if dark { [(0.0, g(0.22, 0.22, 0.25, 0.82)), (1.0, g(0.13, 0.13, 0.15, 0.82))] } else { [(0.0, g(1.0, 1.0, 1.0, 0.88)), (1.0, g(0.92, 0.92, 0.95, 0.88))] }, t);
                    if kind != Kind::Player { shaded(c, all, r, &[(0.0, g(1.0, 1.0, 1.0, if dark { 0.10 } else { 0.35 })), (0.6, g(1.0, 1.0, 1.0, 0.0))], t); }
                }
            },
        }
    }
    /// everything that lies on the card
    fn content(&mut self, o: &mut Canvas, d: &Data, p: Pen, now: Instant) {
        let (dark, t) = (self.dark(d.skin), p.t);
        match self.spec.kind {
            Kind::Weather => weather(o, &self.spec, d.weather, p, dark),
            Kind::Calendar => calendar(o, &self.spec, d.now, p, dark),
            Kind::Clock => clock(o, &self.spec, d.now, p, dark),
            Kind::Player => self.deck.draw(o, &self.spec, d, p, dark, now),
            Kind::Image => image(o, &self.spec, d.image, p, dark),
        }
        let [_, _, w, h] = self.spec.at.map(|v| v as f32);
        corner_border(o, [0.0, 0.0, w, h], self.spec.radius(), d.skin.edge, dark, t);
    }
    /// all of it. True: it goes on moving with the next frame
    pub fn draw(&mut self, c: &mut Canvas, d: &Data, f: &Fonts, t: Transform, at: (f32, f32), now: Instant) -> bool {
        let here = [t.tx, t.ty, t.sx];
        if here != self.drawn_at { self.bare(); self.drawn_at = here; }
        let p = Pen { f, t };
        let moving = self.spec.kind == Kind::Player && self.deck.moving(now);
        if moving { self.still = None; }
        if self.back.is_none() {
            let Some(mut o) = c.other(c.width(), c.height()) else { return false };
            self.ground(&mut o, d, t, at);
            self.back = Still::of(o);
        }
        if self.film && !moving && c.on_chip() && self.still.is_none() {
            if self.words.is_none() {
                let Some(mut o) = c.other(c.width(), c.height()) else { return false };
                self.content(&mut o, d, p, now);
                self.words = Still::of(o);
            }
            let Some(mut o) = c.other(c.width(), c.height()) else { return false };
            for s in [&self.back, &self.words].into_iter().flatten() { s.put(&mut o); }
            self.still = Still::of(o);
        }
        if self.still.is_none() {
            let Some(mut o) = c.other(c.width(), c.height()) else { return false };
            // while it moves there is no use in keeping it
            let o = if moving { &mut *c } else { &mut o };
            if let Some(b) = &self.back { b.put(o); }
            self.content(o, d, p, now);
            if !moving { self.still = self.kept(o); }
        }
        if !moving { if let Some(s) = &self.still { s.put(c); } }
        match self.spec.kind {
            Kind::Clock => {
                let dark = self.dark(d.skin);
                let k = self.ticks.get_or_insert_with(|| Ticks::new(&self.spec));
                k.draw(c, d.now.sec, dark, t);
                false
            }
            Kind::Player => self.deck.scroll(c, &self.spec, d, p, dark_fg2(self.dark(d.skin)), now) || moving,
            _ => false,
        }
    }
    /// only the ticks or the scrolling line are different: the chip needs no new pictures for that. None: it takes a whole one
    pub fn quick(&mut self, g: &Pass, d: &Data, f: &Fonts, t: Transform, now: Instant) -> Option<bool> {
        if !self.ready(t, now) { return None; }
        let Some(Still::Gpu(s)) = &self.still else { return None };
        let dark = self.dark(d.skin);
        if self.spec.kind != Kind::Clock { g.picture(s, [0.0, 0.0, s.w as f32, s.h as f32], 1.0); }
        Some(match self.spec.kind {
            Kind::Clock => { self.ticks.get_or_insert_with(|| Ticks::new(&self.spec)).turn(g, s, d.now.sec, dark, t); false }
            Kind::Player => self.deck.slide(g, &self.spec, d, Pen { f, t }, dark_fg2(dark), now),
            _ => false,
        })
    }
    /// as it is on the desktop, but for hands and moving pictures
    pub fn face(&self) -> Option<&Rc<Tex>> { if let Some(Still::Gpu(t)) = &self.still { Some(t) } else { None } }
    /// whether `quick` can do it: the pictures are there, made for this very place
    pub fn ready(&self, t: Transform, now: Instant) -> bool { [t.tx, t.ty, t.sx] == self.drawn_at && matches!(self.still, Some(Still::Gpu(_))) && !(self.spec.kind == Kind::Player && self.deck.moving(now)) }
    fn kept(&self, o: &mut Canvas) -> Option<Still> {
        let n = o.other(1, 1)?;
        Still::of(std::mem::replace(o, n))
    }
    /// the ticks of the clock that changed since the last picture, as a rectangle on the card; None: nothing to see
    pub fn ticked(&mut self, sec: f32) -> Option<[f32; 4]> { let k = self.ticks.as_mut()?; k.changed(sec) }
}
fn dark_fg2(dark: bool) -> Color { white(dark, if dark { 0.52 } else { 0.50 }) }

/// Qt.hsla
fn hsl(h: f32, s: f32, l: f32) -> Color {
    let k = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h = h * 6.0;
    let x = k * (1.0 - (h % 2.0 - 1.0).abs());
    let v = match h as i32 { 0 => [k, x, 0.0], 1 => [x, k, 0.0], 2 => [0.0, k, x], 3 => [0.0, x, k], 4 => [x, 0.0, k], _ => [k, 0.0, x] };
    let m = l - k / 2.0;
    rgba(v[0] + m, v[1] + m, v[2] + m, 1.0)
}

/// the wallpaper behind a rectangle of the screen, with room for blur and refraction
fn behind(wall: &Pixmap, [x, y, w, h]: [f32; 4], blur: f32) -> Option<Backdrop> {
    const ROOM: f32 = 82.0;
    let (x0, y0) = (((x - ROOM) / 2.0).floor(), ((y - ROOM) / 2.0).floor());
    let (bw, bh) = (((w + 2.0 * ROOM) / 2.0).ceil() as usize + 1, ((h + 2.0 * ROOM) / 2.0).ceil() as usize + 1);
    let (pw, ph) = (wall.width() as i32, wall.height() as i32);
    if pw == 0 || ph == 0 { return None; }
    // what lies beyond the edge of the screen: the original's coloured backdrop
    let beyond = |c: usize| {
        let f = c as f32 / bw as f32 * 2.0;
        let (a, b, f) = if f < 1.0 { ([0.184, 0.420, 1.0], [0.706, 0.298, 1.0], f) } else { ([0.706, 0.298, 1.0], [1.0, 0.541, 0.239], f - 1.0) };
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f)
    };
    let d = wall.data();
    let px = (0..bw * bh).map(|i| {
        let (x, y) = (x0 as i32 + (i % bw) as i32, y0 as i32 + (i / bw) as i32);
        if x < 0 || y < 0 || x >= pw || y >= ph { return beyond(i % bw); }
        let q = &d[((y * pw + x) * 4) as usize..];
        [q[0], q[1], q[2]].map(|v| v as f32 / 255.0)
    }).collect();
    let mut b = Backdrop { x: x0 * 2.0, y: y0 * 2.0, w: bw, h: bh, px, k: 0.5, id: fresh(), todo: None, ready: Default::default() };
    // MultiEffect works on a picture half as large when the blur is wide
    let ds = if blur >= 8.0 { 0.5 } else { 1.0 };
    b.soften_at((blur * 1.4 * ds / 64.0).min(1.0), 0.5 / ds);
    Some(b)
}

/// the same on the graphics chip, for a wallpaper that is another one with every frame; `old`: takes the place of this picture
fn behind_on(g: &Rc<Gpu>, wall: &Arc<Pixmap>, [x, y, w, h]: [f32; 4], blur: f32, old: u64) -> Option<Backdrop> {
    const ROOM: f32 = 82.0;
    let (x0, y0) = (((x - ROOM) / 2.0).floor(), ((y - ROOM) / 2.0).floor());
    let (bw, bh) = (((w + 2.0 * ROOM) / 2.0).ceil() as usize + 1, ((h + 2.0 * ROOM) / 2.0).ceil() as usize + 1);
    let raw = g.canvas(bw as u32, bh as u32, true)?;
    let p = g.on(&raw, true);
    let mut beyond = Pixmap::new(65, 1)?;
    for (i, o) in beyond.data_mut().chunks_exact_mut(4).enumerate() {
        let f = i as f32 / 32.0;
        let (a, b, f) = if f < 1.0 { ([0.184, 0.420, 1.0], [0.706, 0.298, 1.0], f) } else { ([0.706, 0.298, 1.0], [1.0, 0.541, 0.239], f - 1.0) };
        for c in 0..3 { o[c] = ((a[c] + (b[c] - a[c]) * f) * 255.0f32) as u8; }
        o[3] = 255;
    }
    p.picture(&g.upload(&beyond), [0.0, 0.0, bw as f32, bh as f32], 1.0);
    p.picture(&g.keep(wall), [-x0, -y0, wall.width() as f32, wall.height() as f32], 1.0);
    let ds = if blur >= 8.0 { 0.5 } else { 1.0 };
    let t = g.mixed(&raw, glass::soft((blur * 1.4 * ds / 64.0).min(1.0), 0.5 / ds))?;
    let id = fresh();
    g.swap(old, id, t);
    Some(Backdrop { x: x0 * 2.0, y: y0 * 2.0, w: bw, h: bh, px: vec![], k: 0.5, id, todo: None, ready: Default::default() })
}

// ── weather ──

fn weather(c: &mut Canvas, sp: &Spec, d: &Weather, p: Pen, dark: bool) {
    let (s, t) = (sp.s(), p.t);
    let [_, _, w, h] = sp.at.map(|v| v as f32);
    let pad = 15.0 * s;
    let (fg, sub, hour, line) = (if dark { white(true, 0.96) } else { white(false, 0.86) }, white(dark, if dark { 0.62 } else { 0.52 }), white(dark, if dark { 0.85 } else { 0.70 }), white(dark, if dark { 0.16 } else { 0.12 }));
    let ready = !d.days.is_empty() || d.ready;
    let (text, kind) = if ready { condition(d.code, d.day) } else { (if d.failed { "Unavailable" } else { "Loading…" }, "cloud") };
    let city = if ready { d.city.as_str() } else { "—" };
    // city and arrow
    let room = 158.0 * s - 2.0 * pad - if d.located { 14.0 * s } else { 0.0 };
    let (cy, th) = (pad - s, p.high(15.0 * s, true));
    let cw = p.f.fit(city, px(15.0 * s), true, room).width.ceil().min(room);
    p.text(c, city, 15.0 * s, true, [pad, cy, room], 0, fg);
    if d.located {
        let a = 9.0 * s;
        let q = t.pre_translate(pad + cw + 4.0 * s, cy + (th - a) / 2.0 + s).pre_scale(a, a);
        poly(c, &[(1.0, 0.0), (0.05, 0.42), (0.58, 0.46), (0.62, 1.0)], if dark { Color::WHITE } else { hex(0x1c1c1e) }, q);
    }
    let big = if ready { format!("{}°", d.temp) } else { "–°".into() };
    p.text(c, &big, 46.0 * s, false, [pad - s, 30.0 * s, 0.0], 0, fg);
    // condition, highest and lowest
    let large = sp.size == Size::Large;
    let cw = if large { 150.0 * s } else { 158.0 * s - 2.0 * pad };
    let x = if large { w - pad - cw } else { pad };
    let (icon, row) = (matches!(kind, "sun" | "moon"), p.high(14.0 * s, true));
    let tall = if icon { 24.0 * s } else { 0.0 } + 2.0 * row + s;
    let mut y = if large { 36.0 * s } else { 158.0 * s - pad + s - tall };
    let al = if large { 2 } else { 0 };
    if icon {
        sky(c, kind, 20.0 * s, if large { x + cw - 20.0 * s } else { x }, y, t);
        y += 24.0 * s;
    }
    p.text(c, text, 14.0 * s, true, [x, y, cw], al, fg);
    let hl = if ready { format!("H:{}° L:{}°", d.hi, d.lo) } else { " ".into() };
    p.text(c, &hl, 14.0 * s, true, [x, y + row + s, 0.0f32.max(cw)], al, fg);
    let column = |c: &mut Canvas, x: f32, y: f32, cw: f32, o: &super::weather::Hour| {
        p.text(c, &o.at, 12.0 * s, true, [x, y, cw], 1, hour);
        let y = y + p.high(12.0 * s, true) + 3.0 * s;
        let z = 18.0 * s;
        sky(c, o.kind, z, x + (cw - z) / 2.0, y + s, t);
        p.text(c, &format!("{}°", o.temp), 15.0 * s, true, [x, y + 23.0 * s, cw], 1, fg);
    };
    match sp.size {
        Size::Small => {}
        Size::Medium => {
            fill(c, 164.0 * s, 16.0 * s, 1.0, h - 32.0 * s, 0.0, line, t);
            let cw = (w - 172.0 * s - pad + 4.0 * s) / 4.0;
            let tall = p.high(12.0 * s, true) + 26.0 * s + p.high(15.0 * s, true);
            for (i, o) in d.hours.iter().take(4).enumerate() { column(c, 172.0 * s + i as f32 * cw, middle(h) - middle(tall), cw, o); }
        }
        Size::Large => {
            fill(c, pad, 134.0 * s, w - 2.0 * pad, 1.0, 0.0, line, t);
            let cw = (w - 2.0 * pad) / 6.0;
            for (i, o) in d.hours.iter().take(6).enumerate() { column(c, pad + i as f32 * cw, 142.0 * s, cw, o); }
            fill(c, pad, 206.0 * s, w - 2.0 * pad, 1.0, 0.0, line, t);
            let days = &d.days[..d.days.len().min(5)];
            let (min, max) = (days.iter().map(|d| d.lo).min().unwrap_or(0) as f32, days.iter().map(|d| d.hi).max().unwrap_or(0) as f32);
            let span = (max - min).max(1.0);
            let dw = w - 2.0 * pad;
            for (i, o) in days.iter().enumerate() {
                let (y, rh) = ((210.0 + 27.0 * i as f32) * s, 27.0 * s);
                let ty = y + (rh - row) / 2.0;
                p.text(c, &o.name, 14.0 * s, true, [pad, ty, 66.0 * s], 0, fg);
                sky(c, o.kind, 18.0 * s, pad + 72.0 * s, y + (rh - 18.0 * s) / 2.0, t);
                let num = |c: &mut Canvas, v: i32, x: f32, col: Color| {
                    let l = p.f.line(&format!("{v}°"), px(14.0 * s), true, 0.0);
                    p.f.draw(c, &l, x + 32.0 * s - l.width, ty + l.ascent, col, t);
                };
                num(c, o.lo, pad + 104.0 * s, sub);
                let (bx, bw, bh) = (pad + 144.0 * s, dw - 182.0 * s, 4.0 * s);
                let by = y + (rh - bh) / 2.0;
                fill(c, bx, by, bw, bh, bh / 2.0, white(dark, if dark { 0.22 } else { 0.14 }), t);
                fill(c, bx + bw * (o.lo as f32 - min) / span, by, (bw * (o.hi - o.lo) as f32 / span).max(bh), bh, bh / 2.0, white(dark, if dark { 0.85 } else { 0.62 }), t);
                num(c, o.hi, pad + dw - 32.0 * s, fg);
            }
        }
    }
}
/// what Open-Meteo's numbers mean: the words, the picture
pub fn condition(code: i32, day: bool) -> (&'static str, &'static str) {
    match code {
        0 => if day { ("Sunny", "sun") } else { ("Clear", "moon") },
        1 => if day { ("Mostly Sunny", "sun") } else { ("Mostly Clear", "moon") },
        2 => ("Partly Cloudy", "partly"),
        45 | 48 => ("Foggy", "fog"),
        51 | 53 | 55 => ("Drizzle", "rain"),
        56 | 57 => ("Freezing Drizzle", "rain"),
        61 => ("Light Rain", "rain"),
        63 => ("Rain", "rain"),
        65 => ("Heavy Rain", "rain"),
        66 | 67 => ("Freezing Rain", "rain"),
        71 => ("Light Snow", "snow"),
        73 => ("Snow", "snow"),
        75 | 77 => ("Heavy Snow", "snow"),
        80 | 81 => ("Showers", "rain"),
        82 => ("Heavy Showers", "rain"),
        85 | 86 => ("Snow Showers", "snow"),
        95 | 96 | 99 => ("Thunderstorms", "storm"),
        _ => ("Cloudy", "cloud"),
    }
}
/// WeatherIcon; the original only ever shows these two
fn sky(pm: &mut Pixmap, kind: &str, size: f32, x: f32, y: f32, t: Transform) {
    let t = t.pre_translate(x, y).pre_scale(size, size);
    let disc = |pm: &mut Pixmap, r: f32, (a, b): (Point, Point), (c1, c2): (u32, u32)| {
        if let (Some(p), Some(g)) = (PathBuilder::from_circle(0.5, 0.5, r), gradient(a, b, vec![GradientStop::new(0.0, hex(c1)), GradientStop::new(1.0, hex(c2))])) { pm.fill_path(&p, &g, FillRule::Winding, t, None); }
    };
    match kind {
        "sun" => {
            let r = 0.26;
            let mut b = PathBuilder::new();
            for i in 0..8 {
                let (s, c) = (i as f32 * PI / 4.0).sin_cos();
                b.move_to(0.5 + c * (r + 0.09), 0.5 + s * (r + 0.09));
                b.line_to(0.5 + c * (r + 0.20), 0.5 + s * (r + 0.20));
            }
            if let Some(p) = b.finish() { pm.stroke_path(&p, &paint(hex(0xFFD23F)), &Stroke { width: 0.075f32.max(1.0 / size), line_cap: LineCap::Round, ..Default::default() }, t, None); }
            disc(pm, r, (Point::from_xy(0.5, 0.5 - r), Point::from_xy(0.5, 0.5 + r)), (0xFFE066, 0xFFB800));
        }
        "moon" => {
            let r = 0.34;
            let Some(mut o) = Pixmap::new(pm.width(), pm.height()) else { return };
            disc(&mut o, r, (Point::from_xy(0.5 - r, 0.5 - r), Point::from_xy(0.5 + r, 0.5 + r)), (0xF4F1DE, 0xC9C6B0));
            let cut = Paint { blend_mode: BlendMode::DestinationOut, ..paint(Color::BLACK) };
            if let Some(p) = PathBuilder::from_circle(0.5 + 0.55 * r, 0.5 - 0.35 * r, 0.82 * r) { o.fill_path(&p, &cut, FillRule::Winding, t, None); }
            pm.draw_pixmap(0, 0, o.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        _ => {}
    }
}
fn poly(pm: &mut Pixmap, v: &[(f32, f32)], c: Color, t: Transform) {
    let mut b = PathBuilder::new();
    for (i, p) in v.iter().enumerate() { if i == 0 { b.move_to(p.0, p.1) } else { b.line_to(p.0, p.1) } }
    b.close();
    if let Some(p) = b.finish() { pm.fill_path(&p, &paint(c), FillRule::Winding, t, None); }
}

// ── calendar ──

/// weekday of the first (0 = Sunday), number of days
fn month(d: &Date) -> (i32, i32) {
    let n = match d.month { 1 => 28 + (d.year % 4 == 0 && (d.year % 100 != 0 || d.year % 400 == 0)) as i32, 3 | 5 | 8 | 10 => 30, _ => 31 };
    ((d.weekday - (d.day - 1)).rem_euclid(7), n)
}
fn calendar(c: &mut Canvas, sp: &Spec, d: Date, p: Pen, dark: bool) {
    let (s, t) = (sp.s(), p.t);
    let [_, _, w, h] = sp.at.map(|v| v as f32);
    let pad = 15.0 * s;
    let (fg, sub, line) = (if dark { white(true, 0.96) } else { white(false, 0.86) }, white(dark, if dark { 0.55 } else { 0.45 }), white(dark, if dark { 0.16 } else { 0.12 }));
    let red = hex(if dark { 0xFF453A } else { 0xFF3B30 });
    // x, y, width, height of the letters and of a row, sizes of letters, numbers and circle
    let g = match sp.size {
        Size::Small => [12.0, 32.0, 134.0, 16.0, 16.7, 10.5, 11.5, 17.0],
        Size::Medium => [172.0, 11.0, 152.0, 18.0, 19.5, 11.0, 12.5, 18.0],
        Size::Large => [15.0, 58.0, 308.0, 24.0, 44.0, 13.0, 19.0, 33.0],
    };
    let r = |i: usize| whole(g[i] * s);
    let (gx, gy, cw, wh, rh) = (r(0), r(1), r(2) / 7.0, r(3), r(4));
    let circ = 2.0 * whole(g[7] * s / 2.0);
    for (i, l) in ["S", "M", "T", "W", "T", "F", "S"].iter().enumerate() {
        let (lw, lh) = (p.f.line(l, px(g[5] * s), true, 0.0).width.ceil(), p.high(g[5] * s, true));
        p.text(c, l, g[5] * s, true, [gx + whole((i as f32 + 0.5) * cw - lw / 2.0), gy + whole((wh - lh) / 2.0), 0.0], 0, sub);
    }
    let (lead, days) = month(&d);
    let nh = p.high(g[6] * s, true);
    for day in 1..=days {
        let i = day - 1 + lead;
        let x = gx + whole(((i % 7) as f32 + 0.5) * cw) - circ / 2.0;
        let y = gy + wh + (i / 7) as f32 * rh + whole((rh - circ) / 2.0);
        let today = day == d.day;
        if today { fill(c, x, y, circ, circ, circ / 2.0, red, t); }
        let l = p.f.line(&day.to_string(), px(g[6] * s), true, 0.0);
        let at = (x + (circ - l.width) / 2.0, y + (circ - nh) / 2.0 + l.ascent);
        if today { p.bold(c, &l, g[6] * s, at.0, at.1, Color::WHITE) } else { p.f.draw(c, &l, at.0, at.1, fg, t) }
    }
    let name = MONTHS[d.month.clamp(0, 11) as usize];
    match sp.size {
        Size::Small => {
            let l = p.f.line(&name.to_uppercase(), px(13.0 * s), true, 0.0);
            p.bold(c, &l, 13.0 * s, 13.0 * s, 10.0 * s + l.ascent, red);
        }
        Size::Medium => {
            fill(c, 164.0 * s, 16.0 * s, 1.0, h - 32.0 * s, 0.0, line, t);
            let l = p.f.fit(&DAYS[d.weekday.clamp(0, 6) as usize].to_uppercase(), px(13.0 * s), true, 142.0 * s);
            p.bold(c, &l, 13.0 * s, pad, 14.0 * s + l.ascent, red);
            p.text(c, &d.day.to_string(), 58.0 * s, false, [pad - s, 30.0 * s, 0.0], 0, fg);
            p.text(c, &format!("{name} {}", d.year), 14.0 * s, true, [pad, h - pad + s - p.high(14.0 * s, true), 142.0 * s], 0, sub);
        }
        Size::Large => {
            let mw = p.f.line(name, px(26.0 * s), true, 0.0).width.ceil();
            p.text(c, name, 26.0 * s, true, [pad, 13.0 * s, 0.0], 0, red);
            p.text(c, &d.year.to_string(), 26.0 * s, true, [pad + mw + 7.0 * s, 13.0 * s, 0.0], 0, sub);
            fill(c, pad, gy + wh, w - 2.0 * pad, 1.0, 0.0, line, t);
        }
    }
}

// ── clock ──

/// scale of the clock's face
fn unit(sp: &Spec) -> f32 { sp.at[2].min(sp.at[3]) as f32 / 158.0 }
fn clock(c: &mut Canvas, sp: &Spec, d: Date, p: Pen, dark: bool) {
    let u = unit(sp);
    let [_, _, w, h] = sp.at.map(|v| v as f32);
    // the original's label: its host never says which city
    let l = p.f.line("RIY", px(11.5 * u), true, 0.4 * u);
    p.bold(c, &l, 11.5 * u, (w - l.width) / 2.0, 0.20 * h - l.height.ceil() / 2.0 + l.ascent, white(dark, if dark { 0.55 } else { 0.46 }));
    let text = format!("{}:{:02}", (d.hour + 11) % 12 + 1, d.min);
    // the largest whole size that fits
    let (sx, sy) = (0.94, 1.14);
    let (room, high) = ((w - 56.0 * u) / sx, 64.0 * u * 1.25);
    let most = px(64.0 * u) as i32;
    let line = |n: i32| p.f.figures(&text, n as f32, true, -2.2 * u);
    let l = (10..=most).rev().map(line).find(|l| l.width <= room && l.height <= high).unwrap_or_else(|| line(10));
    let q = p.t.pre_translate(w / 2.0, h / 2.0 - u).pre_scale(sx, sy);
    p.f.draw(c, &l, -l.width / 2.0, -l.height / 2.0 + l.ascent, if dark { rgba(1.0, 1.0, 1.0, 0.96) } else { rgba(0.047, 0.051, 0.059, 0.96) }, q);
}
/// the sixty ticks around the face. Only those that look different are drawn again
struct Ticks {
    /// middle, direction (sine, cosine)
    at: Vec<(f32, f32, f32, f32)>,
    /// length, width
    size: (f32, f32),
    shown: [u8; 60],
    next: [u8; 60],
    pm: Option<Arc<Pixmap>>,
    /// one tick, upright, and whether it is a light one
    one: Option<(Tex, bool)>,
    /// the whole face for the chip, and what it was made from
    face: Option<(Tex, Rc<Tex>)>,
}
impl Ticks {
    fn new(sp: &Spec) -> Ticks {
        let u = unit(sp);
        let (w, h) = (sp.at[2] as f32, sp.at[3] as f32);
        let (inset, len) = (9.0 * u, 5.6 * u);
        let (hw, hh) = (w / 2.0 - inset, h / 2.0 - inset);
        let r = (sp.radius() - inset).max(4.0 * u);
        let (cx, cy) = (hw - r, hh - r);
        let at = (0..60).map(|i| {
            // its ray from the middle meets a rounded rectangle
            let (dx, c) = (i as f32 * PI / 30.0).sin_cos();
            let (dy, ax, ay) = (-c, dx.abs(), c.abs());
            let mut k = (if ax > 1e-6 { hw / ax } else { 1e9 }).min(if ay > 1e-6 { hh / ay } else { 1e9 });
            if ax * k > cx && ay * k > cy {
                let b = ax * cx + ay * cy;
                k = b + (b * b - (cx * cx + cy * cy - r * r)).max(0.0).sqrt();
            }
            (w / 2.0 + dx * (k - len / 2.0), h / 2.0 + dy * (k - len / 2.0), dx, dy)
        }).collect();
        Ticks { at, size: (len, 1.7 * u), shown: [0; 60], next: [0; 60], pm: None, one: None, face: None }
    }
    /// strength of every tick: the seconds gone by are a trail that gets stronger towards now
    fn levels(sec: f32) -> [u8; 60] {
        std::array::from_fn(|i| {
            let i = i as f32;
            let past = 0.40 + 0.58 * (i / sec.max(1.0)).min(1.0);
            let ahead = 0.12 + 0.28 * ((i - sec) / (60.0 - sec).max(1.0)).clamp(0.0, 1.0);
            ((ahead + (past - ahead) * (sec - i).clamp(0.0, 1.0)) * 255.0).round() as u8
        })
    }
    fn changed(&mut self, sec: f32) -> Option<[f32; 4]> {
        self.next = Ticks::levels(sec);
        if self.pm.is_none() && self.one.is_none() { return Some([-1e4, -1e4, 2e4, 2e4]); }
        let r = self.size.0 / 2.0 + self.size.1;
        let b = self.at.iter().zip(self.shown.iter().zip(&self.next)).filter(|t| t.1.0 != t.1.1).fold([1e9f32, 1e9, -1e9, -1e9], |b, t| [b[0].min(t.0.0 - r), b[1].min(t.0.1 - r), b[2].max(t.0.0 + r), b[3].max(t.0.1 + r)]);
        (b[2] > b[0]).then_some([b[0], b[1], b[2] - b[0], b[3] - b[1]])
    }
    fn turn(&mut self, g: &Pass, still: &Rc<Tex>, sec: f32, dark: bool, t: Transform) {
        self.next = Ticks::levels(sec);
        let (len, wide) = self.size;
        let n = ((len + 2.0) * t.sx).ceil() as u32 | 1;
        if self.one.as_ref().is_none_or(|o| o.1 != dark || o.0.w != 2 * n) {
            // twice as large, turning it keeps it sharp
            let Some(mut p) = Pixmap::new(2 * n, 2 * n) else { return };
            let q = Transform::from_translate(n as f32, n as f32).pre_scale(2.0 * t.sx, 2.0 * t.sx);
            fill(&mut p, -wide / 2.0, -len / 2.0, wide, len, wide / 2.0, if dark { Color::WHITE } else { rgba(0.047, 0.051, 0.059, 1.0) }, q);
            self.one = Some((g.gpu().upload(&p), dark));
            self.face = None;
        }
        let (w, h) = (still.w as f32, still.h as f32);
        let all = self.face.as_ref().is_none_or(|f| !Rc::ptr_eq(&f.1, still));
        if all {
            let Some(f) = g.gpu().canvas(still.w, still.h, false) else { return };
            g.gpu().on(&f, true).picture(still, [0.0, 0.0, w, h], 1.0);
            self.face = Some((f, still.clone()));
        }
        let (Some((p, _)), Some((f, _))) = (&self.one, &self.face) else { return };
        let on = g.gpu().on(f, false);
        // first what lies below the changed ones, then the ticks: neighbours may touch
        let new: Vec<usize> = (0..60).filter(|i| all || self.shown[*i] != self.next[*i]).collect();
        let place = |i: usize| { let (x, y, dx, dy) = self.at[i]; (t.tx + x * t.sx, t.ty + y * t.sy, dx, dy) };
        for i in new.iter().filter(|_| !all) {
            let (x, y, dx, dy) = place(*i);
            let (a, b) = ((dx.abs() * len + dy.abs() * wide) / 2.0 * t.sx + 1.0, (dy.abs() * len + dx.abs() * wide) / 2.0 * t.sx + 1.0);
            let (x0, y0) = ((x - a).floor(), (y - b).floor());
            let r = [x0, y0, (x + a).ceil() - x0, (y + b).ceil() - y0];
            on.draw(Prog::Area, r, 1.0, &[r, [0.0; 4], [0.0; 4], [r[0] / w, r[1] / h, r[2] / w, r[3] / h]], [Some(still), None], false);
        }
        for i in &new {
            let (x, y, dx, dy) = place(*i);
            on.turned(p, (x, y), n as f32, (-dy, dx), self.next[*i] as f32 / 255.0 * if dark { 0.9 } else { 1.0 });
        }
        g.picture(f, [0.0, 0.0, w, h], 1.0);
        (self.shown, self.pm) = (self.next, None);
    }
    fn draw(&mut self, c: &mut Canvas, sec: f32, dark: bool, t: Transform) {
        self.next = Ticks::levels(sec);
        let all = self.pm.as_ref().is_none_or(|p| (p.width(), p.height()) != (c.width(), c.height()));
        let mut p = match self.pm.take().filter(|_| !all).map(Arc::try_unwrap) { Some(Ok(p)) => p, Some(Err(p)) => (*p).clone(), None => match Pixmap::new(c.width(), c.height()) { Some(p) => p, None => return } };
        let (len, wide) = self.size;
        let r = len / 2.0 + wide;
        for (i, (x, y, dx, dy)) in self.at.iter().enumerate() {
            if !all && self.shown[i] == self.next[i] { continue; }
            let clear = Paint { blend_mode: BlendMode::Clear, anti_alias: false, ..paint(Color::BLACK) };
            if let Some(q) = resvg::tiny_skia::Rect::from_xywh(x - r, y - r, 2.0 * r, 2.0 * r).filter(|_| !all) { p.fill_rect(q, &clear, t, None); }
            let a = self.next[i] as f32 / 255.0 * if dark { 0.9 } else { 1.0 };
            let col = if dark { rgba(1.0, 1.0, 1.0, a) } else { rgba(0.047, 0.051, 0.059, a) };
            // a pill, as the original's rounded rectangle
            let q = t.pre_concat(Transform::from_row(-dy, *dx, *dx, *dy, *x, *y));
            fill(&mut p, -wide / 2.0, -len / 2.0, wide, len, wide / 2.0, col, q);
        }
        (self.shown, self.face) = (self.next, None);
        blit(c, &p, (0, 0), 1.0);
        self.pm = Some(Arc::new(p));
    }
}

// ── picture ──

fn image(c: &mut Canvas, sp: &Spec, d: Option<&Option<Pic>>, p: Pen, dark: bool) {
    let [_, _, w, h] = sp.at.map(|v| v as f32);
    let r = sp.radius();
    if let Some(Some(q)) = d {
        // prepared for exactly this size
        let at = Transform::from_translate(p.t.tx.round(), p.t.ty.round());
        let (kx, ky) = (w * p.t.sx / q.0.width() as f32, h * p.t.sy / q.0.height() as f32);
        let whole = (kx - 1.0).abs() < 0.01 && (ky - 1.0).abs() < 0.01;
        c.draw_pixmap(0, 0, q.0.as_ref().as_ref(), &PixmapPaint { quality: if whole { resvg::tiny_skia::FilterQuality::Nearest } else { resvg::tiny_skia::FilterQuality::Bilinear }, ..Default::default() }, if whole { at } else { at.pre_scale(kx, ky) }, None);
        return;
    }
    super::panel::framed(c, [0.0, 0.0, w, h], r, if dark { rgba(0.16, 0.16, 0.18, 0.92) } else { rgba(0.92, 0.92, 0.94, 0.95) }, rgba(1.0, 1.0, 1.0, 0.12), p.t);
    let text = if sp.src.is_empty() { tr("No image") } else if d.is_none() { String::new() } else { tr("Image not found") };
    let size = 14.0 * sp.s();
    let v = super::panes::lines(p.f, &text, px(size), false, w - 24.0, 4);
    let lh = p.high(size, false);
    for (i, l) in v.iter().enumerate() { p.text(c, l, size, false, [12.0, (h - lh * v.len() as f32) / 2.0 + i as f32 * lh, w - 24.0], 1, white(dark, if dark { 0.5 } else { 0.45 })); }
}

// ── music ──

/// where things are, in the original's units; `k` turns them into pixels
struct Plan { k: f32, w: f32, h: f32, size: Size }
const MX: f32 = 23.0;
impl Plan {
    fn of(sp: &Spec) -> Plan {
        let (w, h) = (sp.at[2] as f32, sp.at[3] as f32);
        let k = 0.8 * match sp.size { Size::Small => w / 202.0, Size::Medium => h / 202.0, Size::Large => w / 446.0 };
        Plan { k, w: w / k, h: h / k, size: sp.size }
    }
    fn art(&self) -> f32 { match self.size { Size::Small => 110.0, Size::Medium => self.h - 142.0, Size::Large => self.h - 218.0 } }
    /// left edge, middle of the title, middle of the line below, room taken on the right
    fn text(&self) -> (f32, f32, f32, f32) {
        match self.size {
            Size::Small => (MX, self.h - 60.0, self.h - 31.0, 0.0),
            Size::Medium => (MX + self.art() + 18.0, 23.0 + self.art() / 2.0 - 16.0, 23.0 + self.art() / 2.0 + 16.0, 50.0),
            Size::Large => (MX, self.h - 165.0, self.h - 137.5, 0.0),
        }
    }
    /// a button's rectangle and the size of its glyph
    fn button(&self, b: Btn, playing: bool) -> Option<([f32; 4], (f32, f32))> {
        let cy = self.h - 44.0;
        if self.size == Size::Small { return (b == Btn::Play).then_some(([self.w - MX - 46.0, 23.0, 46.0, 46.0], (22.0, 26.0))); }
        let at = |x: f32, w: f32, h: f32| [x - w / 2.0, cy - h / 2.0, w, h];
        Some(match b {
            Btn::Shuffle => (at(47.0, 44.0, 44.0), (26.0, 21.0)),
            Btn::Previous => (at(0.30 * self.w, 56.0, 44.0), (44.0, 25.0)),
            Btn::Play => (at(0.50 * self.w, 56.0, 52.0), (if playing { 30.0 } else { 32.0 }, 38.0)),
            Btn::Next => (at(0.70 * self.w, 56.0, 44.0), (44.0, 25.0)),
            Btn::Repeat => (at(self.w - 47.0, 44.0, 44.0), (26.0, 22.0)),
            Btn::Lyrics => ([self.w - MX - 40.0, 18.0, 40.0, 40.0], (22.0, 20.0)),
        })
    }
    /// the bar: left, middle, width
    fn bar(&self) -> (f32, f32, f32) { (MX, self.h - 95.5, self.w - 2.0 * MX) }
    fn lyrics(&self, on: bool) -> [f32; 4] { [MX, 16.0, self.w - 2.0 * MX - 52.0, if on { self.h - 84.0 } else { self.h - 109.5 } - 16.0] }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn { Shuffle, Previous, Play, Next, Repeat, Lyrics }
const ALL: [Btn; 6] = [Btn::Shuffle, Btn::Previous, Btn::Play, Btn::Next, Btn::Repeat, Btn::Lyrics];

/// what moves on a player, and what the pointer does to it
pub struct Deck {
    pub lyrics: bool,
    /// 1 = the lyrics are open: opacity, scale
    open: [Ease; 2],
    /// button under the pointer, held down; its scale
    pub down: Option<Btn>,
    press: [Ease; 6],
    /// play turning into pause
    playing: Option<bool>,
    morph: Ease,
    /// back and forward: when clicked
    nudge: [Option<Instant>; 2],
    /// the bar: pointer on it, its height, being dragged, value shown until the player has followed
    near: bool,
    thick: Ease,
    drag: Option<f32>,
    held: Option<(f32, Instant)>,
    /// the line that is sung: which, how far the list has moved, changes of the lines' looks
    line: Option<i32>,
    was: i32,
    offset: Ease,
    turn: Ease,
    /// lyrics without times are scrolled by hand
    free: f32,
    grab: Option<(f32, f32)>,
    /// title and the time its text started to scroll
    marquee: (String, Instant),
    /// it rests until then
    rest: Option<Instant>,
    /// its text for the chip
    strip: Option<(Tex, String, [f32; 4])>,
}
impl Deck {
    pub fn new() -> Deck {
        let e = Ease::still;
        Deck { lyrics: false, open: [e(0.0); 2], down: None, press: [e(1.0); 6], playing: None, morph: e(1.0), nudge: [None; 2], near: false, thick: e(7.0), drag: None, held: None, line: None, was: -1, offset: e(0.0), turn: e(1.0), free: 0.0, grab: None, marquee: (String::new(), Instant::now()), rest: None, strip: None }
    }
    pub fn moving(&self, now: Instant) -> bool {
        self.open.iter().chain(&self.press).chain([&self.morph, &self.thick, &self.offset, &self.turn]).any(|e| !e.done(now)) || self.nudge.iter().flatten().any(|t| now.duration_since(*t) < Duration::from_millis(410))
    }
    /// position as it is shown: 0..1
    fn frac(&self, p: &Player, now: Instant) -> f32 {
        if let Some(d) = self.drag { return d; }
        if let Some((v, _)) = self.held.filter(|h| now < h.1) { return v; }
        if p.length > 0.0 { (p.position(now) / p.length).clamp(0.0, 1.0) as f32 } else { 0.0 }
    }
    /// take over what the player says. `animate`: false when it is drawn for the first time
    pub fn follow(&mut self, d: &Data, f: &Fonts, sp: &Spec, now: Instant) {
        let playing = d.player.is_some_and(|p| p.playing);
        if self.playing != Some(playing) {
            if self.playing.is_some() {
                self.morph = Ease::still(0.0);
                self.morph.go(now, 1.0, 340.0, Curve::OutCubic);
            }
            self.playing = Some(playing);
        }
        let i = d.player.map_or(-1, |p| d.words.line_at(p.position(now)));
        if self.line != Some(i) {
            let first = self.line.is_none();
            self.was = self.line.unwrap_or(-1);
            self.line = Some(i);
            let to = self.tops(d.words, f, sp).get(i.max(0) as usize).copied().unwrap_or(0.0);
            if first || !self.lyrics { (self.offset, self.turn) = (Ease::still(to), Ease::still(1.0)); } else {
                self.offset.go(now, to, 650.0, Curve::InOutQuad);
                self.turn = Ease::still(0.0);
                self.turn.go(now, 1.0, 480.0, Curve::OutCubic);
            }
        }
    }
    /// where every verse begins, and the end of the last one
    fn tops(&self, w: &Words, f: &Fonts, sp: &Spec) -> Vec<f32> {
        let p = Plan::of(sp);
        let (size, room) = (px(25.0 * p.k), p.lyrics(true)[2] * p.k);
        let lh = f.line("X", size, true, 0.0).height.ceil();
        let mut y = 0.0;
        let mut v = vec![0.0];
        for l in &w.lines { y += verse(f, l, size, room).len() as f32 * lh + 12.0 * p.k; v.push(y); }
        v
    }
    /// when something changes although nobody does anything
    pub fn next(&self, d: Option<&Player>, w: &Words, now: Instant) -> Option<Instant> {
        let p = d?;
        let mut v = vec![self.held.map(|h| h.1), self.rest];
        if p.playing && !self.lyrics && self.drag.is_none() && p.length > 0.0 {
            // the next full second
            let at = p.position(now);
            v.push(Some(now + Duration::from_secs_f64((1.001 - at.fract()) / p.rate())));
        }
        if p.playing && self.lyrics { v.push(w.next(p.position(now)).map(|s| now + Duration::from_secs_f64(s.max(0.0) / p.rate() + 0.001))); }
        v.into_iter().flatten().filter(|t| *t > now).min()
    }
    pub fn hit(&self, sp: &Spec, d: Option<&Player>, x: f32, y: f32) -> Option<Btn> {
        let (p, d) = (Plan::of(sp), d?);
        let (x, y) = (x / p.k, y / p.k);
        ALL.into_iter().filter(|b| match b { Btn::Shuffle => d.shuffle.is_some(), Btn::Repeat => d.repeat.is_some(), _ => true })
            .find(|b| p.button(*b, d.playing).is_some_and(|(r, _)| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]))
    }
    /// 0..1 along the bar
    fn along(&self, sp: &Spec, x: f32) -> f32 { let p = Plan::of(sp); let b = p.bar(); ((x / p.k - b.0) / b.2).clamp(0.0, 1.0) }
    fn on_bar(&self, sp: &Spec, d: Option<&Player>, x: f32, y: f32) -> bool {
        let p = Plan::of(sp);
        let b = p.bar();
        sp.size != Size::Small && !self.lyrics && d.is_some_and(|d| d.can_seek && d.length > 0.0) && x >= b.0 * p.k && x <= (b.0 + b.2) * p.k && (y / p.k - b.1).abs() <= 14.0 + 3.5
    }
    /// true: something looks different
    pub fn motion(&mut self, sp: &Spec, d: Option<&Player>, x: f32, y: f32, now: Instant) -> bool {
        if self.drag.is_some() { self.drag = Some(self.along(sp, x)); return true; }
        if let Some((from, was)) = self.grab { self.free = was + from - y; return true; }
        let on = self.on_bar(sp, d, x, y);
        let new = on != self.near;
        self.near = on;
        self.thick.go(now, if on { 11.0 } else { 7.0 }, 140.0, Curve::OutCubic);
        new
    }
    pub fn leave(&mut self, now: Instant) -> bool {
        if self.drag.is_some() { return false; }
        self.thick.go(now, 7.0, 140.0, Curve::OutCubic);
        self.grab = None;
        std::mem::take(&mut self.near)
    }
    pub fn hand(&self, sp: &Spec, d: &Data, x: f32, y: f32) -> bool { self.near || self.verse_at(sp, d, None, x, y).is_some() }
    pub fn press(&mut self, sp: &Spec, d: &Data, x: f32, y: f32, now: Instant) {
        if let Some(b) = self.hit(sp, d.player, x, y) {
            self.down = Some(b);
            self.press[b as usize].go(now, 0.86, 180.0, Curve::OutBack(1.70158));
        } else if self.on_bar(sp, d.player, x, y) { (self.drag, self.held) = (Some(self.along(sp, x)), None); }
        else if self.lyrics && !d.words.synced { self.grab = Some((y, self.free)); }
    }
    /// the time of the verse under the pointer
    fn verse_at(&self, sp: &Spec, d: &Data, f: Option<&Fonts>, x: f32, y: f32) -> Option<f64> {
        if !self.lyrics || !d.words.synced || !d.player.is_some_and(|p| p.can_seek) { return None; }
        let p = Plan::of(sp);
        let [lx, ly, lw, lh] = p.lyrics(true).map(|v| v * p.k);
        if x < lx || y < ly || x >= lx + lw || y >= ly + lh { return None; }
        // without the fonts only whether it is on the list at all
        let Some(f) = f else { return Some(0.0) };
        let at = y - ly - 0.30 * lh + self.offset.goal();
        let t = self.tops(d.words, f, sp);
        d.words.lines.iter().zip(t.windows(2)).find(|(_, w)| at >= w[0] && at < w[1]).map(|(l, _)| l.at)
    }
    pub fn release(&mut self, sp: &Spec, d: &Data, f: &Fonts, x: f32, y: f32, now: Instant) -> Option<Do> {
        if self.grab.take().is_some() { return None; }
        if let Some(v) = self.drag.take() {
            self.held = Some((v, now + Duration::from_millis(900)));
            self.motion(sp, d.player, x, y, now);
            return d.player.map(|p| Do::Seek(v * p.length as f32));
        }
        let Some(b) = self.down.take() else { return self.verse_at(sp, d, Some(f), x, y).map(|t| Do::Seek(t as f32)) };
        self.press[b as usize].go(now, 1.0, 180.0, Curve::OutBack(1.70158));
        if self.hit(sp, d.player, x, y) != Some(b) { return None; }
        Some(match b {
            Btn::Shuffle => Do::Shuffle,
            Btn::Repeat => Do::Loop,
            Btn::Play => Do::Play,
            Btn::Previous => { self.nudge[0] = Some(now); Do::Previous }
            Btn::Next => { self.nudge[1] = Some(now); Do::Next }
            Btn::Lyrics => {
                self.lyrics = !self.lyrics;
                let to = self.lyrics as u8 as f32;
                self.open[0].go(now, to, 420.0, Curve::OutCubic);
                self.open[1].go(now, to, 480.0, Curve::OutCubic);
                self.line = None;
                Do::Lyrics(self.lyrics)
            }
        })
    }
    pub fn wheel(&mut self, d: f32) -> bool { if self.lyrics { self.free += d; } self.lyrics }
    fn subtitle(d: &Data) -> String {
        match d.player {
            None => "Open a music app".into(),
            Some(p) if p.artist.is_empty() => p.album.clone(),
            Some(p) if p.album.is_empty() => p.artist.clone(),
            Some(p) => format!("{} — {}", p.artist, p.album),
        }
    }
    /// the second line: its text, region, and whether it has to scroll
    fn sub(&self, sp: &Spec, d: &Data, f: &Fonts) -> (Line, [f32; 4], bool, f32) {
        let p = Plan::of(sp);
        let (tx, _, cy, right) = p.text();
        let size = px(if sp.size == Size::Small { 18.0 } else { 21.0 } * p.k);
        let l = f.line(&Deck::subtitle(d), size, false, 0.0);
        let h = (size * 1.3).ceil();
        let r = [(tx - 17.0) * p.k, cy * p.k - h / 2.0, (p.w - (tx - 17.0) - (MX - 17.0) - right) * p.k, h];
        let over = l.width.ceil() > r[2] - 17.0 * p.k;
        (l, r, over, size)
    }
    /// the scrolling line; everything else is `draw`
    fn scroll(&mut self, c: &mut Canvas, sp: &Spec, d: &Data, p: Pen, col: Color, now: Instant) -> bool {
        self.rest = None;
        let shown = 1.0 - self.open[0].at(now);
        if shown <= 0.004 { return false; }
        let (l, [x, y, w, h], over, size) = self.sub(sp, d, p.f);
        if !over { return false; }
        let Some((off, way, going)) = self.offset_of(&l, size, d, now) else { return false };
        let k = Plan::of(sp).k;
        let q = p.t.sx;
        let (bx, by) = ((p.t.tx + x * q).floor(), (p.t.ty + y * q).floor());
        let Some(mut o) = Pixmap::new((w * q).ceil() as u32 + 1, (h * q).ceil() as u32 + 1) else { return false };
        let t = p.t.post_translate(-bx, -by);
        for i in 0..2 {
            let x = x + 17.0 * k - off + i as f32 * way;
            p.f.draw(&mut o, &l, x, y + (h - l.height.ceil()) / 2.0 + l.ascent, col, t);
        }
        // both ends fade out
        let (left, fade) = (p.t.tx + x * q - bx, (20.0 * k / w).min(0.45) * w * q);
        let n = o.width() as usize;
        let mask: Vec<u32> = (0..n).map(|i| { let v = i as f32 + 0.5 - left; ((v.min(w * q - v) / fade).clamp(0.0, 1.0) * 256.0) as u32 }).collect();
        for row in o.data_mut().chunks_exact_mut(n * 4) { for (d, m) in row.chunks_exact_mut(4).zip(&mask) { d.iter_mut().for_each(|v| *v = (*v as u32 * m >> 8) as u8); } }
        if shown < 0.999 { layer(c, shown, (1.0 - shown) * 0.9, 24.0, q, |c| blit(c, &o, (bx as i32, by as i32), 1.0)); } else { blit(c, &o, (bx as i32, by as i32), 1.0); }
        going
    }
    /// how far the line has scrolled, the distance to its next copy, whether it moves
    fn offset_of(&mut self, l: &Line, size: f32, d: &Data, now: Instant) -> Option<(f32, f32, bool)> {
        let text = Deck::subtitle(d);
        if self.marquee.0 != text { self.marquee = (text, now); }
        let (way, playing) = (l.width.ceil() + size * 3.0, d.player.is_some_and(|p| p.playing));
        if !playing { self.marquee.1 = now; }
        // rests, then scrolls through once
        let (rest, run) = (2.4, way / 34.0);
        let at = now.duration_since(self.marquee.1).as_secs_f32() % (rest + run);
        if playing && !d.hidden && at < rest { self.rest = Some(now + Duration::from_secs_f32(rest - at)); }
        Some(((at - rest).max(0.0) * 34.0, way, playing && !d.hidden && at >= rest))
    }
    /// `scroll` for the chip: the text is a picture that is moved
    fn slide(&mut self, g: &Pass, sp: &Spec, d: &Data, p: Pen, col: Color, now: Instant) -> bool {
        self.rest = None;
        if self.open[0].goal() > 0.0 { return false; }
        let (l, [x, y, w, h], over, size) = self.sub(sp, d, p.f);
        if !over { return false; }
        let Some((off, way, going)) = self.offset_of(&l, size, d, now) else { return false };
        let (k, q) = (Plan::of(sp).k, p.t.sx);
        let c = [col.red(), col.green(), col.blue(), col.alpha()];
        if self.strip.as_ref().is_none_or(|s| s.1 != self.marquee.0 || s.2 != c) {
            let Some(mut o) = Pixmap::new((l.width * q).ceil() as u32 + 4, (h * q).ceil() as u32 + 2) else { return false };
            // on the same part of a pixel as the original
            let y = (p.t.ty + y * q).fract();
            p.f.draw(&mut o, &l, 2.0 / q, (h - l.height.ceil()) / 2.0 + l.ascent, col, Transform::from_translate(0.0, y).pre_scale(q, q));
            self.strip = Some((g.gpu().upload(&o), self.marquee.0.clone(), c));
        }
        let Some((t, ..)) = &self.strip else { return going };
        let (left, right, top) = (p.t.tx + x * q, p.t.tx + (x + w) * q, (p.t.ty + y * q).floor());
        let fade = (20.0 * k / w).min(0.45) * w * q;
        let (tw, th) = (t.w as f32, t.h as f32);
        for i in 0..2 {
            let at = p.t.tx + (x + 17.0 * k - off + i as f32 * way) * q - 2.0;
            let piece = |a: f32, b: f32, alpha: f32| {
                let (a, b) = (a.max(at), b.min(at + tw));
                if b > a && alpha > 0.0 { g.area(t, [a, top, b - a, th], alpha, [0.0; 2], [0.0; 3], [(a - at) / tw, 0.0, (b - a) / tw, 1.0]); }
            };
            // both ends fade out, column by column
            let (x0, x1) = ((left + fade).ceil(), (right - fade).floor());
            piece(x0, x1, 1.0);
            for n in 0..(fade.ceil() as i32 + 1) {
                let (a, b) = (x0 - 1.0 - n as f32, x1 + n as f32);
                piece(a, a + 1.0, ((a + 0.5 - left) / fade).clamp(0.0, 1.0));
                piece(b, b + 1.0, ((right - b - 0.5) / fade).clamp(0.0, 1.0));
            }
        }
        going
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, c: &mut Canvas, sp: &Spec, d: &Data, p: Pen, dark: bool, now: Instant) {
        let plan = Plan::of(sp);
        let (k, t, q) = (plan.k, p.t, p.t.sx);
        let m = d.player;
        let (open, grown) = (if sp.size == Size::Small { 0.0 } else { self.open[0].at(now) }, self.open[1].at(now));
        let shut = 1.0 - open;
        let fg = white(dark, if dark { 0.90 } else { 0.86 });
        let fg2 = dark_fg2(dark);
        // fades away and gets blurred on the way
        let away = |c: &mut Canvas, max: f32, draw: &mut dyn FnMut(&mut Canvas)| if shut >= 0.999 { draw(c) } else { layer(c, shut, open * 0.9, max, q, |c| draw(c)) };
        let size = plan.art() * k;
        let ax = if sp.size == Size::Large { (plan.w - plan.art()) / 2.0 } else { MX } * k;
        let r = if sp.size == Size::Medium { 12.0 } else { 11.0 } * k;
        away(c, 32.0, &mut |c| {
            let t = t.pre_translate(ax, 23.0 * k).pre_scale(1.0 - 0.1 * grown, 1.0 - 0.1 * grown);
            cover(c, m.and_then(|m| m.cover.as_ref()), size, r, t);
        });
        let (tx, ty, _, right) = plan.text();
        let ts = if sp.size == Size::Small { 21.0 } else { 24.0 } * k;
        let title = match m { None => tr("Not Playing"), Some(m) if m.title.is_empty() => tr("Unknown Title"), Some(m) => m.title.clone() };
        away(c, 24.0, &mut |c| p.text(c, &title, ts, true, [tx * k, ty * k - p.high(ts, true) / 2.0, (plan.w - tx - MX - right) * k], 0, fg));
        let (l, [x, y, _, h], over, _) = self.sub(sp, d, p.f);
        if !over { away(c, 24.0, &mut |c| p.f.draw(c, &l, x + 17.0 * k, y + (h - l.height.ceil()) / 2.0 + l.ascent, fg2, t)); }
        if open > 0.004 { self.verses(c, sp, d, p, (fg, fg2), open, grown, now); }
        if sp.size != Size::Small {
            let (bx, by, bw) = plan.bar();
            let (bh, frac, len) = (self.thick.at(now) * k, m.map_or(0.0, |m| self.frac(m, now)), m.map_or(0.0, |m| m.length));
            let hot = self.near || self.drag.is_some();
            away(c, 24.0, &mut |c| {
                fill(c, bx * k, by * k - bh / 2.0, bw * k, bh, bh / 2.0, white(dark, if dark { 0.12 } else { 0.10 }), t);
                if len > 0.0 { fill(c, bx * k, by * k - bh / 2.0, (bw * k * frac).max(bh), bh, bh / 2.0, white(dark, match (hot, dark) { (true, true) => 0.78, (true, false) => 0.66, (false, true) => 0.58, _ => 0.50 }), t); }
            });
            let at = if self.drag.is_some() || self.held.is_some_and(|h| now < h.1) { frac as f64 * len } else { m.map_or(0.0, |m| m.position(now)) };
            let y = (plan.h - 75.2) * k - p.high(13.0 * k, false) / 2.0;
            away(c, 16.0, &mut |c| {
                if m.is_some() { p.text(c, &time(at), 13.0 * k, false, [MX * k, y, 0.0], 0, fg2); }
                if len > 0.0 { p.text(c, &format!("−{}", time((len - at).max(0.0))), 13.0 * k, false, [MX * k, y, bw * k], 2, fg2); }
            });
        }
        for b in ALL { self.button(c, b, &plan, m, dark, p, now); }
    }
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, c: &mut Canvas, b: Btn, plan: &Plan, m: Option<&Player>, dark: bool, p: Pen, now: Instant) {
        let playing = m.is_some_and(|m| m.playing);
        let Some((r, (gw, gh))) = plan.button(b, playing) else { return };
        let small = plan.size == Size::Small;
        let (repeat, shuffle) = (m.and_then(|m| m.repeat).unwrap_or(0), m.and_then(|m| m.shuffle).unwrap_or(false));
        let (on, usable, kind) = match b {
            Btn::Shuffle => (shuffle, m.is_some_and(|m| m.shuffle.is_some()), "shuffle"),
            Btn::Repeat => (repeat > 0, m.is_some_and(|m| m.repeat.is_some()), "repeat"),
            Btn::Lyrics => (self.lyrics, true, "lyrics"),
            Btn::Previous => (false, true, "prev"),
            Btn::Next => (false, true, "next"),
            Btn::Play => (small, true, if playing { "pause" } else { "play" }),
        };
        let (main, dim) = (white(dark, if dark { 0.78 } else { 0.72 }), white(dark, if dark { 0.52 } else { 0.48 }));
        let col = match b {
            Btn::Shuffle | Btn::Repeat if !on => dim,
            Btn::Play if !small => white(dark, if dark { 0.84 } else { 0.78 }),
            Btn::Lyrics if on => white(dark, if dark { 0.90 } else { 0.86 }),
            _ => main,
        };
        let alpha = if m.is_none() || !usable { 0.4 } else if self.down == Some(b) { 0.6 } else { 1.0 };
        let z = self.press[b as usize].at(now);
        let [x, y, w, h] = r.map(|v| v * plan.k);
        let t = p.t.pre_translate(x + w / 2.0, y + h / 2.0).pre_scale(z, z);
        let (gw, gh) = (gw * plan.k, gh * plan.k);
        let vis = if b == Btn::Play { self.morph.at(now) } else { 1.0 };
        let (dir, since) = match b { Btn::Previous => (-1.0, self.nudge[0]), Btn::Next => (1.0, self.nudge[1]), _ => (0.0, None) };
        // out quickly, back slowly
        let pulse = since.map_or(0.0, |s| { let ms = now.duration_since(s).as_secs_f32() * 1000.0; if ms < 110.0 { let v = ms / 110.0; v * (2.0 - v) } else { (1.0 - ((ms - 110.0) / 300.0).min(1.0)).powi(3) } });
        let all = |c: &mut Canvas| {
            if on || b == Btn::Lyrics {
                let d = w.min(h);
                let a = match (on, dark) { (true, true) => 0.14, (true, false) => 0.10, (false, true) => 0.07, _ => 0.05 };
                fill(c, -d / 2.0, -d / 2.0, d, d, d / 2.0, white(dark, a), t);
            }
            let one = |c: &mut Canvas, kind: &str, vis: f32| {
                let q = t.pre_translate(dir * pulse * gw * 0.14, 0.0).pre_scale(0.7 + 0.3 * vis, 0.7 + 0.3 * vis).pre_translate(-gw / 2.0, -gh / 2.0);
                let blur = ((1.0 - vis) * 0.9 + pulse * 0.45).min(1.0);
                if vis >= 0.999 && blur <= 0.01 { return sign(c, kind, gw, gh, col, q); }
                if vis > 0.01 { layer(c, vis, blur, 24.0, p.t.sx, |c| sign(c, kind, gw, gh, col, q)); }
            };
            if vis < 1.0 { one(c, if playing { "play" } else { "pause" }, 1.0 - vis); }
            one(c, kind, vis);
            if b == Btn::Repeat && repeat == 1 {
                let l = p.f.line("1", px(gh * 0.42), true, 0.0);
                Pen { t, ..p }.bold(c, &l, gh * 0.42, -l.width / 2.0, -l.height.ceil() / 2.0 + l.ascent, col);
            }
        };
        if alpha < 1.0 { layer(c, alpha, 0.0, 24.0, p.t.sx, all) } else { all(c) }
    }
    #[allow(clippy::too_many_arguments)]
    fn verses(&mut self, c: &mut Canvas, sp: &Spec, d: &Data, p: Pen, (fg, fg2): (Color, Color), open: f32, grown: f32, now: Instant) {
        let plan = Plan::of(sp);
        let k = plan.k;
        // the list gets longer while it opens
        let (a, b) = (plan.lyrics(false), plan.lyrics(true));
        let [x, y, w, h] = [b[0] * k, b[1] * k, b[2] * k, (a[3] + (b[3] - a[3]) * grown) * k];
        let z = 0.94 + 0.06 * grown;
        // grows out of the middle of its left edge
        let t = p.t.pre_translate(x, y + h / 2.0).pre_scale(z, z).pre_translate(0.0, -h / 2.0);
        let size = px(25.0 * k);
        let lh = p.f.line("X", size, true, 0.0).height.ceil();
        let tops = self.tops(d.words, p.f, sp);
        let synced = d.words.synced;
        let far = tops.last().copied().unwrap_or(0.0);
        self.free = self.free.clamp(0.0, (far - h).max(0.0));
        let off = if synced { self.offset.at(now) - 0.30 * h } else { self.free };
        let (cur, turn) = (self.line.unwrap_or(-1), self.turn.at(now));
        let was = self.was;
        // how a verse looks at a distance from the one being sung
        let look = |i: i32, cur: i32| if !synced { [0.0, 0.9, 1.0] } else if i == cur { [0.0, 1.0, 1.0] } else { let d = (i - cur).abs() as f32; [(0.22 + d * 0.16).min(1.0), (0.46 - d * 0.08).max(0.16), 0.86] };
        layer(c, open, (1.0 - open) * 0.9, 32.0, p.t.sx, |c| {
            clipped(c, [t.tx, t.ty, w * t.sx, h * t.sx], |c| for (i, l) in d.words.lines.iter().enumerate() {
                let (top, end) = (tops[i] - off, tops[i + 1] - off);
                if end < -8.0 || top > h + 8.0 { continue; }
                let (n, o) = (look(i as i32, cur), look(i as i32, was));
                let v: [f32; 3] = std::array::from_fn(|j| o[j] + (n[j] - o[j]) * turn);
                let all = verse(p.f, l, size, w);
                let q = t.pre_translate(0.0, (top + end) / 2.0).pre_scale(v[2], v[2]);
                let th = all.len() as f32 * lh;
                let draw = |c: &mut Canvas| for (n, s) in all.iter().enumerate() {
                    let l = p.f.line(s, size, true, 0.0);
                    Pen { t: q, ..p }.bold(c, &l, size, 0.0, -th / 2.0 + n as f32 * lh + l.ascent, fg);
                };
                layer(c, v[1], v[0], 24.0, p.t.sx, draw);
            });
            if d.words.lines.is_empty() {
                let s = if d.words.none { tr("No lyrics found") } else { tr("Searching for lyrics…") };
                let q = Pen { t, ..p };
                q.text(c, &s, 20.0 * k, false, [0.0, (h - p.high(20.0 * k, false)) / 2.0, w], 1, fg2);
            }
        });
    }
}
fn verse(f: &Fonts, l: &Verse, size: f32, w: f32) -> Vec<String> {
    if l.text.is_empty() { return vec!["♪".into()]; }
    super::panes::lines(f, &l.text, size, true, w, 12)
}
/// nothing beyond the list. The original also has a soft edge for it, but its mask only knows visible and invisible
fn clipped(c: &mut Canvas, [x, y, w, h]: [f32; 4], draw: impl FnOnce(&mut Canvas)) {
    let Some(mut o) = c.other(c.width(), c.height()) else { return };
    draw(&mut o);
    if o.on_chip() { return c.lay(o, Look { clip: Some([x, y, w, h]), ..Default::default() }); }
    let (n, x0, x1) = (o.width() as usize, x.round().max(0.0) as usize, (x + w).round().max(0.0) as usize);
    for (i, row) in o.data_mut().chunks_exact_mut(n * 4).enumerate() {
        let v = i as f32 + 0.5;
        if v < y || v > y + h { row.fill(0); } else { row[..x0.min(n) * 4].fill(0); row[x1.min(n) * 4..].fill(0); }
    }
    blit(c, &o, (0, 0), 1.0);
}
fn time(s: f64) -> String { let s = s.max(0.0) as i64; format!("{}:{:02}", s / 60, s % 60) }

/// PlayerGlyph
fn sign(pm: &mut Pixmap, kind: &str, w: f32, h: f32, col: Color, t: Transform) {
    let round = |lw: f32| Stroke { width: lw, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    // filled and outlined at once: translucent colours must not add up where the two overlap
    let Some(mut o) = Pixmap::new(pm.width(), pm.height()) else { return };
    let full = Color::from_rgba(col.red(), col.green(), col.blue(), 1.0).unwrap_or(Color::WHITE);
    let ink = paint(full);
    let mut solid = |v: &[(f32, f32)], lw: f32| {
        let mut b = PathBuilder::new();
        for (i, p) in v.iter().enumerate() { if i == 0 { b.move_to(p.0 * w, p.1 * h) } else { b.line_to(p.0 * w, p.1 * h) } }
        b.close();
        if let Some(p) = b.finish() { o.fill_path(&p, &ink, FillRule::Winding, t, None); o.stroke_path(&p, &ink, &round(lw), t, None); }
    };
    let tri = |x0: f32, x1: f32, y0: f32, y1: f32| [(x0, y0), (x1, (y0 + y1) / 2.0), (x0, y1)];
    let head = |x: f32, y: f32, dir: f32, z: f32| { let v = z * 0.8 * w / h; [(x, y), (x - dir * z, y - v), (x - dir * z, y + v)] };
    let lines = |o: &mut Pixmap, b: PathBuilder, lw: f32| if let Some(p) = b.finish() { o.stroke_path(&p, &ink, &round(lw), t, None); };
    match kind {
        "play" => solid(&tri(0.16, 0.90, 0.12, 0.88), 0.10 * w),
        "pause" => for x in [0.20, 0.58] { solid(&[(x, 0.12), (x + 0.22, 0.12), (x + 0.22, 0.88), (x, 0.88)], 0.08 * w); },
        "next" | "prev" => for x in [0.04, 0.50] {
            let v = tri(x, x + 0.46, 0.08, 0.92);
            solid(&if kind == "prev" { v.map(|p| (1.0 - p.0, p.1)) } else { v }, 0.07 * h);
        },
        "shuffle" => {
            solid(&head(0.99, 0.26, 1.0, 0.22), 0.05 * h);
            solid(&head(0.99, 0.74, 1.0, 0.22), 0.05 * h);
            for (a, e) in [(0.26, 0.74), (0.74, 0.26)] {
                let mut b = PathBuilder::new();
                b.move_to(0.03 * w, a * h);
                b.line_to(0.22 * w, a * h);
                b.cubic_to(0.46 * w, a * h, 0.50 * w, e * h, 0.74 * w, e * h);
                b.line_to(0.80 * w, e * h);
                lines(&mut o, b, 0.11 * h);
            }
        }
        "repeat" => {
            solid(&head(0.90, 0.20, 1.0, 0.20), 0.05 * h);
            solid(&head(0.10, 0.80, -1.0, 0.20), 0.05 * h);
            for v in [[0.14, 0.58, 0.44, 0.20, 0.36, 0.70], [0.86, 0.42, 0.56, 0.80, 0.64, 0.30]] {
                let mut b = PathBuilder::new();
                b.move_to(v[0] * w, v[1] * h);
                b.line_to(v[0] * w, v[2] * h);
                b.quad_to(v[0] * w, v[3] * h, v[4] * w, v[3] * h);
                b.line_to(v[5] * w, v[3] * h);
                lines(&mut o, b, 0.11 * h);
            }
        }
        _ => {
            // a speech bubble with two lines of text
            let (x, y, bw, bh, r) = (0.06 * w, 0.10 * h, 0.88 * w, 0.66 * h, 0.18 * h);
            let mut b = PathBuilder::new();
            b.move_to(x + r, y);
            b.line_to(x + bw - r, y);
            b.quad_to(x + bw, y, x + bw, y + r);
            b.line_to(x + bw, y + bh - r);
            b.quad_to(x + bw, y + bh, x + bw - r, y + bh);
            b.line_to(0.42 * w, y + bh);
            b.line_to(0.20 * w, 0.94 * h);
            b.line_to(0.24 * w, y + bh);
            b.line_to(x + r, y + bh);
            b.quad_to(x, y + bh, x, y + bh - r);
            b.line_to(x, y + r);
            b.quad_to(x, y, x + r, y);
            b.close();
            for (y, e) in [(0.34, 0.76), (0.54, 0.56)] { b.move_to(0.24 * w, y * h); b.line_to(e * w, y * h); }
            lines(&mut o, b, 0.085 * h);
        }
    }
    pm.draw_pixmap(0, 0, o.as_ref(), &PixmapPaint { opacity: col.alpha(), ..Default::default() }, Transform::identity(), None);
}

const NOTE: &str = "M 389.5 142.3 C 387.3 141.2 385.8 139.9 383.2 139.8 C 374.9 139.5 365.7 142.6 357.6 144.3 C 337.1 148.4 316.5 152.6 295.9 156.6 C 282.5 159.3 205.3 172.8 199.7 178.1 C 192.7 184.9 195.2 209.5 195.3 219.1 C 195.5 259.1 195.2 299.1 195.2 339.1 C 195.3 359.9 196.9 381.5 195.0 402.1 C 194.3 409.9 192.7 418.2 189.2 425.3 C 175.8 452.4 139.2 462.0 111.1 457.6 C 105.1 456.7 99.4 454.7 94.2 451.7 C 83.3 445.2 75.3 434.1 73.0 421.6 C 71.1 411.1 73.9 402.9 79.7 394.4 C 93.0 375.1 117.0 368.5 138.7 364.4 C 145.1 363.2 152.2 362.7 158.3 360.3 C 162.7 358.6 167.3 355.0 169.2 350.6 C 174.1 339.3 171.7 292.0 171.7 276.9 C 171.7 234.3 171.8 191.6 171.8 148.9 C 171.8 137.4 169.7 111.9 173.1 102.0 C 174.5 97.9 178.7 94.2 182.4 91.9 C 193.1 85.2 207.8 84.6 219.9 82.0 C 256.0 74.2 292.6 68.1 328.7 60.0 C 344.3 56.5 360.0 53.4 375.7 50.4 C 383.1 49.0 390.7 46.7 398.3 46.5 C 402.5 46.4 408.3 47.3 411.6 50.1 C 414.3 52.4 416.5 55.7 417.0 59.3 C 418.3 71.0 417.1 83.5 417.2 95.3 C 417.2 124.0 417.1 152.6 417.2 181.3 C 417.3 220.0 417.1 258.7 417.1 297.3 C 417.1 319.9 418.4 342.9 416.2 365.3 C 415.5 372.9 413.2 380.5 409.7 387.2 C 396.1 413.6 356.0 425.3 328.3 418.8 C 312.8 415.1 300.0 404.3 293.9 389.5 C 288.9 377.5 289.3 364.2 297.2 353.5 C 311.9 333.7 335.6 326.5 358.9 322.4 C 367.1 321.0 376.6 320.1 384.0 315.9 C 385.7 314.9 387.1 313.6 388.5 312.1 C 392.2 307.8 392.7 302.7 393.3 297.2 C 394.1 289.0 393.5 280.5 393.4 272.2 C 393.4 255.9 393.4 239.6 393.4 223.2 C 393.5 208.2 393.4 193.2 393.5 178.2 C 393.5 168.6 394.2 158.8 392.9 149.2 C 392.5 146.1 391.2 144.7 389.5 142.3 Z";
fn note(b: &mut PathBuilder) {
    let mut v = NOTE.split(' ').filter_map(|s| s.parse::<f32>().ok());
    let mut n = || v.next().unwrap_or(0.0);
    b.move_to(n(), n());
    for _ in 0..NOTE.matches('C').count() { b.cubic_to(n(), n(), n(), n(), n(), n()); }
    b.close();
}
/// PlayerArt: the cover, or an embossed note
fn cover(c: &mut Canvas, p: Option<&Pic>, size: f32, r: f32, t: Transform) {
    let Some(mask) = rrect(0.0, 0.0, size, size, r) else { return };
    let put = |c: &mut Canvas, p: &Pixmap, k: f32| {
        // the picture as the paint of the rounded square: smooth corners at any scale
        let e = Paint { shader: resvg::tiny_skia::Pattern::new(p.as_ref(), resvg::tiny_skia::SpreadMode::Pad, resvg::tiny_skia::FilterQuality::Bilinear, 1.0, Transform::from_scale(k, k)), anti_alias: true, ..Default::default() };
        c.fill_path(&mask, &e, FillRule::Winding, t, None);
    };
    // close to the size it is shown at
    let n = ((size * t.sx).round() as u32).max(1);
    match p {
        Some(p) => if let Some(q) = scaled(&p.0, n) { put(c, &q, size / n as f32) },
        None => if let Some(q) = embossed(n) { put(c, &q, size / n as f32) },
    }
    border(c, 0.0, 0.0, size, size, r, 1.0, rgba(1.0, 1.0, 1.0, 0.14), t);
}
thread_local!(static SMALL: std::cell::RefCell<Vec<(usize, u32, Arc<Pixmap>, Arc<Pixmap>)>> = const { std::cell::RefCell::new(vec![]) });
/// the same cover is drawn again and again
fn scaled(p: &Arc<Pixmap>, n: u32) -> Option<Arc<Pixmap>> {
    SMALL.with_borrow_mut(|v| {
        let key = Arc::as_ptr(p) as usize;
        if let Some(q) = v.iter().find(|q| q.0 == key && q.1 == n) { return Some(q.3.clone()); }
        let q = Arc::new(super::glyph::resize(p, n, n)?);
        // the last ones, with the originals so that their addresses stay taken
        if v.len() >= 3 { v.remove(0); }
        v.push((key, n, p.clone(), q.clone()));
        Some(q)
    })
}
fn embossed(n: u32) -> Option<Pixmap> {
    let k = n as f32 / 512.0;
    let mut pm = Pixmap::new(n, n)?;
    shaded(&mut pm, [0.0, 0.0, 512.0, 512.0], 0.0, &[(0.0, hex(0x3b3b40)), (1.0, hex(0x27272b))], Transform::from_scale(k, k));
    let place = |x: f32, y: f32| Transform::from_scale(k, k).pre_translate(x + 245.0, y + 252.0).pre_scale(0.62, 0.62).pre_translate(-245.0, -252.0);
    let mut b = PathBuilder::new();
    note(&mut b);
    let path = b.finish()?;
    // MultiEffect's shadow has a blurMax of 32
    let mut shadow = Pixmap::new(n, n)?;
    shadow.fill_path(&path, &paint(rgba(0.0, 0.0, 0.0, 1.0)), FillRule::Winding, place(11.0, 8.0), None);
    super::glass::morph_blur(&mut shadow, 0.24, k * 32.0 / 48.0);
    pm.draw_pixmap(0, 0, shadow.as_ref(), &PixmapPaint { opacity: 0.28, ..Default::default() }, Transform::identity(), None);
    let mut body = Pixmap::new(n, n)?;
    let ink = gradient(Point::from_xy(0.0, 0.0), Point::from_xy(0.0, 512.0), vec![GradientStop::new(0.0, hex(0xe9e9ed)), GradientStop::new(1.0, hex(0xe0e0e5))])?;
    body.fill_path(&path, &ink, FillRule::Winding, place(11.0, 4.0), None);
    pm.draw_pixmap(0, 0, body.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    // everything around the note, blurred, darkens its edges
    let mut b = PathBuilder::new();
    b.move_to(-600.0, -600.0);
    for (x, y) in [(1100.0, -600.0), (1100.0, 1100.0), (-600.0, 1100.0)] { b.line_to(x, y); }
    b.close();
    note(&mut b);
    let mut rim = Pixmap::new(n, n)?;
    rim.fill_path(&b.finish()?, &paint(Color::BLACK), FillRule::EvenOdd, place(10.0, 2.0), None);
    super::glass::morph_blur(&mut rim, 0.2, k * 32.0 / 48.0);
    rim.apply_mask(&Mask::from_pixmap(body.as_ref(), MaskType::Alpha));
    pm.draw_pixmap(0, 0, rim.as_ref(), &PixmapPaint { opacity: 0.42, ..Default::default() }, Transform::identity(), None);
    Some(pm)
}
/// hue and saturation of a cover: strong colours count more
pub fn tint(p: &Pixmap) -> Option<(f32, f32)> {
    let p = super::glyph::resize(p, 16, 16)?;
    let mut s = [0f32; 4];
    for q in p.data().chunks_exact(4) {
        let v = [q[0], q[1], q[2]].map(|v| v as f32 / 255.0);
        let d = v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
        let w = 0.05 + d * d * 4.0;
        for i in 0..3 { s[i] += v[i] * w; }
        s[3] += w;
    }
    let v = [s[0] / s[3], s[1] / s[3], s[2] / s[3]];
    let (mx, mn) = (v[0].max(v[1]).max(v[2]), v[0].min(v[1]).min(v[2]));
    let (l, d) = ((mx + mn) / 2.0, mx - mn);
    if d < 1e-5 { return Some((0.0, 0.0)); }
    let h = if mx == v[0] { ((v[1] - v[2]) / d).rem_euclid(6.0) } else if mx == v[1] { (v[2] - v[0]) / d + 2.0 } else { (v[0] - v[1]) / d + 4.0 };
    Some((h / 6.0, d / (1.0 - (2.0 * l - 1.0).abs())))
}
