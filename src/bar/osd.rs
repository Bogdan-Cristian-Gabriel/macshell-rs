//! The volume and brightness display: port of `levelOsd` in MacBar.qml.

use super::canvas::Canvas;
use super::cc::blit;
use super::glass::{Backdrop, PAD, Slab};
use super::glyph;
use super::model::Settings;
use super::panel::{Curve, Ease, border, fill, framed, rgba};
use resvg::tiny_skia::{Color, Pixmap, Transform};
use std::time::{Duration, Instant};

pub const W: f32 = 256.0;
pub const H: f32 = 67.0;
const SEGS: usize = 22;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    Volume,
    Brightness,
}
pub struct Osd {
    pub kind: Level,
    value: f32,
    vis: Ease,
    scale: Ease,
    segs: [Ease; SEGS],
    until: Instant,
    pub border: [f32; 3],
    pub backdrop: Option<Backdrop>,
}

/// LGlass without Liquid Glass: a plain pane
pub fn plain(pm: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, tint: f32, dark: bool, t: Transform) {
    let (c, e) = if dark { (rgba(0.12, 0.12, 0.13, (0.30 + tint * 0.9).min(1.0)), 0.18) } else { (rgba(1.0, 1.0, 1.0, (0.30 + tint * 0.7).min(1.0)), 0.55) };
    framed(pm, [x, y, w, h], r, c, rgba(1.0, 1.0, 1.0, e), t);
}
/// a slab drawn once per frame, its top left corner at the origin of `t`
pub fn slab(pm: &mut Canvas, s: &Slab, b: &Backdrop, t: Transform) {
    let k = t.sx;
    if !pm.glass(s, b, b.place(), (t.tx, t.ty), k) { painted(pm, s, b, t); }
}
/// always by the processor
pub fn painted(pm: &mut Pixmap, s: &Slab, b: &Backdrop, t: Transform) {
    let k = t.sx;
    let (x, y) = (t.tx - PAD * k, t.ty - PAD * k);
    if let Some(p) = s.render(b, k, (x - x.floor(), y - y.floor())) {
        blit(pm, &p, (x.floor() as i32, y.floor() as i32), 1.0);
    }
}

impl Osd {
    pub fn new(kind: Level, value: f32, b: Option<Backdrop>) -> Osd {
        let s = Ease::still(0.0);
        let backdrop = b.map(|mut b| { b.soften(1.4 / 64.0); b });
        let mut o = Osd { kind, value, vis: s, scale: Ease::still(0.94), segs: [s; SEGS], until: Instant::now(), border: [0.541, 0.604, 0.710], backdrop };
        o.segs = std::array::from_fn(|i| Ease::still(o.lit(i)));
        o.show(kind, value);
        o
    }
    fn lit(&self, i: usize) -> f32 {
        (self.value * SEGS as f32 - i as f32).min(1.0).mul_add(0.95, 0.0).max(0.28)
    }
    pub fn show(&mut self, kind: Level, value: f32) {
        let now = Instant::now();
        (self.kind, self.value, self.until) = (kind, value, now + Duration::from_millis(1500));
        self.vis.go(now, 1.0, 160.0, Curve::Linear);
        self.scale.go(now, 1.0, 200.0, Curve::OutCubic);
        for i in 0..SEGS {
            let v = self.lit(i);
            self.segs[i].go(now, v, 90.0, Curve::Linear);
        }
    }
    /// start leaving once the time is up; true = something changed
    pub fn tick(&mut self, now: Instant) -> bool {
        if now < self.until || self.vis.goal() == 0.0 { return false; }
        self.vis.go(now, 0.0, 160.0, Curve::Linear);
        self.scale.go(now, 0.94, 200.0, Curve::OutCubic);
        true
    }
    pub fn next(&self) -> Option<Instant> {
        (self.vis.goal() > 0.0).then_some(self.until)
    }
    pub fn gone(&self, now: Instant) -> bool {
        self.vis.goal() == 0.0 && self.vis.done(now)
    }
    pub fn moving(&self, now: Instant) -> bool {
        !self.vis.done(now) || !self.scale.done(now) || self.segs.iter().any(|s| !s.done(now))
    }
    /// `out`: the OSD's own coordinates → buffer; `at`: its place on screen
    pub fn draw(&self, pm: &mut Canvas, out: Transform, at: (f32, f32), set: &Settings, now: Instant) {
        let s = self.scale.at(now);
        // grows out of the top right corner
        let t = out.pre_translate(W, 0.0).pre_scale(s, s).pre_translate(-W, 0.0);
        let r = H / 2.0;
        match &self.backdrop {
            Some(b) => {
                let g = Slab { w: W, h: H, x: at.0, y: at.1, radius: r, thickness: 22.0, strength: 0.8 * set.glass_liquid, tint: set.glass_opacity, rim: set.glass_rim, grain: set.glass_grain, shadow: 0.0, flat_inner: 1.0, ring: 1.4, dark: set.dark, split: 1.3, dock: false };
                slab(pm, &g, b, t);
            }
            None => plain(pm, [0.0, 0.0, W, H], r, set.glass_opacity, set.dark, t),
        }
        // MenuBorder without its dark outline
        let [cr, cg, cb] = self.border;
        border(pm, 0.0, 0.0, W, H, r, 1.25, rgba(cr, cg, cb, if set.dark { 0.16 } else { 0.12 }), t);
        let (kind, level) = match self.kind {
            Level::Brightness => ("sun", 3.0),
            Level::Volume => ("speaker", if self.value < 0.34 { 1.0 } else if self.value < 0.67 { 2.0 } else { 3.0 }),
        };
        glyph::draw(pm, t.pre_translate(20.0, (H - 24.0) / 2.0), 24.0, kind, level, false, Color::WHITE);
        let w = (W - 62.0 - 24.0 - 63.0) / SEGS as f32;
        for (i, e) in self.segs.iter().enumerate() {
            fill(pm, 62.0 + i as f32 * (w + 3.0), (H - 4.0) / 2.0, w, 4.0, 2.0, rgba(1.0, 1.0, 1.0, e.at(now)), t);
        }
        pm.fade(self.vis.at(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn segments_follow_the_level() {
        let o = Osd::new(Level::Volume, 0.5, None);
        assert!((o.lit(10) - 0.95).abs() < 1e-5 && (o.lit(11) - 0.28).abs() < 1e-5);
        // partly lit
        let o = Osd::new(Level::Volume, 0.5 / 22.0, None);
        assert!((o.lit(0) - 0.475).abs() < 1e-5);
        assert!((0..SEGS).all(|i| Osd::new(Level::Volume, 0.0, None).lit(i) == 0.28));
        let mut o = Osd::new(Level::Brightness, 1.0, None);
        assert!(!o.tick(Instant::now()));
        let later = Instant::now() + Duration::from_millis(1600);
        assert!(o.tick(later) && !o.gone(later) && o.gone(later + Duration::from_millis(170)));
    }
}
