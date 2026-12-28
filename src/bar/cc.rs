//! The Control Center: a port of `cc` in MacBar.qml with CCTile, CCBtn, CCPill and the edit mode.
//! Everything is laid out in the panel's own 300 px wide coordinates and scaled about its top-right corner.

use super::canvas::{Canvas, Look};
use super::gpu::Tex;
use super::control::rec_time;
use super::glass::{PAD, Slab};
use super::glyph;
use super::lang::tr;
use super::model::Model;
use super::morph::Morph;
use super::panel::{Curve, Ease, Hit, Pal, Panel, Slider, border, centre, corner_border, fill, mixf, rgba};
use super::text::Fonts;
use resvg::tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const W: f32 = 300.0;
const CELL: f32 = 66.0;
const GAP: f32 = 6.0;
const SLIDER_GAP: f32 = 10.0;
const CW: f32 = (W - 3.0 * GAP) / 4.0;

/// id, label, glyph, columns, rows
const CATALOG: [(&str, &str, &str, usize, usize); 12] = [
    ("wifi", "Wi-Fi", "wifi", 2, 1), ("bluetooth", "Bluetooth", "bluetooth", 2, 1), ("airplane", "Airplane Mode", "airplane", 1, 1), ("focus", "Focus", "moon", 2, 1),
    ("nightshift", "Night Shift", "nightshift", 1, 1), ("keepawake", "Keep Awake", "coffee", 1, 1), ("darkmode", "Dark Mode", "contrast", 1, 1), ("gaming", "Game Mode", "gamepad", 2, 1),
    ("record", "Screen Recording", "record", 2, 1), ("nowplaying", "Now Playing", "note", 2, 2), ("display", "Display", "sun", 4, 1), ("sound", "Sound", "speaker", 4, 1),
];

