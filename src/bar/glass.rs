//! Liquid Glass on the CPU: a port of liquidglass.frag plus the backdrop blur in front of it.

use resvg::tiny_skia::Pixmap;

/// blurred picture of what is behind the glass, one pixel per logical pixel
pub struct Backdrop {
    /// screen position of the top-left pixel
    pub x: f32,
    pub y: f32,
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 3]>,
    /// pixels per unit of the coordinates slabs are given in
    pub k: f32,
    /// other contents, other number: `fresh`
    pub id: u64,
    /// blur that is still to be done, by whoever draws with it: weight of the sharper part, both widths
    pub todo: Option<[f32; 3]>,
    pub ready: std::sync::OnceLock<Vec<[f32; 3]>>,
}
/// there is a graphics chip to blur what is behind the panels
pub static CHIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn fresh() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Gaussian sigma of the popovers' backdrop blur (MultiEffect, blurMax 64, blur 42 * 1.4 / 64), measured
pub const BACKDROP_SIGMA: f32 = 19.9;

/// MultiEffect with blurMax 48: (blur, weight of the sharp part, its sigma, sigma of the wide part).
/// Its mip pyramid keeps detail, so one Gaussian looks too soft; these pairs are fitted to its edge response.
const MORPH: [[f32; 4]; 8] = [
    [0.0, 0.8, 0.0, 0.0], [0.1, 0.7, 0.75, 2.67], [0.2, 0.8, 1.5, 5.33], [0.3, 0.7, 1.75, 6.0],
    [0.4, 0.6, 2.0, 7.33], [0.6, 0.5, 3.0, 10.67], [0.75, 0.6, 5.0, 17.33], [0.9, 0.6, 7.0, 22.0],
];

/// the popovers' morph blur; `k` = buffer pixels per logical pixel
/// its strength as weight of the sharper part and both widths
pub fn morph_look(amount: f32) -> [f32; 3] {
    let b = amount.clamp(0.0, 0.9);
    let i = MORPH.iter().rposition(|t| t[0] <= b).unwrap_or(0).min(MORPH.len() - 2);
    let (a, c) = (MORPH[i], MORPH[i + 1]);
    let f = (b - a[0]) / (c[0] - a[0]);
    std::array::from_fn(|n| a[n + 1] + (c[n + 1] - a[n + 1]) * f)
}
pub fn morph_blur(pm: &mut Pixmap, amount: f32, k: f32) {
    let [w, s1, s2] = morph_look(amount);
    // work only on the painted part and the reach of the wide blur around it
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let (mut x0, mut x1, mut y0, mut y1) = (pw, 0, ph, 0);
    for (y, row) in pm.data().chunks_exact(pw * 4).enumerate() {
        let Some(l) = row.chunks_exact(4).position(|p| p[3] != 0) else { continue };
        let r = row.chunks_exact(4).rposition(|p| p[3] != 0).unwrap_or(l);
        (x0, x1, y0, y1) = (x0.min(l), x1.max(r + 1), y0.min(y), y + 1);
    }
    if x0 >= x1 {
        return;
    }
    let reach = (s2 * k * 3.0).ceil() as usize + 2;
    (x0, y0) = (x0.saturating_sub(reach), y0.saturating_sub(reach));
    (x1, y1) = ((x1 + reach).min(pw), (y1 + reach).min(ph));
    let (w0, h0) = (x1 - x0, y1 - y0);
    let mut sharp = Vec::with_capacity(w0 * h0);
    for y in y0..y1 {
        let row = &pm.data()[(y * pw + x0) * 4..(y * pw + x1) * 4];
        sharp.extend(row.chunks_exact(4).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]));
    }
    // the wide part has no detail left: half the resolution is enough
    let (hw, hh) = (w0.div_ceil(2), h0.div_ceil(2));
    let mut wide: Vec<[f32; 4]> = (0..hw * hh).map(|i| {
        let (x, y) = (i % hw * 2, i / hw * 2);
        let (xb, yb) = ((x + 1).min(w0 - 1), (y + 1).min(h0 - 1));
        let q = [sharp[y * w0 + x], sharp[y * w0 + xb], sharp[yb * w0 + x], sharp[yb * w0 + xb]];
        std::array::from_fn(|c| (q[0][c] + q[1][c] + q[2][c] + q[3][c]) * 0.25)
    }).collect();
    std::thread::scope(|s| {
        s.spawn(|| blur(&mut wide, hw, hh, s2 * k / 2.0));
        blur(&mut sharp, w0, h0, s1 * k);
    });
    let threads = 4;
    let rows = h0.div_ceil(threads);
    let (sharp, wide) = (&sharp, &wide);
    std::thread::scope(|s| {
        for (n, part) in pm.data_mut()[y0 * pw * 4..y1 * pw * 4].chunks_mut(rows * pw * 4).enumerate() {
            s.spawn(move || for (i, row) in part.chunks_exact_mut(pw * 4).enumerate() {
                let y = n * rows + i;
                // bilinear: a full pixel lies a quarter off the half-size one
                let v = (y as f32 * 0.5 - 0.25).max(0.0);
                let (ya, fy) = (v as usize, v.fract());
                let yb = (ya + 1).min(hh - 1);
                for (x, d) in row[x0 * 4..x1 * 4].chunks_exact_mut(4).enumerate() {
                    let u = (x as f32 * 0.5 - 0.25).max(0.0);
                    let (xa, fx) = (u as usize, u.fract());
                    let xb = (xa + 1).min(hw - 1);
                    let (a, b, c, e) = (&wide[ya * hw + xa], &wide[ya * hw + xb], &wide[yb * hw + xa], &wide[yb * hw + xb]);
                    let sh = &sharp[y * w0 + x];
                    for i in 0..4 {
                        let l = (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + e[i] * fx) * fy;
                        d[i] = (sh[i] * w + l * (1.0 - w) + 0.5) as u8;
                    }
                    let al = d[3];
                    d[..3].iter_mut().for_each(|v| *v = (*v).min(al));
                }
            });
        }
    });
}

