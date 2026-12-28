//! The sound popover: a port of `volPop` in MacBar.qml with its CCSlider and AudioRow.

use super::canvas::{Canvas, Look};
use super::glass::{self, Backdrop, PAD, Slab};
use super::glyph::{self, paint, rrect};
use super::model::{Device, Model, Settings};
use super::sources::{Audio, Behind};
use super::text::Fonts;
use resvg::tiny_skia::{Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Pixmap, PixmapPaint, Point, SpreadMode, Stroke, Transform};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::cc::{self, Cc};
use super::list::{Act, Kind, List, View};
use super::prefs::{self, Anim, SW0, SWT, SWW};
use std::cell::RefCell;
use super::notif::{self, Centre};

const W: f32 = 330.0;
const COL: f32 = W - 28.0;

#[derive(Clone, Copy, Debug)]
pub enum Curve {
    OutBack(f32),
    InOutCubic,
    InOutQuad,
    InCubic,
    OutCubic,
    OutQuint,
    OutQuad,
    Linear,
}
/// a QML `Behavior { NumberAnimation }`
#[derive(Clone, Copy, Debug)]
pub struct Ease {
    from: f32,
    to: f32,
    start: Instant,
    ms: f32,
    curve: Curve,
}
impl Ease {
    pub fn still(v: f32) -> Ease {
        Ease { from: v, to: v, start: Instant::now(), ms: 0.0, curve: Curve::InOutCubic }
    }
    pub fn go(&mut self, now: Instant, to: f32, ms: f32, curve: Curve) {
        if self.to != to {
            *self = Ease { from: self.at(now), to, start: now, ms, curve };
        }
    }
    pub fn goal(&self) -> f32 {
        self.to
    }
    pub fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start).as_secs_f32() * 1000.0 >= self.ms
    }
    pub fn at(&self, now: Instant) -> f32 {
        if self.done(now) {
            return self.to;
        }
        let t = now.duration_since(self.start).as_secs_f32() * 1000.0 / self.ms;
        let k = match self.curve {
            Curve::OutBack(s) => { let t = t - 1.0; t * t * ((s + 1.0) * t + s) + 1.0 }
            Curve::InOutCubic => if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (2.0 - 2.0 * t).powi(3) / 2.0 },
            Curve::InOutQuad => if t < 0.5 { 2.0 * t * t } else { 1.0 - (2.0 - 2.0 * t).powi(2) / 2.0 },
            Curve::InCubic => t * t * t,
            Curve::OutCubic => 1.0 - (1.0 - t).powi(3),
            Curve::OutQuint => 1.0 - (1.0 - t).powi(5),
            Curve::OutQuad => t * (2.0 - t),
            Curve::Linear => t,
        };
        self.from + (self.to - self.from) * k
    }
}

/// the switch of a popover (Wi-Fi, Bluetooth, Do Not Disturb): held it turns to glass and can be dragged
struct Toggle { id: &'static str, a: Anim, on: bool, x: f32, down: Option<Grab> }
struct Grab { x: f32, last: f32, vx: f32, off: f32, drag: bool }

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Slider {
    Out,
    Mic,
    App(String),
    Bright,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Slider(Slider),
    MuteOut,
    MuteMic,
    Output(usize),
    Input(usize),
    Act(Act),
    Cc(cc::Do),
    Note(notif::Do),
}

impl Hit {
    pub fn is_switch(&self) -> bool { matches!(self, Hit::Act(Act::WifiPower | Act::BtPower) | Hit::Note(notif::Do::Dnd)) }
}

/// animation state of one CCSlider
pub struct Knob {
    pub hover: Ease,
    pub press: Ease,
    vel: f32,
    pub jig: f32,
    jig_v: f32,
    jig_to: f32,
    last: Option<(f32, Instant)>,
    stepped: Instant,
}
impl Knob {
    pub fn new() -> Knob {
        Knob { hover: Ease::still(0.0), press: Ease::still(0.0), vel: 0.0, jig: 0.0, jig_v: 0.0, jig_to: 0.0, last: None, stepped: Instant::now() }
    }
    /// the value moved: the faster, the harder the knob wobbles
    pub fn moved(&mut self, now: Instant, v: f32, track: f32) {
        if let Some((lv, lt)) = self.last {
            if lv == v {
                return;
            }
            let dt = (now.duration_since(lt).as_secs_f32() * 1000.0).max(1.0);
            self.vel = self.vel * 0.45 + ((v - lv) * track / dt) * 0.55;
            self.jig_to = (self.vel * 0.6).clamp(-1.5, 1.5);
        }
        self.last = Some((v, now));
    }
    /// Qt's SpringAnimation (spring 3.4, damping 0.2), in its 16 ms steps
    pub fn step(&mut self, now: Instant) {
        if self.last.is_some_and(|l| now.duration_since(l.1) > Duration::from_millis(70)) {
            (self.vel, self.jig_to) = (0.0, 0.0);
        }
        if now.duration_since(self.stepped) > Duration::from_millis(200) {
            self.stepped = now - Duration::from_millis(16);
        }
        while now.duration_since(self.stepped) >= Duration::from_millis(16) {
            self.stepped += Duration::from_millis(16);
            let d = self.jig_to - self.jig;
            self.jig_v += 3.4 * d - 0.2 * self.jig_v;
            self.jig += self.jig_v * 0.016;
            if self.jig_v.abs() < 0.004 && d.abs() < 0.004 {
                (self.jig, self.jig_v) = (self.jig_to, 0.0);
            }
        }
    }
    pub fn moving(&self, now: Instant) -> bool {
        !self.hover.done(now) || !self.press.done(now) || self.jig != 0.0 || self.jig_to != 0.0
    }
}

enum Row<'a> {
    Label(&'a str, f32, bool),
    Slider(Slider, &'a str, f32, &'a str, f32),
    Device(Hit, &'a Device, bool),
    App(&'a super::model::AppAudio),
    Sep,
    Input,
}

pub struct Panel {
    open: Ease,
    pub opening: bool,
    /// centre of the bar icon, bar's top and height, screen size, popup scale
    pub mx: f32,
    pub bar: (f32, f32),
    pub screen: (f32, f32),
    pub ps: f32,
    knobs: HashMap<Slider, Knob>,
    pub hover: Option<Hit>,
    pub pressed: Option<Slider>,
    pub scroll: f32,
    pub white: bool,
    pub border: [f32; 3],
    pub backdrop: Option<Backdrop>,
    pub cc: Option<Box<Cc>>,
    pub centre: Option<Centre>,
    /// the finished glass while the panel doesn't move
    slab: Option<(Slab, f32, (f32, f32), Pixmap)>,
    /// None: the sound popover
    pub list: Option<List>,
    /// opened by taking over the popups on screen
    pub merged: bool,
    /// 0.96 → 1 of the popovers that fade in
    grow: Ease,
    toggle: RefCell<Option<Toggle>>,
    liquid: bool,
}

pub fn mixf(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}
pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color::from_rgba(r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), a.clamp(0.0, 1.0)).unwrap_or(Color::TRANSPARENT)
}
pub fn fill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, t: Transform) {
    if w > 0.0 && h > 0.0 {
        if let Some(p) = rrect(x, y, w, h, r) {
            pm.fill_path(&p, &paint(c), FillRule::Winding, t, None);
        }
    }
}
/// a Rectangle's border: drawn inside its edge
pub fn border(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, lw: f32, c: Color, t: Transform) {
    let o = lw / 2.0;
    if let Some(p) = rrect(x + o, y + o, w - lw, h - lw, r - o) {
        pm.stroke_path(&p, &paint(c), &Stroke { width: lw, ..Default::default() }, t, None);
    }
}
pub fn mid(v: f32) -> f32 {
    if v as i32 % 2 != 0 { (v + 1.0) / 2.0 } else { v / 2.0 }
}
pub fn centre(outer: f32, inner: f32) -> f32 {
    mid(outer) - mid(inner)
}
pub fn gradient(a: Point, b: Point, stops: Vec<GradientStop>) -> Option<Paint<'static>> {
    Some(Paint { shader: LinearGradient::new(a, b, stops, SpreadMode::Pad, Transform::identity())?, anti_alias: true, ..Default::default() })
}

