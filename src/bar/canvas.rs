//! What the panels are drawn on. Without a graphics chip it is just a picture. With one, text and shapes are still
//! drawn by the processor, but glass, blur, fading and scaling are only noted down, in order, and done by the chip
//! once the picture is complete.

use super::glass::{self, Backdrop, PAD, Slab};
use super::gpu::{Gpu, Pass, Tex};
use resvg::tiny_skia::Pixmap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

pub struct Canvas {
    /// drawn since the last step: lies on top of all of them
    pm: Pixmap,
    drawn: bool,
    chip: Option<Rc<Gpu>>,
    steps: Vec<Step>,
}
enum Step {
    /// drawn by the processor; the part of it that isn't empty
    Layer(Pixmap, [u32; 4]),
    Glass(Box<Slab>, (f32, f32), f32, Rc<Tex>, [f32; 4]),
    /// something finished earlier: left, top, width, height, opacity
    Picture(Rc<Tex>, [f32; 4], f32),
    /// see `Pass::dust`
    Dust(Rc<Tex>, (f32, f32), (f32, f32), f32, [f32; 3], f32),
    Group(Vec<Step>, (u32, u32), Look),
}
/// how a finished canvas is put on another one
#[derive(Clone, Copy)]
pub struct Look {
    pub at: (f32, f32),
    pub scale: f32,
    pub alpha: f32,
    /// in its own pixels
    pub clip: Option<[f32; 4]>,
    /// see `soften`
    pub blur: Option<[f32; 3]>,
}
impl Default for Look { fn default() -> Look { Look { at: (0.0, 0.0), scale: 1.0, alpha: 1.0, clip: None, blur: None } } }

impl Deref for Canvas { type Target = Pixmap; fn deref(&self) -> &Pixmap { &self.pm } }
impl DerefMut for Canvas { fn deref_mut(&mut self) -> &mut Pixmap { self.drawn = true; &mut self.pm } }

/// left, top, right, bottom of what isn't transparent within a part of the picture
fn painted(p: &Pixmap, [x0, y0, x1, y1]: [u32; 4]) -> Option<[u32; 4]> {
    let (w, x) = (p.width() as usize * 4, x0 as usize * 4..x1 as usize * 4);
    let row = |y: u32| &p.data()[y as usize * w..][x.clone()];
    let some = |y: &u32| row(*y).iter().fold(0, |a, b| a | b) != 0;
    let top = (y0..y1).find(some)?;
    let end = (top..y1).rev().find(some)? + 1;
    let (mut l, mut r) = (x1 - x0, 0);
    for y in top..end {
        let q = row(y);
        // only what could move the edges
        if let Some(i) = q[..l as usize * 4].chunks_exact(4).position(|p| p != [0; 4]) { l = i as u32; }
        if let Some(i) = q[r as usize * 4..].chunks_exact(4).rposition(|p| p != [0; 4]) { r += i as u32 + 1; }
    }
    Some([x0 + l, top, x0 + r.max(l + 1), end])
}

impl Canvas {
    pub fn new(w: u32, h: u32, chip: Option<Rc<Gpu>>) -> Option<Canvas> { Some(Canvas { pm: Pixmap::new(w, h)?, drawn: false, chip, steps: vec![] }) }
    /// an empty one that is drawn the same way
    pub fn other(&self, w: u32, h: u32) -> Option<Canvas> { Canvas::new(w, h, self.chip.clone()) }
    pub fn follow(&mut self, c: &Canvas) { self.chip = c.chip.clone(); }
    pub fn chip(&self) -> Option<&Rc<Gpu>> { self.chip.as_ref() }
    pub fn on_chip(&self) -> bool { self.chip.is_some() }