/// backdrop blur of the Dock-style Control Center: `amount` of a MultiEffect with blurMax 64, plus the shader's own taps
pub fn soft_blur(px: &mut Vec<[f32; 3]>, w: usize, h: usize, amount: f32) {
    soft_blur_at(px, w, h, amount, 1.0)
}
/// weight of the sharp part, its sigma, sigma of the wide part; `scale`: pixels per logical pixel
pub fn soft(amount: f32, scale: f32) -> [f32; 3] {
    let b = amount.clamp(0.0, 0.9);
    let i = MORPH.iter().rposition(|t| t[0] <= b).unwrap_or(0).min(MORPH.len() - 2);
    let (a, c) = (MORPH[i], MORPH[i + 1]);
    let f = (b - a[0]) / (c[0] - a[0]);
    let [_, k, s1, s2] = std::array::from_fn(|n| a[n] + (c[n] - a[n]) * f);
    let up = |s: f32| (s * 64.0 / 48.0 * scale).hypot(0.91 * scale);
    [k, up(s1), up(s2)]
}
/// the same for a picture with `k` pixels per logical pixel
pub fn soft_blur_at<const N: usize>(px: &mut Vec<[f32; N]>, w: usize, h: usize, amount: f32, scale: f32) {
    let [k, s1, s2] = soft(amount, scale);
    let mut wide = px.clone();
    blur(&mut wide, w, h, s2);
    blur(px, w, h, s1);
    for (p, q) in px.iter_mut().zip(&wide) {
        for c in 0..N { p[c] = p[c] * k + q[c] * (1.0 - k); }
    }
}

