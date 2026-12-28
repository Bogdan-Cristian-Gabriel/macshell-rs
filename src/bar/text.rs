//! Text: shaped by rustybuzz (kerning), glyph outlines filled unhinted at any scale, like Qt's distance-field text.

use super::glyph::paint;
use resvg::tiny_skia::{Color, FillRule, FilterQuality, PathBuilder, Pixmap, PixmapPaint, Transform};
use rustybuzz::{Face, UnicodeBuffer, ttf_parser};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct Font {
    face: Face<'static>,
    /// made of coloured pictures
    emoji: bool,
}
pub struct Fonts {
    regular: Font,
    bold: Font,
    /// system fonts for characters Open Runde lacks, by character
    fallback: RefCell<HashMap<char, Option<&'static Font>>>,
    /// emoji already scaled, by glyph and width in pixels
    pictures: RefCell<HashMap<(u16, u32), Option<Rc<Pixmap>>>>,
    /// texts already laid out: by size, weight, spacing and room; the same ones come back every frame
    lines: RefCell<HashMap<(u32, bool, u32, u32), HashMap<String, Line>>>,
}
/// font, glyphs and their places
type Runs = Vec<(bool, Option<&'static Font>, Vec<(u16, f32, f32)>)>;
#[derive(Clone)]
pub struct Line {
    runs: Rc<Runs>,
    pub width: f32,
    pub ascent: f32,
    pub height: f32,
    px: f32,
}

fn load(path: &std::path::Path, index: u32) -> Option<Font> {
    // fonts live as long as the process
    let file = std::fs::File::open(path).ok()?;
    let n = file.metadata().ok()?.len() as usize;
    // mapped, not read: the emoji alone are 10 MB. Package updates replace the file, so the mapped one stays as it is
    let p = unsafe { libc::mmap(std::ptr::null_mut(), n, libc::PROT_READ, libc::MAP_PRIVATE, std::os::fd::AsRawFd::as_raw_fd(&file), 0) };
    if n == 0 || p == libc::MAP_FAILED { return None; }
    let data: &'static [u8] = unsafe { std::slice::from_raw_parts(p.cast(), n) };
    let face = Face::from_slice(data, index)?;
    Some(Font { emoji: face.tables().cbdt.is_some(), face })
}

struct Outline<'a>(&'a mut PathBuilder);
impl ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) { self.0.move_to(x, -y) }
    fn line_to(&mut self, x: f32, y: f32) { self.0.line_to(x, -y) }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) { self.0.quad_to(a, -b, x, -y) }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) { self.0.cubic_to(a, -b, c, -d, x, -y) }
    fn close(&mut self) { self.0.close() }
}