/// what a click in the Control Center does
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Toggle(&'static str),
    /// open the network list inside the panel
    Wifi,
    Bluetooth,
    Media(&'static str),
    Edit,
    Reset,
    Remove(&'static str),
    Add(&'static str),
    Grab(&'static str),
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Slot {
    id: &'static str,
    col: usize,
    row: usize,
    w: usize,
    h: usize,
    y: f32,
    hpx: f32,
}
impl Slot {
    fn rect(&self) -> [f32; 4] {
        [self.col as f32 * (CW + GAP), self.y, self.w as f32 * CW + (self.w - 1) as f32 * GAP, self.hpx]
    }
}
/// first-fit packing in the order of the list; returns the slots, the number of rows and the height
fn plan(ids: &[String]) -> (Vec<Slot>, usize, f32) {
    let (mut occ, mut out): (Vec<[bool; 4]>, Vec<Slot>) = (vec![], vec![]);
    for id in ids {
        let Some(d) = CATALOG.iter().find(|d| d.0 == id) else { continue };
        if out.iter().any(|s| s.id == d.0) {
            continue;
        }
        let (row, col) = (0..).flat_map(|r| (0..=4 - d.3).map(move |c| (r, c))).find(|(r, c)| (*r..r + d.4).all(|y| (*c..c + d.3).all(|x| !occ.get(y).is_some_and(|o| o[x])))).unwrap_or((0, 0));
        occ.resize(occ.len().max(row + d.4), [false; 4]);
        occ[row..row + d.4].iter_mut().for_each(|o| o[col..col + d.3].fill(true));
        out.push(Slot { id: d.0, col, row, w: d.3, h: d.4, y: 0.0, hpx: 0.0 });
    }
    // the sliders keep more room around them
    let wide = |r: usize| out.iter().any(|s| matches!(s.id, "display" | "sound") && (s.row..s.row + s.h).contains(&r));
    let mut ys = vec![0.0f32; occ.len()];
    for r in 1..ys.len() {
        ys[r] = ys[r - 1] + CELL + if wide(r) || wide(r - 1) { SLIDER_GAP } else { GAP };
    }
    for s in &mut out {
        s.y = ys[s.row];
        s.hpx = ys[s.row + s.h - 1] + CELL - s.y;
    }
    (out, occ.len(), ys.last().map_or(0.0, |y| y + CELL))
}
/// the list after dropping `id` at a point of the grid: it takes the place of the nearest control
pub fn dropped(ids: &[String], id: &str, px: f32, py: f32) -> Option<Vec<String>> {
    let (slots, _, total) = plan(ids);
    let from = ids.iter().position(|x| x == id)?;
    let near = slots.iter().filter(|s| s.id != id).min_by(|a, b| {
        let d = |s: &Slot| { let [x, y, w, h] = s.rect(); (x + w / 2.0 - px).powi(2) + (y + h / 2.0 - py).powi(2) };
        d(a).total_cmp(&d(b))
    });
    let to = if py > total.max(CELL) + SLIDER_GAP { ids.len() - 1 } else { { let n = near?.id; ids.iter().position(|x| x == n)? } };
    if to == from {
        return None;
    }
    let mut v = ids.to_vec();
    let x = v.remove(from);
    v.insert(to, x);
    Some(v)
}

struct Lay {
    slots: Vec<Slot>,
    rows: usize,
    grid: f32,
    privacy: bool,
    /// heading and the controls that can be added: id, label, glyph, rectangle
    add: Option<(f32, Vec<(&'static str, &'static str, &'static str, [f32; 4])>)>,
    /// Reset (edit mode only) and Edit / Done
    reset: Option<[f32; 4]>,
    edit: [f32; 4],
    h: f32,
}

type Shot = (Slab, f32, (f32, f32), Pixmap);

pub struct Cc {
    pub editing: bool,
    /// 0 the grid, 1 the Wi-Fi or Bluetooth page
    pub page: Ease,
    opened: Instant,
    eases: HashMap<(&'static str, u8), Ease>,
    /// last flip of a switch: its icon dips and turns
    flips: HashMap<&'static str, (bool, Instant)>,
    texts: HashMap<(&'static str, u8), Morph>,
    slabs: HashMap<String, Shot>,
    /// finished controls while the panel springs open, and what they show
    shots: Vec<(&'static str, Sub, Option<Rc<Tex>>)>,
    shown: Option<(Model, Option<&'static str>, Option<Do>, Option<Hit>, (f32, f32, f32))>,
    /// control being dragged, where it was picked up, where the pointer is
    pub drag: Option<(&'static str, (f32, f32), (f32, f32))>,
    pub over: Option<&'static str>,
    pub down: Option<Do>,
}


/// a part drawn apart, to be faded as a whole
/// `src` over `pm` at whole pixels: many times faster than draw_pixmap
pub fn blit(pm: &mut Pixmap, src: &Pixmap, (x, y): (i32, i32), alpha: f32) {
    let a = (alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
    let (pw, ph, sw, sh) = (pm.width() as i32, pm.height() as i32, src.width() as i32, src.height() as i32);
    let (x0, x1) = (x.max(0), (x + sw).min(pw));
    if a == 0 || x0 >= x1 { return; }
    for r in y.max(0)..(y + sh).min(ph) {
        let from = &src.data()[(((r - y) * sw + x0 - x) * 4) as usize..][..((x1 - x0) * 4) as usize];
        let to = &mut pm.data_mut()[((r * pw + x0) * 4) as usize..][..((x1 - x0) * 4) as usize];
        // no branches, so that the compiler can do many at once
        for (d, s) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
            let q = 255 - (s[3] as u32 * a >> 8);
            for i in 0..4 { d[i] = ((s[i] as u32 * a >> 8) + ((d[i] as u32 * q + 128) * 257 >> 16)) as u8; }
        }
    }
}
/// `src` scaled by `k` with its corner at x, y (pixels, fractions allowed): bilinear, on several threads
pub fn blit_scaled(pm: &mut Pixmap, src: &Pixmap, k: f32, (x, y): (f32, f32), alpha: f32) {
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let from = src.data();
    let a = alpha.clamp(0.0, 1.0);
    let rows = ph.div_ceil(8);
    std::thread::scope(|s| for (n, part) in pm.data_mut().chunks_mut(rows * pw * 4).enumerate() {
        s.spawn(move || for (r, row) in part.chunks_exact_mut(pw * 4).enumerate() {
            let v = ((n * rows + r) as f32 + 0.5 - y) / k - 0.5;
            if v <= -1.0 || v >= sh as f32 { continue; }
            let (y0, fy) = (v.floor() as i32, v - v.floor());
            for (c, d) in row.chunks_exact_mut(4).enumerate() {
                let u = (c as f32 + 0.5 - x) / k - 0.5;
                if u <= -1.0 || u >= sw as f32 { continue; }
                let (x0, fx) = (u.floor() as i32, u - u.floor());
                let mut q = [0f32; 4];
                for (px, py, w) in [(x0, y0, (1.0 - fx) * (1.0 - fy)), (x0 + 1, y0, fx * (1.0 - fy)), (x0, y0 + 1, (1.0 - fx) * fy), (x0 + 1, y0 + 1, fx * fy)] {
                    // outside there is nothing
                    if w == 0.0 || px < 0 || py < 0 || px >= sw || py >= sh { continue; }
                    let p = &from[((py * sw + px) * 4) as usize..][..4];
                    for i in 0..4 { q[i] += p[i] as f32 * w; }
                }
                let keep = 1.0 - q[3] * a / 255.0;
                let out = (q[3] * a + d[3] as f32 * keep).round().min(255.0);
                for i in 0..4 { d[i] = (q[i] * a + d[i] as f32 * keep).round().min(out) as u8; }
            }
        });
    });
}
pub struct Sub {
    pub pm: Canvas,
    pub t: Transform,
    pub at: (i32, i32),
}
impl Sub {
    pub fn new(t: Transform, [x, y, w, h]: [f32; 4], pad: f32) -> Option<Sub> {
        let (x0, y0) = ((t.tx + (x - pad) * t.sx).floor(), (t.ty + (y - pad) * t.sy).floor());
        let pm = Canvas::new(((w + 2.0 * pad) * t.sx).ceil() as u32 + 2, ((h + 2.0 * pad) * t.sy).ceil() as u32 + 2, None)?;
        Some(Sub { pm, t: t.post_translate(-x0, -y0), at: (x0 as i32, y0 as i32) })
    }
    /// one that may hold glass, drawn the way of the canvas it will be put on with `lay`
    pub fn on(mut self, c: &Canvas) -> Sub {
        self.pm.follow(c);
        self
    }
    pub fn lay(self, c: &mut Canvas, alpha: f32) {
        if !c.on_chip() { return self.put(c, alpha); }
        c.lay(self.pm, Look { at: (self.at.0 as f32, self.at.1 as f32), alpha: alpha.min(1.0), ..Default::default() });
    }
    pub fn put(self, pm: &mut Pixmap, alpha: f32) {
        blit(pm, &self.pm, self.at, alpha);
    }
}

pub fn mix(a: Color, b: Color, k: f32) -> Color {
    rgba(mixf(a.red(), b.red(), k), mixf(a.green(), b.green(), k), mixf(a.blue(), b.blue(), k), mixf(a.alpha(), b.alpha(), k))
}
/// scaled about the centre of a rectangle
pub fn about(t: Transform, [x, y, w, h]: [f32; 4], s: f32) -> Transform {
    t.pre_translate(x + w / 2.0, y + h / 2.0).pre_scale(s, s).pre_translate(-x - w / 2.0, -y - h / 2.0)
}
pub fn within([x, y, w, h]: [f32; 4], px: f32, py: f32) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}
/// Easing.OutBack over `ms` after a delay; 0..1
fn arrive(since: Instant, now: Instant, delay: f32, ms: f32) -> f32 {
    let t = ((now.duration_since(since).as_secs_f32() * 1000.0 - delay) / ms).clamp(0.0, 1.0) - 1.0;
    t * t * (2.8 * t + 1.8) + 1.0
}

/// state of a control: switched on, its second line
fn state(id: &str, m: &Model) -> (bool, String) {
    let o = |on: bool| tr(if on { "On" } else { "Off" });
    match id {
        "wifi" => (m.wifi_on, if !m.wifi_on { o(false) } else if m.net.ssid.is_empty() { tr("Not Connected") } else { m.net.ssid.clone() }),
        "bluetooth" => (m.net.bt_on, if !m.net.bt_on { o(false) } else { m.net.bt.iter().find(|d| d.connected).map_or(tr("Not Connected"), |d| d.name.clone()) }),
        "airplane" => (!m.wifi_on && !m.net.bt_on, String::new()),
        "focus" => (m.set.dnd, o(m.set.dnd)),
        "nightshift" => (m.set.night, String::new()),
        "keepawake" => (m.set.awake, String::new()),
        "darkmode" => (m.set.dark, String::new()),
        "gaming" => (m.gaming(), if m.set.gaming_auto && m.game && !m.set.gaming { tr("On (game detected)") } else if m.gaming() { o(true) } else if m.set.gaming_auto { tr("Auto") } else { o(false) }),
        "record" => (m.recording.is_some(), m.recording.map_or_else(|| tr("Screen"), rec_time)),
        _ => (false, String::new()),
    }
}

impl Cc {
    pub fn new() -> Cc {
        Cc { editing: false, page: Ease::still(0.0), opened: Instant::now(), eases: HashMap::new(), flips: HashMap::new(), texts: HashMap::new(), slabs: HashMap::new(), shots: vec![], shown: None, drag: None, over: None, down: None }
    }
    pub fn start(&mut self, now: Instant) {
        self.opened = now;
    }
    /// everything that slides in is at its place
    pub fn settle(&mut self) {
        self.opened = Instant::now().checked_sub(Duration::from_secs(5)).unwrap_or(self.opened);
    }
    pub fn moving(&self, now: Instant) -> bool {
        now.duration_since(self.opened) < Duration::from_millis(720) || !self.page.done(now) || self.drag.is_some() || self.eases.values().any(|e| !e.done(now))
            || self.flips.values().any(|f| now.duration_since(f.1) < Duration::from_millis(540)) || self.texts.values().any(|t| t.moving(now))
    }

    fn lay(&self, m: &Model, f: &Fonts) -> Lay {
        let (slots, rows, total) = plan(&m.set.cc_controls);
        let p = &m.privacy;
        let privacy = m.set.has("privacy") && (m.recording.is_some() || [&p.mic, &p.cam, &p.share].iter().any(|v| !v.is_empty()));
        let grid = if privacy { 42.0 } else { 0.0 };
        let mut y = grid + total.max(CELL) + 10.0;
        let rest: Vec<_> = CATALOG.iter().filter(|d| !m.set.cc_controls.iter().any(|c| c == d.0)).collect();
        let add = (self.editing && !rest.is_empty()).then(|| {
            let top = y;
            y += f.line("X", 12.0, true, 0.0).height.ceil() + 8.0;
            let mut x = 0.0;
            let v = rest.iter().map(|d| {
                let w = 18.0 + 7.0 + 16.0 + 7.0 + f.line(&tr(d.1), 12.0, false, 0.0).width + 24.0;
                if x > 0.0 && x + w > W { (x, y) = (0.0, y + 42.0); }
                let r = [x, y, w, 34.0];
                x += w + 8.0;
                (d.0, d.1, d.2, r)
            }).collect();
            y += 34.0 + 10.0;
            (top, v)
        });
        let tw = |t: &str, b: bool| f.line(&tr(t), 12.0, b, 0.0).width + 32.0;
        let (reset, edit) = if self.editing {
            let (a, b) = (tw("Reset", false), tw("Done", true));
            let x = centre(W, a + 8.0 + b);
            (Some([x, y, a, 28.0]), [x + a + 8.0, y, b, 28.0])
        } else {
            let a = tw("Edit Controls", false);
            (None, [centre(W, a), y, a, 28.0])
        };
        Lay { slots, rows, grid, privacy, add, reset, edit, h: y + 28.0 }
    }
    pub fn height(&self, m: &Model, f: &Fonts) -> f32 {
        self.lay(m, f).h
    }
    /// a point of the panel in the coordinates of the grid
    pub fn grid_point(&self, m: &Model, f: &Fonts, x: f32, y: f32) -> (f32, f32) {
        (x, y - self.lay(m, f).grid)
    }
    pub fn tile_at(&self, m: &Model, f: &Fonts, x: f32, y: f32) -> Option<&'static str> {
        let l = self.lay(m, f);
        l.slots.iter().find(|s| within(tile_rect(s), x, y - l.grid)).map(|s| s.id)
    }
    pub fn hit(&self, m: &Model, f: &Fonts, x: f32, y: f32) -> Option<Hit> {
        let l = self.lay(m, f);
        let cc = |d: Do| Some(Hit::Cc(d));
        if within(l.edit, x, y) { return cc(Do::Edit); }
        if l.reset.is_some_and(|r| within(r, x, y)) { return cc(Do::Reset); }
        if let Some(c) = l.add.as_ref().and_then(|a| a.1.iter().find(|c| within(c.3, x, y))) { return cc(Do::Add(c.0)); }
        if l.privacy && m.recording.is_some() {
            let r = privacy_rect(m, f);
            if within([r[0] + r[2] - 51.0, 6.0, 44.0, 20.0], x, y) { return cc(Do::Toggle("record")); }
        }
        let y = y - l.grid;
        if self.editing {
            if let Some(s) = l.slots.iter().rev().find(|s| { let r = s.rect(); within([r[0] - 8.0, r[1] - 8.0, 28.0, 28.0], x, y) }) { return cc(Do::Remove(s.id)); }
            return cc(Do::Grab(l.slots.iter().find(|s| within(s.rect(), x, y))?.id));
        }
        let s = l.slots.iter().find(|s| within(tile_rect(s), x, y))?;
        let [sx, sy, w, h] = s.rect();
        let (x, y) = (x - sx, y - sy);
        match s.id {
            "wifi" if x >= w - 48.0 => cc(Do::Wifi),
            "bluetooth" if x >= w - 48.0 => cc(Do::Bluetooth),
            "display" => within([12.0, 28.0, w - 24.0, 28.0], x, y).then_some(Hit::Slider(Slider::Bright)),
            "sound" if within([w - 40.0, 28.0, 28.0, 28.0], x, y) => Some(Hit::MuteOut),
            "sound" => within([12.0, 28.0, w - 60.0, 28.0], x, y).then_some(Hit::Slider(Slider::Out)),
            "nowplaying" => {
                m.player.as_ref()?;
                let bx = x - centre(w, 100.0);
                if !(h - 38.0..h - 8.0).contains(&y) || !(0.0..100.0).contains(&bx) || bx % 34.0 >= 32.0 { return None; }
                cc(Do::Media(["Previous", "PlayPause", "Next"][(bx / 34.0) as usize]))
            }
            id => cc(Do::Toggle(id)),
        }
    }

    /// value of an animated property; the first use sets it without an animation
    fn to(&mut self, id: &'static str, what: u8, now: Instant, v: f32, ms: f32, c: Curve) -> f32 {
        let e = self.eases.entry((id, what)).or_insert_with(|| Ease::still(v));
        e.go(now, v, ms, c);
        e.at(now)
    }

    /// `cur`: where the slab is drawn now; `rest`: where it is when nothing moves (decides its pixels)
    #[allow(clippy::too_many_arguments)]
    fn glass(&mut self, key: &str, p: &Panel, m: &Model, pm: &mut Canvas, cur: Transform, rest: Transform, [x, y, w, h]: [f32; 4], r: f32, thick: f32, mul: f32, liquid: bool) {
        let set = &m.set;
        let quiet = set.cc_style == "macos" && key != "panel";
        let (tint, strength, rim) = if quiet { (0.30, 0.30, 0.10) } else { (1.0, 1.0, 0.25) };
        let r = r.min(w / 2.0).min(h / 2.0);
        let (true, Some(bd)) = (liquid, &p.backdrop) else {
            let (c, e) = if set.dark { (rgba(0.10, 0.10, 0.11, set.glass_opacity * tint), 0.45) } else { (rgba(1.0, 1.0, 1.0, set.glass_opacity * tint * 0.55), 0.12) };
            fill(pm, x, y, w, h, r, c, cur);
            return border(pm, x, y, w, h, r, 1.0, rgba(0.0, 0.0, 0.0, e), cur);
        };
        let k = rest.sx;
        let (ox, oy) = (p.origin().0 + x, p.origin().1 + y);
        let slab = Slab {
            w, h, x: ox, y: oy, radius: r, thickness: thick, strength: set.glass_liquid * strength * mul, tint: set.glass_opacity * tint, rim: set.glass_rim * rim, grain: set.glass_grain,
            shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark: set.dark, split: 1.3, dock: set.cc_style == "dock",
        };
        if pm.glass(&slab, bd, bd.place(), (cur.tx + x * cur.sx, cur.ty + y * cur.sy), cur.sx) { return; }
        let (dx, dy) = (rest.tx + (x - PAD) * k, rest.ty + (y - PAD) * k);
        let off = (dx - dx.floor(), dy - dy.floor());
        if self.slabs.get(key).is_none_or(|s| s.0 != slab || s.1 != k || (s.2.0 - off.0).abs() + (s.2.1 - off.1).abs() > 0.02) {
            let Some(p) = slab.render(bd, k, off) else { return };
            self.slabs.insert(key.into(), (slab, k, off, p));
        }
        let Some(s) = self.slabs.get(key) else { return };
        let t = cur.pre_translate(x - PAD, y - PAD).pre_scale(1.0 / k, 1.0 / k).pre_translate(-off.0, -off.1);
        let whole = (t.sx - 1.0).abs() < 1e-3 && (t.tx - t.tx.round()).abs() < 0.03 && (t.ty - t.ty.round()).abs() < 0.03;
        if whole {
            pm.draw_pixmap(t.tx.round() as i32, t.ty.round() as i32, s.3.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        } else {
            pm.draw_pixmap(0, 0, s.3.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() }, t, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn morph(&mut self, key: (&'static str, u8), pm: &mut Pixmap, f: &Fonts, s: &str, px: f32, bold: bool, x: f32, y: f32, w: f32, c: Color, t: Transform, now: Instant) {
        self.texts.entry(key).or_default().draw(pm, f, s, (px, bold), (x, y, w, 0.0), c, t, now, (420.0, 44.0));
    }

    /// `out`: screen → buffer; the caller has checked that something is visible
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, p: &mut Panel, pm: &mut Canvas, m: &Model, f: &Fonts, out: Transform, now: Instant, pal: &Pal) {
        let liquid = p.cc_liquid(m);
        let o = p.open_at(now);
        let t = o.clamp(0.0, 1.0);
        let (right, top) = p.corner();
        let at = |s: f32| out.pre_translate(right, top).pre_scale(s, s).pre_translate(-W, 0.0);
        let (cur, rest) = (at(p.ps * (0.94 + 0.06 * o.min(1.0))), at(p.ps));
        let page = self.page.at(now);
        let l = self.lay(m, f);
        if m.set.cc_style == "macos" {
            let h = p.full_h_with(self, m, f);
            let r = [-12.0, -12.0, W + 24.0, h + 24.0];
            self.glass("panel", p, m, pm, cur, rest, r, 24.0, 26.0, 1.0, liquid);
            corner_border(pm, r, 24.0, p.border, m.set.dark, cur);
        }
        if page > 0.01 {
            if let (Some(v), Some(mut s)) = (p.view(m, f), Sub::new(cur, [0.0, 0.0, W, p.full_h_list(m, f)], 12.0).map(|s| s.on(pm))) {
                let r = [0.0, 0.0, W, v.h];
                if m.set.cc_style != "macos" {
                    let back = rest.post_translate(-s.at.0 as f32, -s.at.1 as f32);
                    self.glass("page", p, m, &mut s.pm, s.t, back, r, 26.0, 22.0, 1.0, liquid);
                }
                v.draw(&mut s.pm, f, s.t);
                p.switch(&mut s.pm, m, f, v.toggle, now, s.t);
                if m.set.cc_style != "macos" { corner_border(&mut s.pm, r, 26.0, p.border, m.set.dark, s.t); }
                s.lay(pm, page);
            }
        }
        if page < 0.99 {
            if page <= 0.0 {
                self.grid(p, pm, m, f, cur, rest, now, pal, &l, liquid);
            } else if let Some(mut s) = Sub::new(cur, [0.0, 0.0, W, l.h], 14.0).map(|s| s.on(pm)) {
                let back = rest.post_translate(-s.at.0 as f32, -s.at.1 as f32);
                self.grid(p, &mut s.pm, m, f, s.t, back, now, pal, &l, liquid);
                s.lay(pm, 1.0 - page);
            }
        }
        if (o - 1.0).abs() > 0.002 {
            pm.soften((1.0 - t).powf(1.4) * 0.85, rest.sx * 40.0 / 48.0);
        }
        let a = (o * 2.2).clamp(0.0, 1.0);
        pm.fade(a);
    }

    #[allow(clippy::too_many_arguments)]
    fn grid(&mut self, p: &mut Panel, pm: &mut Canvas, m: &Model, f: &Fonts, cur: Transform, rest: Transform, now: Instant, pal: &Pal, l: &Lay, liquid: bool) {
        if l.privacy {
            self.privacy(p, pm, m, f, cur, rest, pal, liquid);
        }
        if l.slots.is_empty() {
            let t = f.line(&tr("No controls. Use Edit Controls to add some."), 12.0, false, 0.0);
            f.draw(pm, &t, (W - t.width) / 2.0, l.grid + centre(CELL, t.height.ceil()) + t.ascent, pal.fg2, cur);
        }
        if now.duration_since(self.opened) < Duration::from_millis(720) && !self.editing && !l.slots.is_empty() {
            return self.fly_in(p, pm, m, f, cur, rest, now, pal, l, liquid);
        }
        (self.shots, self.shown) = (vec![], None);
        let mut order = l.slots.clone();
        // the dragged one goes over the others
        order.sort_by_key(|s| self.drag.is_some_and(|d| d.0 == s.id));
        for s in order {
            let [x, y, w, h] = s.rect();
            let held = self.drag.filter(|d| d.0 == s.id);
            let mut r = [self.to(s.id, 0, now, x, 180.0, Curve::OutCubic), self.to(s.id, 1, now, l.grid + y, 180.0, Curve::OutCubic), w, h];
            if let Some((_, a, b)) = held {
                (r[0], r[1]) = (x + b.0 - a.0, l.grid + y + b.1 - a.1);
                // let go: it glides back from here
                self.eases.insert((s.id, 0), Ease::still(r[0]));
                self.eases.insert((s.id, 1), Ease::still(r[1]));
            }
            let lift = self.to(s.id, 2, now, if held.is_some() { 1.04 } else { 1.0 }, 110.0, Curve::OutCubic);
            let ap = arrive(self.opened, now, (s.row as f32 * 55.0 + s.col as f32 * 18.0).min(220.0), 460.0);
            let a = (ap * 1.6).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let t = about(cur.pre_translate(0.0, (1.0 - ap) * 16.0), r, lift);
            let mut sub = if a < 1.0 { Sub::new(t, r, 12.0).map(|s| s.on(pm)) } else { None };
            match &mut sub {
                Some(b) => {
                    let back = rest.post_translate(-b.at.0 as f32, -b.at.1 as f32);
                    self.tile(p, &mut b.pm, m, f, b.t, back, now, pal, &s, r, liquid);
                }
                None => self.tile(p, pm, m, f, t, rest, now, pal, &s, r, liquid),
            }
            if let Some(b) = sub { b.lay(pm, a); }
        }
        if let Some((y, chips)) = &l.add {
            let h = f.line(&tr("Add Controls"), 12.0, true, 0.0);
            f.draw(pm, &h, 4.0, y + h.ascent, pal.fg2, cur);
            for (id, label, g, r) in chips {
                let [x, y, _, _] = *r;
                self.glass(&format!("+{id}"), p, m, pm, cur, rest, *r, 17.0, 22.0, 1.0, liquid);
                fill(pm, x + 12.0, y + 8.0, 18.0, 18.0, 9.0, Color::from_rgba8(0x30, 0xD1, 0x58, 255), cur);
                let q = f.line("+", 14.0, true, 0.0);
                f.draw(pm, &q, x + 12.0 + centre(18.0, q.width), y + 8.0 + centre(18.0, q.height.ceil()) + q.ascent, Color::WHITE, cur);
                glyph::draw(pm, cur.pre_translate(x + 37.0, y + 9.0), 16.0, g, 3.0, false, pal.fg);
                let q = f.line(&tr(label), 12.0, false, 0.0);
                f.draw(pm, &q, x + 60.0, y + centre(34.0, q.height.ceil()) + q.ascent, pal.fg, cur);
                corner_border(pm, *r, 17.0, p.border, m.set.dark, cur);
            }
        }
        let ap = arrive(self.opened, now, (l.rows as f32 * 55.0 + 40.0).min(220.0), 460.0);
        let a = (ap * 1.6).clamp(0.0, 1.0);
        let t = cur.pre_translate(0.0, (1.0 - ap) * 16.0);
        let Some(mut b) = Sub::new(t, [0.0, l.edit[1], W, 28.0], 12.0).map(|s| s.on(pm)) else { return };
        let back = rest.post_translate(-b.at.0 as f32, -b.at.1 as f32);
        self.pills(p, &mut b, m, f, back, pal, l, liquid);
        b.lay(pm, a);
    }

    /// Edit Controls / Reset and Done
    #[allow(clippy::too_many_arguments)]
    fn pills(&mut self, p: &Panel, b: &mut Sub, m: &Model, f: &Fonts, back: Transform, pal: &Pal, l: &Lay, liquid: bool) {
        for (r, label, d, bold) in [(l.reset, "Reset", Do::Reset, false), (Some(l.edit), if self.editing { "Done" } else { "Edit Controls" }, Do::Edit, self.editing)] {
            let Some(r) = r else { continue };
            self.glass(label, p, m, &mut b.pm, b.t, back, r, 14.0, 14.0, 0.6, liquid);
            corner_border(&mut b.pm, r, 14.0, p.border, m.set.dark, b.t);
            if p.hover == Some(Hit::Cc(d)) { fill(&mut b.pm, r[0], r[1], r[2], r[3], 14.0, rgba(1.0, 1.0, 1.0, if m.set.dark { 0.04 } else { 0.09 }), b.t); }
            let q = f.line(&tr(label), 12.0, bold, 0.0);
            f.draw(&mut b.pm, &q, r[0] + centre(r[2], q.width), r[1] + centre(28.0, q.height.ceil()) + q.ascent, pal.fg, b.t);
        }
    }

    /// The opening: every control is drawn once and then only moved, by several threads.
    #[allow(clippy::too_many_arguments)]
    fn fly_in(&mut self, p: &mut Panel, pm: &mut Canvas, m: &Model, f: &Fonts, cur: Transform, rest: Transform, now: Instant, pal: &Pal, l: &Lay, liquid: bool) {
        let shown = (m.clone(), self.over, self.down, p.hover.clone(), (rest.sx, rest.tx.fract(), rest.ty.fract()));
        if self.shown.as_ref() != Some(&shown) || self.shots.iter().any(|s| s.2.is_some() != pm.on_chip()) {
            // in the coordinates of the panel's own corner, so the pictures stay valid when the surface is moved
            let at = Transform::from_row(rest.sx, 0.0, 0.0, rest.sy, rest.tx.fract(), rest.ty.fract());
            self.shots.clear();
            for s in &l.slots {
                let c = s.rect();
                let r = [c[0], c[1] + l.grid, c[2], c[3]];
                let Some(mut b) = Sub::new(at, r, 12.0).map(|s| s.on(pm)) else { continue };
                let t = b.t;
                self.tile(p, &mut b.pm, m, f, t, t, now, pal, s, r, liquid);
                let x = b.pm.texture();
                self.shots.push((s.id, b, x));
            }
            if let Some(mut b) = Sub::new(at, [0.0, l.edit[1], W, 28.0], 12.0).map(|s| s.on(pm)) {
                let t = b.t;
                self.pills(p, &mut b, m, f, t, pal, l, liquid);
                let x = b.pm.texture();
                self.shots.push(("", b, x));
            }
            self.shown = Some(shown);
        }
        let parts: Vec<(&Sub, Transform, f32, &Option<Rc<Tex>>)> = self.shots.iter().map(|(id, b, x)| {
            let d = l.slots.iter().find(|s| s.id == *id).map_or((l.rows as f32 * 55.0 + 40.0).min(220.0), |s| (s.row as f32 * 55.0 + s.col as f32 * 18.0).min(220.0));
            let ap = arrive(self.opened, now, d, 460.0);
            let k = 1.0 / rest.sx;
            let t = cur.pre_translate(0.0, (1.0 - ap) * 16.0).pre_scale(k, k).pre_translate(b.at.0 as f32 - rest.tx.fract(), b.at.1 as f32 - rest.ty.fract());
            (b, t, (ap * 1.6).clamp(0.0, 1.0), x)
        }).collect();
        if pm.on_chip() {
            for (b, t, a, x) in &parts {
                if let Some(x) = x { pm.picture(x, [t.tx, t.ty, b.pm.width() as f32 * t.sx, b.pm.height() as f32 * t.sy], *a); }
            }
            return;
        }
        let parts: Vec<(&Pixmap, Transform, f32)> = parts.into_iter().map(|p| (&*p.0.pm, p.1, p.2)).collect();
        let (w, h) = (pm.width(), pm.height());
        let rows = h.div_ceil(6).max(1);
        std::thread::scope(|s| for (i, band) in pm.data_mut().chunks_mut((rows * w * 4) as usize).enumerate() {
            let parts = &parts;
            s.spawn(move || {
                let n = band.len() as u32 / (w * 4);
                let Some(mut to) = resvg::tiny_skia::PixmapMut::from_bytes(band, w, n) else { return };
                let y = (i as u32 * rows) as f32;
                for (b, t, a) in parts.iter().filter(|p| p.2 > 0.0) {
                    if t.ty > y + n as f32 || t.ty + b.height() as f32 * t.sy < y { continue; }
                    let t = t.post_translate(0.0, -y);
                    let still = (t.sx - 1.0).abs() < 1e-3 && (t.tx - t.tx.round()).abs() < 0.03 && (t.ty - t.ty.round()).abs() < 0.03;
                    if still {
                        to.draw_pixmap(t.tx.round() as i32, t.ty.round() as i32, b.as_ref(), &PixmapPaint { opacity: *a, ..Default::default() }, Transform::identity(), None);
                    } else {
                        to.draw_pixmap(0, 0, b.as_ref(), &PixmapPaint { opacity: *a, quality: FilterQuality::Bilinear, ..Default::default() }, t, None);
                    }
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn privacy(&mut self, p: &Panel, pm: &mut Canvas, m: &Model, f: &Fonts, cur: Transform, rest: Transform, pal: &Pal, liquid: bool) {
        let r = privacy_rect(m, f);
        self.glass("privacy", p, m, pm, cur, rest, r, 16.0, 22.0, 1.0, liquid);
        let (icons, names) = privacy_parts(m);
        let mut x = r[0] + 14.0;
        for (g, c) in icons {
            fill(pm, x, 7.0, 18.0, 18.0, 9.0, c, cur);
            glyph::draw(pm, cur.pre_translate(x + 4.0, 11.0), 10.0, g, 3.0, false, Color::WHITE);
            x += 22.0;
        }
        x += 4.0;
        let rec = m.recording.is_some();
        let q = f.fit(&names, 13.0, false, r[0] + r[2] - x - 14.0 - if rec { 52.0 } else { 0.0 } + 0.01);
        f.draw(pm, &q, x, centre(32.0, q.height.ceil()) + q.ascent, pal.fg, cur);
        if rec {
            fill(pm, r[0] + r[2] - 51.0, 6.0, 44.0, 20.0, 10.0, Color::from_rgba8(0xFF, 0x45, 0x3A, 255), cur);
            let q = f.line("Stop", 11.0, true, 0.0);
            f.draw(pm, &q, r[0] + r[2] - 51.0 + centre(44.0, q.width), 6.0 + centre(20.0, q.height.ceil()) + q.ascent, Color::WHITE, cur);
        }
        corner_border(pm, r, 16.0, p.border, m.set.dark, cur);
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(&mut self, p: &mut Panel, pm: &mut Canvas, m: &Model, f: &Fonts, cur: Transform, rest: Transform, now: Instant, pal: &Pal, s: &Slot, cell: [f32; 4], liquid: bool) {
        let id = s.id;
        let small = s.w == 1 && s.h == 1;
        let r = if small { [cell[0] + centre(cell[2], 63.0), cell[1] + centre(cell[3], 63.0), 63.0, 63.0] } else { cell };
        let [x, y, w, h] = r;
        let clickable = !matches!(id, "nowplaying" | "display" | "sound");
        let slides = matches!(id, "display" | "sound");
        let radius = if slides { 26.0 } else { 34.0f32.min(w / 2.0).min(h / 2.0) };
        let (on, sub) = state(id, m);
        let press = self.to(id, 3, now, if clickable && self.down == Some(Do::Toggle(id)) { 0.97 } else { 1.0 }, 200.0, Curve::OutBack(2.4));
        let t = about(cur, r, press);
        self.glass(id, p, m, pm, t, rest, r, radius, 22.0, 1.0, liquid);
        let lit = self.to(id, 4, now, on as u8 as f32, 320.0, Curve::OutCubic);
        if small && lit > 0.0 { fill(pm, x, y, w, h, radius, rgba(1.0, 1.0, 1.0, lit), t); }
        let hot = self.to(id, 5, now, (clickable && !self.editing && self.over == Some(id)) as u8 as f32, 320.0, Curve::OutCubic);
        if hot > 0.0 { fill(pm, x, y, w, h, radius, rgba(1.0, 1.0, 1.0, hot * if m.set.dark { 0.025 } else { 0.07 }), t); }
        let tint = match id { "gaming" => Color::from_rgba8(0x30, 0xD1, 0x58, 255), "record" => Color::from_rgba8(0xFF, 0x45, 0x3A, 255), _ => pal.accent };
        let text = |pm: &mut Pixmap, s: &str, px: f32, bold: bool, x: f32, y: f32, w: f32, c: Color| {
            let l = f.fit(s, px, bold, w);
            f.draw(pm, &l, x, y + l.ascent, c, t);
        };
        if clickable {
            // the round icon: on a small tile the tile itself is the circle
            let d = if small { 21.0 } else { 40.0 };
            let (bx, by) = (if small { x + centre(w, d) } else { x + 12.0 }, y + centre(h, d));
            let off = if small { rgba(1.0, 1.0, 1.0, 0.0) } else if m.set.dark { rgba(1.0, 1.0, 1.0, 0.16) } else { rgba(0.0, 0.0, 0.0, 0.14) };
            fill(pm, bx, by, d, d, d / 2.0, mix(off, Color::WHITE, lit), t);
            let flip = self.flips.entry(id).or_insert((on, now.checked_sub(Duration::from_secs(9)).unwrap_or(now)));
            if flip.0 != on { *flip = (on, now); }
            let ms = now.duration_since(flip.1).as_secs_f32() * 1000.0;
            let dip = if ms < 120.0 { 1.0 - (1.0 - ms / 120.0).powi(3) } else { (1.0 - ((ms - 120.0) / 420.0).min(1.0)).powi(5) };
            let gs = if small { 23.0 } else { d * 0.46 };
            let (g, level) = match id {
                "wifi" => ("wifi", if m.wifi_on && m.ssid { if m.signal > 66 { 3.0 } else if m.signal > 33 { 2.0 } else { 1.0 } } else { 3.0 }),
                "record" if on => ("stoprec", 3.0),
                _ => (CATALOG.iter().find(|c| c.0 == id).map_or("", |c| c.2), 3.0),
            };
            let q = 1.0 - 0.22 * dip;
            let gt = t.pre_translate(bx + centre(d, gs) + gs / 2.0, by + centre(d, gs) + gs / 2.0).pre_concat(Transform::from_rotate(if on { -14.0 } else { 14.0 } * dip)).pre_scale(q, q).pre_translate(-gs / 2.0, -gs / 2.0);
            glyph::draw(pm, gt, gs, g, level, false, mix(pal.fg, tint, lit));
            if !small {
                // "Stop" stays English in the original too
                let title = match id { "record" if on => "Stop".into(), "record" => tr("Record"), _ => tr(CATALOG.iter().find(|c| c.0 == id).map_or("", |c| c.1)) };
                let title = title.as_str();
                let room = w - 62.0 - if matches!(id, "wifi" | "bluetooth") { 24.0 } else { 10.0 };
                let (a, b) = (f.line("X", 13.0, true, 0.0).height.ceil(), f.line("X", 12.0, false, 0.0).height.ceil());
                let ty = y + centre(h, a + 1.0 + b);
                if id == "record" {
                    self.morph((id, 0), pm, f, title, 13.0, true, x + 62.0, ty, room, pal.fg, t, now);
                } else {
                    // these two run on under the arrow instead of being shortened
                    text(pm, title, 13.0, true, x + 62.0, ty, if matches!(id, "wifi" | "bluetooth") { w } else { room }, pal.fg);
                }
                self.morph((id, 1), pm, f, &sub, 12.0, false, x + 62.0, ty + a + 1.0, room, pal.fg2, t, now);
            }
        } else if slides {
            text(pm, &tr(if id == "display" { "Display" } else { "Sound" }), 12.0, true, x + 14.0, y + 8.0, w, pal.fg);
            let over = self.over == Some(id) && !self.editing;
            let pos = (p.origin().0, p.origin().1);
            if id == "display" {
                p.slider(pm, m, pal, &Slider::Bright, ("sun", 1.0, "sun", 3.0), (x + 12.0, y + 28.0), w - 24.0, over, pos, t, now, liquid);
            } else {
                p.slider(pm, m, pal, &Slider::Out, ("speaker", 1.0, "speaker", 3.0), (x + 12.0, y + 28.0), w - 60.0, over, pos, t, now, liquid);
                let muted = m.volume.1;
                let lit = self.to("mute", 4, now, muted as u8 as f32, 320.0, Curve::OutCubic);
                let a = if p.hover == Some(Hit::MuteOut) { [0.22, 0.18] } else { [0.16, 0.14] };
                let off = if m.set.dark { rgba(1.0, 1.0, 1.0, a[0]) } else { rgba(0.0, 0.0, 0.0, a[1]) };
                fill(pm, x + w - 40.0, y + 28.0, 28.0, 28.0, 14.0, mix(off, Color::WHITE, lit), t);
                let gs = 28.0 * 0.46;
                glyph::draw(pm, t.pre_translate(x + w - 40.0 + centre(28.0, gs), y + 28.0 + centre(28.0, gs)), gs, "speaker", if muted { 0.0 } else { 3.0 }, false, mix(pal.fg, pal.accent, lit));
            }
        } else {
            let pl = m.player.as_ref();
            match pl.and_then(|p| p.art.as_ref()) {
                Some(a) => {
                    use resvg::tiny_skia::{FillRule, Paint, Pattern, SpreadMode};
                    let a = a.0.as_ref();
                    let k = 52.0 / a.width() as f32;
                    let shader = Pattern::new(a.as_ref(), SpreadMode::Pad, FilterQuality::Bicubic, 1.0, Transform::from_row(k, 0.0, 0.0, k, x + 12.0, y + 12.0));
                    if let Some(q) = glyph::rrect(x + 12.0, y + 12.0, 52.0, 52.0, 10.0) {
                        pm.fill_path(&q, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, t, None);
                    }
                }
                None => {
                    fill(pm, x + 12.0, y + 12.0, 52.0, 52.0, 10.0, pal.btn_off, t);
                    glyph::draw(pm, t.pre_translate(x + 27.0, y + 27.0), 22.0, "note", 3.0, false, pal.fg2);
                }
            }
            border(pm, x + 12.0, y + 12.0, 52.0, 52.0, 10.0, 1.0, if m.set.dark { rgba(1.0, 1.0, 1.0, 0.12) } else { rgba(0.0, 0.0, 0.0, 0.10) }, t);
            let title = pl.map_or("", |p| &p.title);
            text(pm, &if title.is_empty() { tr("Now Playing") } else { title.to_owned() }, 13.0, true, x + 12.0, y + 66.0, w - 24.0, if pl.is_some() { pal.fg } else { pal.fg2 });
            if let Some(p) = pl.filter(|p| !p.artist.is_empty()) {
                text(pm, &p.artist, 12.0, false, x + 12.0, y + 67.0 + f.line("X", 13.0, true, 0.0).height.ceil(), w - 24.0, pal.fg2);
            }
            let mut c = pal.fg;
            if pl.is_none() { c.apply_opacity(0.4); }
            for (i, (g, d)) in [("prev", "Previous"), (if pl.is_some_and(|p| p.playing) { "pause" } else { "play" }, "PlayPause"), ("next", "Next")].into_iter().enumerate() {
                let q = self.to(d, 3, now, if self.down == Some(Do::Media(d)) { 0.88 } else { 1.0 }, 230.0, Curve::OutBack(3.2));
                let b = [x + centre(w, 100.0) + 34.0 * i as f32 + 3.0, y + h - 36.0, 26.0, 26.0];
                glyph::draw(pm, about(t, b, q).pre_translate(b[0], b[1]), 26.0, g, 3.0, false, c);
            }
        }
        corner_border(pm, r, radius, p.border, m.set.dark, t);
        if self.editing {
            let (x, y) = (cell[0] - 5.0, cell[1] - 5.0);
            fill(pm, x, y, 22.0, 22.0, 11.0, if m.set.dark { Color::from_rgba8(0x63, 0x63, 0x66, 255) } else { Color::from_rgba8(0x8E, 0x8E, 0x93, 255) }, cur);
            border(pm, x, y, 22.0, 22.0, 11.0, 1.5, if m.set.dark { rgba(1.0, 1.0, 1.0, 0.35) } else { Color::WHITE }, cur);
            fill(pm, x + 6.0, y + 10.0, 10.0, 2.0, 1.0, Color::WHITE, cur);
        }
    }
}

fn tile_rect(s: &Slot) -> [f32; 4] {
    let r = s.rect();
    if s.w == 1 && s.h == 1 { [r[0] + centre(r[2], 63.0), r[1] + centre(r[3], 63.0), 63.0, 63.0] } else { r }
}
/// icons (one per kind of use) and the names of the apps
fn privacy_parts(m: &Model) -> (Vec<(&'static str, Color)>, String) {
    let p = &m.privacy;
    let purple = Color::from_rgba8(0xBF, 0x5A, 0xF2, 255);
    let mut v = vec![];
    if !p.mic.is_empty() { v.push(("mic", Color::from_rgba8(0xFF, 0x9F, 0x0A, 255))); }
    if !p.cam.is_empty() { v.push(("camera", Color::from_rgba8(0x30, 0xD1, 0x58, 255))); }
    if !p.share.is_empty() || m.recording.is_some() { v.push(("monitor", purple)); }
    let mut names: Vec<&str> = vec![];
    for n in p.mic.iter().chain(&p.cam).chain(&p.share) {
        if !names.contains(&n.as_str()) { names.push(n); }
    }
    (v, match m.recording { Some(t) if names.is_empty() => format!("{} {}", super::lang::tr("Screen Recording"), rec_time(t)), _ => names.join(", ") })
}
fn privacy_rect(m: &Model, f: &Fonts) -> [f32; 4] {
    let (i, n) = privacy_parts(m);
    let w = (14.0 + 22.0 * i.len() as f32 - 4.0 + 8.0 + f.line(&n, 13.0, false, 0.0).width + if m.recording.is_some() { 52.0 } else { 0.0 } + 14.0).min(W);
    [centre(W, w), 0.0, w, 32.0]
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }
    #[test]
    fn controls_pack_like_the_original() {
        let (s, rows, h) = plan(&ids(&super::super::model::CC_DEFAULT));
        let at = |id: &str| { let s = s.iter().find(|s| s.id == id).unwrap(); (s.col, s.row, s.y) };
        assert_eq!((at("wifi"), at("nowplaying"), at("bluetooth")), ((0, 0, 0.0), (2, 0, 0.0), (0, 1, 72.0)));
        assert_eq!((at("airplane"), at("focus"), at("record")), ((0, 2, 144.0), (1, 2, 144.0), (0, 3, 216.0)));
        // nightshift fills the hole next to focus, keepawake the one after record
        assert_eq!((at("nightshift"), at("keepawake")), ((3, 2, 144.0), (2, 3, 216.0)));
        assert_eq!((at("display"), at("sound"), rows, h), ((0, 4, 292.0), (0, 5, 368.0), 6, 434.0));
        assert!(plan(&ids(&["nope", "wifi", "wifi"])).0.len() == 1);
    }
    #[test]
    fn dropping_reorders() {
        let v = ids(&["wifi", "bluetooth", "display"]);
        assert_eq!(dropped(&v, "wifi", 200.0, 30.0), Some(ids(&["bluetooth", "wifi", "display"])));
        assert_eq!(dropped(&v, "wifi", 10.0, 400.0), Some(ids(&["bluetooth", "display", "wifi"])));
        assert_eq!(dropped(&v, "display", 10.0, 400.0), None);
        assert_eq!(dropped(&v, "sound", 10.0, 10.0), None);
    }
    #[test]
    fn every_control_can_be_clicked() {
        let Some(f) = Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell")) else { return };
        let mut m = Model::new();
        m.set.cc_controls = ids(&CATALOG.map(|c| c.0));
        (m.player, m.recording) = (Some(Default::default()), None);
        let mut c = Cc::new();
        // everything the pointer can reach, from one walk over the panel
        let reach = |c: &Cc, m: &Model| {
            let mut v: Vec<Hit> = vec![];
            for y in (0..700).step_by(4) { for x in (0..300).step_by(4) {
                if let Some(h) = c.hit(m, &f, x as f32, y as f32).filter(|h| !v.contains(h)) { v.push(h); }
            } }
            v
        };
        let all = reach(&c, &m);
        for d in ["wifi", "bluetooth", "airplane", "focus", "nightshift", "keepawake", "darkmode", "gaming", "record"] { assert!(all.contains(&Hit::Cc(Do::Toggle(d))), "{d}"); }
        for d in [Do::Wifi, Do::Bluetooth, Do::Media("Previous"), Do::Media("PlayPause"), Do::Media("Next"), Do::Edit] { assert!(all.contains(&Hit::Cc(d)), "{d:?}"); }
        assert!(all.contains(&Hit::Slider(Slider::Bright)) && all.contains(&Hit::Slider(Slider::Out)) && all.contains(&Hit::MuteOut));
        m.set.cc_controls.truncate(5);
        c.editing = true;
        let all = reach(&c, &m);
        for d in [Do::Remove("wifi"), Do::Grab("wifi"), Do::Add("sound"), Do::Reset, Do::Edit] { assert!(all.contains(&Hit::Cc(d)), "{d:?}"); }
        assert!(!all.contains(&Hit::Cc(Do::Toggle("wifi"))));
    }
}

#[cfg(test)]
mod blit_tests {
    use super::*;
    #[test]
    fn copies_like_the_library() {
        let fill = |w, h, c: [u8; 4]| { let mut p = Pixmap::new(w, h).unwrap(); p.data_mut().chunks_exact_mut(4).enumerate().for_each(|(i, d)| { let k = (i % 7) as u32; for n in 0..4 { d[n] = (c[n] as u32 * k / 6) as u8; } }); p };
        let (base, top) = (fill(20, 12, [200, 100, 50, 255]), fill(9, 9, [90, 180, 20, 200]));
        for (at, a) in [((3, 2), 1.0), ((-4, -5), 0.5), ((15, 8), 0.25), ((40, 0), 1.0), ((0, 0), 0.0)] {
            let (mut x, mut y) = (base.clone(), base.clone());
            blit(&mut x, &top, at, a);
            y.draw_pixmap(at.0, at.1, top.as_ref(), &PixmapPaint { opacity: a, ..Default::default() }, Transform::identity(), None);
            assert!(x.data().iter().zip(y.data()).all(|(a, b)| a.abs_diff(*b) <= 2), "{at:?} {a}");
            assert!(x.data().chunks_exact(4).all(|p| p[..3].iter().all(|c| *c <= p[3])));
            // unscaled, both do the same
            let mut z = base.clone();
            blit_scaled(&mut z, &top, 1.0, (at.0 as f32, at.1 as f32), a);
            assert!(x.data().iter().zip(z.data()).all(|(a, b)| a.abs_diff(*b) <= 2), "scaled {at:?} {a}");
        }
    }
}