/// three box passes per axis ~ a Gaussian; edges repeat
pub fn blur<const N: usize>(px: &mut Vec<[f32; N]>, w: usize, h: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    // widths of the three boxes for this sigma
    let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let lo = { let l = ideal as usize; if l % 2 == 0 { l - 1 } else { l }.max(1) };
    let lf = lo as f32;
    let m = ((12.0 * sigma * sigma - 3.0 * lf * lf - 12.0 * lf - 9.0) / (-4.0 * lf - 4.0)).round() as i32;
    let boxes: Vec<usize> = (0..3).map(|i| if i < m { lo } else { lo + 2 }).collect();
    // starting threads costs more than a small picture
    let threads = if px.len() < 120_000 { 1 } else { std::thread::available_parallelism().map_or(2, |n| n.get()).min(6) };
    let mut tmp = vec![[0f32; N]; px.len()];
    let rows = |part: &mut [[f32; N]], w: usize| {
        let mut row = vec![[0f32; N]; w];
        let mut out = vec![[0f32; N]; w];
        for line in part.chunks_exact_mut(w) {
            row.copy_from_slice(line);
            for b in &boxes {
                let r = (b / 2) as isize;
                let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
                let mut s = [0f32; N];
                for i in -r..=r {
                    let p = at(i);
                    for c in 0..N { s[c] += p[c]; }
                }
                let k = 1.0 / *b as f32;
                for (x, o) in out.iter_mut().enumerate() {
                    for c in 0..N { o[c] = s[c] * k; }
                    let (a, d) = (at(x as isize + r + 1), at(x as isize - r));
                    for c in 0..N { s[c] += a[c] - d[c]; }
                }
                std::mem::swap(&mut row, &mut out);
            }
            line.copy_from_slice(&row);
        }
    };
    // blur the rows, then turn the picture on its side; twice gives both axes
    for (w, h) in [(w, h), (h, w)] {
        let (n, m) = (h.div_ceil(threads), w.div_ceil(threads));
        if threads == 1 {
            rows(px, w);
            for (x, line) in tmp.chunks_exact_mut(h).enumerate() {
                for (y, d) in line.iter_mut().enumerate() { *d = px[y * w + x]; }
            }
            std::mem::swap(px, &mut tmp);
            continue;
        }
        std::thread::scope(|s| px.chunks_mut(n * w).for_each(|p| { let rows = &rows; s.spawn(move || rows(p, w)); }));
        let from = &*px;
        std::thread::scope(|s| for (i, part) in tmp.chunks_mut(m * h).enumerate() {
            s.spawn(move || for (j, line) in part.chunks_exact_mut(h).enumerate() {
                let x = i * m + j;
                for (y, d) in line.iter_mut().enumerate() { *d = from[y * w + x]; }
            });
        });
        std::mem::swap(px, &mut tmp);
    }
}

impl Backdrop {
    /// for the processor: a small lens over what the chip has drawn, or the chip is gone. Blurred once, then kept
    fn pixels(&self) -> &[[f32; 3]] {
        let Some([w, s1, s2]) = self.todo else { return &self.px };
        self.ready.get_or_init(|| {
            let (mut a, mut b) = (self.px.clone(), self.px.clone());
            blur(&mut a, self.w, self.h, s1);
            blur(&mut b, self.w, self.h, s2);
            a.iter().zip(&b).map(|(a, b)| std::array::from_fn(|i| a[i] * w + b[i] * (1.0 - w))).collect()
        })
    }
    fn later(&mut self, v: [f32; 3]) -> bool {
        let on = CHIP.load(std::sync::atomic::Ordering::Relaxed);
        if on { (self.todo, self.id) = (Some(v), fresh()); }
        on
    }
    /// MultiEffect's blur
    pub fn soften(&mut self, amount: f32) { if !self.later(soft(amount, 1.0)) { soft_blur(&mut self.px, self.w, self.h, amount); } }
    /// the same, `scale` pixels of the picture for one of MultiEffect's
    pub fn soften_at(&mut self, amount: f32, scale: f32) { if !self.later(soft(amount, scale)) { soft_blur_at(&mut self.px, self.w, self.h, amount, scale); } }
    pub fn blur(&mut self, sigma: f32) { if !self.later([1.0, sigma, sigma]) { blur(&mut self.px, self.w, self.h, sigma); } }
    /// where it lies, in the coordinates of the glass
    pub fn place(&self) -> [f32; 4] { [self.x, self.y, self.w as f32 / self.k, self.h as f32 / self.k] }
    pub fn at(&self, sx: f32, sy: f32) -> [f32; 3] {
        // texel centres at .5; the shader keeps clear of the border by 0.1 %
        let (w, h) = (self.w as f32, self.h as f32);
        let u = ((sx - self.x) * self.k).clamp(0.001 * w, 0.999 * w) - 0.5;
        let v = ((sy - self.y) * self.k).clamp(0.001 * h, 0.999 * h) - 0.5;
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = (u - x0, v - y0);
        let px = self.pixels();
        let g = |x: f32, y: f32| px[(y.clamp(0.0, h - 1.0) as usize) * self.w + x.clamp(0.0, w - 1.0) as usize];
        let (a, b, c, d) = (g(x0, y0), g(x0 + 1.0, y0), g(x0, y0 + 1.0), g(x0 + 1.0, y0 + 1.0));
        std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
    }
}