    pub fn wipe(&mut self) {
        self.steps.clear();
        if std::mem::take(&mut self.drawn) { self.pm.fill(resvg::tiny_skia::Color::TRANSPARENT); }
    }
    /// what was drawn so far becomes a step
    fn seal(&mut self) {
        if !std::mem::take(&mut self.drawn) { return; }
        let (w, h) = (self.pm.width(), self.pm.height());
        let Some(part) = painted(&self.pm, [0, 0, w, h]) else { return };
        if let Some(n) = Pixmap::new(w, h) { self.steps.push(Step::Layer(std::mem::replace(&mut self.pm, n), part)); }
    }
    /// `s` covers this rectangle. Where nothing is drawn yet it may as well lie below everything else
    fn push(&mut self, s: Step, [x, y, w, h]: [f32; 4]) {
        let to = |v: f32, m: u32| v.clamp(0.0, m as f32) as u32;
        let (pw, ph) = (self.pm.width(), self.pm.height());
        let r = [to(x.floor(), pw), to(y.floor(), ph), to((x + w).ceil(), pw), to((y + h).ceil(), ph)];
        if r[0] >= r[2] || r[1] >= r[3] { return; }
        if self.drawn && painted(&self.pm, r).is_some() { self.seal(); }
        self.steps.push(s);
    }
    /// glass with its corner at `at` (pixels); `back`: place of the backdrop in the glass's units. False: the caller has to draw it
    pub fn glass(&mut self, s: &Slab, b: &Backdrop, back: [f32; 4], at: (f32, f32), k: f32) -> bool {
        let Some(g) = &self.chip else { return false };
        let Some(t) = g.backdrop(b) else { return true };
        let m = if s.shadow > 0.0 { PAD * k } else { 1.0 };
        self.push(Step::Glass(Box::new(s.clone()), at, k, t, back), [at.0 - m, at.1 - m, s.w * k + 2.0 * m, s.h * k + 2.0 * m]);
        true
    }
    /// put a finished one on this one. Both have to be drawn the same way
    pub fn lay(&mut self, mut c: Canvas, l: Look) {
        if l.alpha <= 0.0 { return; }
        c.seal();
        let size = (c.pm.width(), c.pm.height());
        if !c.steps.is_empty() { self.push(Step::Group(c.steps, size, l), [l.at.0, l.at.1, size.0 as f32 * l.scale, size.1 as f32 * l.scale]); }
    }
    /// keep it to show it again and again. None: it is drawn by the processor
    pub fn texture(&mut self) -> Option<Rc<Tex>> {
        let g = self.chip.clone()?;
        self.seal();
        let t = g.canvas(self.pm.width(), self.pm.height(), false)?;
        run(&self.steps, &g.on(&t, true), (0.0, 0.0));
        self.steps.clear();
        Some(Rc::new(t))
    }
    pub fn picture(&mut self, t: &Rc<Tex>, r: [f32; 4], a: f32) { self.push(Step::Picture(t.clone(), r, a), r); }
    pub fn dust(&mut self, t: &Rc<Tex>, at: (f32, f32), size: (f32, f32), k: f32, look: [f32; 3], a: f32) {
        self.push(Step::Dust(t.clone(), at, size, k, look, a), [at.0, at.1 - look[0] * k, (size.0 + look[0]) * k, (size.1 + look[0]) * k]);
    }
    /// everything so far as one picture that can be blurred or faded
    fn whole(&mut self) -> Option<&mut Look> {
        self.seal();
        if self.steps.is_empty() { return None; }
        if !matches!(self.steps[..], [Step::Group(.., Look { alpha: 1.0, scale: 1.0, at: (0.0, 0.0), clip: None, .. })]) {
            let v = std::mem::take(&mut self.steps);
            self.steps.push(Step::Group(v, (self.pm.width(), self.pm.height()), Look::default()));
        }
        match self.steps.last_mut() { Some(Step::Group(_, _, l)) => Some(l), _ => None }
    }
    /// MultiEffect's blur over everything
    pub fn soften(&mut self, amount: f32, k: f32) {
        if self.chip.is_none() { return glass::morph_blur(self, amount, k); }
        let [w, s1, s2] = glass::morph_look(amount);
        if let Some(l) = self.whole() { l.blur = Some([w, s1 * k, s2 * k]); }
    }
    pub fn fade(&mut self, a: f32) {
        if a >= 1.0 { return; }
        if self.chip.is_none() { return self.data_mut().iter_mut().for_each(|v| *v = (*v as f32 * a.max(0.0)) as u8); }
        if let Some(l) = self.whole() { l.alpha = a.max(0.0); }
    }
    /// let the chip do its part
    pub fn show(mut self, p: &Pass) {
        self.seal();
        run(&self.steps, p, (0.0, 0.0));
    }
    /// as a picture for the processor
    pub fn finish(self) -> Option<Pixmap> {
        let Some(g) = self.chip.clone() else { return Some(self.pm) };
        let t = g.canvas(self.pm.width(), self.pm.height(), false)?;
        self.show(&g.on(&t, true));
        g.read(&t).filter(|_| !g.failed())
    }
}
/// a finished drawing that is shown again with something else behind its glass: what the processor drew stays on the chip
pub struct Film(Vec<Step>);
impl Film {
    pub fn new(mut c: Canvas) -> Option<Film> {
        fn send(v: &mut [Step], g: &Gpu) {
            for s in v {
                match s {
                    Step::Layer(q, r) => *s = Step::Picture(Rc::new(g.part(q, *r)), [r[0] as f32, r[1] as f32, (r[2] - r[0]) as f32, (r[3] - r[1]) as f32], 1.0),
                    Step::Group(v, ..) => send(v, g),
                    _ => {}
                }
            }
        }
        let g = c.chip.clone()?;
        c.seal();
        send(&mut c.steps, &g);
        Some(Film(c.steps))
    }
    /// all the glass of a panel has the same picture behind it
    pub fn behind(&mut self, t: &Rc<Tex>) {
        fn put(v: &mut [Step], t: &Rc<Tex>) {
            for s in v {
                match s { Step::Glass(_, _, _, o, _) => *o = t.clone(), Step::Group(v, ..) => put(v, t), _ => {} }
            }
        }
        put(&mut self.0, t);
    }
    pub fn show(&self, p: &Pass) { run(&self.0, p, (0.0, 0.0)); }
}
fn run(v: &[Step], p: &Pass, (dx, dy): (f32, f32)) {
    let g = p.gpu();
    for s in v {
        match s {
            Step::Layer(q, r) => {
                let (w, h) = ((r[2] - r[0]) as f32, (r[3] - r[1]) as f32);
                p.picture(&g.part(q, *r), [dx + r[0] as f32, dy + r[1] as f32, w, h], 1.0);
            }
            Step::Picture(t, [x, y, w, h], a) => p.picture(t, [x + dx, y + dy, *w, *h], *a),
            Step::Dust(t, at, size, k, look, a) => p.dust(t, (at.0 + dx, at.1 + dy), *size, *k, *look, *a),
            Step::Glass(s, at, k, t, back) => p.glass(s, (at.0 + dx, at.1 + dy), *k, (t, *back), 1.0),
            Step::Group(v, (w, h), l) => {
                let at = (l.at.0 + dx, l.at.1 + dy);
                let plain = l.scale == 1.0 && at.0.fract() == 0.0 && at.1.fract() == 0.0;
                if plain && l.alpha >= 1.0 && l.blur.is_none() && l.clip.is_none() { run(v, p, at); continue; }
                let Some(mut t) = g.canvas(*w, *h, false) else { continue };
                run(v, &g.on(&t, true), (0.0, 0.0));
                if let Some(b) = l.blur { match g.mixed(&t, b) { Some(q) => t = q, None => continue } }
                let (w, h) = (*w as f32, *h as f32);
                match l.clip {
                    Some([x, y, cw, ch]) => p.area(&t, [at.0 + x * l.scale, at.1 + y * l.scale, cw * l.scale, ch * l.scale], l.alpha, [0.0; 2], [0.0; 3], [x / w, y / h, cw / w, ch / h]),
                    None => p.picture(&t, [at.0, at.1, w * l.scale, h * l.scale], l.alpha),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::panel::{fill, rgba};
    use resvg::tiny_skia::Transform;
    #[test]
    fn painted_finds_the_edges() {
        let mut p = Pixmap::new(40, 30).unwrap();
        assert_eq!(painted(&p, [0, 0, 40, 30]), None);
        fill(&mut p, 5.0, 7.0, 10.0, 3.0, 0.0, rgba(1.0, 1.0, 1.0, 1.0), Transform::identity());
        fill(&mut p, 20.0, 9.0, 4.0, 11.0, 0.0, rgba(1.0, 1.0, 1.0, 1.0), Transform::identity());
        assert_eq!(painted(&p, [0, 0, 40, 30]), Some([5, 7, 24, 20]));
        assert_eq!(painted(&p, [0, 0, 19, 30]), Some([5, 7, 15, 10]));
        assert_eq!(painted(&p, [15, 0, 20, 30]), None);
    }
    #[test]
    fn a_film_is_shown_again_with_another_backdrop() {
        let Some(g) = Gpu::open(None).map(Rc::new) else { return eprintln!("no graphics chip here") };
        let back = |v: [f32; 3]| Backdrop { x: 0.0, y: 0.0, w: 60, h: 50, px: vec![v; 3000], k: 0.25, id: glass::fresh(), todo: None, ready: Default::default() };
        let (red, blue) = (back([0.8, 0.1, 0.1]), back([0.1, 0.1, 0.8]));
        let draw = |b: &Backdrop| {
            let mut c = Canvas::new(240, 200, Some(g.clone())).unwrap();
            let s = Slab { w: 80.0, h: 60.0, x: 20.0, y: 20.0, radius: 16.0, thickness: 22.0, strength: 0.7, tint: 0.2, rim: 0.3, grain: 0.0, shadow: 0.0, flat_inner: 0.0, ring: 0.9, dark: true, split: 1.3, dock: false };
            let mut o = c.other(240, 200).unwrap();
            assert!(o.glass(&s, b, b.place(), (20.0, 20.0), 1.0));
            fill(&mut o, 30.0, 30.0, 30.0, 20.0, 5.0, rgba(0.0, 1.0, 0.0, 1.0), Transform::identity());
            c.lay(o, Look { alpha: 0.9, ..Default::default() });
            c
        };
        let show = |f: &Film| { let t = g.canvas(240, 200, false).unwrap(); f.show(&g.on(&t, true)); g.read(&t).unwrap() };
        let mut f = Film::new(draw(&red)).unwrap();
        let first = show(&f);
        assert_eq!(first.data(), draw(&red).finish().unwrap().data());
        f.behind(&g.backdrop(&blue).unwrap());
        let second = show(&f);
        assert_eq!(second.data(), draw(&blue).finish().unwrap().data());
        assert_ne!(first.data(), second.data());
    }
    #[test]
    fn both_ways_look_the_same() {
        let Some(g) = Gpu::open(None).map(Rc::new) else { return eprintln!("no graphics chip here") };
        let bd = Backdrop { x: 0.0, y: 0.0, w: 60, h: 50, px: (0..3000).map(|i| [(i % 60) as f32 / 60.0, (i / 60) as f32 / 50.0, 0.4]).collect(), k: 0.25, id: glass::fresh(), todo: None, ready: Default::default() };
        let draw = |chip: Option<Rc<Gpu>>| {
            let t = Transform::identity();
            let mut c = Canvas::new(240, 200, chip).unwrap();
            let slab = |x: f32| Slab { w: 80.0, h: 60.0, x, y: 20.0, radius: 16.0, thickness: 22.0, strength: 0.7, tint: 0.2, rim: 0.3, grain: 0.0, shadow: 0.0, flat_inner: 0.0, ring: 0.9, dark: true, split: 1.3, dock: false };
            let put = |c: &mut Canvas, x: f32| if !c.glass(&slab(x), &bd, bd.place(), (x, 20.0), 1.0) {
                let p = slab(x).render(&bd, 1.0, (0.0, 0.0)).unwrap();
                super::super::cc::blit(c, &p, ((x - PAD) as i32, (20.0 - PAD) as i32), 1.0);
            };
            put(&mut c, 20.0);
            fill(&mut c, 30.0, 30.0, 30.0, 20.0, 5.0, rgba(1.0, 0.0, 0.0, 0.8), t);
            // beside what is drawn: goes under it. Over it: stays above
            put(&mut c, 130.0);
            put(&mut c, 50.0);
            assert_eq!(c.steps.len(), if c.on_chip() { 4 } else { 0 });
            let mut o = c.other(60, 40).unwrap();
            fill(&mut o, 5.0, 5.0, 50.0, 30.0, 8.0, rgba(0.0, 1.0, 0.0, 1.0), t);
            if o.on_chip() { c.lay(o, Look { at: (40.0, 120.0), alpha: 0.5, ..Default::default() }); } else { super::super::cc::blit(&mut c, &o, (40, 120), 0.5); }
            c.soften(0.3, 1.0);
            c.fade(0.7);
            c.finish().unwrap()
        };
        let (a, b) = (draw(None), draw(Some(g)));
        let d: Vec<u8> = a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b)).collect();
        let mean = d.iter().map(|v| *v as f32).sum::<f32>() / d.len() as f32;
        assert!(mean < 0.6 && *d.iter().max().unwrap() < 14, "mean {mean} max {}", d.iter().max().unwrap());
    }
}
