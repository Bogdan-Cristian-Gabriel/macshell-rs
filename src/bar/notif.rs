//! Notification popups and the notification centre: ports of NotifBody, `toast` and `notifPop` in MacBar.qml,
//! and of dust.frag for cleared cards.

use super::canvas::{Canvas, Look};
use super::control::now_ms;
use super::glass::{Backdrop, PAD, Slab};
use super::glyph;
use super::gpu::Tex;
use super::model::{Model, Note, Settings};
use super::panel::{Curve, Ease, Hit, Pal, Panel, border, centre, fill, menu_border, rgba};
use super::text::Fonts;
use resvg::tiny_skia::{Color, FillRule, FilterQuality, Mask, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const TOAST_W: f32 = 364.0;
pub const CENTRE_W: f32 = 380.0;
const CARD_W: f32 = CENTRE_W - 24.0;
const LIST_Y: f32 = 92.0;
const MOVE: f32 = 770.0;

/// what a click in the notification centre does
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Clear,
    Dnd,
    Open(u32),
    Close(u32),
}

/// lines of a wrapped text: at spaces, inside words that are too long; the last allowed line ends in …
pub fn lines(f: &Fonts, t: &str, px: f32, bold: bool, w: f32, max: usize) -> Vec<String> {
    let fits = |s: &str| f.line(s.trim_end(), px, bold, 0.0).width <= w;
    let mut out: Vec<String> = vec![];
    // nothing beyond this can be visible, however long the text is
    let t: String = t.chars().take(1200).collect();
    for para in t.split('\n') {
        let mut rest = para.trim_end();
        loop {
            if out.len() == max {
                let l = out.pop().unwrap_or_default();
                out.push(format!("{}…", l.trim_end()));
                return out;
            }
            if fits(rest) {
                out.push(rest.into());
                break;
            }
            let (mut cut, mut space) = (0, None);
            for (i, c) in rest.char_indices() {
                let e = i + c.len_utf8();
                if !fits(&rest[..e]) { break; }
                cut = e;
                if c.is_whitespace() { space = Some(e); }
            }
            let first = rest.chars().next().map_or(1, char::len_utf8);
            // a word may also end exactly where the line does
            let cut = if rest[cut..].starts_with(char::is_whitespace) { cut } else { space.unwrap_or(cut) }.max(first);
            // the last line runs on into its ellipsis
            out.push(if out.len() + 1 == max { rest.into() } else { rest[..cut].trim_end().into() });
            if out.len() == max {
                return out;
            }
            rest = rest[cut..].trim_start();
            if rest.is_empty() { break; }
        }
    }
    out
}

struct Body {
    /// line, size, bold, letter spacing, dimmed, title
    rows: Vec<(String, f32, bool, f32, bool, bool)>,
    gaps: Vec<f32>,
    pub h: f32,
}
/// breaking texts into lines takes a while and is asked for many times in every picture of an animation
fn body(f: &Fonts, n: &Note, w: f32) -> Rc<Body> {
    use std::hash::{Hash, Hasher};
    thread_local!(static DONE: RefCell<HashMap<u64, Rc<Body>>> = RefCell::default());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (std::ptr::from_ref(f) as usize, &n.app, &n.summary, &n.body, n.urgency, w.to_bits(), (n.urgency == 2).then(|| super::lang::tr("TIME SENSITIVE").to_string())).hash(&mut h);
    DONE.with_borrow_mut(|d| {
        if d.len() > 200 { d.clear(); }
        d.entry(h.finish()).or_insert_with(|| Rc::new(arrange(f, n, w))).clone()
    })
}
fn arrange(f: &Fonts, n: &Note, w: f32) -> Body {
    let room = w - 114.0;
    let mut b = Body { rows: vec![], gaps: vec![], h: 0.0 };
    let mut y = 0.0f32;
    let mut part = |ls: Vec<String>, px: f32, bold: bool, sp: f32, dim: bool, title: bool| {
        if ls.iter().all(|l| l.is_empty()) { return; }
        if y > 0.0 { y += 1.0; }
        let h = f.line("X", px, bold, 0.0).height;
        let k = ls.len() as f32;
        for (i, l) in ls.into_iter().enumerate() {
            b.gaps.push(y + h * i as f32);
            b.rows.push((l, px, bold, sp, dim, title));
        }
        y += (h * k).ceil();
    };
    if n.urgency == 2 { part(vec![super::lang::tr("TIME SENSITIVE")], 12.0, true, 0.4, true, false) } else { part(vec![n.app.clone()], 14.0, true, 0.0, false, false) }
    part(lines(f, &n.summary, 14.0, true, room, 2), 14.0, true, 0.0, false, true);
    part(lines(f, &n.body, 13.0, false, room, 3), 13.0, false, 0.0, false, false);
    b.h = (y + 30.0).max(74.0);
    b
}
pub fn body_height(f: &Fonts, n: &Note, w: f32) -> f32 {
    body(f, n, w).h
}
fn ago(time: u64) -> String {
    let m = now_ms().saturating_sub(time) / 60_000;
    match m { 0 => "now".into(), 1..60 => format!("{m}m ago"), 60..1440 => format!("{}h ago", m / 60), _ => format!("{}d ago", m / 1440) }
}
/// the round close button of a card
fn close_rect(w: f32) -> [f32; 4] {
    [w - 32.0, 10.0, 22.0, 22.0]
}
fn within([x, y, w, h]: [f32; 4], px: f32, py: f32) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

