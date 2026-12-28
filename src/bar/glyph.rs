//! The bar's hand-drawn glyphs: a port of `component Glyph` in MacBar.qml (18x18 grid, 1.5 px round strokes).

use resvg::tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};
use std::f32::consts::PI;

pub fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

/// append a circular arc (canvas angles, clockwise positive) as cubic curves
fn arc(b: &mut PathBuilder, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, join: bool) {
    let n = ((a1 - a0).abs() / (PI / 4.0)).ceil().max(1.0);
    let st = (a1 - a0) / n;
    let k = 4.0 / 3.0 * (st / 4.0).tan();
    let pt = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    let (x, y) = pt(a0);
    if join { b.line_to(x, y) } else { b.move_to(x, y) }
    for i in 0..n as i32 {
        let (s, e) = (a0 + st * i as f32, a0 + st * (i + 1) as f32);
        let ((x0, y0), (x1, y1)) = (pt(s), pt(e));
        b.cubic_to(x0 - k * r * s.sin(), y0 + k * r * s.cos(), x1 + k * r * e.sin(), y1 - k * r * e.cos(), x1, y1);
    }
}

pub fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    arc(&mut b, x + w - r, y + r, r, -PI / 2.0, 0.0, true);
    arc(&mut b, x + w - r, y + h - r, r, 0.0, PI / 2.0, true);
    arc(&mut b, x + r, y + h - r, r, PI / 2.0, PI, true);
    arc(&mut b, x + r, y + r, r, PI, PI * 1.5, true);
    b.close();
    b.finish()
}

struct Pen<'a> {
    pm: &'a mut Pixmap,
    t: Transform,
    c: Color,
    /// line width
    w: f32,
}
impl Pen<'_> {
    fn fill(&mut self, p: Option<Path>) {
        if let Some(p) = p {
            self.pm.fill_path(&p, &paint(self.c), FillRule::Winding, self.t, None);
        }
    }
    fn stroke(&mut self, p: Option<Path>) {
        let s = Stroke { width: self.w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        if let Some(p) = p {
            self.pm.stroke_path(&p, &paint(self.c), &s, self.t, None);
        }
    }
    fn circ(x: f32, y: f32, r: f32) -> Option<Path> {
        PathBuilder::from_circle(x, y, r)
    }
    fn arc(&mut self, x: f32, y: f32, r: f32, a0: f32, a1: f32) {
        let mut b = PathBuilder::new();
        arc(&mut b, x, y, r, a0, a1, false);
        self.stroke(b.finish());
    }
    fn poly(p: &[f32], close: bool) -> Option<Path> {
        let mut b = PathBuilder::new();
        for (i, c) in p.chunks_exact(2).enumerate() {
            if i == 0 { b.move_to(c[0], c[1]) } else { b.line_to(c[0], c[1]) }
        }
        if close {
            b.close();
        }
        b.finish()
    }
}

/// smaller (or larger) copy; every pixel is the average of the area it covers
pub fn resize(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let mut o = Pixmap::new(w.max(1), h.max(1))?;
    let (sw, sh, w) = (src.width() as usize, src.height() as usize, o.width() as usize);
    let (kx, ky) = (sw as f32 / w as f32, sh as f32 / o.height() as f32);
    let span = |i: usize, k: f32, n: usize| {
        let (a, b) = (i as f32 * k, ((i + 1) as f32 * k).min(n as f32));
        (a as usize..(b.ceil() as usize).min(n)).map(move |j| (j, (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0)))
    };
    let from = src.data();
    for (i, d) in o.data_mut().chunks_exact_mut(4).enumerate() {
        let (mut s, mut n) = ([0f32; 4], 0f32);
        for (y, a) in span(i / w, ky, sh) {
            for (x, b) in span(i % w, kx, sw) {
                let q = &from[(y * sw + x) * 4..][..4];
                for c in 0..4 { s[c] += q[c] as f32 * a * b; }
                n += a * b;
            }
        }
        for c in 0..4 { d[c] = (s[c] / n.max(1e-6)).round() as u8; }
        let a = d[3];
        d[..3].iter_mut().for_each(|v| *v = (*v).min(a));
    }
    Some(o)
}