/// uniforms of liquidglass.frag, sizes in item pixels
#[derive(Clone, PartialEq)]
pub struct Slab {
    pub w: f32,
    pub h: f32,
    /// where the item is in the backdrop's (screen) coordinates
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub thickness: f32,
    pub strength: f32,
    pub tint: f32,
    pub rim: f32,
    pub grain: f32,
    pub shadow: f32,
    pub flat_inner: f32,
    /// width of the thin line along the edge, 0 = none
    pub ring: f32,
    pub dark: bool,
    /// how far the colours split: the Dock's own glass does it a little less
    pub split: f32,
    /// dockglass.frag instead of liquidglass.frag
    pub dock: bool,
}

/// shader padding around the glass (drop shadow)
pub const PAD: f32 = 10.0;

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}
fn hash12(x: f32, y: f32) -> f32 {
    let f = |v: f32| v - v.floor();
    let mut p = [f(x * 0.1031), f(y * 0.1031), f(x * 0.1031)];
    let d = p[0] * (p[1] + 33.33) + p[1] * (p[2] + 33.33) + p[2] * (p[0] + 33.33);
    p.iter_mut().for_each(|v| *v += d);
    f((p[0] + p[1]) * p[2])
}

impl Slab {
    fn round_box(qx: f32, qy: f32, hx: f32, hy: f32, r: f32) -> f32 {
        let (dx, dy) = (qx.abs() - (hx - r), qy.abs() - (hy - r));
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
    }

