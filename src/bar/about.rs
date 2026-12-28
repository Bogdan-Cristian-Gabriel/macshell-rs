//! "About This Linux" (port of AboutApp.qml). The facts come from MacShell's own assets/about-info.sh.

use super::clockwin::lights;
use super::lang::tr;
use super::model::{Settings, config_dir};
use super::panel::{border, fill, framed, rgba};
use super::panes::tall;
use super::prefs::{Out, say};
use super::cc::within;
use super::spot;
use super::text::Fonts;
use resvg::tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use std::collections::HashMap;

pub const W: f32 = 300.0;

#[derive(Default, Debug, PartialEq)]
pub struct Facts { v: HashMap<String, String>, logo: Option<Pixmap> }
impl Facts {
    /// takes a moment: not in the main thread. `px`: size of the logo
    pub fn read(px: u32) -> Facts {
        let o = std::process::Command::new("sh").arg(config_dir().join("quickshell/MacShell/assets/about-info.sh")).output();
        let v: HashMap<String, String> = String::from_utf8_lossy(&o.map(|o| o.stdout).unwrap_or_default()).lines().filter_map(|l| l.split_once('=')).filter(|l| !l.0.is_empty()).map(|(k, v)| (k.into(), v.into())).collect();
        let get = |k: &str| v.get(k).cloned().unwrap_or_default();
        let names = [get("userlogo"), get("logo"), format!("{}-logo", get("osid")), get("osid"), "distributor-logo".into(), "start-here".into()];
        let logo = names.iter().filter(|n| !n.is_empty() && *n != "-logo").find_map(|n| super::apps::picture(n, px));
        Facts { v, logo }
    }
    fn get(&self, k: &str) -> &str { self.v.get(k).map_or("", String::as_str) }
    /// label, value, small line below
    fn rows(&self) -> Vec<(String, String, &str)> {
        if self.get("cpu").is_empty() { return vec![]; }
        let os = if self.get("osname").is_empty() { "Linux" } else { self.get("osname") };
        vec![(tr("Processor"), self.get("cpu").into(), self.get("cpusub")), (tr("Graphics"), self.get("gpu").replace('|', "\n"), ""), (tr("Memory"), self.get("mem").into(), ""), (tr("Storage"), self.get("disk").into(), self.get("disksub")), (tr("Kernel"), self.get("kernel").into(), ""), (os.into(), self.get("osver").into(), "")]
    }
}
fn wrap(f: &Fonts, t: &str, px: f32, bold: bool, w: f32) -> Vec<String> {
    let mut all = vec![];
    for part in t.split('\n') {
        let mut l = String::new();
        for word in part.split(' ') {
            let next = if l.is_empty() { word.to_owned() } else { format!("{l} {word}") };
            if !l.is_empty() && f.line(&next, px, bold, 0.0).width > w { all.push(std::mem::replace(&mut l, word.into())); } else { l = next; }
        }
        all.push(l);
    }
    all
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit { Close, Lights, More, Site, Strip }
#[derive(Default)]
pub struct About { pub active: bool, pub height: f32, hits: Vec<([f32; 4], Hit)>, over: Option<Hit>, down: Option<(Hit, f32, f32, bool)>, pub out: Vec<Out> }
impl About {
    fn at(&self, x: f32, y: f32) -> Option<Hit> { self.hits.iter().rev().find(|h| within(h.0, x, y)).map(|h| h.1) }
    pub fn cursor(&self) -> &'static str { if matches!(self.over, Some(Hit::More | Hit::Site)) { "hand" } else { "arrow" } }
    pub fn motion(&mut self, x: f32, y: f32) -> bool {
        if let Some((Hit::Strip, px, py, moved)) = &mut self.down { if !*moved && (x - *px).hypot(y - *py) > 8.0 { *moved = true; self.out.push(Out::Move); } }
        let o = self.at(x, y);
        std::mem::replace(&mut self.over, o) != o
    }
    pub fn leave(&mut self) -> bool { self.over.take().is_some() }
    pub fn press(&mut self, x: f32, y: f32) { self.over = self.at(x, y); self.down = self.over.map(|h| (h, x, y, false)); }
    pub fn release(&mut self, x: f32, y: f32, facts: Option<&Facts>, set: &Settings) {
        let Some((h, ..)) = self.down.take().filter(|d| Some(d.0) == self.at(x, y)) else { return };
        match h {
            Hit::Close => self.out.push(Out::Close),
            Hit::More => super::control::sh(&format!("{} -e sh -c 'fastfetch || neofetch; echo; read -p \"Press Enter\" _'", set.terminal)),
            Hit::Site => super::list::spawn(vec!["xdg-open".into(), facts.map(|f| f.get("home")).filter(|h| !h.is_empty()).unwrap_or("https://www.kernel.org").into()]),
            _ => {}
        }
    }
    /// `h`: how high the window is
    pub fn draw(&mut self, pm: &mut Pixmap, facts: Option<&Facts>, f: &Fonts, dark: bool, h: f32, t: Transform) {
        self.hits.clear();
        let none = Facts::default();
        let i = facts.unwrap_or(&none);
        let g = |d: f32, l: f32| if dark { rgba(1.0, 1.0, 1.0, d) } else { rgba(0.0, 0.0, 0.0, l) };
        let text = if dark { Color::from_rgba8(0xF5, 0xF5, 0xF7, 255) } else { Color::from_rgba8(0x1D, 0x1D, 0x1F, 255) };
        let (text2, text3) = (g(0.55, 0.5), g(0.38, 0.42));
        framed(pm, [0.0, 0.0, W, h], 18.0, if dark { rgba(0.17, 0.17, 0.18, 0.97) } else { rgba(0.88, 0.87, 0.86, 0.97) }, rgba(1.0, 1.0, 1.0, 0.5), t);
        border(pm, 1.0, 1.0, W - 2.0, h - 2.0, 17.0, 1.0, rgba(1.0, 1.0, 1.0, if dark { 0.14 } else { 0.65 }), t);
        self.hits.extend([([0.0, 0.0, W, h], Hit::Strip), ([15.0, 12.0, 58.0, 14.0], Hit::Lights), ([15.0, 12.0, 22.0, 14.0], Hit::Close)]);
        lights(pm, (15.0, 12.0), [true, false, false], self.active, matches!(self.over, Some(Hit::Close | Hit::Lights)), 1.2, g(0.2, 0.15), dark, t);
        match &i.logo {
            Some(p) => {
                let k = 112.0 / p.width().max(p.height()) as f32;
                let (x, y) = (t.tx + (150.0 - p.width() as f32 * k / 2.0) * t.sx, t.ty + (99.0 - p.height() as f32 * k / 2.0) * t.sy);
                let z = k * t.sx;
                // made for this size: only copied
                let q = if (z - 1.0).abs() < 0.01 { Transform::from_translate(x.round(), y.round()) } else { Transform::from_translate(x, y).pre_scale(z, z) };
                pm.draw_pixmap(0, 0, p.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() }, q, None);
            }
            None => {
                border(pm, 96.0, 60.0, 108.0, 78.0, 9.0, 4.0, text2, t);
                say(pm, f, ">_", 30.0, true, [96.0, 60.0, 108.0, 78.0], 1, text2, t);
            }
        }
        let mut y = 40.0 + 118.0 + 20.0;
        let b = tall(f, 24.0, true, 1);
        super::clockwin::bold(pm, f, "MacShell", 24.0, [20.0, y, 260.0, b], text, t);
        y += b;
        let mut one = |s: &str, px: f32, bold: bool, c: Color, y: &mut f32, t: Transform| { let h = tall(f, px, bold, 1); say(pm, f, s, px, bold, [20.0, *y, 260.0, h], 1, c, t); *y += h; };
        y += 3.0;
        one(i.get("sub"), 12.0, false, text3, &mut y, t);
        y += 22.0;
        for (n, (k, v, s)) in i.rows().into_iter().enumerate() {
            if n > 0 { y += 5.0; }
            let mut left = y;
            for l in wrap(f, &k, 12.0, true, 96.0) { let l = f.line(&l, 12.0, true, 0.0); let h = l.height.ceil(); spot::text(pm, f, &l, 116.0 - l.width, left, h, text, t); left += h; }
            let mut right = y;
            for (s, px, c) in [(v.as_str(), 12.0, text), (s, 11.0, text2)].into_iter().filter(|s| s.1 == 12.0 || !s.0.is_empty()) {
                for l in wrap(f, s, px, false, 156.0) { let l = f.line(&l, px, false, 0.0); let h = l.height.ceil(); spot::text(pm, f, &l, 124.0, right, h, c, t); right += h; }
            }
            y = left.max(right);
        }
        y += 18.0;
        let l = f.line(&tr("More Info…"), 12.0, false, 0.0);
        let b = [150.0 - (l.width + 30.0) / 2.0, y, l.width + 30.0, 24.0];
        let down = matches!(self.down, Some((Hit::More, ..)));
        framed(pm, b, 7.0, match (dark, down) { (true, false) => rgba(1.0, 1.0, 1.0, 0.12), (true, true) => rgba(1.0, 1.0, 1.0, 0.2), (false, false) => rgba(1.0, 1.0, 1.0, 0.75), _ => rgba(1.0, 1.0, 1.0, 0.5) }, g(0.16, 0.18), t);
        spot::text(pm, f, &l, b[0] + 15.0, y, 24.0, text, t);
        self.hits.push((b, Hit::More));
        y += 24.0 + 20.0;
        let l = f.line(&format!("{} {}", if i.get("osname").is_empty() { "Linux" } else { i.get("osname") }, tr("Website")), 11.0, false, 0.0);
        let h = l.height.ceil();
        let x = 150.0 - l.width / 2.0;
        spot::text(pm, f, &l, x, y, h, text2, t);
        fill(pm, x, (y + l.ascent + 1.0).round(), l.width, 1.0, 0.0, text2, t);
        self.hits.push(([x, y, l.width, h], Hit::Site));
        y += h + 10.0;
        for s in ["Linux® is a registered trademark of Linus Torvalds.", "MacShell 0.4.3"] {
            for s in wrap(f, s, 10.0, false, 260.0) {
                let l = f.line(&s, 10.0, false, 0.0);
                let h = (l.height * 1.1).ceil();
                spot::text(pm, f, &l, 150.0 - l.width / 2.0, y, h, text3, t);
                y += h;
            }
        }
        self.height = (y - 40.0).ceil() + 66.0;
    }
}