/// NotifBody. `close`: the pointer is on the card / on its button
#[allow(clippy::too_many_arguments)]
fn draw_body(pm: &mut Pixmap, f: &Fonts, t: Transform, n: &Note, w: f32, p: &Pal, hover: Option<bool>, time: bool) {
    match &n.icon {
        Some(i) => {
            let i = &i.0;
            let k = 44.0 / i.width().max(i.height()) as f32;
            let at = t.pre_translate(14.0 + (44.0 - i.width() as f32 * k) / 2.0, 15.0 + (44.0 - i.height() as f32 * k) / 2.0).pre_scale(k, k);
            pm.draw_pixmap(0, 0, (**i).as_ref(), &PixmapPaint { quality: FilterQuality::Bicubic, ..Default::default() }, at, None);
        }
        None => {
            fill(pm, 14.0, 15.0, 44.0, 44.0, 10.0, p.accent, t);
            glyph::draw(pm, t.pre_translate(24.0, 25.0), 24.0, "bell", 3.0, false, Color::WHITE);
        }
    }
    let b = body(f, n, w);
    let room = w - 114.0;
    for ((s, px, bold, sp, dim, title), y) in b.rows.iter().zip(&b.gaps) {
        let l = if *sp > 0.0 { f.line(s, *px, *bold, *sp) } else { f.fit(s, *px, *bold, room) };
        let rtl = s.chars().any(|c| ('\u{590}'..='\u{8ff}').contains(&c));
        let thick = if *title { 0.3 } else { 0.0 };
        f.draw_thick(pm, &l, if rtl { 70.0 + room - l.width } else { 70.0 }, 14.0 + y + l.ascent, if *dim { p.fg2 } else { p.fg }, t, thick);
    }
    if let Some(on) = hover {
        let [x, y, d, _] = close_rect(w);
        fill(pm, x, y, d, d, d / 2.0, if on { p.btn_hover } else { p.btn_off }, t);
        glyph::draw(pm, t.pre_translate(x + 5.0, y + 5.0), 12.0, "close", 3.0, false, p.fg);
    } else if time {
        let l = f.line(&ago(n.time), 12.0, false, 0.0);
        f.draw(pm, &l, w - 14.0 - l.width, 15.0 + l.ascent, p.fg2, t);
    }
}

/// fixed texts for comparing with the original
pub fn samples() -> Vec<Note> {
    let n = |app: &str, summary: &str, body: &str, urgency| Note { id: 1, app: app.into(), summary: summary.into(), body: body.into(), icon: None, urgency, time: now_ms(), timeout: 0, action: false, resident: false, closed: false, sound: false };
    vec![
        n("Mail", "New message", "Short text", 1),
        n("Calendar", "A rather long title that needs to be broken into two lines, maybe three", "The body is longer than three lines as well, so that both the wrapping at spaces and the ellipsis at the end of the last line can be compared with what Qt makes of the same text.", 1),
        n("Power", "Battery low", "", 2),
    ]
}
pub fn draw_sample(pm: &mut Pixmap, f: &Fonts, t: Transform, n: &Note, p: &Pal) {
    border(pm, 0.0, 0.0, CARD_W, body_height(f, n, CARD_W), 0.0, 1.0, Color::WHITE, t);
    draw_body(pm, f, t, n, CARD_W, p, None, true);
}

// ── popups ──

pub struct Toast {
    pub id: u32,
    t: Ease,
    leaving: Option<Instant>,
    /// start of its time on screen; begins again when the pointer leaves
    since: Instant,
    life: Duration,
}