    /// premultiplied colour at item position (px, py), pad included
    fn shade(&self, bd: &Backdrop, px: f32, py: f32, frag: (f32, f32)) -> [f32; 4] {
        let (hx, hy) = (self.w * 0.5, self.h * 0.5);
        let (qx, qy) = (px - PAD - hx, py - PAD - hy);
        let r = self.radius.min(hx.min(hy));
        let sd = Self::round_box(qx, qy, hx, hy, r);
        let cov = (0.5 - sd).clamp(0.0, 1.0);
        let shadow = if self.shadow > 0.0 { 0.30 * self.shadow * (1.0 - smooth(-2.0, 9.0, Self::round_box(qx, qy - 3.0, hx, hy, r))) } else { 0.0 };
        if sd > 1.0 {
            return [0.0, 0.0, 0.0, shadow];
        }
        let dark = if self.dark { 1.0 } else { 0.0 };
        // distance to the edge and outward direction
        let t = (-sd).max(0.0);
        let (dx, dy) = (qx.abs() - (hx - r), qy.abs() - (hy - r));
        let (sx, sy) = (if qx >= 0.0 { 1.0 } else { -1.0 }, if qy >= 0.0 { 1.0 } else { -1.0 });
        let (mx, my) = (dx.max(0.0), dy.max(0.0));
        let ml = mx.hypot(my);
        let (gx, gy) = if ml > 1e-4 { (mx / ml * sx, my / ml * sy) } else if dx > dy { (sx, 0.0) } else { (0.0, sy) };
        // squircle bezel → normal → refraction (Snell, n = 1.5)
        let bz = (self.h * 0.36).min(26.0).max(1.0) * 1.45;
        let om = 1.0 - (t / bz).clamp(0.0, 1.0);
        let slope = if om > 0.0 { ((om * om * om) / (1.0 - om * om * om * om).max(1e-3).powf(0.75)).min(7.0) } else { 0.0 };
        let (mut ox, mut oy) = (0.0, 0.0);
        if slope > 1e-5 {
            let nl = 1.0 / (slope * slope + 1.0).sqrt();
            let (nx, ny, nz) = (gx * slope * nl, gy * slope * nl, nl);
            let eta = 1.0 / 1.5;
            let ndi = -nz;
            let k = 1.0 - eta * eta * (1.0 - ndi * ndi);
            let a = eta * ndi + k.max(0.0).sqrt();
            let rz = (-eta - a * nz).min(-0.2);
            let s = self.thickness * self.strength * 1.6 * 1.35 / -rz;
            (ox, oy) = (-a * nx * s, -a * ny * s);
        }
        let magnify = 0.05 * self.strength * 1.6;
        let psy = qy * (1.0 - magnify * 1.5) + PAD + hy;
        let dsp = 0.06 * self.strength * self.split * 0.6;
        // the shader's own 24-tap blur (radius 1.5 px) changes nothing on a backdrop this smooth
        let s = |k: f32| bd.at(self.x - PAD + px + ox * k, self.y - PAD + psy + oy * k);
        let mut col = if slope > 1e-5 { [s(1.0 + dsp)[0], s(1.0)[1], s(1.0 - dsp)[2]] } else { s(1.0) };
        // vibrancy, tint, milky lift
        let l = col[0] * 0.2126 + col[1] * 0.7152 + col[2] * 0.0722;
        let tint = if self.dark { [0.09, 0.09, 0.10] } else { [1.0; 3] };
        if self.dock {
            if cov <= 0.0 {
                return [0.0; 4];
            }
            // more tint where the backdrop would fight the icons; light only along the top and bottom edge
            let lw = smooth(0.30, 0.80, l);
            let adapt = mix(0.78, 1.28, if self.dark { lw } else { 1.0 - lw });
            let ty = ((qy + hy) / self.h).clamp(0.0, 1.0);
            let lift = mix(0.055, 0.020, dark) + (1.0 - ty) * mix(0.040, 0.034, dark);
            let ay = gy.abs().powf(1.5);
            let wt = smooth(-0.3, 0.3, -gy);
            let kk = (t - 0.7) / 0.55;
            let fe = ((0.025 + ay * mix(0.275, 0.155, wt)) * (-kk * kk).exp() + ay * mix(0.10, 0.055, wt) * (-t / mix(3.0, 4.5, wt)).exp()) * (self.rim * 11.111111).clamp(0.0, 3.0);
            let gn = (hash12(frag.0, frag.1) + hash12(frag.0 * 1.7 + 17.0, frag.1 * 1.7 + 17.0) - 1.0) * self.grain * 0.2;
            let o = |c: usize| ((mix(mix(l, col[c], 1.25), tint[c], (self.tint * 0.55 * adapt).clamp(0.0, 1.0)) + lift) * (1.0 + fe) + fe * 0.10 + gn).clamp(0.0, 1.0) * cov;
            return [o(0), o(1), o(2), cov];
        }
        let ty = ((qy + hy) / self.h).clamp(0.0, 1.0);
        let lift = mix(0.055, 0.020, dark) + (1.0 - ty) * mix(0.040, 0.030, dark);
        let ik = 1.0 - self.flat_inner;
        let shade = (1.0 - 0.12 * (-t / 6.0).exp() * gy.clamp(0.0, 1.0) * ik) * (1.0 - 0.10 * (-t / (bz * 0.45)).exp() * ik);
        for c in 0..3 {
            col[c] = (mix(mix(l, col[c], 1.25), tint[c], self.tint * 0.55) + lift) * shade;
        }
        // rim and meniscus in a brighter shade of the local colour (rimTint = 1)
        let rim_col: [f32; 3] = std::array::from_fn(|c| (col[c] * 1.5 + 0.12).clamp(0.0, 1.0));
        let ll = 0.55f32.hypot(0.83);
        let facing = (gx * -0.55 + gy * -0.83) / ll;
        let spec = facing.max(0.0).powf(1.6) + 0.55 * (-facing).max(0.0).powf(2.2);
        let edge = ((-t / 1.1).exp() * (0.18 + 0.78 * spec) + (-t / 5.0).exp() * 0.10 * (0.30 + spec)) * self.rim * mix(0.85, 1.0, dark);
        let m = (t - bz * 0.5) / (bz * 0.2 + 1.0);
        let men = (-m * m).exp() * 0.07 * (0.35 + spec) * self.rim;
        let gn = (hash12(frag.0, frag.1) + hash12(frag.0 * 1.7 + 17.0, frag.1 * 1.7 + 17.0) - 1.0) * self.grain * 0.2;
        let a = cov + shadow * (1.0 - cov);
        let ring = if self.ring > 0.0 { (1.0 - smooth(self.ring * 0.5, self.ring * 0.5 + 1.0, t)) * (0.55 + 0.35 * (facing * 0.5 + 0.5).clamp(0.0, 1.0)) } else { 0.0 };
        let o = |c: usize| (mix(col[c] + (edge + men) * rim_col[c], rim_col[c], ring) + gn).clamp(0.0, 1.0) * cov;
        [o(0), o(1), o(2), a]
    }