fn scaled(f: &Font, id: u16, w: u32) -> Option<Pixmap> {
    let p = Pixmap::decode_png(f.face.glyph_raster_image(ttf_parser::GlyphId(id), u16::MAX)?.data).ok()?;
    super::glyph::resize(&p, w, (w as f32 * p.height() as f32 / p.width() as f32).round() as u32)
}
/// Qt fits the whole height of a picture (128 px at 109 px per em) into the font size
const EMOJI: f32 = 109.0 / 128.0;
impl Font {
    fn scale(&self, px: f32) -> f32 {
        px * if self.emoji { EMOJI } else { 1.0 } / self.face.units_per_em() as f32
    }
}
impl Fonts {
    pub fn open(shell_dir: &std::path::Path) -> Option<Fonts> {
        let f = |n: &str| load(&shell_dir.join("assets/fonts").join(n), 0);
        Some(Fonts { regular: f("OpenRunde-Regular.otf")?, bold: f("OpenRunde-Semibold.otf")?, fallback: Default::default(), pictures: Default::default(), lines: Default::default() })
    }
    /// another family for everything; only Open Runde comes with MacShell
    pub fn family(shell_dir: &std::path::Path, name: &str) -> Option<Fonts> {
        let mut f = Fonts::open(shell_dir)?;
        if name == "Open Runde" { return Some(f); }
        let find = |weight: u32, wght: f32| {
            let pat = format!("{}:weight={weight}:slant=0", name.replace([':', ',', '\\'], " "));
            let s = String::from_utf8(macshelld::sys::run("fc-match", &["-f", "%{file}\n%{index}", &pat])?).ok()?;
            let (file, idx) = s.split_once('\n')?;
            let mut f = load(file.as_ref(), idx.parse::<u32>().unwrap_or(0) & 0xffff)?;
            // one file for all weights
            f.face.set_variations(&[rustybuzz::Variation { tag: ttf_parser::Tag::from_bytes(b"wght"), value: wght }]);
            Some(f)
        };
        if let (Some(r), Some(b)) = (find(80, 400.0), find(180, 600.0)) { (f.regular, f.bold) = (r, b); }
        Some(f)
    }
    fn fallback(&self, c: char, bold: bool) -> Option<&'static Font> {
        *self.fallback.borrow_mut().entry(c).or_insert_with(|| {
            let pat = format!("sans:charset={:x}{}", c as u32, if bold { ":weight=180" } else { "" });
            let out = macshelld::sys::run("fc-match", &["-f", "%{file}\n%{index}", &pat])?;
            let s = String::from_utf8(out).ok()?;
            let (file, idx) = s.split_once('\n')?;
            let f = load(file.as_ref(), idx.parse::<u32>().unwrap_or(0) & 0xffff)?;
            f.face.glyph_index(c)?;
            Some(&*Box::leak(Box::new(f)))
        })
    }
    /// the system's colour emoji font
    fn emoji_font(&self) -> Option<&'static Font> {
        emoji_font()
    }
}
/// looking for it takes a while: call it early, on any thread
pub fn emoji_font() -> Option<&'static Font> {
        static F: std::sync::OnceLock<Option<&'static Font>> = std::sync::OnceLock::new();
        *F.get_or_init(|| {
            let ask = |p: &str| {
                let s = String::from_utf8(macshelld::sys::run("fc-match", &["-f", "%{file}\n%{color}", p])?).ok()?;
                let f = load(s.lines().next()?.as_ref(), 0)?;
                f.emoji.then(|| &*Box::leak(Box::new(f)))
            };
            ask("emoji").or_else(|| ask("Noto Color Emoji"))
        })
}
impl Fonts {
    fn picture(&self, f: &Font, id: u16, w: u32) -> Option<Rc<Pixmap>> {
        let mut c = self.pictures.borrow_mut();
        if c.len() > 600 { c.clear(); }
        c.entry((id, w)).or_insert_with(|| scaled(f, id, w).map(Rc::new)).clone()
    }
    /// drop the scaled emoji and the laid out texts; they come back when needed
    pub fn forget(&self) {
        self.pictures.borrow_mut().clear();
        self.lines.borrow_mut().clear();
    }
    /// decode the emoji about to be drawn, several at a time
    pub fn warm<'a>(&self, list: impl Iterator<Item = &'a str>, px: f32) {
        let Some(f) = self.emoji_font() else { return };
        let mut c = self.pictures.borrow_mut();
        let mut todo: Vec<(u16, u32)> = vec![];
        for s in list {
            let mut b = UnicodeBuffer::new();
            b.push_str(s);
            for i in rustybuzz::shape(&f.face, &[], b).glyph_infos() {
                let id = i.glyph_id as u16;
                let Some(r) = f.face.glyph_raster_image(ttf_parser::GlyphId(id), u16::MAX) else { continue };
                let key = (id, (r.width as f32 * px * EMOJI / r.pixels_per_em as f32).round().max(1.0) as u32);
                if !c.contains_key(&key) && !todo.contains(&key) { todo.push(key); }
            }
        }
        if todo.len() < 4 { return; }
        let done: Vec<_> = std::thread::scope(|s| {
            let t: Vec<_> = todo.chunks(todo.len().div_ceil(8)).map(|p| s.spawn(move || p.iter().map(|k| (*k, scaled(f, k.0, k.1))).collect::<Vec<_>>())).collect();
            t.into_iter().filter_map(|t| t.join().ok()).flatten().collect()
        });
        c.extend(done.into_iter().map(|(k, p)| (k, p.map(Rc::new))));
    }
    /// one emoji of font size `px`, centred on a point
    pub fn emoji(&self, pm: &mut Pixmap, s: &str, px: f32, x: f32, y: f32, a: f32, t: Transform) {
        let Some(f) = self.emoji_font() else { return };
        let mut b = UnicodeBuffer::new();
        b.push_str(s);
        let g = rustybuzz::shape(&f.face, &[], b);
        let k = f.scale(px);
        let w: f32 = g.glyph_positions().iter().map(|p| p.x_advance as f32 * k).sum();
        let mut at = x - w / 2.0;
        for (i, p) in g.glyph_infos().iter().zip(g.glyph_positions()) {
            if let Some(r) = f.face.glyph_raster_image(ttf_parser::GlyphId(i.glyph_id as u16), u16::MAX) {
                let q = px * EMOJI / r.pixels_per_em as f32;
                self.stamp(pm, f, i.glyph_id as u16, at + r.x as f32 * q, y - r.height as f32 * q / 2.0, r.width as f32 * q, a, t);
            }
            at += p.x_advance as f32 * k;
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn stamp(&self, pm: &mut Pixmap, f: &Font, id: u16, x: f32, y: f32, w: f32, a: f32, t: Transform) {
        let n = (w * t.sx.abs()).round().max(1.0);
        if let Some(p) = self.picture(f, id, n as u32) {
            let k = w / n;
            pm.draw_pixmap(0, 0, (*p).as_ref(), &PixmapPaint { opacity: a, quality: FilterQuality::Bilinear, ..Default::default() }, t.pre_translate(x, y).pre_scale(k, k), None);
        }
    }
    pub fn line(&self, text: &str, px: f32, bold: bool, spacing: f32) -> Line {
        self.kept(text, (px, bold, spacing, f32::MAX), || self.shape(text, px, bold, spacing, &[]))
    }
    /// all digits equally wide
    pub fn figures(&self, text: &str, px: f32, bold: bool, spacing: f32) -> Line {
        self.shape(text, px, bold, spacing, &[rustybuzz::Feature::new(ttf_parser::Tag::from_bytes(b"tnum"), 1, ..)])
    }
    fn kept(&self, text: &str, (px, bold, spacing, room): (f32, bool, f32, f32), make: impl FnOnce() -> Line) -> Line {
        let key = (px.to_bits(), bold, spacing.to_bits(), room.to_bits());
        if let Some(l) = self.lines.borrow().get(&key).and_then(|m| m.get(text)) { return l.clone(); }
        let l = make();
        let mut c = self.lines.borrow_mut();
        // sizes and rooms change continuously in some animations
        if c.len() > 200 { c.clear(); }
        let m = c.entry(key).or_default();
        if m.len() > 400 { m.clear(); }
        m.insert(text.into(), l.clone());
        l
    }
    fn shape(&self, text: &str, px: f32, bold: bool, spacing: f32, with: &[rustybuzz::Feature]) -> Line {
        let main = if bold { &self.bold } else { &self.regular };
        // split into runs of one font
        let mut parts: Vec<(Option<&'static Font>, String)> = Vec::new();
        let mut next = text.chars().skip(1);
        for c in text.chars() {
            let after = next.next();
            // joiners and modifiers belong to the emoji before them, "✈" + U+FE0F is an emoji
            let joined = matches!(c, '\u{fe0f}' | '\u{200d}' | '\u{20e3}' | '\u{1f3fb}'..='\u{1f3ff}');
            let fb = if joined && parts.last().is_some_and(|p| p.0.is_some_and(|f| f.emoji)) {
                parts.last().and_then(|p| p.0)
            } else if joined && c == '\u{fe0f}' {
                continue;
            } else if after == Some('\u{fe0f}') && self.emoji_font().is_some() {
                self.emoji_font()
            } else if c.is_control() || main.face.glyph_index(c).is_some() { None } else { self.fallback(c, bold) };
            match parts.last_mut() {
                Some((f, s)) if f.map(|x| x as *const Font) == fb.map(|x| x as *const Font) => s.push(c),
                _ => parts.push((fb, c.to_string())),
            }
        }
        let (mut x, mut runs) = (0.0, Vec::new());
        for (fb, s) in parts {
            let f = fb.unwrap_or(main);
            let k = f.scale(px);
            let mut b = UnicodeBuffer::new();
            b.push_str(&s);
            let g = rustybuzz::shape(&f.face, with, b);
            let mut out = Vec::new();
            for (i, p) in g.glyph_infos().iter().zip(g.glyph_positions()) {
                out.push((i.glyph_id as u16, x + p.x_offset as f32 * k, -(p.y_offset as f32) * k));
                x += p.x_advance as f32 * k + spacing;
            }
            runs.push((bold, fb, out));
        }
        let k = px / main.face.units_per_em() as f32;
        let (a, d) = (main.face.ascender() as f32 * k, -(main.face.descender() as f32) * k);
        Line { runs: Rc::new(runs), width: x, ascent: a, height: a + d, px }
    }
    /// the line, shortened with … when it is wider than `max`
    pub fn fit(&self, text: &str, px: f32, bold: bool, max: f32) -> Line {
        self.kept(text, (px, bold, 0.0, max), || {
            let l = self.shape(text, px, bold, 0.0, &[]);
            if l.width <= max { return l; }
            // as many characters as fit in front of "…"
            let ends: Vec<usize> = text.char_indices().map(|c| c.0).take(2000).collect();
            let cut = |n: usize| self.shape(&format!("{}…", text[..ends.get(n).copied().unwrap_or(0)].trim_end()), px, bold, 0.0, &[]);
            let (mut lo, mut hi) = (0, ends.len());
            while lo + 1 < hi {
                let n = (lo + hi) / 2;
                if cut(n).width <= max { lo = n } else { hi = n }
            }
            cut(lo)
        })
    }
    /// `x`, `y`: left end of the baseline in the coordinates of `t`
    pub fn draw(&self, pm: &mut Pixmap, l: &Line, x: f32, y: f32, c: Color, t: Transform) {
        self.draw_thick(pm, l, x, y, c, t, 0.0);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw_thick(&self, pm: &mut Pixmap, l: &Line, x: f32, y: f32, c: Color, t: Transform, thick: f32) {
        let mut b = PathBuilder::new();
        for (bold, fb, glyphs) in l.runs.iter() {
            let f = fb.unwrap_or(if *bold { &self.bold } else { &self.regular });
            let k = f.scale(l.px);
            for (id, gx, gy) in glyphs {
                if let Some(r) = f.emoji.then(|| f.face.glyph_raster_image(ttf_parser::GlyphId(*id), u16::MAX)).flatten() {
                    let q = l.px * EMOJI / r.pixels_per_em as f32;
                    self.stamp(pm, f, *id, x + gx + r.x as f32 * q, y + gy - (r.y as f32 + r.height as f32) * q, r.width as f32 * q, c.alpha(), t);
                    continue;
                }
                let mut g = PathBuilder::new();
                f.face.outline_glyph(ttf_parser::GlyphId(*id), &mut Outline(&mut g));
                if let Some(p) = g.finish().and_then(|p| p.transform(Transform::from_row(k, 0.0, 0.0, k, x + gx, y + gy))) {
                    b.push_path(&p);
                }
            }
        }
        if let Some(p) = b.finish() {
            pm.fill_path(&p, &paint(c), FillRule::Winding, t, None);
            // Qt thickens the semibold face when asked for bold
            if thick > 0.0 {
                pm.stroke_path(&p, &paint(c), &resvg::tiny_skia::Stroke { width: thick, ..Default::default() }, t, None);
            }
        }
    }
}
