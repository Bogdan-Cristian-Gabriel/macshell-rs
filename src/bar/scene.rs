//! Layout, drawing and hit testing of the bar: a port of `barBg` in MacBar.qml.

use super::glyph::{self, paint, rrect};
use super::lang::tr;
use super::model::Model;
use super::text::Fonts;
use resvg::tiny_skia::{Color, FillRule, Pixmap, PixmapPaint, Stroke, Transform};
use std::sync::Arc;

#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Menu(&'static str),
    Workspace(i64),
    Tray(usize),
    Bluetooth,
    Volume,
    Keyboard,
    Battery,
    Bell,
    Wifi,
    Search,
    ControlCenter,
    Clock,
}

/// animated values, 0..1
pub struct Anim {
    /// 1 = white text
    pub light: f32,
    /// highlight of a workspace
    pub ws: Vec<(i64, f32)>,
}

pub struct Scene<'a> {
    pub m: &'a Model,
    pub fonts: &'a Fonts,
    pub logo: &'a [Option<Arc<Pixmap>>; 3],
    pub output: &'a str,
    pub clock: &'a str,
    /// logical size and widget scale
    pub w: f32,
    pub h: f32,
    pub s: f32,
    pub hover: Option<&'a Hit>,
    /// the one whose menu is open
    pub open: Option<&'a Hit>,
}

