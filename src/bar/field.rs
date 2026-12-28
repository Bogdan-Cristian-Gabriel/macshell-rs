//! One line of text that can be edited.

use super::cc::Sub;
use super::panel::{Pal, fill};
use super::text::Fonts;
use resvg::tiny_skia::{Color, Pixmap, Transform};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Tab,
    BackTab,
    Back,
    Delete,
    Enter,
}
#[derive(Default)]
pub struct Field {
    pub text: String,
    pub cur: usize,
    anchor: usize,
}
impl Field {
    pub fn set(&mut self, s: &str) {
        (self.text, self.cur, self.anchor) = (s.into(), s.len(), s.len());
    }
    pub fn range(&self) -> std::ops::Range<usize> {
        self.cur.min(self.anchor)..self.cur.max(self.anchor)
    }
    pub fn insert(&mut self, s: &str) {
        let r = self.range();
        self.text.replace_range(r.clone(), s);
        (self.cur, self.anchor) = (r.start + s.len(), r.start + s.len());
    }
    /// next caret position in a direction, by character or by word
    fn step(&self, fwd: bool, word: bool) -> usize {
        let t = &self.text;
        if fwd {
            let mut it = t[self.cur..].char_indices().map(|(i, c)| (self.cur + i, c));
            if !word { it.next(); return it.next().map_or(t.len(), |c| c.0); }
            let mut space = false;
            it.find(|(_, c)| { space |= c.is_whitespace(); space && !c.is_whitespace() }).map_or(t.len(), |c| c.0)
        } else {
            let mut it = t[..self.cur].char_indices().rev();
            if !word { return it.next().map_or(0, |c| c.0); }
            let (mut at, mut letters) = (0, false);
            for (i, c) in it {
                if letters && c.is_whitespace() { at = i + c.len_utf8(); break; }
                letters |= !c.is_whitespace();
            }
            at
        }
    }
    pub fn go(&mut self, to: usize, select: bool) {
        self.cur = to;
        if !select { self.anchor = to; }
    }
    pub fn arrow(&mut self, fwd: bool, word: bool, select: bool) {
        let r = self.range();
        let to = if !select && !r.is_empty() { if fwd { r.end } else { r.start } } else { self.step(fwd, word) };
        self.go(to, select);
    }
    pub fn erase(&mut self, fwd: bool, word: bool) {
        if self.range().is_empty() { self.cur = self.step(fwd, word); }
        self.insert("");
    }
    pub fn select_all(&mut self) {
        (self.anchor, self.cur) = (0, self.text.len());
    }
    pub fn selected(&self) -> &str {
        &self.text[self.range()]
    }
    /// caret position closest to `x`
    pub fn nearest(&self, f: &Fonts, px: f32, x: f32) -> usize {
        let at = |i: usize| (f.line(&self.text[..i], px, false, 0.0).width - x).abs();
        self.text.char_indices().map(|c| c.0).chain([self.text.len()]).min_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap_or(0)
    }
    /// what a key does to the text; false = not one of its keys
    pub fn key(&mut self, k: Key, ctrl: bool, shift: bool) -> bool {
        match k {
            Key::Left | Key::Right => self.arrow(k == Key::Right, ctrl, shift),
            Key::Home => self.go(0, shift),
            Key::End => self.go(self.text.len(), shift),
            Key::Back | Key::Delete => self.erase(k == Key::Delete, ctrl),
            _ => return false,
        }
        true
    }
    /// how far the text is shifted so the caret stays visible
    pub fn shift(&self, f: &Fonts, px: f32, w: f32) -> f32 {
        let all = f.line(&self.text, px, false, 0.0).width;
        let cur = f.line(&self.text[..self.cur], px, false, 0.0).width;
        if all <= w - 1.0 { 0.0 } else { (cur - w + 1.0).max(0.0) }
    }
    /// text, selection and caret in a box of height `h` at x, y
    pub fn draw(&self, pm: &mut Pixmap, f: &Fonts, (x, y, w, h): (f32, f32, f32, f32), px: f32, pal: &Pal, caret: bool, t: Transform) {
        let l = f.line(&self.text, px, false, 0.0);
        let lh = l.height.ceil();
        let y = y + (h - lh) / 2.0;
        let Some(mut s) = window(t, [x, y, w, lh]) else { return };
        let off = self.shift(f, px, w);
        let q = s.t.pre_translate(x - off, 0.0);
        let at = |i: usize| f.line(&self.text[..i], px, false, 0.0).width;
        let r = self.range();
        f.draw(&mut s.pm, &l, 0.0, y + l.ascent, pal.fg, q);
        if !r.is_empty() {
            let (a, b) = (at(r.start), at(r.end));
            fill(&mut s.pm, a, y, b - a, lh, 0.0, pal.accent, q);
            if let Some(mut c) = window(s.t, [x - off + a, y, b - a, lh]) {
                let q = c.t.pre_translate(x - off, 0.0);
                f.draw(&mut c.pm, &l, 0.0, y + l.ascent, Color::WHITE, q);
                c.put(&mut s.pm, 1.0);
            }
        }
        if caret { fill(&mut s.pm, at(self.cur).min(w - 1.0 + off), y, 1.0, lh, 0.0, pal.fg, q); }
        s.put(pm, 1.0);
    }
}
/// a picture that is cut to exactly this rectangle
pub fn window(t: Transform, [x, y, w, h]: [f32; 4]) -> Option<Sub> {
    let (x0, y0) = ((t.tx + x * t.sx).round(), (t.ty + y * t.sy).round());
    let (x1, y1) = ((t.tx + (x + w) * t.sx).round(), (t.ty + (y + h) * t.sy).round());
    Some(Sub { pm: super::canvas::Canvas::new((x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32, None)?, t: t.post_translate(-x0, -y0), at: (x0 as i32, y0 as i32) })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_edits() {
        let mut f = Field::default();
        f.insert("héllo big world");
        f.erase(false, true);
        assert_eq!(f.text, "héllo big ");
        f.arrow(false, true, true);
        assert_eq!(f.selected(), "big ");
        f.insert("x");
        assert_eq!(f.text, "héllo x");
        f.go(0, false);
        f.arrow(true, false, false);
        f.erase(true, false);
        assert_eq!(f.text, "hllo x");
        f.select_all();
        f.erase(false, false);
        assert!(f.text.is_empty());
        f.erase(false, true);
        f.erase(true, false);
    }
}