/// closed polygon with rounded corners (canvas arcTo at every corner)
fn round_poly(p: &[f32], r: f32) -> Option<Path> {
    let v: Vec<(f32, f32)> = p.chunks_exact(2).map(|c| (c[0], c[1])).collect();
    let n = v.len();
    let mut b = PathBuilder::new();
    for i in 0..n {
        let (a, c, e) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
        let unit = |q: (f32, f32)| { let (x, y) = (q.0 - c.0, q.1 - c.1); let l = x.hypot(y); (x / l, y / l) };
        let (u, w) = (unit(a), unit(e));
        let half = (u.0 * w.0 + u.1 * w.1).clamp(-1.0, 1.0).acos() / 2.0;
        // tangent points and the cubic that stands for the arc between them
        let l = r / half.tan();
        let k = l - 4.0 / 3.0 * ((PI / 2.0 - half) / 2.0).tan() * r;
        let at = |d: (f32, f32), q: f32| (c.0 + d.0 * q, c.1 + d.1 * q);
        let (s, c1, c2, t) = (at(u, l), at(u, k), at(w, k), at(w, l));
        if i == 0 { b.move_to(s.0, s.1) } else { b.line_to(s.0, s.1) }
        b.cubic_to(c1.0, c1.1, c2.0, c2.1, t.0, t.1);
    }
    b.close();
    b.finish()
}