    /// a row of the Dock between its round ends: there everything but the backdrop depends on the height alone.
    /// The same as `shade` for the pixels `from..to` of it, many times faster
    fn middle(&self, bd: &Backdrop, y: f32, (from, to): (usize, usize), (k, off): (f32, (f32, f32)), row: &mut [u8], grain: &[f32], at: &[(u32, u32, f32)]) {
        let (py, hy) = ((y - off.1) / k, self.h * 0.5);
        let qy = py - PAD - hy;
        let sd = qy.abs() - hy;
        let cov = (0.5 - sd).clamp(0.0, 1.0);
        if cov <= 0.0 { return; }
        let (t, gy) = ((-sd).max(0.0), if qy >= 0.0 { 1.0f32 } else { -1.0 });
        let dark = if self.dark { 1.0 } else { 0.0 };
        let oy = self.bend(t) * gy;
        let psy = qy * (1.0 - 0.05 * self.strength * 1.6 * 1.5) + PAD + hy;
        let dsp = 0.06 * self.strength * self.split * 0.6;
        // one line of the backdrop for every colour
        let (h, px) = (bd.h as f32, bd.pixels());
        let lines: [Vec<f32>; 3] = std::array::from_fn(|c| {
            let sy = self.y - PAD + psy + oy * [1.0 + dsp, 1.0, 1.0 - dsp][c];
            let v = ((sy - bd.y) * bd.k).clamp(0.001 * h, 0.999 * h) - 0.5;
            let (y0, f) = (v.floor(), v - v.floor());
            let line = |y: f32| &px[(y.clamp(0.0, h - 1.0) as usize) * bd.w..][..bd.w];
            line(y0).iter().zip(line(y0 + 1.0)).map(|(a, b)| a[c] * (1.0 - f) + b[c] * f).collect()
        });
        let tint = if self.dark { [0.09, 0.09, 0.10] } else { [1.0; 3] };
        let lift = mix(0.055, 0.020, dark) + (1.0 - ((qy + hy) / self.h).clamp(0.0, 1.0)) * mix(0.040, 0.034, dark);
        let wt = smooth(-0.3, 0.3, -gy);
        let kk = (t - 0.7) / 0.55;
        let fe = ((0.025 + mix(0.275, 0.155, wt)) * (-kk * kk).exp() + mix(0.10, 0.055, wt) * (-t / mix(3.0, 4.5, wt)).exp()) * (self.rim * 11.111111).clamp(0.0, 3.0);
        let a = (cov * 255.0).round();
        let n = to - from;
        // the three colours one after the other, so that the calculation goes many pixels at a time
        let mut cols = vec![0f32; n * 3];
        for (o, line) in cols.chunks_exact_mut(n).zip(&lines) {
            for (o, (x0, x1, f)) in o.iter_mut().zip(at) { *o = line[*x0 as usize] * (1.0 - f) + line[*x1 as usize] * f; }
        }
        let (r, gb) = cols.split_at_mut(n);
        let (g, b) = gb.split_at_mut(n);
        let (m0, dk, top) = (self.tint * 0.55, self.dark, (a as u8) as f32);
        let (gr, add) = (self.grain * 0.2, fe * 0.10);
        for (((r, g), b), z) in r.iter_mut().zip(g.iter_mut()).zip(b.iter_mut()).zip(&grain[from..to]) {
            let l = *r * 0.2126 + *g * 0.7152 + *b * 0.0722;
            let t = ((l - 0.30) / 0.50).max(0.0).min(1.0);
            let lw = t * t * (3.0 - 2.0 * t);
            let m = (m0 * mix(0.78, 1.28, if dk { lw } else { 1.0 - lw })).max(0.0).min(1.0);
            let one = |c: f32, tint: f32| (((mix(mix(l, c, 1.25), tint, m) + lift) * (1.0 + fe) + add + z * gr).max(0.0).min(1.0) * cov * 255.0 + 0.5).min(top);
            (*r, *g, *b) = (one(*r, tint[0]), one(*g, tint[1]), one(*b, tint[2]));
        }
        for (((d, r), g), b) in row[from * 4..to * 4].chunks_exact_mut(4).zip(&*r).zip(&*g).zip(&*b) {
            // SAFETY: all of them are within 0..=255
            let v = |v: f32| unsafe { v.to_int_unchecked::<i32>() } as u8;
            d.copy_from_slice(&[v(*r), v(*g), v(*b), a as u8]);
        }
    }
    /// how far light is bent at distance `t` from the edge
    fn bend(&self, t: f32) -> f32 {
        let bz = (self.h * 0.36).min(26.0).max(1.0) * 1.45;
        let om = 1.0 - (t / bz).clamp(0.0, 1.0);
        let slope = if om > 0.0 { ((om * om * om) / (1.0 - om * om * om * om).max(1e-3).powf(0.75)).min(7.0) } else { 0.0 };
        if slope <= 1e-5 { return 0.0; }
        let nz = 1.0 / (slope * slope + 1.0).sqrt();
        let eta = 1.0 / 1.5;
        let a = (1.0 - eta * eta * (1.0 - nz * nz)).max(0.0).sqrt() - eta * nz;
        -a * slope * nz * self.thickness * self.strength * 1.6 * 1.35 / -(-eta - a * nz).min(-0.2)
    }
    /// noise of a row of pixels, -1..1; the same picture is needed again and again
    fn noise(w: usize, h: usize) -> std::sync::Arc<Vec<f32>> {
        static KEPT: std::sync::Mutex<Option<(usize, std::sync::Arc<Vec<f32>>)>> = std::sync::Mutex::new(None);
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, v)) = kept.as_ref().filter(|k| k.0 == w && k.1.len() >= w * h) { return v.clone(); }
        let v = std::sync::Arc::new((0..w * h).map(|i| { let (x, y) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5); hash12(x, y) + hash12(x * 1.7 + 17.0, y * 1.7 + 17.0) - 1.0 }).collect::<Vec<f32>>());
        *kept = Some((w, v.clone()));
        v
    }

    /// the slab with its padding at `k` pixels per item pixel; `off` is the sub-pixel position of the item's corner
    pub fn render(&self, bd: &Backdrop, k: f32, off: (f32, f32)) -> Option<Pixmap> { self.render_on(bd, k, off, None) }
    /// `strip`: the same glass, only wider, and how far to the right in it this one starts, in pixels. The Dock gets
    /// wider and narrower all the time under the pointer, but what is between its ends stays where it is
    pub fn render_on(&self, bd: &Backdrop, k: f32, off: (f32, f32), strip: Option<(&Pixmap, i32)>) -> Option<Pixmap> {
        let (w, h) = (((self.w + 2.0 * PAD) * k + 1.0).ceil() as u32, ((self.h + 2.0 * PAD) * k + 1.0).ceil() as u32);
        let mut pm = Pixmap::new(w, h)?;
        let threads = if w * h < 20_000 || strip.is_some() { 1 } else { std::thread::available_parallelism().map_or(2, |n| n.get()).min(if self.dock && self.shadow == 0.0 { 2 } else { 6 }) };
        let stride = w as usize * 4;
        let rows = (h as usize).div_ceil(threads);
        // the ends are as wide as half the height: there the edge can be at the side
        let end = PAD + self.h * 0.5 + 2.0;
        let mid = if self.dock && self.shadow == 0.0 && self.w > 2.0 * end { ((end * k + off.0).ceil() as usize, ((self.w + 2.0 * PAD - end) * k + off.0) as usize) } else { (0, 0) };
        // a width that doesn't change with every step of the magnification
        let nw = (w as usize).next_multiple_of(512);
        let strip = strip.filter(|(p, x)| p.height() == h && mid.0 as i32 + x >= 0 && mid.1 as i32 + x <= p.width() as i32);
        let noise = (mid.1 > 0 && strip.is_none()).then(|| Self::noise(nw, h as usize));
        // which columns of the backdrop a pixel lies between: the same for every row
        let at: Vec<(u32, u32, f32)> = (mid.0..mid.1).map(|x| {
            let w = bd.w as f32;
            let u = ((self.x - PAD - bd.x + (x as f32 + 0.5 - off.0) / k) * bd.k).clamp(0.001 * w, 0.999 * w) - 0.5;
            // never below -0.5
            let x0 = (u + 1.0) as usize;
            (x0.max(1) as u32 - 1, x0.min(bd.w - 1) as u32, u + 1.0 - x0 as f32)
        }).collect();
        let paint = |first: usize, part: &mut [u8]| {
            for (i, row) in part.chunks_exact_mut(stride).enumerate() {
                let y = (first + i) as f32 + 0.5;
                if let Some(n) = &noise { self.middle(bd, y, mid, (k, off), row, &n[(first + i) * nw..], &at); }
                if let Some((p, x)) = strip.filter(|_| mid.1 > 0) {
                    let from = (first + i) * p.width() as usize + (mid.0 as i32 + x) as usize;
                    row[mid.0 * 4..mid.1 * 4].copy_from_slice(&p.data()[from * 4..(from + mid.1 - mid.0) * 4]);
                }
                for (x, d) in row.chunks_exact_mut(4).enumerate() {
                    if x >= mid.0 && x < mid.1 { continue; }
                    let x = x as f32 + 0.5;
                    let c = self.shade(bd, (x - off.0) / k, (y - off.1) / k, (x, y));
                    let a = (c[3] * 255.0).round();
                    for i in 0..3 { d[i] = (c[i] * 255.0).round().min(a) as u8; }
                    d[3] = a as u8;
                }
            }
        };
        if threads == 1 {
            paint(0, pm.data_mut());
        } else {
            std::thread::scope(|s| {
                for (n, part) in pm.data_mut().chunks_mut(rows * stride).enumerate() {
                    let paint = &paint;
                    s.spawn(move || paint(n * rows, part));
                }
            });
        }
        Some(pm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// the short cut for the middle of the Dock gives what the full calculation gives
    #[test]
    fn middle_is_the_same() {
        let (w, h) = (260, 90);
        let px = (0..w * h).map(|i| { let (x, y) = ((i % w) as f32, (i / w) as f32); [0.5 + 0.4 * (x / 9.0).sin(), 0.5 + 0.4 * (y / 7.0).cos(), (x + y) / 350.0] }).collect();
        let bd = Backdrop { x: 0.0, y: 700.0, w, h, px, k: 0.5, id: fresh(), todo: None, ready: Default::default() };
        for dark in [true, false] {
            let s = Slab { w: 400.0, h: 59.0, x: 50.3, y: 760.0, radius: 17.0, thickness: 18.75, strength: 2.5, tint: 0.42, rim: 0.09, grain: 0.045, shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark, split: 1.0, dock: true };
            let (k, off) = (1.2, (0.36, 0.8));
            let p = s.render(&bd, k, off).unwrap();
            let mut worst = 0;
            for (i, q) in p.data().chunks_exact(4).enumerate() {
                let (x, y) = ((i % p.width() as usize) as f32 + 0.5, (i / p.width() as usize) as f32 + 0.5);
                let c = s.shade(&bd, (x - off.0) / k, (y - off.1) / k, (x, y));
                for j in 0..4 { worst = worst.max((q[j] as i32 - (c[j] * 255.0).round() as i32).abs()); }
            }
            assert!(worst <= 1, "{worst}");
            // and taken from a wider one: the grain is the only thing that may differ
            let s = Slab { grain: 0.0, ..s };
            let (one, all) = (s.render(&bd, k, off).unwrap(), Slab { x: s.x - 60.0, w: s.w + 130.0, ..s.clone() }.render(&bd, k, off).unwrap());
            let two = s.render_on(&bd, k, off, Some((&all, 72))).unwrap();
            assert!(one.data().iter().zip(two.data()).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
    }
    #[test]
    fn blur_keeps_flat_colour_and_total() {
        let mut v = vec![[0.5f32; 3]; 40 * 30];
        blur(&mut v, 40, 30, 6.0);
        assert!(v.iter().all(|p| (p[0] - 0.5).abs() < 1e-4));
        let mut v = vec![[0f32; 1]; 101 * 101];
        v[50 * 101 + 50] = [1.0];
        blur(&mut v, 101, 101, 5.0);
        let var: f32 = (0..101).map(|x| (0..101).map(|y| v[y * 101 + x][0]).sum::<f32>() * (x as f32 - 50.0).powi(2)).sum();
        assert!((var.sqrt() - 5.0).abs() < 0.3, "sigma {}", var.sqrt());
    }
}