/// the stack of popups at the top right
pub struct Toasts {
    pub list: Vec<Toast>,
    pub y: Ease,
    pub hover: Option<(u32, bool)>,
    pub down: Option<(u32, bool)>,
    pub backdrop: Option<Backdrop>,
    pub border: [f32; 3],
    pub white: bool,
}
impl Toasts {
    pub fn new() -> Toasts {
        Toasts { list: vec![], y: Ease::still(0.0), hover: None, down: None, backdrop: None, border: [0.541, 0.604, 0.710], white: true }
    }
    pub fn add(&mut self, n: &Note, now: Instant) {
        let mut t = Ease::still(0.0);
        t.go(now, 1.0, MOVE, Curve::OutQuint);
        let life = Duration::from_millis(if n.timeout > 0 { n.timeout } else if n.urgency == 2 { 10_000 } else { 6_000 });
        self.list.insert(0, Toast { id: n.id, t, leaving: None, since: now, life });
        self.list.truncate(4);
    }
    pub fn dismiss(&mut self, id: u32, now: Instant) {
        if let Some(t) = self.list.iter_mut().find(|t| t.id == id && t.leaving.is_none()) {
            t.leaving = Some(now);
            t.t.go(now, 0.0, MOVE, Curve::OutCubic);
        }
    }
    /// drop what is gone or withdrawn, send away what has been there long enough
    pub fn tick(&mut self, notes: &[Arc<Note>], now: Instant) {
        self.list.retain(|t| notes.iter().any(|n| n.id == t.id && !n.closed) && t.leaving.is_none_or(|l| now.duration_since(l) < Duration::from_millis(790)));
        let hover = self.hover.map(|h| h.0);
        let due: Vec<u32> = self.list.iter_mut().filter_map(|t| {
            if hover == Some(t.id) { t.since = now; }
            (t.leaving.is_none() && now.duration_since(t.since) >= t.life).then_some(t.id)
        }).collect();
        due.into_iter().for_each(|i| self.dismiss(i, now));
    }
    /// when something happens without anyone moving
    pub fn next(&self) -> Option<Instant> {
        self.list.iter().filter(|t| t.leaving.is_none() && self.hover.is_none_or(|h| h.0 != t.id)).map(|t| t.since + t.life).min()
    }
    pub fn moving(&self, now: Instant) -> bool {
        !self.y.done(now) || self.list.iter().any(|t| t.leaving.is_some() || !t.t.done(now))
    }
    /// (toast, its note, progress, top, height) from the top of the stack
    fn places<'a>(&'a self, notes: &'a [Arc<Note>], f: &Fonts, now: Instant) -> Vec<(&'a Toast, &'a Note, f32, f32, f32)> {
        let mut y = 0.0;
        self.list.iter().filter_map(|t| {
            let n = notes.iter().find(|n| n.id == t.id)?;
            let tc = t.t.at(now).clamp(0.0, 1.0);
            let h = body_height(f, n, TOAST_W) * (0.35 + 0.65 * tc) + 10.0 * (tc - 1.0);
            let r = (t, &**n, tc, y, h);
            y += h + 10.0;
            Some(r)
        }).collect()
    }
    /// height of the whole stack once everything has arrived
    pub fn full(&self, notes: &[Arc<Note>], f: &Fonts) -> f32 {
        self.list.iter().filter_map(|t| notes.iter().find(|n| n.id == t.id)).map(|n| body_height(f, n, TOAST_W) + 10.0).sum()
    }
    /// place of every popup, for the notification centre to take them over: id, x, y from the stack's corner
    pub fn hand_over(&self, notes: &[Arc<Note>], f: &Fonts, now: Instant) -> Vec<(u32, f32, f32)> {
        self.places(notes, f, now).into_iter().filter(|p| p.0.leaving.is_none() && p.2 >= 0.5).map(|(t, _, tc, y, _)| (t.id, TOAST_W * (0.58 - 0.58 * tc) + (1.0 - tc) * 46.0, y)).collect()
    }
    /// popup under the pointer, and whether it is on the close button
    pub fn hit(&self, notes: &[Arc<Note>], f: &Fonts, x: f32, y: f32) -> Option<(u32, bool)> {
        let now = Instant::now();
        let y = y - self.y.at(now);
        self.places(notes, f, now).into_iter().find(|p| p.0.leaving.is_none() && within([0.0, p.3, TOAST_W, p.4], x, y)).map(|p| (p.0.id, within(close_rect(TOAST_W), x, y - p.3)))
    }
    /// `out`: stack coordinates → buffer; `at`: the stack's corner on screen
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, pm: &mut Canvas, notes: &[Arc<Note>], f: &Fonts, out: Transform, at: (f32, f32), set: &Settings, now: Instant, liquid: bool) {
        let p = super::panel::palette(set, self.white);
        let sy = self.y.at(now);
        for (toast, n, tc, y, h) in self.places(notes, f, now) {
            let a = (tc * 2.2).min(1.0);
            if a <= 0.0 { continue; }
            // a pill at the right edge that grows into the card
            let w = TOAST_W * (0.42 + 0.58 * tc);
            let gh = h.max(36.0);
            let x = TOAST_W - w + (1.0 - tc) * 46.0;
            let r = (24.0 + (1.0 - tc) * 40.0).min(gh / 2.0);
            let Some(mut l) = pm.other(pm.width(), pm.height()) else { return };
            let t = out.pre_translate(x, sy + y);
            let k = t.sx;
            let slab = Slab {
                w, h: gh, x: at.0 + x, y: at.1 + sy + y, radius: r, thickness: 22.0, strength: 0.7 * set.glass_liquid, tint: set.glass_opacity, rim: set.glass_rim, grain: set.glass_grain,
                shadow: 0.35, flat_inner: 0.0, ring: 0.9, dark: set.dark, split: 1.3, dock: false,
            };
            match self.backdrop.as_ref().filter(|_| liquid) {
                Some(b) => if !l.glass(&slab, b, b.place(), (t.tx, t.ty), k) {
                    let (ox, oy) = (t.tx - PAD * k, t.ty - PAD * k);
                    if let Some(s) = slab.render(b, k, (ox - ox.floor(), oy - oy.floor())) {
                        l.draw_pixmap(ox.floor() as i32, oy.floor() as i32, s.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    }
                }
                None => {
                    let (c, e) = if set.dark { (rgba(0.12, 0.12, 0.13, 0.30 + set.glass_opacity * 0.9), 0.18) } else { (rgba(1.0, 1.0, 1.0, 0.30 + set.glass_opacity * 0.7), 0.55) };
                    fill(&mut l, 0.0, 0.0, w, gh, r, c, t);
                    border(&mut l, 0.0, 0.0, w, gh, r, 1.0, rgba(1.0, 1.0, 1.0, e), t);
                }
            }
            menu_border(&mut l, w, gh, r, self.border, set.dark, 0.5, t);
            // the card shows its text at full size and brings it into focus
            let hover = self.hover.filter(|v| v.0 == toast.id).map(|v| v.1);
            let inner = out.pre_translate(x + w - TOAST_W, sy + y);
            if tc >= 0.999 {
                draw_body(&mut l, f, inner, n, TOAST_W, &p, hover, false);
            } else if let (Some(mut c), Some(clip)) = (pm.other(pm.width(), pm.height()), Rect::from_xywh(0.0, 0.0, w, h)) {
                draw_body(&mut c, f, inner, n, TOAST_W, &p, hover, false);
                c.soften((1.0 - tc).powf(0.8), k * 56.0 / 48.0);
                if l.on_chip() {
                    l.lay(c, Look { alpha: tc.powf(1.3), clip: Some([t.tx, t.ty, w * t.sx, h * t.sy]), ..Default::default() });
                } else if let Some(mut mask) = Mask::new(pm.width(), pm.height()) {
                mask.fill_path(&PathBuilder::from_rect(clip), FillRule::Winding, true, t);
                l.draw_pixmap(0, 0, c.as_ref(), &PixmapPaint { opacity: tc.powf(1.3), ..Default::default() }, Transform::identity(), Some(&mask));
                }
            }
            if pm.on_chip() { pm.lay(l, Look { alpha: a, ..Default::default() }); }
            else { pm.draw_pixmap(0, 0, l.as_ref(), &PixmapPaint { opacity: a, ..Default::default() }, Transform::identity(), None); }
        }
    }
}