/// draw glyph `kind` in a `size` px box whose top-left is mapped by `t`
pub fn draw(pm: &mut Pixmap, t: Transform, size: f32, kind: &str, level: f32, flag: bool, c: Color) {
    let s = size / 18.0;
    let mut p = Pen { pm, t: t.pre_scale(s, s), c, w: if kind == "m_lock" { 1.4 } else { 1.5 } };
    match kind {
        "arch" => {
            let mut b = PathBuilder::new();
            let o = 0.43;
            b.move_to(8.54 + o, 0.45);
            let cv = |b: &mut PathBuilder, v: [f32; 6]| b.cubic_to(v[0] + o, v[1], v[2] + o, v[3], v[4] + o, v[5]);
            cv(&mut b, [7.78, 2.32, 7.32, 3.54, 6.48, 5.35]);
            cv(&mut b, [7.0, 5.9, 7.63, 6.54, 8.67, 7.26]);
            cv(&mut b, [7.56, 6.81, 6.8, 6.35, 6.23, 5.87]);
            cv(&mut b, [5.15, 8.13, 3.45, 11.35, 0.0, 17.55]);
            cv(&mut b, [2.71, 15.98, 4.81, 15.02, 6.77, 14.65]);
            b.line_to(6.64 + o, 13.49);
            b.line_to(6.64 + o, 13.4);
            cv(&mut b, [6.68, 11.67, 7.59, 10.33, 8.66, 10.42]);
            cv(&mut b, [9.72, 10.51, 10.56, 12.0, 10.51, 13.73]);
            b.line_to(10.4 + o, 14.66);
            cv(&mut b, [12.34, 15.04, 14.44, 16.0, 17.13, 17.55]);
            cv(&mut b, [16.6, 16.58, 16.12, 15.71, 15.67, 14.88]);
            cv(&mut b, [14.96, 14.33, 14.22, 13.61, 12.75, 12.86]);
            cv(&mut b, [13.77, 13.13, 14.51, 13.44, 15.08, 13.78]);
            cv(&mut b, [10.24, 6.35, 9.4, 3.82, 8.54, 0.45]);
            b.close();
            p.fill(b.finish());
        }
        "wifi" => {
            for (i, r) in [3.8, 7.2, 10.6].into_iter().enumerate() {
                p.c = c;
                if i as f32 >= level {
                    p.c.apply_opacity(0.3);
                }
                p.arc(9.0, 14.6, r, -PI * 0.75, -PI * 0.25);
            }
            p.c = c;
            p.fill(Pen::circ(9.0, 14.6, 1.3));
        }
        "bluetooth" => p.stroke(Pen::poly(&[5.0, 5.5, 13.0, 12.5, 9.0, 16.0, 9.0, 2.0, 13.0, 5.5, 5.0, 12.5], false)),
        "speaker" => {
            p.fill(Pen::poly(&[2.2, 7.0, 5.4, 7.0, 9.2, 3.6, 9.2, 14.4, 5.4, 11.0, 2.2, 11.0], true));
            if level <= 0.0 {
                p.stroke(Pen::poly(&[12.0, 6.8, 16.0, 11.2], false));
                p.stroke(Pen::poly(&[16.0, 6.8, 12.0, 11.2], false));
            } else {
                for i in 1..=(level / 1.5).ceil().min(2.0) as i32 {
                    p.arc(9.2, 9.0, 2.4 + i as f32 * 3.0, -0.62, 0.62);
                }
            }
        }
        "ethernet" => {
            p.stroke(Pen::poly(&[5.2, 4.6, 1.6, 9.0, 5.2, 13.4], false));
            p.stroke(Pen::poly(&[12.8, 4.6, 16.4, 9.0, 12.8, 13.4], false));
            for x in [6.5, 9.0, 11.5] {
                p.fill(Pen::circ(x, 9.0, 1.1));
            }
        }
        "keyboard" => {
            p.stroke(rrect(1.5, 4.5, 15.0, 9.5, 2.0));
            for i in 0..4 { p.fill(Pen::circ(4.6 + i as f32 * 2.9, 7.6, 0.75)); }
            p.stroke(Pen::poly(&[5.5, 11.0, 12.5, 11.0], false));
        }
        "mouse" => {
            p.stroke(rrect(5.0, 2.0, 8.0, 14.0, 4.0));
            p.stroke(Pen::poly(&[9.0, 3.5, 9.0, 7.0], false));
        }
        "trackpad" => {
            p.stroke(rrect(2.0, 3.5, 14.0, 11.0, 2.2));
            p.stroke(Pen::poly(&[2.6, 11.6, 15.4, 11.6], false));
            p.stroke(Pen::poly(&[9.0, 11.6, 9.0, 14.0], false));
        }
        "search" => {
            p.stroke(Pen::circ(7.6, 7.6, 4.8));
            p.stroke(Pen::poly(&[11.2, 11.2, 15.4, 15.4], false));
        }
        "cc" => {
            p.stroke(rrect(2.0, 3.0, 14.0, 5.2, 2.6));
            p.fill(Pen::circ(12.4, 5.6, 1.5));
            p.stroke(rrect(2.0, 9.8, 14.0, 5.2, 2.6));
            p.fill(Pen::circ(5.6, 12.4, 1.5));
        }
        "bolt" => p.fill(Pen::poly(&[10.0, 1.5, 4.5, 10.0, 8.4, 10.0, 7.6, 16.5, 13.5, 7.6, 9.6, 7.6], true)),
        "bell" => {
            let mut b = PathBuilder::new();
            b.move_to(3.4, 12.9);
            b.cubic_to(4.6, 11.8, 5.0, 10.6, 5.0, 8.2);
            b.cubic_to(5.0, 5.6, 6.8, 3.9, 9.0, 3.9);
            b.cubic_to(11.2, 3.9, 13.0, 5.6, 13.0, 8.2);
            b.cubic_to(13.0, 10.6, 13.4, 11.8, 14.6, 12.9);
            b.close();
            p.stroke(b.finish());
            p.stroke(Pen::poly(&[9.0, 2.2, 9.0, 3.9], false));
            p.arc(9.0, 14.3, 1.7, 0.25, PI - 0.25);
        }
        "mic" => {
            p.stroke(rrect(6.5, 1.8, 5.0, 8.6, 2.5));
            p.arc(9.0, 8.4, 5.0, 0.12, PI - 0.12);
            p.stroke(Pen::poly(&[9.0, 13.4, 9.0, 16.0], false));
            p.stroke(Pen::poly(&[6.2, 16.0, 11.8, 16.0], false));
        }
        "headphones" => {
            p.arc(9.0, 9.8, 5.9, PI, PI * 2.0);
            p.fill(rrect(2.5, 9.4, 3.3, 5.8, 1.5));
            p.fill(rrect(12.2, 9.4, 3.3, 5.8, 1.5));
        }
        "monitor" => {
            p.stroke(rrect(2.0, 3.0, 14.0, 9.4, 1.8));
            p.stroke(Pen::poly(&[6.4, 15.4, 11.6, 15.4], false));
            p.stroke(Pen::poly(&[9.0, 12.4, 9.0, 15.4], false));
        }
        "check" => p.stroke(Pen::poly(&[3.5, 9.5, 7.5, 13.5, 14.5, 4.5], false)),
        "chevL" => p.stroke(Pen::poly(&[11.0, 3.5, 5.5, 9.0, 11.0, 14.5], false)),
        "chevR" => p.stroke(Pen::poly(&[7.0, 3.5, 12.5, 9.0, 7.0, 14.5], false)),
        "lock" | "m_lock" => {
            let m = kind == "m_lock";
            let (x, r, y) = if m { (6.4, 2.6, 6.4) } else { (6.0, 3.0, 6.0) };
            p.stroke(if m { rrect(4.0, 8.0, 10.0, 7.6, 1.8) } else { rrect(3.6, 8.0, 10.8, 7.8, 2.0) });
            let mut b = PathBuilder::new();
            b.move_to(x, 8.0);
            arc(&mut b, 9.0, y, r, PI, PI * 2.0, true);
            b.line_to(18.0 - x, 8.0);
            p.stroke(b.finish());
            if m { p.fill(Pen::circ(9.0, 11.8, 1.1)); }
        }
        "moon" => {
            // a disc with a second one cut out of it
            let (a, b) = ((9.0f32, 9.0f32, 6.8f32), (12.2f32, 6.4f32, 5.6f32));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let d = dx.hypot(dy);
            let dir = dy.atan2(dx);
            let ha = ((a.2 * a.2 + d * d - b.2 * b.2) / (2.0 * a.2 * d)).acos();
            let hb = ((b.2 * b.2 + d * d - a.2 * a.2) / (2.0 * b.2 * d)).acos();
            let mut q = PathBuilder::new();
            arc(&mut q, a.0, a.1, a.2, dir + ha, dir + PI * 2.0 - ha, false);
            arc(&mut q, b.0, b.1, b.2, dir + PI + hb, dir + PI - hb, true);
            q.close();
            p.fill(q.finish());
        }
        "gear" => {
            p.stroke(Pen::circ(9.0, 9.0, 2.6));
            for i in 0..8 {
                let (s, c) = (i as f32 * PI / 4.0).sin_cos();
                p.stroke(Pen::poly(&[9.0 + c * 5.6, 9.0 + s * 5.6, 9.0 + c * 7.6, 9.0 + s * 7.6], false));
            }
            p.stroke(Pen::circ(9.0, 9.0, 5.6));
        }
        "gamepad" => {
            let mut b = PathBuilder::new();
            b.move_to(5.0, 5.0);
            b.line_to(13.0, 5.0);
            b.cubic_to(16.4, 5.0, 17.4, 9.5, 16.6, 12.6);
            b.cubic_to(16.1, 14.4, 14.2, 14.6, 13.1, 13.2);
            b.line_to(11.8, 11.6);
            b.line_to(6.2, 11.6);
            b.line_to(4.9, 13.2);
            b.cubic_to(3.8, 14.6, 1.9, 14.4, 1.4, 12.6);
            b.cubic_to(0.6, 9.5, 1.6, 5.0, 5.0, 5.0);
            b.close();
            p.stroke(b.finish());
            p.stroke(Pen::poly(&[5.3, 7.4, 5.3, 10.2], false));
            p.stroke(Pen::poly(&[3.9, 8.8, 6.7, 8.8], false));
            p.fill(Pen::circ(12.4, 8.0, 0.9));
            p.fill(Pen::circ(14.0, 9.6, 0.9));
        }
        "m_about" => {
            let ell = |x: f32, y: f32, rx: f32, ry: f32| PathBuilder::from_oval(Rect::from_ltrb(x - rx, y - ry, x + rx, y + ry)?);
            p.w = 1.4;
            p.stroke(ell(9.0, 9.2, 4.6, 6.6));
            p.w = 1.1;
            p.stroke(ell(9.0, 11.6, 2.7, 3.5));
            p.w = 1.4;
            p.fill(Pen::circ(7.5, 6.2, 0.85));
            p.fill(Pen::circ(10.5, 6.2, 0.85));
            p.fill(Pen::poly(&[7.7, 7.6, 10.3, 7.6, 9.0, 9.1], true));
            p.fill(ell(6.1, 16.3, 2.1, 0.95));
            p.fill(ell(11.9, 16.3, 2.1, 0.95));
            p.stroke(Pen::poly(&[4.5, 10.0, 3.1, 13.6], false));
            p.stroke(Pen::poly(&[13.5, 10.0, 14.9, 13.6], false));
        }
        "m_restart" => p.stroke(Pen::poly(&[12.6, 3.6, 4.6, 9.0, 12.6, 14.4, 12.6, 3.6], false)),
        "m_power" => {
            p.w = 1.4;
            p.arc(9.0, 9.6, 5.8, -PI / 2.0 + 0.7, PI * 1.5 - 0.7);
            p.stroke(Pen::poly(&[9.0, 2.6, 9.0, 8.4], false));
        }
        "m_logout" => {
            p.w = 1.4;
            p.stroke(Pen::circ(9.0, 9.0, 6.7));
            p.fill(Pen::circ(9.0, 7.2, 1.9));
            p.arc(9.0, 14.4, 4.2, PI * 1.22, PI * 1.78);
        }
        "airplane" => {
            p.stroke(Pen::poly(&[9.0, 1.8, 9.0, 16.2], false));
            p.stroke(Pen::poly(&[2.0, 10.5, 9.0, 7.0, 16.0, 10.5], false));
            p.stroke(Pen::poly(&[6.0, 15.5, 9.0, 13.5, 12.0, 15.5], false));
        }
        "sun" => {
            let r = 2.2 + level * 0.5;
            let (a, b) = (r + 2.2, r + 3.4 + level * 0.4);
            p.stroke(Pen::circ(9.0, 9.0, r));
            for i in 0..8 {
                let (s, c) = (i as f32 * PI / 4.0).sin_cos();
                p.stroke(Pen::poly(&[9.0 + c * a, 9.0 + s * a, 9.0 + c * b, 9.0 + s * b], false));
            }
        }
        "nightshift" => {
            p.arc(9.0, 11.0, 4.0, PI, PI * 2.0);
            for l in [[2.0, 11.0, 16.0, 11.0], [5.5, 14.5, 12.5, 14.5], [9.0, 3.2, 9.0, 5.0], [3.6, 5.6, 4.9, 6.9], [14.4, 5.6, 13.1, 6.9]] {
                p.stroke(Pen::poly(&l, false));
            }
        }
        "coffee" => {
            let mut b = PathBuilder::new();
            b.move_to(3.5, 7.5);
            b.line_to(12.0, 7.5);
            b.line_to(12.0, 11.5);
            b.quad_to(12.0, 15.0, 7.75, 15.0);
            b.quad_to(3.5, 15.0, 3.5, 11.5);
            b.close();
            p.stroke(b.finish());
            p.arc(12.4, 10.0, 2.2, -PI * 0.5, PI * 0.5);
            for x in [6.0, 9.4] {
                let mut b = PathBuilder::new();
                b.move_to(x, 2.6);
                b.quad_to(x + 1.2, 4.0, x, 5.4);
                p.stroke(b.finish());
            }
        }
        "record" => {
            p.stroke(Pen::circ(9.0, 9.0, 7.0));
            p.fill(Pen::circ(9.0, 9.0, 3.7));
        }
        "stoprec" => {
            p.stroke(Pen::circ(9.0, 9.0, 7.0));
            p.fill(rrect(5.9, 5.9, 6.2, 6.2, 1.6));
        }
        "camera" => {
            p.stroke(rrect(2.0, 4.6, 14.0, 9.6, 2.2));
            p.stroke(Pen::circ(9.0, 9.4, 2.7));
            p.stroke(Pen::poly(&[6.8, 3.0, 11.2, 3.0], false));
        }
        "play" => p.fill(round_poly(&[5.0, 3.2, 15.0, 9.0, 5.0, 14.8], 0.8)),
        "pause" => {
            p.fill(rrect(4.2, 3.4, 3.4, 11.2, 0.7));
            p.fill(rrect(10.4, 3.4, 3.4, 11.2, 0.7));
        }
        "next" => {
            p.fill(round_poly(&[1.8, 4.0, 8.6, 9.0, 1.8, 14.0], 0.6));
            p.fill(round_poly(&[9.4, 4.0, 16.2, 9.0, 9.4, 14.0], 0.6));
        }
        "prev" => {
            p.fill(round_poly(&[16.2, 4.0, 9.4, 9.0, 16.2, 14.0], 0.6));
            p.fill(round_poly(&[8.6, 4.0, 1.8, 9.0, 8.6, 14.0], 0.6));
        }
        "note" => {
            for l in [[7.0, 12.5, 7.0, 3.5], [7.0, 3.5, 14.0, 2.2], [14.0, 2.2, 14.0, 11.0]] {
                p.stroke(Pen::poly(&l, false));
            }
            p.fill(Pen::circ(5.2, 13.0, 2.0));
            p.fill(Pen::circ(12.2, 11.6, 2.0));
        }
        "contrast" => {
            p.stroke(Pen::circ(9.0, 9.0, 6.5));
            let mut b = PathBuilder::new();
            arc(&mut b, 9.0, 9.0, 6.5, -PI / 2.0, PI / 2.0, false);
            b.close();
            p.fill(b.finish());
        }
        "close" => {
            p.stroke(Pen::poly(&[5.0, 5.0, 13.0, 13.0], false));
            p.stroke(Pen::poly(&[13.0, 5.0, 5.0, 13.0], false));
        }
        "appstore" => for l in [[9.0, 2.8, 3.8, 14.6], [9.0, 2.8, 14.2, 14.6], [5.4, 11.2, 12.6, 11.2]] { p.stroke(Pen::poly(&l, false)) },
        "folder" => {
            let mut b = PathBuilder::new();
            // quarter circles: from the current point round the corner to the next one
            let turn = |b: &mut PathBuilder, a: (f32, f32), c: (f32, f32), e: (f32, f32)| {
                let k = |p: (f32, f32)| (p.0 + (c.0 - p.0) * 0.5523, p.1 + (c.1 - p.1) * 0.5523);
                b.line_to(a.0, a.1);
                b.cubic_to(k(a).0, k(a).1, k(e).0, k(e).1, e.0, e.1);
            };
            b.move_to(2.2, 13.0);
            turn(&mut b, (2.2, 5.6), (2.2, 3.8), (4.0, 3.8));
            b.line_to(6.6, 3.8);
            b.line_to(8.2, 5.8);
            turn(&mut b, (14.0, 5.8), (15.8, 5.8), (15.8, 7.6));
            turn(&mut b, (15.8, 13.0), (15.8, 15.2), (13.6, 15.2));
            turn(&mut b, (4.4, 15.2), (2.2, 15.2), (2.2, 13.0));
            b.close();
            p.stroke(b.finish());
        }
        "layers" => {
            p.stroke(Pen::poly(&[9.0, 2.4, 15.6, 5.8, 9.0, 9.2, 2.4, 5.8], true));
            p.stroke(Pen::poly(&[2.4, 9.2, 9.0, 12.6, 15.6, 9.2], false));
            p.stroke(Pen::poly(&[2.4, 12.4, 9.0, 15.8, 15.6, 12.4], false));
        }
        "clipboard" => {
            p.stroke(rrect(3.6, 3.4, 10.8, 12.6, 2.0));
            p.stroke(rrect(6.4, 1.9, 5.2, 3.4, 1.2));
            p.stroke(Pen::poly(&[6.4, 9.0, 11.6, 9.0], false));
            p.stroke(Pen::poly(&[6.4, 12.0, 10.0, 12.0], false));
        }
        "smile" => {
            p.stroke(Pen::circ(9.0, 9.0, 6.6));
            p.fill(Pen::circ(6.7, 7.5, 0.95));
            p.fill(Pen::circ(11.3, 7.5, 0.95));
            p.arc(9.0, 9.2, 3.7, 0.25, PI - 0.25);
        }
        "doc" => {
            p.stroke(Pen::poly(&[4.6, 2.2, 10.2, 2.2, 13.8, 5.8, 13.8, 15.8, 4.6, 15.8], true));
            p.stroke(Pen::poly(&[10.2, 2.2, 10.2, 5.8, 13.8, 5.8], false));
            p.stroke(Pen::poly(&[6.8, 9.6, 11.6, 9.6], false));
            p.stroke(Pen::poly(&[6.8, 12.4, 11.6, 12.4], false));
        }
        "link" => {
            p.t = p.t.pre_translate(9.0, 9.0).pre_concat(Transform::from_rotate(-45.0));
            p.stroke(rrect(-7.2, -2.7, 8.2, 5.4, 2.7));
            p.stroke(rrect(-1.0, -2.7, 8.2, 5.4, 2.7));
        }
        "return" => {
            p.stroke(Pen::poly(&[14.5, 4.0, 14.5, 10.0, 4.5, 10.0], false));
            p.stroke(Pen::poly(&[7.5, 7.0, 4.5, 10.0, 7.5, 13.0], false));
        }
        "dots" => for x in [3.6, 9.0, 14.4] { p.fill(Pen::circ(x, 9.0, 1.35)) },
        "power" => {
            p.arc(9.0, 9.6, 6.0, -PI / 2.0 + 0.65, PI * 1.5 - 0.65);
            p.stroke(Pen::poly(&[9.0, 2.2, 9.0, 8.4], false));
        }
        "restart" => {
            p.arc(9.0, 9.0, 5.8, -1.0, 4.4);
            p.fill(Pen::poly(&[9.7, 2.7, 6.6, 1.6, 7.8, 5.4], true));
        }
        "logout" => {
            p.stroke(Pen::poly(&[9.0, 3.0, 3.5, 3.0, 3.5, 15.0, 9.0, 15.0], false));
            p.stroke(Pen::poly(&[7.5, 9.0, 15.5, 9.0], false));
            p.stroke(Pen::poly(&[12.5, 6.0, 15.5, 9.0, 12.5, 12.0], false));
        }
        _ => {}
    }
    if flag && matches!(kind, "wifi" | "bluetooth" | "mic") {
        p.stroke(Pen::poly(&[2.5, 2.5, 15.5, 15.5], false));
    }
}