/// QtQuick's centre of an item for anchors: odd whole widths round up to a whole pixel
fn mid(v: f32) -> f32 {
    if v as i32 % 2 != 0 { (v + 1.0) / 2.0 } else { v / 2.0 }
}
fn centre(outer: f32, inner: f32) -> f32 {
    mid(outer) - mid(inner)
}
fn mix(l: [f32; 4], d: [f32; 4], k: f32) -> Color {
    let v = |i: usize| (l[i] + (d[i] - l[i]) * k).clamp(0.0, 1.0);
    Color::from_rgba(v(0), v(1), v(2), v(3)).unwrap_or(Color::WHITE)
}
fn hex(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
}
fn fill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, t: Transform) {
    if let Some(p) = rrect(x, y, w, h, r) {
        pm.fill_path(&p, &paint(c), FillRule::Winding, t, None);
    }
}
/// area-averaged copy, so small icons don't alias
fn shrink(i: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let mut o = Pixmap::new(w, h)?;
    let (kx, ky) = (i.width() as f32 / w as f32, i.height() as f32 / h as f32);
    let src = i.data();
    for y in 0..h {
        for x in 0..w {
            let (x0, x1, y0, y1) = (x as f32 * kx, (x + 1) as f32 * kx, y as f32 * ky, (y + 1) as f32 * ky);
            let (mut acc, mut n) = ([0.0f32; 4], 0.0);
            for sy in y0 as u32..(y1.ceil() as u32).min(i.height()) {
                let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                for sx in x0 as u32..(x1.ceil() as u32).min(i.width()) {
                    let a = wy * (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                    let p = ((sy * i.width() + sx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += src[p + c] as f32 * a;
                    }
                    n += a;
                }
            }
            let d = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                o.data_mut()[d + c] = (acc[c] / n.max(1e-6)).round() as u8;
            }
        }
    }
    Some(o)
}
/// aspect-fit in a square box
fn image(pm: &mut Pixmap, i: &Pixmap, x: f32, y: f32, size: f32, t: Transform) {
    let k = size / i.width().max(i.height()) as f32;
    let (w, h) = (i.width() as f32 * k, i.height() as f32 * k);
    let small = if k * t.sx < 1.0 { shrink(i, (w * t.sx).ceil() as u32, (h * t.sy).ceil() as u32) } else { None };
    let i = small.as_ref().unwrap_or(i);
    let p = PixmapPaint { quality: resvg::tiny_skia::FilterQuality::Bilinear, ..Default::default() };
    let at = t.pre_translate(x + (size - w) / 2.0, y + (size - h) / 2.0).pre_scale(w / i.width() as f32, h / i.height() as f32);
    pm.draw_pixmap(0, 0, i.as_ref(), &p, at, None);
}

type Cell = (Hit, f32);

impl Scene<'_> {
    fn ids(&self) -> (Vec<(i64, bool)>, i64) {
        let act = self.m.active.iter().find(|a| a.0 == self.output).or(self.m.active.first()).map_or(-1, |a| a.1);
        let mut v: Vec<_> = self.m.workspaces.iter().filter(|w| w.id > 0).map(|w| (w.id, w.windows)).collect();
        if act > 0 && v.iter().all(|w| w.0 != act) {
            v.push((act, false));
        }
        if v.is_empty() {
            v.push((1, false));
        }
        v.sort();
        (v, act)
    }
    fn text_w(&self, s: &str, px: f32, bold: bool, sp: f32) -> f32 {
        self.fonts.line(s, px, bold, sp).width
    }
    fn menus(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![];
        if self.m.set.has("appleMenu") {
            v.push(("apple", String::new()));
        }
        if self.m.set.has("appMenus") {
            // translated like menuTitles in MacBar.qml
            v.extend([("app", self.m.app.clone()), ("file", tr("File")), ("edit", tr("Edit")), ("view", tr("View")), ("window", tr("Window")), ("help", tr("Help"))]);
        }
        v
    }
    fn left(&self) -> Vec<Cell> {
        self.menus().into_iter().map(|(id, l)| (Hit::Menu(id), if id == "apple" { 30.0 } else { self.text_w(&l, 14.0, id == "app", 0.0) + 20.0 })).collect()
    }
    fn right(&self) -> Vec<Cell> {
        let (m, s) = (self.m, &self.m.set);
        let mut v = vec![];
        if s.tray {
            v.extend((0..m.tray.len()).map(|i| (Hit::Tray(i), 26.0)));
        }
        if s.has("bluetooth") { v.push((Hit::Bluetooth, 26.0)); }
        if s.has("volume") { v.push((Hit::Volume, 28.0)); }
        if s.has("keyboard") && m.layouts != 1 { v.push((Hit::Keyboard, 34.0)); }
        if let Some((p, _)) = m.battery {
            let t = if s.battery_percent { self.text_w(&format!("{p}%"), 12.0, false, 0.0) + 5.0 } else { 0.0 };
            v.push((Hit::Battery, t + 25.0 + 14.0));
        }
        if s.has("notifications") { v.push((Hit::Bell, 28.0)); }
        if s.has("wifi") { v.push((Hit::Wifi, 28.0)); }
        if s.search { v.push((Hit::Search, 28.0)); }
        if s.cc && s.has("controlCenter") { v.push((Hit::ControlCenter, if self.dot() { 39.0 } else { 30.0 })); }
        if s.has("clock") { v.push((Hit::Clock, self.text_w(self.clock, 14.0, true, 0.1) + 16.0)); }
        v
    }
    fn dot(&self) -> bool {
        self.m.mic_used && self.m.set.has("privacy")
    }
    /// the three rows with the transform from row to surface coordinates
    fn rows(&self) -> [(Vec<Cell>, Transform); 3] {
        let (s, y) = (self.s, centre(self.h, 28.0) + 14.0 * (1.0 - self.s));
        let sum = |v: &[Cell]| v.iter().map(|c| c.1).sum::<f32>();
        let (l, r) = (self.left(), self.right());
        let c: Vec<Cell> = if self.m.set.has("workspaces") { self.ids().0.iter().map(|w| (Hit::Workspace(w.0), 22.0)).collect() } else { vec![] };
        let (cw, rw) = (sum(&c), sum(&r));
        let cx = centre(self.w, cw) + cw / 2.0 * (1.0 - s);
        let rx = self.w - 6.0 - rw * s;
        [
            (l, Transform::from_row(s, 0.0, 0.0, s, 8.0, y)),
            (c, Transform::from_row(s, 0.0, 0.0, s, cx, y)),
            (r, Transform::from_row(s, 0.0, 0.0, s, rx, y)),
        ]
    }
    /// what is at a surface position; the full bar height counts
    pub fn hit(&self, px: f32) -> Option<Hit> {
        for (cells, t) in self.rows() {
            let mut x = 0.0;
            for (h, w) in cells {
                if px >= t.tx + x * t.sx && px < t.tx + (x + w) * t.sx {
                    return Some(h);
                }
                x += w;
            }
        }
        None
    }
    /// left and right edge of an item on the surface
    pub fn place_of(&self, what: &Hit) -> Option<(f32, f32)> {
        for (cells, t) in self.rows() {
            let mut x = 0.0;
            for (h, w) in cells {
                if h == *what {
                    return Some((t.tx + x * t.sx, t.tx + (x + w) * t.sx));
                }
                x += w;
            }
        }
        None
    }
    /// centred text in a cell
    fn label(&self, pm: &mut Pixmap, x: f32, w: f32, s: &str, px: f32, bold: bool, sp: f32, dy: f32, c: Color, t: Transform) {
        let l = self.fonts.line(s, px, bold, sp);
        let ty = centre(28.0, l.height.ceil()) + dy;
        self.fonts.draw(pm, &l, x + centre(w, l.width), ty + l.ascent, c, t);
    }

    /// `out`: surface → buffer pixels
    /// `glass`: the Liquid Glass strip, `barglass::OFF` logical pixels bigger on every side
    pub fn draw(&self, pm: &mut Pixmap, out: Transform, an: &Anim, glass: Option<&Pixmap>) {
        pm.fill(Color::TRANSPARENT);
        if let Some(g) = glass {
            let o = (-super::barglass::OFF * out.sx).floor() as i32;
            pm.draw_pixmap(o, o, g.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        let m = self.m;
        if m.set.bg_opacity > 0.001 {
            let a = m.set.bg_opacity as f32;
            let c = if m.set.dark { [0.10, 0.10, 0.11, a] } else { [1.0, 1.0, 1.0, a] };
            fill(pm, 0.0, 0.0, self.w, self.h, 0.0, mix(c, c, 0.0), out);
        }
        let k = an.light;
        let fg = mix([0.1137, 0.1137, 0.1216, 1.0], [1.0; 4], k);
        let fg2 = mix([0.0, 0.0, 0.0, 0.55], [1.0, 1.0, 1.0, 0.62], k);
        let fg3 = mix([0.0, 0.0, 0.0, 0.32], [1.0, 1.0, 1.0, 0.34], k);
        let hover = mix([0.0, 0.0, 0.0, 0.09], [1.0, 1.0, 1.0, 0.14], k);
        let (ids, act) = self.ids();
        let menus = self.menus();
        for (cells, row) in self.rows() {
            let t = out.pre_concat(row);
            let mut x = 0.0;
            for (hit, w) in cells {
                let hl = |pm: &mut Pixmap, a: f32| {
                    let mut c = hover;
                    c.apply_opacity(a);
                    fill(pm, x + centre(w, w - 2.0), 3.0, w - 2.0, 22.0, 6.0, c, t);
                };
                let g = |pm: &mut Pixmap, size: f32, kind: &str, level: f32, flag: bool, c: Color| {
                    glyph::draw(pm, t.pre_translate(x + centre(w, size), centre(28.0, size)), size, kind, level, flag, c)
                };
                if self.open == Some(&hit) { hl(pm, 1.0); }
                match &hit {
                    Hit::Menu("apple") if m.set.logo == "custom" && self.logo[2].is_some() => if let Some(i) = &self.logo[2] { image(pm, i, x + centre(w, 17.0), centre(28.0, 17.0), 17.0, t) },
                    Hit::Menu("apple") => match (&self.logo[(k < 0.5) as usize], m.set.logo.as_str()) {
                        (Some(i), "apple") => image(pm, i, x + centre(w, 15.0), centre(28.0, 15.0), 15.0, t),
                        _ => g(pm, 15.0, "arch", 3.0, false, fg),
                    },
                    Hit::Menu(id) => {
                        let l = menus.iter().find(|q| q.0 == *id).map_or("", |q| q.1.as_str());
                        self.label(pm, x, w, l, 14.0, *id == "app", 0.0, 0.0, fg, t);
                    }
                    Hit::Workspace(id) => {
                        let a = an.ws.iter().find(|v| v.0 == *id).map_or(0.0, |v| v.1);
                        // hovering another workspace shows no fill in the original (its colour is transparent)
                        if a > 0.001 {
                            hl(pm, a);
                        }
                        let busy = ids.iter().any(|v| v.0 == *id && v.1);
                        let c = if *id == act { fg } else if busy { fg2 } else { fg3 };
                        self.label(pm, x, w, &id.to_string(), 13.0, *id == act, 0.0, 0.0, c, t);
                    }
                    Hit::Tray(i) => {
                        if let Some(p) = m.tray.get(*i).and_then(|v| v.icon.as_ref()) {
                            image(pm, p, x + 5.0, 6.0, 16.0, t);
                        }
                    }
                    Hit::Bluetooth => g(pm, 15.0, "bluetooth", 3.0, false, if m.bt_connected { fg } else { fg2 }),
                    Hit::Volume => g(pm, 16.0, "speaker", m.vol_level(), false, fg),
                    Hit::Keyboard => {
                        if self.hover == Some(&hit) && self.open != Some(&hit) {
                            hl(pm, 1.0);
                        }
                        self.label(pm, x, w, &m.layout, 12.0, true, 0.0, 0.0, fg, t);
                    }
                    Hit::Battery => {
                        let (p, charging) = m.battery.unwrap_or_default();
                        let mut bx = x + centre(w, w - 14.0);
                        if m.set.battery_percent {
                            let l = self.fonts.line(&format!("{p}%"), 12.0, false, 0.0);
                            self.fonts.draw(pm, &l, bx, centre(28.0, l.height.ceil()) + l.ascent, fg, t);
                            bx += l.width + 5.0;
                        }
                        // the border is drawn inside the 22x12 body
                        if let Some(b) = rrect(bx + 0.5, 8.5, 21.0, 11.0, 3.0) {
                            pm.stroke_path(&b, &paint(fg2), &Stroke { width: 1.0, ..Default::default() }, t, None);
                        }
                        let c = if charging { hex(0x30D158) } else if p <= 15 { hex(0xFF453A) } else { fg };
                        fill(pm, bx + 1.5, 9.5, (19.0 * (p as f32 / 100.0).min(1.0)).max(2.0), 9.0, 2.0, c, t);
                        fill(pm, bx + 23.0, 12.0, 2.0, 4.0, 1.0, fg2, t);
                        if charging {
                            let c = if m.dark_text() { Color::WHITE } else { hex(0x111111) };
                            glyph::draw(pm, t.pre_translate(bx + centre(22.0, 9.0), 8.0 + centre(12.0, 9.0)), 9.0, "bolt", 3.0, false, c);
                        }
                    }
                    Hit::Bell => {
                        g(pm, 16.0, "bell", 3.0, false, if m.set.dnd { fg2 } else { fg });
                        if m.unread > 0 && !m.set.dnd {
                            fill(pm, x + 16.0, 6.0, 7.0, 7.0, 3.5, hex(0xFF453A), t);
                        }
                    }
                    Hit::Wifi => {
                        let eth = m.ethernet && !m.ssid;
                        let bars = if !m.ssid { 1.0 } else if m.signal > 66 { 3.0 } else if m.signal > 33 { 2.0 } else { 1.0 };
                        let c = if m.wifi_on || eth { fg } else { fg2 };
                        g(pm, 16.0, if eth { "ethernet" } else { "wifi" }, if m.wifi_on { bars } else { 3.0 }, !m.wifi_on && !eth, c);
                    }
                    Hit::Search => g(pm, 15.0, "search", 3.0, false, fg),
                    Hit::ControlCenter => {
                        glyph::draw(pm, t.pre_translate(x + 7.0, 6.0), 16.0, "cc", 3.0, false, fg);
                        if self.dot() {
                            fill(pm, x + 27.0, centre(28.0, 7.0), 7.0, 7.0, 3.5, hex(0xFF9F0A), t);
                        }
                    }
                    Hit::Clock => self.label(pm, x, w, self.clock, 14.0, true, 0.1, 0.5, fg, t),
                }
                x += w;
            }
        }
    }
}