// ── the notification centre ──

struct Card {
    /// 0 → 1 as it grows into the list
    grow: Ease,
    /// turning to dust since (may lie ahead)
    dust: Option<Instant>,
    /// the gap closes at this time, over so many ms
    shut: Option<(Instant, f32)>,
    /// flight from its popup: offset, scale, start
    fly: Option<((f32, f32), f32, Instant)>,
    /// the finished card while it dissolves
    shot: Option<Shot>,
}
enum Shot { Cpu(Pixmap), Chip(Rc<Tex>) }
impl Card {
    fn size(&self, now: Instant) -> f32 {
        match self.shut {
            Some((at, ms)) if now >= at => {
                let t = (now.duration_since(at).as_secs_f32() * 1000.0 / ms).min(1.0);
                // one card: OutQuint after its dust; all of them: InOutCubic during it
                if ms < 600.0 { (1.0 - t).powi(5) } else if t < 0.5 { 1.0 - 4.0 * t * t * t } else { (2.0 - 2.0 * t).powi(3) / 2.0 }
            }
            _ => self.grow.at(now),
        }
    }
}

pub struct Centre {
    cards: HashMap<u32, Card>,
    full: Ease,
    pub clearing: Option<Instant>,
    empty: Ease,
}
impl Centre {
    /// `from`: popups to take over (id, x, y on screen)
    pub fn new(m: &Model, f: &Fonts, from: &[(u32, f32, f32)], dst: (f32, f32), ps: f32) -> Centre {
        let now = Instant::now();
        let mut c = Centre { cards: HashMap::new(), full: Ease::still(0.0), clearing: None, empty: Ease::still(m.notes.is_empty() as u8 as f32) };
        let mut y = LIST_Y;
        for (i, n) in m.notes.iter().enumerate() {
            let fly = from.iter().find(|p| p.0 == n.id).map(|p| {
                let (hx, hy, top) = (dst.0 + 12.0 * ps, dst.1 + y * ps, dst.1 + LIST_Y * ps);
                ((p.1 + TOAST_W - (hx + CARD_W), p.2.max(top) - hy), TOAST_W / CARD_W, now + Duration::from_millis(1 + 40 * i as u64))
            });
            c.cards.insert(n.id, Card { grow: Ease::still(1.0), dust: None, shut: None, fly, shot: None });
            y += body_height(f, n, CARD_W) + 8.0;
        }
        c.full = Ease::still(c.goal(m, f, now));
        c
    }
    /// height of the panel for the current list
    fn goal(&self, m: &Model, f: &Fonts, now: Instant) -> f32 {
        let l = self.column(m, f, now).min(440.0);
        LIST_Y + 14.0 + if m.notes.is_empty() { 70.0 } else if self.clearing.is_some() { l.max(70.0) } else { l }
    }
    fn column(&self, m: &Model, f: &Fonts, now: Instant) -> f32 {
        m.notes.iter().map(|n| body_height(f, n, CARD_W) * self.cards.get(&n.id).map_or(0.0, |c| c.size(now)) + 8.0).sum::<f32>() - if m.notes.is_empty() { 0.0 } else { 8.0 }
    }
    pub fn over(&self, m: &Model, f: &Fonts) -> f32 {
        (self.column(m, f, Instant::now()) - 440.0).max(0.0)
    }
    pub fn height(&self, now: Instant) -> f32 {
        self.full.at(now)
    }
    /// follow the list; returns the cards that are through with their dust
    pub fn tick(&mut self, m: &Model, f: &Fonts, now: Instant) -> Vec<u32> {
        for n in &m.notes {
            self.cards.entry(n.id).or_insert_with(|| {
                let mut grow = Ease::still(0.0);
                grow.go(now, 1.0, 560.0, Curve::OutQuint);
                Card { grow, dust: None, shut: None, fly: None, shot: None }
            });
        }
        self.cards.retain(|id, _| m.notes.iter().any(|n| n.id == *id));
        let done: Vec<u32> = if let Some(end) = self.clearing {
            if now >= end { self.clearing = None; self.cards.keys().copied().collect() } else { vec![] }
        } else {
            self.cards.iter().filter(|(_, c)| c.shut.is_some_and(|s| now >= s.0 + Duration::from_millis(s.1 as u64))).map(|c| *c.0).collect()
        };
        let goal = self.goal(m, f, now);
        if self.clearing.is_some() { self.full = Ease::still(goal) } else { self.full.go(now, goal, 560.0, Curve::OutQuint) }
        self.empty.go(now, m.notes.is_empty() as u8 as f32, 360.0, Curve::OutCubic);
        done
    }
    pub fn dissolve(&mut self, id: u32, now: Instant) {
        if let Some(c) = self.cards.get_mut(&id).filter(|c| c.dust.is_none()) {
            (c.dust, c.shut) = (Some(now), Some((now + Duration::from_millis(900), 560.0)));
        }
    }
    pub fn clear(&mut self, m: &Model, now: Instant) {
        if self.clearing.is_some() || m.notes.is_empty() { return; }
        for (i, n) in m.notes.iter().enumerate() {
            let d = i as u64 * 55;
            if let Some(c) = self.cards.get_mut(&n.id) {
                (c.dust, c.shut) = (Some(now + Duration::from_millis(d)), Some((now + Duration::from_millis(120 + d), 820.0)));
            }
        }
        self.clearing = Some(now + Duration::from_millis(950 + m.notes.len().min(12) as u64 * 55));
    }
    /// cards on their way out when the panel closes
    pub fn leaving(&self) -> Vec<u32> {
        self.cards.iter().filter(|c| c.1.dust.is_some()).map(|c| *c.0).collect()
    }
    pub fn moving(&self, now: Instant) -> bool {
        self.clearing.is_some() || !self.full.done(now) || !self.empty.done(now)
            || self.cards.values().any(|c| c.dust.is_some() || !c.grow.done(now) || c.fly.is_some_and(|f| now < f.2 + Duration::from_millis(620)))
    }
    fn clear_rect(f: &Fonts) -> [f32; 4] {
        let w = f.line(&super::lang::tr("Clear All"), 12.0, false, 0.0).width + 20.0;
        [CENTRE_W - 18.0 - w, 15.0, w, 24.0]
    }
    pub fn hit(&self, m: &Model, f: &Fonts, scroll: f32, x: f32, y: f32) -> Option<Hit> {
        let some = |d: Do| Some(Hit::Note(d));
        if !m.notes.is_empty() && within(Self::clear_rect(f), x, y) { return some(Do::Clear); }
        if within([CENTRE_W - 75.0, 46.0, 63.0, 36.0], x, y) { return some(Do::Dnd); }
        let now = Instant::now();
        let shown = self.column(m, f, now).min(440.0);
        if !within([12.0, LIST_Y, CARD_W, shown], x, y) || self.clearing.is_some() { return None; }
        let mut top = LIST_Y - scroll;
        for n in &m.notes {
            let c = self.cards.get(&n.id)?;
            let h = body_height(f, n, CARD_W) * c.size(now);
            if (top..top + h).contains(&y) && c.dust.is_none() {
                return some(if within(close_rect(CARD_W), x - 12.0, y - top) { Do::Close(n.id) } else { Do::Open(n.id) });
            }
            top += h + 8.0;
        }
        None
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, p: &Panel, pm: &mut Canvas, m: &Model, f: &Fonts, t: Transform, now: Instant, pal: &Pal) {
        let set = &m.set;
        let mid = |h: f32, l: &super::text::Line| centre(h, l.height.ceil()) + l.ascent;
        let l = f.line(&super::lang::tr("Notification system"), 17.0, true, 0.0);
        f.draw(pm, &l, 18.0, 14.0 + mid(26.0, &l), pal.fg, t);
        if !m.notes.is_empty() {
            let [x, y, w, h] = Self::clear_rect(f);
            fill(pm, x, y, w, h, 12.0, if p.hover == Some(Hit::Note(Do::Clear)) { pal.btn_hover } else { pal.btn_off }, t);
            let l = f.line(&super::lang::tr("Clear All"), 12.0, false, 0.0);
            f.draw(pm, &l, x + centre(w, l.width), y + mid(h, &l), pal.fg, t);
        }
        let (tile, edge) = if set.dark { (0.10, 0.16) } else { (0.42, 0.70) };
        let (tile, edge) = (rgba(1.0, 1.0, 1.0, tile), rgba(1.0, 1.0, 1.0, edge * 0.4));
        fill(pm, 12.0, 46.0, CARD_W, 36.0, 12.0, tile, t);
        border(pm, 12.0, 46.0, CARD_W, 36.0, 12.0, 1.0, edge, t);
        glyph::draw(pm, t.pre_translate(24.0, 46.0 + centre(36.0, 15.0)), 15.0, "moon", 3.0, false, pal.fg);
        let l = f.line(&super::lang::tr("Do Not Disturb"), 13.0, false, 0.0);
        f.draw(pm, &l, 48.0, 46.0 + mid(36.0, &l), pal.fg, t);
        p.switch(pm, m, f, Some(("focus", 12.0 + CARD_W - 8.0 - 46.0, 46.0 + centre(36.0, 21.0), set.dnd)), now, t);
        let e = self.empty.at(now);
        if e > 0.01 {
            let l = f.line(&super::lang::tr("No Notifications"), 14.0, false, 0.0);
            let mut c = pal.fg2;
            c.apply_opacity(e);
            f.draw(pm, &l, (CENTRE_W - l.width) / 2.0, 96.0 + (60.0 - l.height.ceil()) / 2.0 + l.ascent, c, t);
        }
        if m.notes.is_empty() { return; }
        let shown = self.column(m, f, now).min(440.0);
        let Some(mut lay) = pm.other(pm.width(), pm.height()) else { return };
        let mut y = LIST_Y - p.scroll;
        // the ones in flight go over the others
        let mut late = vec![];
        for n in &m.notes {
            let Some(c) = self.cards.get(&n.id) else { continue };
            let s = c.size(now);
            let h = body_height(f, n, CARD_W);
            let flying = c.fly.is_some_and(|f| now < f.2 + Duration::from_millis(620));
            if s > 0.0 && y < LIST_Y + 440.0 && (y + h > LIST_Y || flying) {
                if flying { late.push((n, y, s, h)) } else { self.card(&mut lay, f, t, n, y, s, h, now, pal, (tile, edge), p) }
            }
            y += h * s + 8.0;
        }
        for (n, y, s, h) in late { self.card(&mut lay, f, t, n, y, s, h, now, pal, (tile, edge), p); }
        let r = [12.0, LIST_Y, CARD_W, shown.max(0.01)];
        if pm.on_chip() {
            pm.lay(lay, Look { clip: Some([t.tx + r[0] * t.sx, t.ty + r[1] * t.sy, r[2] * t.sx, r[3] * t.sy]), ..Default::default() });
        } else if let (Some(mut mask), Some(r)) = (Mask::new(pm.width(), pm.height()), Rect::from_xywh(r[0], r[1], r[2], r[3])) {
            mask.fill_path(&PathBuilder::from_rect(r), FillRule::Winding, true, t);
            pm.draw_pixmap(0, 0, lay.as_ref(), &PixmapPaint::default(), Transform::identity(), Some(&mask));
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn card(&mut self, pm: &mut Canvas, f: &Fonts, t: Transform, n: &Note, y: f32, s: f32, h: f32, now: Instant, pal: &Pal, (tile, edge): (Color, Color), p: &Panel) {
        let Some(c) = self.cards.get_mut(&n.id) else { return };
        let mut at = t.pre_translate(12.0, y + (s - 1.0) * 18.0);
        if let Some((d, k, start)) = c.fly {
            let q = if now <= start { 1.0 } else { (1.0 - (now.duration_since(start).as_secs_f32() / 0.62).min(1.0)).powi(5) };
            let k = 1.0 + (k - 1.0) * q;
            at = at.pre_translate(d.0 * q + CARD_W, d.1 * q).pre_scale(k, k).pre_translate(-CARD_W, 0.0);
        }
        let hover = match p.hover { Some(Hit::Note(Do::Open(i))) if i == n.id => Some(false), Some(Hit::Note(Do::Close(i))) if i == n.id => Some(true), _ => None };
        let paint = |pm: &mut Pixmap, at: Transform, hover: Option<bool>| {
            fill(pm, 0.0, 0.0, CARD_W, h, 18.0, tile, at);
            border(pm, 0.0, 0.0, CARD_W, h, 18.0, 1.0, edge, at);
            draw_body(pm, f, at, n, CARD_W, pal, hover, true);
        };
        let k = t.sx;
        let started = c.dust.filter(|d| now >= *d);
        // on the chip those that wait for their turn are pictures already
        if started.is_none() && s >= 1.0 && !(pm.on_chip() && c.dust.is_some()) {
            return paint(pm, at, hover);
        }
        let shot = match c.shot.take() {
            Some(s) if matches!(s, Shot::Chip(_)) == pm.on_chip() => s,
            _ => {
                let Some(mut l) = Pixmap::new((CARD_W * k).ceil() as u32 + 1, (h * k).ceil() as u32 + 1) else { return };
                paint(&mut l, Transform::from_scale(k, k), hover);
                match pm.chip() { Some(g) => Shot::Chip(Rc::new(g.upload(&l))), None => Shot::Cpu(l) }
            }
        };
        let pp = PixmapPaint { opacity: s.clamp(0.0, 1.0), ..Default::default() };
        let q = started.map(|d| (now.duration_since(d).as_secs_f32() / 0.9).min(1.0)).map(|q| 0.5 - (q * std::f32::consts::PI).cos() / 2.0);
        let seed = n.id as f32 * 0.37 % 1.0;
        match (&shot, q) {
            (Shot::Cpu(l), None) => pm.draw_pixmap(0, 0, l.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..pp }, at.pre_scale(1.0 / k, 1.0 / k), None),
            (Shot::Cpu(l), Some(q)) => if let Some(l) = dust(l, CARD_W, h, k, q, seed) {
                pm.draw_pixmap(at.tx.round() as i32, (at.ty - DUST * k).round() as i32, l.as_ref(), &pp, Transform::identity(), None);
            },
            (Shot::Chip(l), None) => pm.picture(l, [at.tx.round(), at.ty.round(), l.w as f32 * at.sx / k, l.h as f32 * at.sy / k], pp.opacity),
            (Shot::Chip(l), Some(q)) => pm.dust(l, (at.tx.round(), at.ty.round()), (CARD_W, h), k, [DUST, q, seed], pp.opacity),
        }
        // the same picture serves the whole animation
        if c.dust.is_some() { c.shot = Some(shot); }
    }
}

const DUST: f32 = 70.0;
/// dust.frag: specks fly up and to the right in a wave from left to right. `DUST` px of room at the top and right.
fn dust(src: &Pixmap, w: f32, h: f32, k: f32, progress: f32, seed: f32) -> Option<Pixmap> {
    let mut o = Pixmap::new(((w + DUST) * k).ceil() as u32, ((h + DUST) * k).ceil() as u32)?;
    let (ow, oh) = (o.width() as usize, o.height() as usize);
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    const CELL: f32 = 2.5;
    let hash = |x: f32, y: f32| { let v = ((x + seed * 13.1) * 127.1 + (y + seed * 13.1) * 311.7).sin() * 43758.547; v - v.floor() };
    let life = |x: f32, h: f32| ((progress * 1.45 - x / w * 0.55 - h * 0.25) / 0.55).clamp(0.0, 1.0);
    let drift = |h: f32, t: f32| {
        let (dx, dy) = (1.0f32, -0.35 - h * 0.9);
        let s = DUST * (0.45 + 0.55 * h) * t * t / dx.hypot(dy);
        (dx * s, dy * s)
    };
    let rows = oh.div_ceil(4);
    let from = src.data();
    std::thread::scope(|s| {
        for (part, chunk) in o.data_mut().chunks_mut(rows * ow * 4).enumerate() {
            s.spawn(move || for (i, d) in chunk.chunks_exact_mut(4).enumerate() {
                let (qx, qy) = (((i % ow) as f32 + 0.5) / k, ((i / ow + part * rows) as f32 + 0.5) / k - DUST);
                let (mut sx, mut sy, mut t, mut h0) = (qx, qy, 0.0, 0.0);
                for _ in 0..3 {
                    h0 = hash((sx / CELL).floor(), (sy / CELL).floor());
                    t = life(sx, h0);
                    let v = drift(h0, t);
                    (sx, sy) = (qx - v.0, qy - v.1);
                }
                if sx < 0.0 || sy < 0.0 || sx >= w || sy >= h { continue; }
                let keep = if t <= 0.0 { 1.0 } else if h0 * 0.85 <= 1.0 - t { 1.0 - t } else { 0.0 };
                let j = (((sy * k) as usize).min(sh - 1) * sw + ((sx * k) as usize).min(sw - 1)) * 4;
                for c in 0..4 { d[c] = (from[j + c] as f32 * keep) as u8; }
            });
        }
    });
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fonts() -> Option<Fonts> { Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell")) }
    fn note(id: u32, body: &str) -> Arc<Note> {
        Arc::new(Note { id, app: "Mail".into(), summary: "Hello".into(), body: body.into(), icon: None, urgency: 1, time: now_ms(), timeout: 0, action: false, resident: false, closed: false, sound: false })
    }
    #[test]
    fn text_wraps_and_stops() {
        let Some(f) = fonts() else { return };
        assert_eq!(lines(&f, "one two", 13.0, false, 500.0, 3), ["one two"]);
        assert_eq!(lines(&f, "a\nb", 13.0, false, 500.0, 3), ["a", "b"]);
        assert_eq!(lines(&f, "a\nb\nc\nd", 13.0, false, 500.0, 3).last().unwrap(), "c…");
        let l = lines(&f, &"word ".repeat(60), 13.0, false, 200.0, 3);
        assert_eq!(l.len(), 3);
        assert!(l[..2].iter().all(|l| f.line(l, 13.0, false, 0.0).width <= 200.0 && l.ends_with("word")));
        // one endless word, and no room at all: both must come to an end
        assert_eq!(lines(&f, &"x".repeat(5000), 13.0, false, 200.0, 3).len(), 3);
        assert_eq!(lines(&f, "xyz", 13.0, false, 0.0, 3).len(), 3);
        assert_eq!(ago(now_ms() - 61_000), "1m ago");
        assert_eq!(ago(now_ms() - 3 * 86_400_000), "3d ago");
    }
    #[test]
    fn popups_come_and_go() {
        let Some(f) = fonts() else { return };
        let notes: Vec<_> = (1..=6).map(|i| note(i, "text")).collect();
        let mut t = Toasts::new();
        let t0 = Instant::now();
        for n in &notes { t.add(n, t0); }
        assert_eq!(t.list.iter().map(|t| t.id).collect::<Vec<_>>(), [6, 5, 4, 3]);
        let s = |x: u64| t0 + Duration::from_secs(x);
        t.hover = Some((5, false));
        t.tick(&notes, s(6));
        assert!(t.moving(s(6)) && t.next() == None);
        t.tick(&notes, s(7));
        assert_eq!(t.list.iter().map(|t| t.id).collect::<Vec<_>>(), [5]);
        // its time starts again when the pointer leaves
        t.hover = None;
        assert_eq!(t.next(), Some(s(13)));
        let mut closed = notes.clone();
        Arc::make_mut(&mut closed[4]).closed = true;
        t.tick(&closed, s(8));
        assert!(t.list.is_empty() && t.full(&closed, &f) == 0.0);
    }
    #[test]
    fn centre_clears_and_finds_cards() {
        let Some(f) = fonts() else { return };
        let mut m = Model::new();
        m.notes = vec![note(2, "b"), note(1, "a")];
        let mut c = Centre::new(&m, &f, &[], (0.0, 0.0), 1.0);
        let now = Instant::now();
        assert_eq!(c.hit(&m, &f, 0.0, 60.0, LIST_Y + 5.0), Some(Hit::Note(Do::Open(2))));
        assert_eq!(c.hit(&m, &f, 0.0, 12.0 + CARD_W - 20.0, LIST_Y + 20.0), Some(Hit::Note(Do::Close(2))));
        assert_eq!(c.hit(&m, &f, 0.0, 60.0, LIST_Y + 90.0), Some(Hit::Note(Do::Open(1))));
        c.dissolve(2, now);
        assert!(c.tick(&m, &f, now + Duration::from_millis(1400)).is_empty());
        assert_eq!(c.tick(&m, &f, now + Duration::from_millis(1470)), [2]);
        c.clear(&m, now);
        assert_eq!(c.tick(&m, &f, now + Duration::from_millis(1100)).len(), 2);
    }
    #[test]
    fn dust_starts_whole_and_ends_empty() {
        let mut p = Pixmap::new(100, 60).unwrap();
        p.fill(Color::WHITE);
        let sum = |q: f32| dust(&p, 100.0, 60.0, 1.0, q, 0.3).unwrap().data().iter().map(|b| *b as u64).sum::<u64>();
        assert_eq!(sum(0.0), 100 * 60 * 4 * 255);
        assert!(sum(0.5) < sum(0.2) && sum(1.0) == 0);
    }
}