/// "Family 17h HD Audio Controller Analog Stereo" → controller, kind
fn split_name(d: &str) -> (&str, &str) {
    const WORDS: [&str; 14] = ["analog", "digital", "pro", "stereo", "mono", "speaker", "headphones", "headset", "microphone", "line", "hdmi", "displayport", "s/pdif", "surround"];
    let low = d.to_ascii_lowercase();
    for (i, _) in d.char_indices().filter(|c| c.1.is_whitespace()) {
        let rest = low[i..].trim_start();
        let word = WORDS.iter().any(|w| rest.strip_prefix(w).is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_')));
        if word && d[..i].trim_end().chars().count() > 2 {
            return (d[..i].trim_end(), d[i..].trim_start());
        }
    }
    (d, "")
}

/// menuBorderColor: the wallpaper's colour, light enough for an edge
pub fn edge_colour(c: [f32; 3], dark: bool) -> [f32; 3] {
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let (l, d) = ((mx + mn) / 2.0, mx - mn);
    let s = if d < 1e-5 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()) };
    let h = if d < 1e-5 { 0.0 } else if mx == c[0] { ((c[1] - c[2]) / d).rem_euclid(6.0) } else if mx == c[1] { (c[2] - c[0]) / d + 2.0 } else { (c[0] - c[1]) / d + 4.0 };
    let s = if s < 0.06 { s } else { s.clamp(0.28, 0.75) };
    let l = if dark { (l * 0.5 + 0.5).clamp(0.66, 0.86) } else { (l * 0.5 + 0.05).clamp(0.30, 0.52) };
    let k = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = k * (1.0 - (h % 2.0 - 1.0).abs());
    let m = l - k / 2.0;
    let v = match h as i32 { 0 => [k, x, 0.0], 1 => [x, k, 0.0], 2 => [0.0, k, x], 3 => [0.0, x, k], 4 => [x, 0.0, k], _ => [k, 0.0, x] };
    v.map(|v| v + m)
}

pub struct Pal {
    pub fg: Color,
    pub fg2: Color,
    pub fg3: Color,
    pub btn_off: Color,
    /// field background and its outline
    pub tile: Color,
    pub tile_border: Color,
    pub btn_hover: Color,
    pub hover: Color,
    pub sep: Color,
    pub track: Color,
    pub accent: Color,
    pub switch_off: Color,
}

pub fn palette(set: &Settings, white: bool) -> Pal {
    let g = |dark: f32, light: f32| if set.dark { rgba(1.0, 1.0, 1.0, dark) } else { rgba(0.0, 0.0, 0.0, light) };
    let (fg, fg2) = if white { (Color::WHITE, rgba(1.0, 1.0, 1.0, 0.62)) } else { (Color::from_rgba8(0x1D, 0x1D, 0x1F, 255), rgba(0.0, 0.0, 0.0, 0.55)) };
    let fg3 = if white { rgba(1.0, 1.0, 1.0, 0.34) } else { rgba(0.0, 0.0, 0.0, 0.32) };
    Pal { fg, fg2, fg3, switch_off: g(0.22, 0.16), btn_off: g(0.20, 0.10), tile: rgba(1.0, 1.0, 1.0, if set.dark { 0.10 } else { 0.42 }), tile_border: rgba(1.0, 1.0, 1.0, if set.dark { 0.16 } else { 0.70 }), btn_hover: g(0.30, 0.16), hover: g(0.14, 0.09), sep: g(0.14, 0.12), track: g(0.20, 0.12), accent: rgba(set.accent[0], set.accent[1], set.accent[2], 1.0) }
}
/// MenuBorder: dark hairline outside, faint wallpaper colour inside
#[allow(clippy::too_many_arguments)]
/// Rectangle with a border, as Qt draws it: the fill ends where the border begins
#[allow(clippy::too_many_arguments)]
pub fn framed(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, c: Color, line: Color, t: Transform) {
    fill(pm, x + 1.0, y + 1.0, w - 2.0, h - 2.0, (r - 1.0).max(0.0), c, t);
    border(pm, x, y, w, h, r, 1.0, line, t);
}
pub fn menu_border(pm: &mut Pixmap, w: f32, h: f32, r: f32, b: [f32; 3], dark: bool, amount: f32, t: Transform) {
    border(pm, -1.0, -1.0, w + 2.0, h + 2.0, r + 1.0, 1.0, rgba(0.0, 0.0, 0.0, if dark { 0.42 } else { 0.14 } * amount), t);
    border(pm, 0.0, 0.0, w, h, r, 1.25, rgba(b[0], b[1], b[2], if dark { 0.16 } else { 0.12 } * amount), t);
}
/// CornerBorder: fades out at the top-right and bottom-left
pub fn corner_border(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, c: [f32; 3], dark: bool, t: Transform) {
    let k = if dark { 0.42 } else { 0.55 };
    let c = c.map(|c| c + (1.0 - c) * k);
    let d = (w + h) / 4.0;
    let stops = [(0.0, 0.0), (0.12, 0.25), (0.32, 1.0), (0.68, 1.0), (0.88, 0.25), (1.0, 0.0)].map(|(o, a)| GradientStop::new(o, rgba(c[0], c[1], c[2], a * 0.72)));
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let r = (r - 0.4).min(w / 2.0 - 0.4).min(h / 2.0 - 0.4);
    if let (Some(e), Some(path)) = (gradient(Point::from_xy(cx + d, cy - d), Point::from_xy(cx - d, cy + d), stops.to_vec()), rrect(x + 0.4, y + 0.4, w - 0.8, h - 0.8, r)) {
        pm.stroke_path(&path, &e, &Stroke { width: 0.8, ..Default::default() }, t, None);
    }
}

