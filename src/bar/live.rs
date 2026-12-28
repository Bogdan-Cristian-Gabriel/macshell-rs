//! Real-time glass of the panels (popovers, Control Center, Spotlight, window switcher, popups, volume): a port of `backdropComp`
//! in MacBar.qml. The picture taken when a panel opens stays as the desktop; where windows were in it, the wallpaper shows, and
//! the windows themselves are laid over it live. The panel is never in the picture, so the glass doesn't see itself.
//! Only the graphics chip does this; drawn by the processor the glass keeps the first picture.

use super::dock::{Client, Dock};
use super::glass::{self, Backdrop};
use super::gpu::{Gpu, Prog, Tex};
use super::watch::What;
use resvg::tiny_skia::Pixmap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// border and shadow edge of a window: in the first picture, but not in a window's own
const EDGE: f32 = 3.0;
/// how often the windows behind any glass are pictured at most. A little under the 16.7 ms between two
/// pictures on a 60 Hz screen: with exactly that, one is missed now and then. What is drawn waits for the screen anyway
pub const EVERY: Duration = Duration::from_millis(12);
const TONE: Duration = Duration::from_millis(700);

pub struct Live {
    /// screen it is on and the part of it, logical pixels
    pub screen: String,
    at: [f32; 4],
    /// what was no window in the first picture
    base: Arc<Pixmap>,
    holed: bool,
    seen: Option<u64>,
    /// a window without a picture is waited for since then
    late: Option<Instant>,
    /// what the glass shows, not yet blurred, until its brightness has been measured
    raw: Option<Tex>,
    asked: Instant,
}

/// left, top, right, bottom of a window on its screen
fn place(d: &Dock, screen: &str, c: &Client) -> Option<[f32; 4]> {
    let m = d.desk.mon(screen)?;
    let (x, y) = (c.at[0] - m.at.0, c.at[1] - m.at.1);
    Some([x, y, x + c.at[2], y + c.at[3]])
}
/// the part two rectangles share
fn shared(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[2] - r[0] >= 1.0 && r[3] - r[1] >= 1.0).then_some(r)
}

fn behind<'a>(d: &'a Dock, screen: &'a str, at: [f32; 4]) -> impl Iterator<Item = (&'a Client, [f32; 4])> + 'a {
    d.desk.visible(screen).into_iter().filter_map(move |c| {
        let r = place(d, screen, c)?;
        let s = shared(r, at)?;
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        Some((c, [(s[0] - r[0]) / w, (s[1] - r[1]) / h, (s[2] - r[0]) / w, (s[3] - r[1]) / h]))
    })
}

