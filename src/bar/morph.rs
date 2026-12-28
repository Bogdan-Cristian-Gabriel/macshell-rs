//! MorphText.qml: a text that blurs into its successor.

use super::cc::Sub;
use super::glass;
use super::panel::mixf;
use super::text::Fonts;
use resvg::tiny_skia::{Color, Pixmap, Transform};
use std::time::Instant;

#[derive(Default)]
pub struct Morph {
    old: String,
    new: Option<String>,
    at: Option<Instant>,
    ms: f32,
}
impl Morph {
    pub fn moving(&self, now: Instant) -> bool {
        self.at.is_some_and(|a| now.duration_since(a).as_secs_f32() * 1000.0 < self.ms)
    }
    /// `s` in a box at x, y of width w, placed by `align` (0 left .. 1 right); lasts `ms`, blurs up to `blur` px
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, pm: &mut Pixmap, f: &Fonts, s: &str, (px, bold): (f32, bool), (x, y, w, align): (f32, f32, f32, f32), c: Color, t: Transform, now: Instant, (ms, blur_max): (f32, f32)) {
        if self.new.as_deref() != Some(s) {
            let old = self.new.replace(s.into());
            self.at = old.is_some().then_some(now);
            (self.old, self.ms) = (old.unwrap_or_default(), ms);
        }
        let new = f.fit(s, px, bold, w);
        let place = |l: f32| x + align * (w - l);
        if !self.moving(now) {
            return f.draw(pm, &new, place(new.width), y + new.ascent, c, t);
        }
        let e = self.at.map_or(1e9, |a| now.duration_since(a).as_secs_f32() * 1000.0);
        let old = f.fit(&self.old, px, bold, w);
        let quint = 1.0 - (1.0 - e / ms).powi(5);
        let cubic = 1.0 - (1.0 - (e / (ms * 0.75)).min(1.0)).powi(3);
        let ratio = |a: f32, b: f32| (a / b.max(1.0)).clamp(0.35, 2.5);
        // line, opacity, blur, scale, horizontal stretch
        for (l, a, blur, s, sx) in [
            (&old, 1.0 - cubic, cubic, mixf(1.0, 0.94, quint), mixf(1.0, ratio(new.width, old.width), quint)),
            (&new, quint, 1.0 - quint, mixf(1.06, 1.0, quint), mixf(ratio(old.width, new.width), 1.0, quint)),
        ] {
            let x = place(l.width);
            let (cx, cy, ox) = (x + l.width / 2.0, y + l.height / 2.0, x + align * l.width);
            let q = |t: Transform| t.pre_translate(cx, cy).pre_scale(s, s).pre_translate(ox - cx, 0.0).pre_scale(sx, 1.0).pre_translate(-ox, -cy);
            let fx = (blur / 0.35).min(1.0);
            if a * (1.0 - fx) > 0.004 {
                let mut c = c;
                c.apply_opacity(a * (1.0 - fx));
                f.draw(pm, l, x, y + l.ascent, c, q(t));
            }
            if a * fx > 0.004 {
                let room = l.width * sx.max(1.0) * 1.06;
                if let Some(mut b) = Sub::new(t, [x - align * (room - l.width), y, room, l.height], 24.0) {
                    f.draw(&mut b.pm, l, x, y + l.ascent, c, q(b.t));
                    glass::morph_blur(&mut b.pm, blur, t.sx * blur_max / 48.0);
                    b.put(pm, a * fx);
                }
            }
        }
    }
}
