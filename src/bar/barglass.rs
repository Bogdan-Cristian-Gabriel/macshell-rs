//! The Liquid Glass menu bar (Settings → Menu Bar → "Liquid Glass bar"): `barGlassStrip` in MacBar.qml.
//! The bar reserves its strip, so behind it there is only the wallpaper. Its top is read once per picture,
//! and the glass is drawn again only when something it depends on changes, not every frame.

use super::glass::{Backdrop, PAD, Slab};
use super::model::{Model, Settings};
use resvg::tiny_skia::Pixmap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

/// visible: barGlass && liquidActive (barStyle "liquid", not in Game Mode)
pub fn wanted(m: &Model) -> bool {
    m.set.bar && m.set.liquid && m.set.bar_glass && !m.gaming()
}
/// rows of the wallpaper the glass may bend in: the bar plus the reach of LGlass's margin
const REACH: f32 = 72.0;

/// what the picture behind one bar depends on
pub fn key(set: &Settings, output: &str, file: &str, size: (u32, u32)) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (output, file, &set.wall.video, size, set.glass_blur.to_bits()).hash(&mut h);
    h.finish()
}
/// the wallpaper of this monitor, as the Dock finds it
fn path_of(output: &str, hint: &str) -> Option<PathBuf> {
    let p = if hint.is_empty() || super::wall::is_video(hint) {
        let set = macshelld::sys::wallpaper().unwrap_or_default();
        let entry = |k: &str| set.lines().find_map(|l| l.split_once('\t').filter(|l| l.0 == k && !l.1.trim().is_empty())).map(|l| l.1.trim().to_owned());
        entry(&format!("wallpaper.monitors.{output}")).or_else(|| entry("wallpaper.last")).or_else(|| entry("wallpaper.default"))?
    } else { hint.to_owned() };
    let p = p.strip_prefix("file://").unwrap_or(&p).to_owned();
    Some(p.strip_prefix("~/").map_or_else(|| PathBuf::from(&p), |r| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(r)))
}
/// the top of the wallpaper in logical pixels, blurred like the popovers' backdrop
pub fn load(output: &str, hint: &str, screen: (u32, u32), bar_h: u32, blur: f32) -> Option<Backdrop> {
    let pic = super::tray::picture_in(std::fs::read(path_of(output, hint)?).ok()?, screen.0, screen.1, true)?;
    let (w, h) = (pic.width() as usize, ((bar_h as f32 + REACH) as usize).min(pic.height() as usize));
    let px = pic.data()[..w * h * 4].chunks_exact(4).map(|p| {
        let a = p[3] as f32 / 255.0;
        // premultiplied; a picture with holes shows black there
        [p[0], p[1], p[2]].map(|c| if a > 0.0 { c as f32 / 255.0 / a } else { 0.0 })
    }).collect();
    let mut b = Backdrop { x: 0.0, y: 0.0, w, h, px, k: 1.0, id: super::glass::fresh(), todo: None, ready: Default::default() };
    b.soften(blur * 1.4 / 64.0);
    Some(b)
}
/// the same from a picture half as large as the screen, of a wallpaper that moves
pub fn of(pic: &Pixmap, bar_h: u32, blur: f32) -> Backdrop {
    let (w, h) = (pic.width() as usize, ((bar_h as f32 + REACH) / 2.0) as usize);
    let h = h.min(pic.height() as usize);
    let px = pic.data()[..w * h * 4].chunks_exact(4).map(|p| [p[0], p[1], p[2]].map(|c| c as f32 / 255.0)).collect();
    let mut b = Backdrop { x: 0.0, y: 0.0, w, h, px, k: 0.5, id: super::glass::fresh(), todo: None, ready: Default::default() };
    b.soften_at(blur * 1.4 / 64.0, 0.5);
    b
}
/// the strip, `k` device pixels per logical one; drawn at (-PAD, -PAD) * k
pub fn render(b: &Backdrop, set: &Settings, w: f32, h: f32, dark: bool, k: f32, chip: Option<std::rc::Rc<super::gpu::Gpu>>) -> Option<Pixmap> {
    let s = Slab {
        w, h, x: 0.0, y: 0.0, radius: 0.0, thickness: 16.0, strength: 0.9 * set.glass_liquid, tint: set.glass_opacity * 0.6,
        rim: set.glass_rim, grain: set.glass_grain, shadow: 0.0, flat_inner: 1.0, ring: 0.0, dark, split: 1.3, dock: false,
    };
    let x = -PAD * k;
    if chip.is_some() {
        // as large and as far off the pixels as `Slab::render` makes it
        let (off, size) = (x - x.floor(), |v: f32| ((v + 2.0 * PAD) * k + 1.0).ceil() as u32);
        let mut c = super::canvas::Canvas::new(size(w), size(h), chip)?;
        c.glass(&s, b, b.place(), (off + PAD * k, off + PAD * k), k);
        return c.finish();
    }
    s.render(b, k, (x - x.floor(), x - x.floor()))
}
/// what the drawn strip depends on besides the picture
pub fn look(b: &Backdrop, set: &Settings, size: (u32, u32), scale: f64, dark: bool) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (b.id, size, scale.to_bits(), dark, [set.glass_liquid, set.glass_opacity, set.glass_rim, set.glass_grain].map(f32::to_bits)).hash(&mut h);
    h.finish()
}
pub const OFF: f32 = PAD;
