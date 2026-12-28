//! The Alt+Tab window switcher: port of `switcherWin` in MacBar.qml.

use super::canvas::Canvas;
use super::apps::{self, App};
use super::cc::about;
use super::find::Win;
use super::glass::{Backdrop, Slab};
use super::model::{Model, Pic, Settings};
use super::morph::Morph;
use super::osd;
use super::panel::{Curve, Ease, Pal, fill, framed, menu_border, palette, rgba};
use super::sources::Behind;
use super::spot::picture;
use super::text::Fonts;
use resvg::tiny_skia::Transform;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

const PAD: f32 = 14.0;
const TOP: f32 = 9.0;
/// room around the panel for its shadow and border
const ROOM: f32 = 14.0;

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    key: String,
    pub name: String,
    icon: String,
    pub win: Win,
}
pub struct Switch {
    pub list: Vec<Entry>,
    pub sel: usize,
    screen: (f32, f32),
    pub opening: bool,
    vis: Ease,
    scale: Ease,
    soft: Ease,
    sel_x: Ease,
    name_x: Option<Ease>,
    name: Morph,
    pub white: bool,
    border: [f32; 3],
    pub backdrop: Option<Backdrop>,
    /// last pointer position: the panel appearing under a resting pointer selects nothing
    at: Option<(f32, f32)>,
}

const LOGO: &str = "macshell-logo";
/// one entry per application, the most recently used first
pub fn entries(wins: &[Win], l: &[App]) -> Vec<Entry> {
    let mut v: Vec<Entry> = vec![];
    for w in wins.iter().filter(|w| !w.class.is_empty()) {
        // MacShell's own windows all share one class
        let (key, name, icon) = if w.class == "org.quickshell" {
            let known = |id: &str, name: &str| { let a = apps::lookup(l, id); (id.to_owned(), a.map_or(name.into(), |a| a.name.clone()), a.map_or(LOGO.into(), |a| a.icon.clone())) };
            match w.title.as_str() {
                "Clock" => known("macshell-clock", "Clock"),
                "App Store" => known("macshell-appstore", "App Store"),
                "macshell Settings" => ("systemsettings".into(), "System Settings".into(), "preferences-system".into()),
                _ => ("macshell".into(), "MacShell".into(), LOGO.into()),
            }
        } else {
            let a = apps::lookup(l, &w.class);
            (w.class.to_lowercase(), a.map_or_else(|| w.class.clone(), |a| a.name.clone()), a.map_or_else(|| w.class.to_lowercase(), |a| a.icon.clone()))
        };
        if v.iter().all(|e| e.key != key) { v.push(Entry { key, name, icon, win: w.clone() }); }
    }
    v
}
fn icon(name: &str) -> Option<Pic> {
    if name != LOGO { return apps::icon(name); }
    static L: OnceLock<Option<Pic>> = OnceLock::new();
    L.get_or_init(|| {
        let d = std::fs::read(super::model::config_dir().join("quickshell/MacShell/assets/macshell-logo.png")).ok()?;
        Some(Pic(Arc::new(super::tray::picture(d, 96, false)?)))
    }).clone()
}