impl Live {
    /// `b`: the picture as it was taken, before it is blurred
    pub fn new(b: &Backdrop, screen: &str, d: &Dock) -> Option<Live> {
        let mut base = Pixmap::new(b.w as u32, b.h as u32)?;
        for (o, p) in base.data_mut().chunks_exact_mut(4).zip(&b.px) {
            o.copy_from_slice(&[(p[0] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[2] * 255.0 + 0.5) as u8, 255]);
        }
        let at = [b.x, b.y, b.x + b.w as f32, b.y + b.h as f32];
        let mut holed = false;
        for c in d.desk.visible(screen) {
            let Some(r) = place(d, screen, c).and_then(|r| shared([r[0] - EDGE, r[1] - EDGE, r[2] + EDGE, r[3] + EDGE], at)) else { continue };
            holed = true;
            let [x0, y0, x1, y1] = [r[0] - at[0], r[1] - at[1], r[2] - at[0], r[3] - at[1]].map(|v| v.round() as usize);
            for y in y0..y1.min(b.h) { base.data_mut()[(y * b.w + x0) * 4..(y * b.w + x1.min(b.w)) * 4].fill(0); }
        }
        Some(Live { screen: screen.into(), at, base: Arc::new(base), holed, seen: None, late: None, raw: None, asked: Instant::now() })
    }
    /// windows behind the panel and the part of each that is needed, in its own fractions
    pub fn wants<'a>(&'a self, d: &'a Dock) -> impl Iterator<Item = (&'a Client, [f32; 4])> + 'a {
        behind(d, &self.screen, self.at)
    }

    /// the workspace behind the panel, if it is an ordinary one, and the part of the screen that is needed
    pub fn space<'a>(&self, d: &'a Dock, size: (f32, f32)) -> Option<(&'a str, [f32; 4])> {
        let m = d.desk.mon(&self.screen).filter(|m| m.special == 0)?;
        let s = shared(self.at, [0.0, 0.0, size.0, size.1])?;
        Some((&m.ws_name, [s[0] / size.0, s[1] / size.1, s[2] / size.0, s[3] / size.1]))
    }

    pub fn next(&self) -> Option<Instant> { self.raw.as_ref().map(|_| self.asked + TONE) }
    /// brightness and spread, for the colour of the text; as often as the original looks
    pub fn tone(&mut self, g: &Gpu, size: (f32, f32), now: Instant) -> Option<(f64, f64)> {
        if now.duration_since(self.asked) < TONE { return None; }
        let raw = self.raw.take()?;
        self.asked = now;
        let (w, h) = (64u32, 64u32);
        // not what lies beyond the edge of the screen
        let [x, y, bw, bh] = [self.at[0], self.at[1], self.at[2] - self.at[0], self.at[3] - self.at[1]];
        let s = shared(self.at, [0.0, 0.0, size.0, size.1])?;
        let t = g.canvas(w, h, false)?;
        g.on(&t, true).area(&raw, [0.0, 0.0, w as f32, h as f32], 1.0, [0.0; 2], [0.0; 3], [(s[0] - x) / bw, (s[1] - y) / bh, (s[2] - s[0]) / bw, (s[3] - s[1]) / bh]);
        let p = g.read(&t)?;
        let (mut a, mut q) = (0.0f64, 0.0f64);
        for v in p.data().chunks_exact(4) { let l = (0.299 * v[0] as f64 + 0.587 * v[1] as f64 + 0.114 * v[2] as f64) / 255.0; (a, q) = (a + l, q + l * l); }
        let n = (w * h) as f64;
        Some((a / n, (q / n - (a / n).powi(2)).max(0.0).sqrt()))
    }
    /// `under`: widgets on the desktop and their places. Something behind the glass has changed: a new picture for it. True: draw the panel again
    pub fn refresh(&mut self, g: &Gpu, d: &Dock, size: (f32, f32), under: &[(Rc<Tex>, [f32; 4])], back: &mut Backdrop, now: Instant) -> Option<bool> {
        let blur = back.todo?;
        let screen = self.screen.clone();
        let (wins, parts): (Vec<&Client>, Vec<[f32; 4]>) = behind(d, &screen, self.at).unzip();
        // with a moving wallpaper nothing of the first picture is right any more
        let film = d.film.contains(&self.screen);
        // right after another panel the picture can still be of the part behind that one
        let whole = |p: &[f32; 4], r: &[f32; 4]| p[0] <= r[0] + 0.01 && p[1] <= r[1] + 0.01 && p[0] + p[2] >= r[2] - 0.01 && p[1] + p[3] >= r[3] - 0.01;
        // while windows move: all of them at once
        let space = self.space(d, size).and_then(|(id, r)| d.picture(id, What::SpacePane).filter(|p| whole(&p.0, &r)));
        if wins.is_empty() && !self.holed && !film && space.is_none() && self.seen.is_none() { return Some(false); }
        let pics: Vec<_> = wins.iter().map(|c| d.picture(&c.id, What::Pane)).collect();
        if space.is_none() && pics.iter().zip(&parts).any(|(p, r)| p.as_ref().is_none_or(|p| !whole(&p.0, r))) {
            if now.duration_since(*self.late.get_or_insert(now)) < Duration::from_millis(1000) { return Some(false); }
        } else { self.late = None; }
        let wall = d.walls.get(&self.screen);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (wall.map(|w| Arc::as_ptr(w) as usize), d.frame).hash(&mut h);
        space.as_ref().map(|s| s.2).hash(&mut h);
        if space.is_none() { for (c, p) in wins.iter().zip(&pics) { (&c.id, c.at.map(f32::to_bits), p.map(|p| p.2)).hash(&mut h); } }
        if self.holed || film { for u in under { (Rc::as_ptr(&u.0) as usize, u.1.map(f32::to_bits)).hash(&mut h); } }
        let sign = Some(h.finish());
        if self.seen == sign { return Some(false); }
        let (w, h) = (back.w as f32, back.h as f32);
        let raw = g.canvas(back.w as u32, back.h as u32, true)?;
        let p = g.on(&raw, true);
        if let Some(q) = wall {
            p.draw(Prog::Copy, [0.0, 0.0, w, h], 1.0, &[[self.at[0] / size.0, self.at[1] / size.1, w / size.0, h / size.1]], [Some(&g.keep(q)), None], false);
        }
        if self.holed || film { for (t, r) in under { p.picture(t, [r[0] - self.at[0], r[1] - self.at[1], r[2], r[3]], 1.0); } }
        if !film { p.picture(&g.keep(&self.base), [0.0, 0.0, w, h], 1.0); }
        if let Some((part, t, _)) = &space { p.picture(t, [part[0] * size.0 - self.at[0], part[1] * size.1 - self.at[1], part[2] * size.0, part[3] * size.1], 1.0); }
        for (c, pic) in wins.iter().zip(&pics).filter(|_| space.is_none()) {
            let (Some((part, t, ..)), Some(r)) = (pic, place(d, &self.screen, c)) else { continue };
            let (cw, ch) = (r[2] - r[0], r[3] - r[1]);
            p.picture(t, [r[0] - self.at[0] + part[0] * cw, r[1] - self.at[1] + part[1] * ch, part[2] * cw, part[3] * ch], 1.0);
        }
        let old = std::mem::replace(&mut back.id, glass::fresh());
        g.swap(old, back.id, g.mixed(&raw, blur)?);
        (self.seen, self.raw) = (sign, Some(raw));
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::dock::Desk;
    #[test]
    fn only_what_is_behind_is_wanted() {
        let mons = serde_json::json!([{"id": 0, "name": "A", "x": 100, "y": 0, "activeWorkspace": {"id": 1, "name": "1"}, "specialWorkspace": {"id": 0}}]);
        let win = |id: &str, x: i32, ws: i32, floating: bool| serde_json::json!({"stableId": id, "mapped": true, "monitor": 0, "at": [x, 0], "size": [200, 100], "workspace": {"id": ws, "name": "1"}, "floating": floating, "focusHistoryID": 1});
        let clients = serde_json::json!([win("1", 100, 1, true), win("2", 300, 1, false), win("3", 100, 2, false), win("4", 900, 1, false)]);
        let mut d = Dock::new(serde_json::from_str::<serde_json::Value>("{}").map(|v| super::super::dock::Set::read(&v)).unwrap(), vec![]);
        d.desk = Desk::read(&mons, &clients);
        // 100..300 on the screen: the right half of the first window, the left half of the second
        let l: Vec<_> = behind(&d, "A", [100.0, 50.0, 300.0, 150.0]).map(|(c, r)| (c.id.clone(), r)).collect();
        // the floating one lies on top
        assert_eq!(l, [("2".to_string(), [0.0, 0.5, 0.5, 1.0]), ("1".to_string(), [0.5, 0.5, 1.0, 1.0])]);
        // the same places in the first picture are left empty, the rest stays
        let b = Backdrop { x: 100.0, y: 50.0, w: 500, h: 100, px: vec![[1.0; 3]; 50_000], k: 1.0, id: 1, todo: None, ready: Default::default() };
        let l = Live::new(&b, "A", &d).unwrap();
        let at = |x: usize, y: usize| l.base.data()[(y * 500 + x) * 4 + 3];
        assert!(l.holed);
        assert_eq!((at(10, 10), at(10, 60), at(350, 10)), (0, 255, 255));
    }
}