impl Panel {
    pub fn new(mx: f32, bar: (f32, f32), screen: (f32, f32), ps: f32, list: Option<List>) -> Panel {
        Panel {
            open: Ease::still(0.0), opening: false, mx, bar, screen, ps, knobs: HashMap::new(), hover: None, pressed: None, scroll: 0.0,
            white: true, border: [0.541, 0.604, 0.710], backdrop: None, slab: None, cc: None, centre: None, list, merged: false, grow: Ease::still(0.0), toggle: Default::default(), liquid: false,
        }
    }
    fn rows<'a>(&self, m: &'a Model) -> Vec<Row<'a>> {
        let s = &m.sound;
        let mut v = vec![Row::Label("Output", 12.0, true), Row::Slider(Slider::Out, "speaker", m.vol_level(), "speaker", 3.0)];
        v.extend(s.outputs.iter().enumerate().map(|(i, d)| Row::Device(Hit::Output(i), d, d.name == s.sink)));
        if s.outputs.is_empty() { v.push(Row::Label("No output devices", 12.0, false)); }
        v.push(Row::Label("Apps", 12.0, true));
        v.extend(s.apps.iter().map(Row::App));
        if s.apps.is_empty() { v.push(Row::Label("No apps are playing audio", 11.0, false)); }
        v.push(Row::Sep);
        v.push(Row::Input);
        v.push(Row::Slider(Slider::Mic, "mic", 3.0, "mic", 3.0));
        v.extend(s.inputs.iter().enumerate().map(|(i, d)| Row::Device(Hit::Input(i), d, d.name == s.source)));
        if s.inputs.is_empty() { v.push(Row::Label("No input devices", 12.0, false)); }
        v
    }
    /// rows with their position in the column, and the column's height (3 px spacing)
    fn column<'a>(&self, m: &'a Model, f: &Fonts) -> (Vec<(Row<'a>, f32)>, f32) {
        let (mut y, mut v) = (0.0, vec![]);
        for r in self.rows(m) {
            // spacer items above some rows
            if matches!(r, Row::Label("Apps", ..) | Row::Sep) { y += 5.0 + 3.0; }
            let h = match &r {
                Row::Label(t, px, head) => f.line(&super::lang::tr(t), *px, *head, 0.0).height.ceil() + match *t { "Output" => 3.0, "Apps" => 2.0, _ if *px == 11.0 => 6.0, _ => 8.0 },
                Row::Slider(..) | Row::Input => 32.0,
                Row::Device(..) => 46.0,
                Row::App(_) => 54.0,
                Row::Sep => 1.0 + 3.0 + 5.0,
            };
            v.push((r, y));
            y += h + 3.0;
        }
        (v, y - 3.0)
    }
    fn full_w(&self) -> f32 {
        if self.cc.is_some() { return cc::W; }
        if self.centre.is_some() { return notif::CENTRE_W; }
        self.list.as_ref().map_or(W, |l| l.kind.width())
    }
    fn morphs(&self) -> bool {
        self.list.as_ref().is_none_or(|l| l.kind.morphs())
    }
    pub fn view(&self, m: &Model, f: &Fonts) -> Option<View> {
        Some(self.list.as_ref()?.build(m, f, &self.pal(&m.set)))
    }
    /// top right corner of the Control Center on screen
    pub fn corner(&self) -> (f32, f32) {
        (self.screen.0 - 10.0, self.bar.0 + self.bar.1 + 6.0)
    }
    /// its top left corner in its own scale
    pub fn origin(&self) -> (f32, f32) {
        (self.screen.0 - 10.0 - cc::W, self.corner().1)
    }
    pub fn cc_liquid(&self, m: &Model) -> bool {
        (m.set.liquid || m.set.cc_style == "dock") && !m.gaming()
    }
    pub fn open_at(&self, now: Instant) -> f32 {
        self.open.at(now)
    }
    pub fn full_h_list(&self, m: &Model, f: &Fonts) -> f32 {
        self.view(m, f).map_or(0.0, |v| v.h)
    }
    pub fn full_h_with(&self, c: &Cc, m: &Model, f: &Fonts) -> f32 {
        if c.page.goal() > 0.5 { self.full_h_list(m, f) } else { c.height(m, f) }
    }
    /// a point on screen in the coordinates of the Control Center or the notification centre
    pub fn inner(&self, x: f32, y: f32) -> (f32, f32) {
        let (px, py) = self.dst();
        ((x - px) / self.ps, (y - py) / self.ps)
    }
    pub fn full_h(&self, m: &Model, f: &Fonts) -> f32 {
        if let Some(c) = &self.cc { return self.full_h_with(c, m, f); }
        if let Some(c) = &self.centre { return c.height(Instant::now()); }
        if let Some(v) = self.view(m, f) {
            return v.h;
        }
        (self.column(m, f).1 + 28.0).min(self.screen.1 - self.bar.0 - 40.0)
    }
    pub fn dst(&self) -> (f32, f32) {
        if self.cc.is_some() { return (self.corner().0 - cc::W * self.ps, self.corner().1); }
        if self.centre.is_some() { return ((self.screen.0 - notif::CENTRE_W * self.ps - 8.0).max(6.0), self.corner().1); }
        let (w, sw, y) = (self.full_w() * self.ps, self.screen.0, self.bar.0 + self.bar.1);
        match self.list.as_ref().map(|l| l.kind) {
            Some(k) if k.is_menu() => ((self.mx - 4.0).min(sw - w - 6.0).max(6.0), y + 3.0),
            // these two are laid out at full size and scaled about their top centre / top right
            Some(Kind::Keyboard) => ((self.mx - 125.0).min(sw - w - 8.0).max(6.0) + 125.0 - w / 2.0, y + 6.0),
            Some(Kind::Calendar) => (sw - 8.0 - w, y + 6.0),
            _ => ((self.mx - w / 2.0).min(sw - w - 8.0).max(6.0), y + 6.0),
        }
    }
    /// screen rectangle whose picture the glass needs
    pub fn behind_rect(&self, m: &Model, f: &Fonts) -> [i32; 4] {
        let (x, y) = self.dst();
        let b = 64.0 * self.ps;
        [(x - b).floor() as i32, (y - b).floor() as i32, (self.full_w() * self.ps + 2.0 * b).ceil() as i32 + 1, ((self.full_h(m, f) + if self.cc.is_some() { 420.0 } else if self.centre.is_some() { 400.0 } else if self.morphs() { 160.0 } else { 0.0 }) * self.ps + 2.0 * b).ceil() as i32 + 1]
    }
    pub fn start(&mut self, b: Behind, set: &Settings) {
        self.white = if set.auto_contrast { super::sources::pick_tone(0, b.tone.0, b.tone.1, set.dark) == -1 } else { set.dark };
        self.border = edge_colour(b.accent, set.dark);
        let inside = self.cc.is_some();
        self.backdrop = b.shot.map(|mut s| {
            if inside {
                // the Dock's frost; without that style the blur setting itself
                let px = if set.cc_style == "dock" { (set.glass_blur + 8.0) * 1.5 } else { set.glass_blur * 1.4 };
                s.soften(px / 64.0);
                let (right, top) = self.corner();
                (s.x, s.y, s.k) = (right + (s.x - right) / self.ps, top + (s.y - top) / self.ps, self.ps);
            } else {
                s.blur(glass::BACKDROP_SIGMA);
            }
            s
        });
        self.slab = None;
        self.opening = true;
        let now = Instant::now();
        if let Some(c) = &mut self.cc {
            c.start(now);
            self.open.go(now, 1.0, 520.0, Curve::OutBack(1.5));
        } else if self.merged {
            // popups turn into its cards: it is there at once
            self.open = Ease::still(1.0);
        } else if self.morphs() {
            self.open.go(now, 1.0, 520.0, Curve::OutBack(0.7));
        } else {
            let menu = self.is_menu();
            self.open.go(now, 1.0, if menu { 90.0 } else { 110.0 }, Curve::Linear);
            self.grow.go(now, 1.0, if menu { 110.0 } else { 140.0 }, Curve::OutCubic);
        }
    }
    pub fn close(&mut self) {
        self.opening = false;
        self.pressed = None;
        self.hover = None;
        let now = Instant::now();
        if self.cc.is_some() {
            self.open.go(now, 0.0, 150.0, Curve::OutCubic);
        } else if self.morphs() {
            self.open.go(now, 0.0, 220.0, Curve::InOutCubic);
        } else {
            let menu = self.is_menu();
            self.open.go(now, 0.0, if menu { 90.0 } else { 110.0 }, Curve::Linear);
            self.grow.go(now, 0.0, if menu { 110.0 } else { 140.0 }, Curve::OutCubic);
        }
    }
    fn is_menu(&self) -> bool {
        self.list.as_ref().is_some_and(|l| l.kind.is_menu())
    }
    /// GlassSwitch: name, place and state
    pub fn switch(&self, pm: &mut Pixmap, m: &Model, f: &Fonts, s: Option<(&'static str, f32, f32, bool)>, now: Instant, t: Transform) {
        let Some((id, x, y, on)) = s else { return };
        let mut state = self.toggle.borrow_mut();
        if state.as_ref().is_none_or(|s| s.id != id) {
            let v = on as u8 as f32;
            *state = Some(Toggle { id, a: Anim::new(Some(on as usize), v, v), on, x, down: None });
        }
        let Some(s) = state.as_mut() else { return };
        if s.on != on { s.a.refuse = None; }
        (s.on, s.x) = (on, x);
        let pal = self.pal(&m.set);
        let mut l = super::panes::Look::new(m.set.dark, m.set.accent);
        l.off = pal.switch_off;
        let e = prefs::Env { m, f, l, now, glass: self.liquid, pal };
        prefs::switch(&mut s.a, s.down.is_some(), self.border, pm, &e, on, Color::from_rgba8(0xDC, 0xDD, 0xDA, 255), t.pre_translate(x, y));
    }
    /// the pointer goes down on the switch
    pub fn grab(&mut self, x: f32) {
        let (x, now) = (self.inner(x, 0.0).0, Instant::now());
        let Some(s) = self.toggle.get_mut() else { return };
        let p = (s.a.l.at(now) + s.a.r.at(now)) / 2.0;
        s.a.stop(p, p);
        s.a.hold = None;
        s.down = Some(Grab { x, last: x, vx: 0.0, off: x - s.x - (SW0 + SWW / 2.0 + p * SWT), drag: false });
    }
    pub fn pull(&mut self, x: f32) -> bool {
        let x = self.inner(x, 0.0).0;
        let Some(Toggle { a, x: at, down: Some(d), .. }) = self.toggle.get_mut() else { return false };
        d.drag |= (x - d.x).abs() > 3.0;
        if d.drag {
            let p = ((x - *at - d.off - SW0 - SWW / 2.0) / SWT).clamp(0.0, 1.0);
            a.stop(p, p);
        }
        d.vx = d.vx * 0.5 + (x - d.last) * 0.5;
        d.last = x;
        d.drag
    }
    /// let go: whether it changes sides; None: it wasn't held
    pub fn release(&mut self) -> Option<bool> {
        let now = Instant::now();
        let s = self.toggle.get_mut().as_mut()?;
        let d = s.down.take()?;
        // a flick decides, otherwise the nearer side
        let v = if !d.drag { !s.on } else if d.vx.abs() > 4.0 { d.vx > 0.0 } else { (s.a.l.at(now) + s.a.r.at(now)) / 2.0 > 0.5 };
        s.a.hold = Some(now + Duration::from_millis(480));
        s.a.settle(now, v as u8 as f32, v as u8 as f32);
        if v != s.on { s.a.refuse = Some(now + Duration::from_millis(1200)); }
        Some(v != s.on)
    }
    /// it closes with the button still down
    pub fn let_go(&mut self) {
        if let Some(s) = self.toggle.get_mut() { s.down = None; }
    }
    pub fn gone(&self, now: Instant) -> bool {
        !self.opening && self.open.at(now) <= 0.002
    }
    /// for tests and pictures: a fixed point of the animation
    pub fn freeze(&mut self, t: f32) {
        self.open = Ease::still(t);
        self.grow = Ease::still(t);
    }
    pub fn knob_for_test(&mut self, s: Slider, hover: f32, press: f32) {
        let k = self.knobs.entry(s).or_insert_with(Knob::new);
        (k.hover, k.press) = (Ease::still(hover), Ease::still(press));
    }
    pub fn moving(&self, now: Instant, _: &Model) -> bool {
        !self.open.done(now) || !self.grow.done(now) || self.cc.as_ref().is_some_and(|c| c.moving(now)) || self.centre.as_ref().is_some_and(|c| c.moving(now)) || self.toggle.borrow().as_ref().is_some_and(|s| s.a.moving(now) || s.a.hold.is_some() || s.a.refuse.is_some()) || self.knobs.values().any(|k| k.moving(now))
    }
    /// screen rectangle that contains the panel at every point of its animation
    pub fn bounds(&self, m: &Model, f: &Fonts) -> [f32; 4] {
        let (x, y) = self.dst();
        let (w, h) = (self.full_w() * self.ps, self.full_h(m, f) * self.ps);
        if self.cc.is_some() {
            // while the two pages change places both need room
            let h = match &self.cc { Some(c) if !c.page.done(Instant::now()) => c.height(m, f).max(self.full_h_list(m, f)) * self.ps, _ => h };
            return [x - 24.0, y - 14.0, w + 34.0, h + 44.0];
        }
        if self.centre.is_some() {
            return [x - w * 0.04 - 8.0, 0.0, w * 1.08 + 16.0, y + 546.0 * self.ps * 1.05 + 10.0];
        }
        [x - w * 0.04 - 8.0, 0.0, w * 1.08 + 16.0, y + h * 1.05 + 10.0]
    }
    /// (x, y, width, height) on screen; the size is in panel units (before the popup scale)
    fn geometry(&self, h: f32, o: f32) -> (f32, f32, f32, f32) {
        let (dx, dy) = self.dst();
        let fw = self.full_w();
        if !self.morphs() {
            return (dx, dy, fw, h);
        }
        let (sx, sy) = (self.mx - 13.0, self.bar.0 + ((self.bar.1 - 22.0) / 2.0).max(0.0));
        (sx + (dx - sx) * o, sy + (dy - sy) * o, (26.0 + (fw * self.ps - 26.0) * o) / self.ps, (22.0 + (h * self.ps - 22.0) * o) / self.ps)
    }

    fn slider_geo(s: &Slider) -> f32 {
        // width of the slider: app sliders are narrower
        if matches!(s, Slider::App(_)) { COL - 28.0 } else { COL }
    }
    fn value(m: &Model, s: &Slider) -> f32 {
        match s {
            Slider::Out => if m.volume.1 { 0.0 } else { m.volume.0 },
            Slider::Mic => if m.sound.mic.1 { 0.0 } else { m.sound.mic.0 },
            Slider::Bright => m.bright,
            Slider::App(k) => m.sound.apps.iter().find(|a| a.key == *k).map_or(0.0, |a| a.volume),
        }.clamp(0.0, 1.0)
    }
    /// position in the column
    fn local(&self, x: f32, y: f32) -> (f32, f32) {
        let (px, py) = self.dst();
        ((x - px) / self.ps - 14.0, (y - py) / self.ps - 14.0 + self.scroll)
    }
    /// the open panel on screen
    pub fn rect(&self, m: &Model, f: &Fonts) -> [f32; 4] {
        let (x, y) = self.dst();
        [x, y, self.full_w() * self.ps, self.full_h(m, f) * self.ps]
    }
    pub fn inside(&self, m: &Model, f: &Fonts, x: f32, y: f32) -> bool {
        let (px, py) = self.dst();
        x >= px && x < px + self.full_w() * self.ps && y >= py && y < py + self.full_h(m, f) * self.ps
    }
    pub fn hit(&self, m: &Model, f: &Fonts, x: f32, y: f32) -> Option<Hit> {
        if !self.inside(m, f, x, y) {
            return None;
        }
        let (ix, iy) = self.inner(x, y);
        if let Some(c) = self.cc.as_ref().filter(|c| c.page.goal() < 0.5) {
            return c.hit(m, f, ix, iy);
        }
        if let Some(c) = &self.centre {
            return c.hit(m, f, self.scroll, ix, iy);
        }
        if let Some(v) = self.view(m, f) {
            let (px, py) = self.dst();
            return v.hit((x - px) / self.ps, (y - py) / self.ps).map(Hit::Act);
        }
        let (x, y) = self.local(x, y);
        if !(0.0..COL).contains(&x) {
            return None;
        }
        for (r, ry) in self.column(m, f).0 {
            let y = y - ry;
            match r {
                Row::Slider(Slider::Out, ..) if (0.0..32.0).contains(&y) && x < 28.0 => return Some(Hit::MuteOut),
                Row::Slider(s, ..) if (2.0..30.0).contains(&y) => return Some(Hit::Slider(s)),
                Row::App(a) if (20.0..48.0).contains(&y) && x < COL - 28.0 => return Some(Hit::Slider(Slider::App(a.key.clone()))),
                Row::Device(h, ..) if (0.0..46.0).contains(&y) => return Some(h),
                Row::Input if (1.0..31.0).contains(&y) && x >= COL - 30.0 => return Some(Hit::MuteMic),
                _ => {}
            }
        }
        None
    }
    pub fn set_hover(&mut self, h: Option<Hit>) -> bool {
        if h == self.hover {
            return false;
        }
        if let Some(l) = &mut self.list {
            l.hover = match &h { Some(Hit::Act(a)) => Some(a.clone()), _ => None };
        }
        self.hover = h;
        true
    }
    pub fn wheel(&mut self, m: &Model, f: &Fonts, d: f32) {
        if let Some(v) = self.view(m, f) {
            if let Some(l) = &mut self.list {
                l.scroll = (l.scroll + d).clamp(0.0, v.over);
            }
            return;
        }
        let max = if self.cc.is_some() { 0.0 } else if let Some(c) = &self.centre { c.over(m, f) } else { (self.column(m, f).1 + 28.0 - self.full_h(m, f)).max(0.0) };
        self.scroll = (self.scroll + d).clamp(0.0, max);
    }
    /// slider value under the pointer
    pub fn drag(&self, s: &Slider, x: f32) -> f32 {
        if self.cc.is_some() {
            let w = if *s == Slider::Out { cc::W - 60.0 } else { cc::W - 24.0 };
            return ((self.inner(x, 0.0).0 - 40.0) / (w - 54.0)).clamp(0.0, 1.0);
        }
        let track = Self::slider_geo(s) - 54.0;
        ((self.local(x, 0.0).0 - 28.0) / track).clamp(0.0, 1.0)
    }
    pub fn command(m: &Model, h: &Hit) -> Option<Audio> {
        Some(match h {
            Hit::MuteOut => Audio::OutMute(!m.volume.1),
            Hit::MuteMic => Audio::MicMute(!m.sound.mic.1),
            Hit::Output(i) => Audio::DefaultSink(m.sound.outputs.get(*i)?.name.clone()),
            Hit::Input(i) => Audio::DefaultSource(m.sound.inputs.get(*i)?.name.clone()),
            Hit::Slider(_) | Hit::Act(_) | Hit::Cc(_) | Hit::Note(_) => return None,
        })
    }

    /// `out`: screen (logical) → buffer pixels
    pub fn draw(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, out: Transform, now: Instant, liquid: bool) {
        pm.wipe();
        let o = self.open.at(now);
        if o <= 0.002 && !self.opening {
            return;
        }
        let set = &m.set;
        let liquid = liquid && !m.gaming();
        self.liquid = liquid;
        if let Some(mut c) = self.cc.take() {
            let pal = self.pal(set);
            if o > 0.002 { c.draw(self, pm, m, f, out, now, &pal); }
            // the page is gone: forget its list
            if c.page.done(now) && c.page.goal() < 0.5 { self.list = None; }
            self.cc = Some(c);
            return;
        }
        let t = o.clamp(0.0, 1.0);
        let (x, y, w, h) = self.geometry(self.full_h(m, f), o);
        let kind = self.list.as_ref().map(|l| l.kind);
        let morph = self.morphs();
        // the others only grow by a few percent, from their top-left, top or top-right
        let g = if morph { 1.0 } else { let s = if self.is_menu() { 0.97 } else { 0.96 }; s + (1.0 - s) * self.grow.at(now) };
        let side = match kind { Some(Kind::Keyboard) => 0.5, Some(Kind::Calendar) => 1.0, _ => 0.0 };
        let k = out.sx * self.ps * g;
        let at = out.pre_translate(x + w * self.ps * (1.0 - g) * side, y).pre_scale(self.ps * g, self.ps * g);
        let radius = kind.filter(|_| !morph).map_or((8.0 + 18.0 * t).min(26.0), |k| k.radius());

        // the pane
        if let (true, Some(bd)) = (liquid, &self.backdrop) {
            let slab = Slab {
                w, h, x, y, radius, thickness: 22.0, tint: set.glass_opacity, grain: set.glass_grain, dark: set.dark,
                strength: set.glass_liquid * if morph { 1.0 } else { 0.55 },
                rim: set.glass_rim * if morph { 0.25 } else { 1.0 },
                shadow: if kind == Some(Kind::Keyboard) { 1.0 } else { 0.0 },
                flat_inner: if kind == Some(Kind::Keyboard) { 0.0 } else { 1.0 },
                ring: if morph || matches!(kind, Some(Kind::Tray(_))) { 0.0 } else { 1.4 },
                split: 1.3,
                dock: false,
            };
            let (ox, oy) = (at.tx - PAD * k, at.ty - PAD * k);
            let off = (ox - ox.floor(), oy - oy.floor());
            if pm.glass(&slab, bd, bd.place(), (at.tx, at.ty), k) {
                self.slab = None;
            } else if self.slab.as_ref().is_none_or(|s| s.0 != slab || s.1 != k || s.2 != off) {
                self.slab = slab.render(bd, k, off).map(|p| (slab, k, off, p));
            }
            if let Some(s) = &self.slab {
                pm.draw_pixmap(ox.floor() as i32, oy.floor() as i32, s.3.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
        } else if !morph {
            // LGlass without liquid
            let (c, e) = if set.dark { (rgba(0.12, 0.12, 0.13, 0.30 + set.glass_opacity * 0.9), 0.18) } else { (rgba(1.0, 1.0, 1.0, 0.30 + set.glass_opacity * 0.7), 0.55) };
            fill(pm, 0.0, 0.0, w, h, radius, c, at);
            border(pm, 0.0, 0.0, w, h, radius, 1.0, rgba(1.0, 1.0, 1.0, e), at);
        } else {
            let (c, e) = if set.dark { (rgba(0.10, 0.10, 0.11, set.glass_opacity), 0.45) } else { (rgba(1.0, 1.0, 1.0, set.glass_opacity * 0.55), 0.12) };
            fill(pm, 0.0, 0.0, w, h, radius, c, at);
            border(pm, 0.0, 0.0, w, h, radius, 1.0, rgba(0.0, 0.0, 0.0, e), at);
        }
        menu_border(pm, w, h, radius, self.border, set.dark, 1.0, at);

        if !morph {
            if let Some(v) = self.view(m, f) {
                v.draw(pm, f, at);
            }
            pm.fade(t);
            return;
        }
        // the content fades in and slides up a little, clipped to the pane
        let ct = ((o - 0.28) / 0.55).clamp(0.0, 1.0);
        if ct > 0.0 {
            if let Some(mut layer) = pm.other(pm.width(), pm.height()) {
                let body = at.pre_translate(0.0, 10.0 * (1.0 - ct));
                let (mut top, mut bottom) = (1.0, h - 1.0);
                if let Some(mut c) = self.centre.take() {
                    let pal = self.pal(set);
                    c.draw(self, &mut layer, m, f, body, now, &pal);
                    self.centre = Some(c);
                } else if let Some(v) = self.view(m, f) {
                    v.draw(&mut layer, f, body);
                    self.switch(&mut layer, m, f, v.toggle, now, body);
                } else {
                    self.content(&mut layer, m, f, body, (x, y + 10.0 * (1.0 - ct)), now, liquid);
                    top = 14.0 + 10.0 * (1.0 - ct);
                    bottom = (top + self.full_h(m, f) - 28.0).min(h - 1.0);
                }
                let clip = [1.0, top, w - 2.0, bottom.max(top + 0.01) - top];
                if pm.on_chip() {
                    pm.lay(layer, Look { alpha: ct, clip: Some([at.tx + clip[0] * at.sx, at.ty + clip[1] * at.sy, clip[2] * at.sx, clip[3] * at.sy]), ..Default::default() });
                } else if let (Some(p), Some(mut mask)) = (resvg::tiny_skia::Rect::from_xywh(clip[0], clip[1], clip[2], clip[3]), Mask::new(pm.width(), pm.height())) {
                    mask.fill_path(&resvg::tiny_skia::PathBuilder::from_rect(p), FillRule::Winding, true, at);
                    let pp = PixmapPaint { opacity: ct, ..Default::default() };
                    pm.draw_pixmap(0, 0, layer.as_ref(), &pp, Transform::identity(), Some(&mask));
                }
            }
        }
        // morph: blurred while it grows, and quickly opaque
        if (o - 1.0).abs() > 0.002 {
            pm.soften((1.0 - t).powf(1.3) * 0.9, k);
            pm.fade((t * 4.0).min(1.0));
        }
    }

    fn pal(&self, set: &Settings) -> Pal {
        palette(set, self.white)
    }

    /// `t`: panel → buffer; `pos`: the panel's place on screen
    fn content(&mut self, pm: &mut Pixmap, m: &Model, f: &Fonts, t: Transform, pos: (f32, f32), now: Instant, liquid: bool) {
        let p = self.pal(&m.set);
        let (rows, _) = self.column(m, f);
        let text = |pm: &mut Pixmap, s: &str, px: f32, bold: bool, x: f32, y: f32, max: f32, c: Color| {
            let l = f.fit(s, px, bold, max);
            f.draw(pm, &l, x, y + l.ascent, c, t);
            l.height
        };
        for (r, ry) in rows {
            let (x, y) = (14.0, 14.0 + ry - self.scroll);
            match r {
                Row::Label(s, px, head) => {
                    let top = if head { 0.0 } else if px == 11.0 { 2.0 } else { 4.0 };
                    text(pm, &super::lang::tr(s), px, head, x + 4.0, y + top, COL, p.fg2);
                }
                Row::Sep => fill(pm, x, y, COL, 1.0, 0.0, p.sep, t),
                Row::Input => {
                    let h = f.line("Input", 12.0, true, 0.0).height.ceil();
                    text(pm, &super::lang::tr("Input"), 12.0, true, x + 4.0, y + centre(32.0, h), COL, p.fg2);
                    let muted = m.sound.mic.1;
                    fill(pm, x + COL - 30.0, y + 1.0, 30.0, 30.0, 15.0, if muted { p.btn_off } else { p.accent }, t);
                    glyph::draw(pm, t.pre_translate(x + COL - 23.0, y + 8.0), 16.0, "mic", 3.0, muted, if muted { p.fg } else { Color::WHITE });
                }
                Row::Device(hit, d, on) => {
                    if self.hover.as_ref() == Some(&hit) {
                        fill(pm, x, y, COL, 46.0, 12.0, p.hover, t);
                    }
                    fill(pm, x + 8.0, y + 7.0, 32.0, 32.0, 16.0, if on { p.accent } else { p.btn_off }, t);
                    glyph::draw(pm, t.pre_translate(x + 16.0, y + 15.0), 16.0, d.kind, 3.0, false, if on { Color::WHITE } else { p.fg });
                    let (a, b) = split_name(if d.desc.is_empty() { &d.name } else { &d.desc });
                    let ha = f.line(a, 13.0, on, 0.0).height.ceil();
                    let hb = if b.is_empty() { 0.0 } else { f.line(b, 11.0, false, 0.0).height.ceil() + 1.0 };
                    let ty = y + centre(46.0, ha + hb);
                    text(pm, a, 13.0, on, x + 50.0, ty, COL - 64.0, p.fg);
                    if !b.is_empty() {
                        text(pm, b, 11.0, false, x + 50.0, ty + ha + 1.0, COL - 64.0, p.fg2);
                    }
                }
                Row::Slider(s, lk, ll, rk, rl) => self.slider(pm, m, &p, &s, (lk, ll, rk, rl), (x, y + 2.0), Self::slider_geo(&s), false, pos, t, now, liquid),
                Row::App(a) => {
                    text(pm, &format!("{}  ·  {}%", a.name, (a.volume * 100.0).round()), 12.0, false, x + 4.0, y, COL - 36.0, p.fg);
                    let l = if a.volume < 0.34 { 1.0 } else if a.volume < 0.67 { 2.0 } else { 3.0 };
                    self.slider(pm, m, &p, &Slider::App(a.key.clone()), ("speaker", l, "speaker", 3.0), (x, y + 20.0), COL - 28.0, false, pos, t, now, liquid);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slider(&mut self, pm: &mut Pixmap, m: &Model, p: &Pal, id: &Slider, g: (&str, f32, &str, f32), (x, y): (f32, f32), w: f32, near: bool, pos: (f32, f32), t: Transform, now: Instant, liquid: bool) {
        let track = w - 54.0;
        let v = Self::value(m, id);
        let press = self.pressed.as_ref() == Some(id);
        let over = press || near || self.hover == Some(Hit::Slider(id.clone()));
        let kn = self.knobs.entry(id.clone()).or_insert_with(Knob::new);
        if self.opening && self.open.ms > 0.0 {
            kn.hover.go(now, over as u8 as f32, 220.0, Curve::OutBack(2.2));
            kn.press.go(now, press as u8 as f32, if press { 420.0 } else { 300.0 }, Curve::OutBack(3.0));
            kn.moved(now, v, track);
            kn.step(now);
        }
        let (ht, pt, jig) = (kn.hover.at(now), kn.press.at(now), kn.jig);
        glyph::draw(pm, t.pre_translate(x + 4.0, y + 6.0), 16.0, g.0, g.1, false, p.fg);
        fill(pm, x + 28.0, y + 12.0, track, 4.0, 2.0, p.track, t);
        fill(pm, x + 28.0, y + 12.0, v * track, 4.0, 2.0, p.fg, t);
        glyph::draw(pm, t.pre_translate(x + w - 20.0, y + 6.0), 16.0, g.2, g.3, false, p.fg2);
        if ht <= 0.01 {
            return;
        }
        // the knob
        let (kw, kh) = ((21.0 + 6.0 * pt).max(1.0), (14.0 + 3.0 * pt).max(1.0));
        let (kx, ky) = (28.0 + v * track - kw / 2.0 - jig * 3.0, centre(28.0, kh));
        let rad = (8.0 + 3.0 * pt).min(kh / 2.0).max(2.0);
        let (jx, jy) = (1.0 + 0.32 * jig.abs().min(1.5), 1.0 - 0.16 * jig.abs().min(1.5));
        let sc = 0.5 + 0.5 * ht;
        let kt = t
            .pre_translate(x + kx + kw / 2.0, y + ky + kh / 2.0)
            .pre_scale(jx, jy)
            .pre_concat(Transform::from_rotate(jig * 7.0))
            .pre_scale(sc, sc)
            .pre_translate(-kw / 2.0, -kh / 2.0);
        let alpha = (ht * 1.6).min(1.0);
        let solid = (1.0 - pt * 1.4).clamp(0.0, 1.0) * alpha;
        if solid > 0.0 {
            let mut c = p.fg;
            c.apply_opacity(solid);
            fill(pm, 0.0, 0.0, kw, kh, rad, c, kt);
        }
        if pt <= 0.02 {
            return;
        }
        // held: a glass lens with the track showing through; drawn 2x and placed with its lean
        let q = t.sx * 2.0;
        let (lw, lh) = (((kw + 2.0 * PAD) * q + 1.0).ceil() as u32, ((kh + 2.0 * PAD) * q + 1.0).ceil() as u32);
        let Some(mut l) = Pixmap::new(lw, lh) else { return };
        let lt = Transform::from_scale(q, q).pre_translate(PAD, PAD);
        let set = &m.set;
        match (liquid, &self.backdrop) {
            (true, Some(bd)) => {
                let slab = Slab {
                    w: kw, h: kh, x: pos.0 + x + kx, y: pos.1 + y + ky, radius: rad, thickness: 16.0, strength: set.glass_liquid * 0.85, tint: set.glass_opacity,
                    rim: set.glass_rim * 0.25, grain: set.glass_grain, shadow: 0.5, flat_inner: 0.0, ring: 0.0, dark: set.dark, split: 1.3, dock: set.cc_style == "dock" && self.origin() == pos,
                };
                if let Some(s) = slab.render(bd, q, (0.0, 0.0)) {
                    l.draw_pixmap(0, 0, s.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                }
            }
            _ => {
                let (c, e) = if set.dark { (rgba(0.10, 0.10, 0.11, set.glass_opacity), 0.45) } else { (rgba(1.0, 1.0, 1.0, set.glass_opacity * 0.55), 0.12) };
                fill(&mut l, 0.0, 0.0, kw, kh, rad, c, lt);
                border(&mut l, 0.0, 0.0, kw, kh, rad, 1.0, rgba(0.0, 0.0, 0.0, e), lt);
            }
        }
        // the part of the track under the knob
        let (a, z) = (28.0 - kx, 28.0 - kx + track);
        let seg = |l: &mut Pixmap, from: f32, to: f32, al: f32| {
            let (f0, t0) = (from.max(0.0), to.min(kw));
            let mut c = p.fg;
            c.apply_opacity(al);
            fill(l, f0, centre(kh, 4.0), t0 - f0, 4.0, if from > 0.0 || to < kw { 2.0 } else { 0.0 }, c, lt);
        };
        seg(&mut l, a, z, 0.35);
        seg(&mut l, a, a + v * track, 0.9);
        corner_border(&mut l, [0.0, 0.0, kw, kh], rad, self.border, set.dark, lt);
        // sheen
        let (s0, s2) = if set.dark { (0.12, 0.04) } else { (0.2, 0.08) };
        let st = vec![GradientStop::new(0.0, rgba(1.0, 1.0, 1.0, s0)), GradientStop::new(0.5, rgba(1.0, 1.0, 1.0, 0.02)), GradientStop::new(1.0, rgba(1.0, 1.0, 1.0, s2))];
        if let (Some(g), Some(path)) = (gradient(Point::from_xy(0.0, 0.0), Point::from_xy(0.0, kh), st), rrect(0.0, 0.0, kw, kh, rad)) {
            l.fill_path(&path, &g, FillRule::Winding, lt, None);
        }
        let pp = PixmapPaint { opacity: mixf(0.0, 1.0, (pt * 1.6).clamp(0.0, 1.0)) * alpha, quality: resvg::tiny_skia::FilterQuality::Bilinear, ..Default::default() };
        pm.draw_pixmap(0, 0, l.as_ref(), &pp, kt.pre_translate(-PAD, -PAD).pre_scale(1.0 / q, 1.0 / q), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_finds_the_controls() {
        let Some(f) = Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell")) else { return };
        let mut m = Model::new();
        let dev = |n: &str| Device { name: n.into(), desc: n.into(), kind: "speaker" };
        (m.sound.outputs, m.sound.inputs) = (vec![dev("a"), dev("b")], vec![dev("c")]);
        m.sound.apps = vec![super::super::model::AppAudio { key: "mpv".into(), name: "mpv".into(), volume: 0.5, streams: vec![7] }];
        let ps = 0.8333;
        let p = Panel::new(1300.0, (0.0, 23.0), (1600.0, 900.0), ps, None);
        let [px, py, _, _] = p.rect(&m, &f);
        let mut seen = vec![];
        for (r, y) in p.column(&m, &f).0 {
            let at = |x: f32, dy: f32| p.hit(&m, &f, px + (14.0 + x) * ps, py + (14.0 + y + dy) * ps);
            match r {
                Row::Slider(Slider::Out, ..) => { assert_eq!(at(10.0, 16.0), Some(Hit::MuteOut)); assert_eq!(at(100.0, 16.0), Some(Hit::Slider(Slider::Out))); seen.push("out"); }
                Row::Slider(..) => { assert_eq!(at(100.0, 16.0), Some(Hit::Slider(Slider::Mic))); seen.push("mic"); }
                Row::App(_) => { assert_eq!(at(100.0, 34.0), Some(Hit::Slider(Slider::App("mpv".into())))); assert_eq!(at(100.0, 5.0), None); seen.push("app"); }
                Row::Device(h, ..) => { assert_eq!(at(100.0, 20.0), Some(h)); seen.push("dev"); }
                Row::Input => { assert_eq!(at(COL - 10.0, 16.0), Some(Hit::MuteMic)); seen.push("mute"); }
                _ => {}
            }
        }
        assert_eq!(seen, ["out", "dev", "dev", "app", "mute", "mic", "dev"]);
        // both ends and the middle of the output track
        let sx = |x: f32| px + (14.0 + 28.0 + x * (COL - 54.0)) * ps;
        for v in [0.0, 0.5, 1.0] { assert!((p.drag(&Slider::Out, sx(v)) - v).abs() < 1e-3); }
        assert_eq!(p.drag(&Slider::Out, 0.0), 0.0);
        assert_eq!(p.hit(&m, &f, px - 5.0, py + 50.0), None);
    }
    #[test]
    fn device_names_split_like_the_original() {
        assert_eq!(split_name("Family 17h HD Audio Controller Analog Stereo"), ("Family 17h HD Audio Controller", "Analog Stereo"));
        assert_eq!(split_name("Raptor Lake Speaker"), ("Raptor Lake", "Speaker"));
        assert_eq!(split_name("My Professional Card"), ("My Professional Card", ""));
        assert_eq!(split_name("USB"), ("USB", ""));
    }
    #[test]
    fn spring_settles() {
        let mut k = Knob::new();
        let t0 = Instant::now();
        k.moved(t0, 0.1, 250.0);
        k.moved(t0 + Duration::from_millis(16), 0.3, 250.0);
        let mut peak = 0f32;
        for i in 1..400 {
            k.step(t0 + Duration::from_millis(16 * i));
            peak = peak.max(k.jig.abs());
        }
        assert!(peak > 0.05 && peak < 3.0 && k.jig == 0.0, "peak {peak} end {}", k.jig);
    }
}