impl Switch {
    pub fn new(list: Vec<Entry>, step: i64, screen: (f32, f32)) -> Switch {
        let s = Ease::still(0.0);
        let mut w = Switch { sel: 0, list, screen, opening: true, vis: s, scale: Ease::still(0.92), soft: Ease::still(1.0), sel_x: s, name_x: None, name: Morph::default(), white: true, border: [0.541, 0.604, 0.710], backdrop: None, at: None };
        w.step(step);
        w.sel_x = Ease::still(w.sel_x.goal());
        w
    }
    pub fn names(&self) -> Vec<String> {
        self.list.iter().map(|e| e.icon.clone()).filter(|i| i != LOGO).collect()
    }
    fn cell(&self) -> f32 {
        ((self.screen.0 - 160.0) / self.list.len().max(1) as f32).min(92.0)
    }
    /// the panel on screen
    pub fn rect(&self) -> [f32; 4] {
        let c = self.cell();
        let (w, h) = (self.list.len() as f32 * c + PAD * 2.0, TOP + (c * 0.8).round() + 25.0);
        [((self.screen.0 - w) / 2.0).round(), (self.screen.1 * 0.42 - h / 2.0).round(), w, h]
    }
    /// whole pixels its surface covers
    pub fn bounds(&self) -> [i32; 4] {
        let [x, y, w, h] = self.rect();
        [(x - ROOM) as i32, (y - ROOM) as i32, (w + 2.0 * ROOM).ceil() as i32, (h + 2.0 * ROOM).ceil() as i32]
    }
    pub fn behind_rect(&self) -> [i32; 4] {
        let [x, y, w, h] = self.bounds();
        [x - 60, y - 60, w + 120, h + 120]
    }
    pub fn step(&mut self, d: i64) {
        let n = self.list.len() as i64;
        if n > 0 { self.select((self.sel as i64 + d).rem_euclid(n) as usize); }
    }
    fn select(&mut self, i: usize) {
        self.sel = i;
        self.sel_x.go(Instant::now(), i as f32 * self.cell(), 320.0, Curve::OutQuint);
    }
    pub fn start(&mut self, b: Behind, set: &Settings, liquid: bool) {
        let now = Instant::now();
        self.white = if set.auto_contrast { super::sources::pick_tone(0, b.tone.0, b.tone.1, set.dark) == -1 } else { set.dark };
        self.border = super::panel::edge_colour(b.accent, set.dark);
        let blur = if set.switcher == "frosted" { 30.0 } else { 15.0 };
        self.backdrop = b.shot.filter(|_| liquid).map(|mut s| { s.soften((blur * 1.4 / 64.0f32).min(1.0)); s });
        self.vis.go(now, 1.0, 220.0, Curve::OutCubic);
        self.scale.go(now, 1.0, 420.0, Curve::OutQuint);
        self.soft.go(now, 0.0, 300.0, Curve::OutCubic);
    }
    pub fn close(&mut self) {
        let now = Instant::now();
        self.opening = false;
        self.vis.go(now, 0.0, 160.0, Curve::OutCubic);
        self.scale.go(now, 0.92, 200.0, Curve::OutQuint);
        self.soft.go(now, 1.0, 160.0, Curve::OutCubic);
    }
    pub fn settle(&mut self) {
        for e in [&mut self.vis, &mut self.scale, &mut self.soft, &mut self.sel_x] { *e = Ease::still(e.goal()); }
    }
    pub fn gone(&self, now: Instant) -> bool {
        !self.opening && self.vis.done(now)
    }
    pub fn moving(&self, now: Instant) -> bool {
        [Some(&self.vis), Some(&self.scale), Some(&self.soft), Some(&self.sel_x), self.name_x.as_ref()].into_iter().flatten().any(|e| !e.done(now)) || self.name.moving(now)
    }
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let [px, py, _, h] = self.rect();
        let i = (x - px - PAD) / self.cell();
        (i >= 0.0 && (i as usize) < self.list.len() && y >= py + TOP && y < py + h - 25.0).then_some(i as usize)
    }
    /// true = another one is selected
    pub fn motion(&mut self, x: f32, y: f32) -> bool {
        let old = self.at.replace((x, y));
        if old.is_none_or(|o| (o.0 - x).abs() + (o.1 - y).abs() < 1.0) { return false; }
        let Some(i) = self.hit(x, y).filter(|i| *i != self.sel) else { return false };
        self.select(i);
        true
    }

    /// `out`: screen → buffer
    pub fn draw(&mut self, pm: &mut Canvas, m: &Model, f: &Fonts, out: Transform, now: Instant) {
        let set = &m.set;
        let pal: Pal = palette(set, if set.switcher == "opaque" { set.dark } else { self.white });
        let r = self.rect();
        let [x, y, w, h] = r;
        let k = self.scale.at(now);
        let t = about(out, r, k).pre_translate(x, y);
        let c = self.cell();
        if set.switcher == "opaque" {
            let (bg, line) = if set.dark { (rgba(0.137, 0.137, 0.145, 1.0), rgba(1.0, 1.0, 1.0, 0.12)) } else { (rgba(0.949, 0.949, 0.961, 1.0), rgba(0.0, 0.0, 0.0, 0.10)) };
            for i in 0..8 {
                let d = i as f32 * 1.4;
                fill(pm, -d, 3.0 - d, w + 2.0 * d, h + 2.0 * d, 26.0 + d, rgba(0.0, 0.0, 0.0, 0.035), t);
            }
            framed(pm, [0.0, 0.0, w, h], 26.0, bg, line, t);
        } else {
            let frost = set.switcher == "frosted";
            let tint = if frost { set.glass_opacity.max(0.5) } else { set.glass_opacity };
            match &self.backdrop {
                Some(b) => {
                    let g = Slab { w, h, x, y, radius: 26.0, thickness: if frost { 6.0 } else { 20.0 }, strength: if frost { 0.0 } else { 0.75 * set.glass_liquid }, tint, rim: if frost { 0.15 } else { set.glass_rim }, grain: set.glass_grain, shadow: 1.0, flat_inner: 0.0, ring: 1.4, dark: set.dark, split: 1.3, dock: false };
                    osd::slab(pm, &g, b, t);
                }
                None => osd::plain(pm, [0.0, 0.0, w, h], 26.0, tint, set.dark, t),
            }
            menu_border(pm, w, h, 26.0, self.border, set.dark, 1.0, t);
        }
        let ch = (c * 0.8).round();
        let (sf, sb) = if set.dark { (rgba(1.0, 1.0, 1.0, 0.20), rgba(1.0, 1.0, 1.0, 0.12)) } else { (rgba(0.0, 0.0, 0.0, 0.11), rgba(0.0, 0.0, 0.0, 0.06)) };
        let sx = PAD + self.sel_x.at(now);
        framed(pm, [sx, TOP, c, ch], 17.0, sf, sb, t);
        let ico = (c * 0.7).round();
        for (i, e) in self.list.iter().enumerate() {
            if let Some(p) = icon(&e.icon) { picture(pm, &p, PAD + i as f32 * c + (c - ico) / 2.0, TOP + (ch - ico) / 2.0, ico, t); }
        }
        if let Some(e) = self.list.get(self.sel) {
            // the name stays inside the panel
            let half = f.fit(&e.name, 13.0, false, 260.0).width / 2.0;
            let mid = PAD + (self.sel as f32 + 0.5) * c;
            let mid = if w > 2.0 * half + 20.0 { mid.clamp(10.0 + half, w - 10.0 - half) } else { w / 2.0 };
            let x = self.name_x.get_or_insert(Ease::still(mid));
            x.go(now, mid, 320.0, Curve::OutQuint);
            let x = x.at(now);
            self.name.draw(pm, f, &e.name, (13.0, false), (x - 130.0, TOP + ch + 3.0, 260.0, 0.5), pal.fg, t, now, (320.0, 48.0));
        }
        let s = self.soft.at(now);
        if s > 0.01 { pm.soften(s * 0.8, out.sx * 32.0 / 48.0); }
        pm.fade(self.vis.at(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_become_applications() {
        let w = |c: &str, t: &str| Win { class: c.into(), title: t.into(), addr: format!("{c}{t}"), ws: 1 };
        let l = [App { id: "kitty".into(), name: "Kitty".into(), icon: "kitty".into(), ..Default::default() }];
        let v = entries(&[w("kitty", "a"), w("org.quickshell", "Clock"), w("Foo", ""), w("kitty", "b"), w("", "x"), w("org.quickshell", "macshell Settings")], &l);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Kitty", "Clock", "Foo", "System Settings"]);
        assert_eq!(v[0].win.title, "a");
        let mut s = Switch::new(v, 1, (1600.0, 900.0));
        assert_eq!(s.sel, 1);
        s.step(-2);
        assert_eq!(s.sel, 3);
        let [x, y, w, h] = s.rect();
        assert_eq!((w, h), (4.0 * 92.0 + 28.0, 9.0 + 74.0 + 25.0));
        // a resting pointer changes nothing, a moving one does
        assert!(!s.motion(x + 20.0, y + 20.0) && !s.motion(x + 20.0, y + 20.0) && s.motion(x + 24.0, y + 20.0));
        assert_eq!((s.sel, s.hit(x + 3.0, y + 20.0), s.hit(x + 20.0, y - 2.0)), (0, None, None));
        assert!(Switch::new(vec![], 1, (1600.0, 900.0)).list.is_empty());
    }
}
