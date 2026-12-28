//! Screenshots: every screen is frozen first, then a part of the frozen picture is chosen.

use super::cc::{blit, blit_scaled};
use super::model::Settings;
use super::panel::{border, fill, rgba};
use super::sources::json;
use super::text::Fonts;
use macshelld::sys;
use resvg::tiny_skia::{Color, Pixmap, Transform};
use std::time::Instant;

/// one screen
pub struct Frozen {
    bright: Pixmap,
    dim: Pixmap,
    w: f32,
    h: f32,
    /// pixels per logical pixel
    k: f32,
    from: Option<(f32, f32)>,
    at: (f32, f32),
    sel: [f32; 4],
    opened: Instant,
    /// what is on the screen, and the parts of it that aren't just dimmed
    last: Option<(Pixmap, Vec<[f32; 4]>)>,
}
pub enum Out {
    Nothing,
    Close,
    /// the finished picture
    Take(Pixmap),
}

/// pictures of these screens, or nothing if one of them fails
pub fn freeze(names: &[String]) -> Option<Vec<Pixmap>> {
    std::thread::scope(|s| {
        let t: Vec<_> = names.iter().map(|n| s.spawn(move || {
            let d = sys::run("grim", &["-t", "ppm", "-o", n, "-"])?;
            let (w, h, px) = macshelld::tone::ppm_rgb(&d)?;
            let mut p = Pixmap::new(w as u32, h as u32)?;
            p.data_mut().chunks_exact_mut(4).zip(px.chunks_exact(3)).for_each(|(d, s)| d.copy_from_slice(&[s[0], s[1], s[2], 255]));
            Some(p)
        })).collect();
        t.into_iter().map(|t| t.join().ok().flatten()).collect()
    })
}

impl Frozen {
    pub fn new(bright: Pixmap, w: f32, h: f32) -> Frozen {
        let mut dim = bright.clone();
        dim.data_mut().chunks_exact_mut(4).for_each(|p| p[..3].iter_mut().for_each(|c| *c = (*c as f32 * 0.58).round() as u8));
        Frozen { k: bright.width() as f32 / w, bright, dim, w, h, from: None, at: (0.0, 0.0), sel: [0.0; 4], opened: Instant::now(), last: None }
    }
    fn chosen(&self) -> bool {
        self.sel[2] > 1.0 && self.sel[3] > 1.0
    }
    pub fn moving(&self, now: Instant) -> bool {
        now.duration_since(self.opened).as_millis() < 120
    }
    /// true = something looks different
    pub fn motion(&mut self, x: f32, y: f32) -> bool {
        self.at = (x, y);
        let Some((ax, ay)) = self.from else { return false };
        let (x, y) = (x.clamp(0.0, self.w), y.clamp(0.0, self.h));
        self.sel = [ax.min(x), ay.min(y), (x - ax).abs(), (y - ay).abs()];
        true
    }
    pub fn press(&mut self, x: f32, y: f32) {
        (self.from, self.at, self.sel) = (Some((x, y)), (x, y), [x, y, 0.0, 0.0]);
    }
    pub fn release(&mut self) -> Out {
        if self.from.take().is_none() { return Out::Nothing; }
        let [x, y, w, h] = self.sel;
        if w >= 4.0 && h >= 4.0 { return self.take([x, y, w, h]); }
        self.sel = [0.0; 4];
        Out::Nothing
    }
    pub fn whole(&self) -> Out {
        self.take([0.0, 0.0, self.w, self.h])
    }
    /// whole logical pixels, cut out of the frozen picture
    fn take(&self, r: [f32; 4]) -> Out {
        let [x, y, w, h] = r.map(f32::round).map(|v| (v * self.k).round() as i32);
        let (x, y) = (x.min(self.bright.width() as i32 - 1), y.min(self.bright.height() as i32 - 1));
        let Some(mut p) = Pixmap::new(w.clamp(1, self.bright.width() as i32 - x) as u32, h.clamp(1, self.bright.height() as i32 - y) as u32) else { return Out::Close };
        blit(&mut p, &self.bright, (-x, -y), 1.0);
        Out::Take(p)
    }
    /// a picture of `w` x `h` pixels; `out` scales to it. Only what changed is drawn again.
    pub fn draw(&mut self, (w, h): (u32, u32), f: &Fonts, out: Transform, now: Instant) -> Option<Pixmap> {
        let same = (w, h) == (self.dim.width(), self.dim.height());
        let part = |pm: &mut Pixmap, from: &Pixmap, r: [f32; 4]| {
            let v = [r[0] * out.sx, r[1] * out.sy, (r[0] + r[2]) * out.sx, (r[1] + r[3]) * out.sy].map(|v| v.round() as i32);
            if same {
                // whole rows, nothing to blend
                let n = |v: i32, max: u32| v.clamp(0, max as i32) as usize;
                let (x0, x1) = (n(v[0], w), n(v[2], w));
                for y in n(v[1], h)..n(v[3], h) {
                    let r = (y * w as usize + x0) * 4..(y * w as usize + x1.max(x0)) * 4;
                    pm.data_mut()[r.clone()].copy_from_slice(&from.data()[r]);
                }
                return;
            }
            let Some(mut p) = Pixmap::new((v[2] - v[0]).max(1) as u32, (v[3] - v[1]).max(1) as u32) else { return };
            blit_scaled(&mut p, from, out.sx / self.k, (-v[0] as f32, -v[1] as f32), 1.0);
            blit(pm, &p, (v[0], v[1]), 1.0);
        };
        let (mut pm, old) = match self.last.take().filter(|l| (l.0.width(), l.0.height()) == (w, h)) {
            Some(l) => l,
            None if same => (self.dim.clone(), vec![]),
            None => {
                let mut p = Pixmap::new(w, h)?;
                blit_scaled(&mut p, &self.dim, out.sx / self.k, (0.0, 0.0), 1.0);
                (p, vec![])
            }
        };
        old.into_iter().for_each(|r| part(&mut pm, &self.dim, r));
        let badge = |pm: &mut Pixmap, s: &str, px: f32, x: &dyn Fn(f32) -> f32, y: f32, (pad, h): (f32, f32)| {
            let l = f.line(s, px, false, 0.0);
            let w = l.width + pad;
            let x = x(w);
            fill(pm, x, y, w, h, h / 2.0, rgba(0.0, 0.0, 0.0, 0.72), out);
            f.draw(pm, &l, x + pad / 2.0, y + (h - l.height) / 2.0 + l.ascent, Color::WHITE, out);
            [x - 2.0, y - 2.0, w + 4.0, h + 4.0]
        };
        let mut new = vec![];
        if self.chosen() {
            let [x, y, w, h] = self.sel;
            part(&mut pm, &self.bright, self.sel);
            border(&mut pm, x - 1.0, y - 1.0, w + 2.0, h + 2.0, 0.0, 1.5, Color::WHITE, out);
            new.push([x - 3.0, y - 3.0, w + 6.0, h + 6.0]);
            let s = format!("{} × {}", (w * self.k).round(), (h * self.k).round());
            new.push(badge(&mut pm, &s, 12.0, &|bw| (self.at.0 + 14.0).min(self.w - bw - 8.0).max(8.0), (self.at.1 + 18.0).min(self.h - 32.0).max(8.0), (18.0, 24.0)));
        } else {
            new.push(badge(&mut pm, &super::lang::tr("Drag to select an area   •   Return: whole screen   •   Esc: cancel"), 13.0, &|bw| (self.w - bw) / 2.0, 56.0, (28.0, 32.0)));
        }
        let mut shown = pm.clone();
        self.last = Some((pm, new));
        let a = now.duration_since(self.opened).as_millis().min(1000) as u32 * 256 / 120;
        if a < 256 { shown.data_mut().iter_mut().for_each(|b| *b = (*b as u16 * a as u16 >> 8) as u8); }
        Some(shown)
    }
}

const FINISH: &str = r#"d="$1"; sv="$2"; cl="$3"; nt="$4"; tmp="$5"; g="$6"
if [ "$g" = '@' ]; then :; elif [ -n "$g" ]; then grim -g "$g" "$tmp"; else grim "$tmp"; fi || exit 1
[ -s "$tmp" ] || exit 1
f="$tmp"
if [ "$sv" = 1 ]; then
  [ -z "$d" ] && d="$HOME/Pictures/Screenshots"
  case "$d" in '~') d="$HOME";; '~/'*) d="$HOME/${d#'~/'}";; esac
  n="$d/Screenshot-$(date +%F_%H-%M-%S).png"
  mkdir -p "$d" && mv -f "$tmp" "$n" && f="$n"
fi
[ "$cl" = 1 ] && wl-copy --type image/png < "$f"
if [ "$nt" = 1 ]; then if [ "$f" = "$tmp" ]; then notify-send -a macbar 'Screenshot copied' 'Copied to the clipboard'; else notify-send -a macbar 'Screenshot saved' "$f"; fi; fi
[ "$f" = "$tmp" ] && rm -f "$tmp"
true"#;

pub enum What {
    Screens,
    Window,
    Picture(Pixmap),
}
/// store, copy and tell, as the settings say; false = there was nothing to take
pub fn finish(what: What, set: &Settings) {
    let (dir, [save, copy, tell]) = (set.shot_dir.clone(), set.shot);
    std::thread::spawn(move || {
        let ms = super::control::now_ms();
        let tmp = format!("{}/macshot-out-{ms}.png", std::env::var("XDG_RUNTIME_DIR").unwrap_or("/tmp".into()));
        let geom = match what {
            What::Screens => String::new(),
            What::Picture(p) => {
                if p.save_png(&tmp).is_err() { return; }
                "@".into()
            }
            What::Window => {
                let w = json("activewindow").unwrap_or_default();
                let n = |k: &str, i: usize| w[k][i].as_f64().map(f64::round);
                let (Some(x), Some(y), Some(ww), Some(h)) = (n("at", 0), n("at", 1), n("size", 0), n("size", 1)) else { return };
                format!("{x},{y} {ww}x{h}")
            }
        };
        let b = |v: bool| if v { "1" } else { "0" };
        // never end up with nowhere to put it
        let _ = std::process::Command::new("sh").args(["-c", FINISH, "sh", &dir, b(save || !copy), b(copy), b(tell), &tmp, &geom]).stdin(std::process::Stdio::null()).status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn takes_what_was_marked() {
        // a picture that knows where each pixel is; 1.2 pixels per logical pixel
        let mut p = Pixmap::new(240, 120).unwrap();
        p.data_mut().chunks_exact_mut(4).enumerate().for_each(|(i, d)| d.copy_from_slice(&[(i % 240) as u8, (i / 240) as u8, 7, 255]));
        let mut s = Frozen::new(p, 200.0, 100.0);
        s.press(110.0, 80.0);
        assert!(matches!(s.release(), Out::Nothing));
        assert!(!s.motion(10.0, 10.0));
        s.press(110.0, 80.0);
        // drawn towards the top left, beyond the edge
        assert!(s.motion(10.0, -30.0));
        let Out::Take(c) = s.release() else { panic!() };
        assert_eq!((c.width(), c.height(), &c.data()[..4]), (120, 96, &[12, 0, 7, 255][..]));
        let Out::Take(c) = s.whole() else { panic!() };
        assert_eq!((c.width(), c.height()), (240, 120));
        s.press(199.0, 99.0);
        s.motion(500.0, 500.0);
        assert!(matches!(s.release(), Out::Nothing));
    }
    #[test]
    fn drawing_only_the_changes_leaves_nothing_behind() {
        let Some(f) = Fonts::open(&super::super::model::config_dir().join("quickshell/MacShell")) else { return };
        let mut p = Pixmap::new(960, 540).unwrap();
        p.data_mut().chunks_exact_mut(4).enumerate().for_each(|(i, d)| d.copy_from_slice(&[(i % 251) as u8, (i / 960 % 256) as u8, (i % 13 * 19) as u8, 255]));
        let later = Instant::now() + std::time::Duration::from_secs(1);
        for (size, k) in [((960, 540), 1.2), ((800, 450), 1.0)] {
            let out = Transform::from_scale(k, k);
            let mut a = Frozen::new(p.clone(), 800.0, 450.0);
            a.draw(size, &f, out, later);
            a.press(700.3, 400.7);
            for (x, y) in [(20.2, 10.9), (300.4, 220.6), (790.0, 440.0), (640.5, 330.5)] {
                a.motion(x, y);
                let got = a.draw(size, &f, out, later).unwrap();
                a.last = None;
                let fresh = a.draw(size, &f, out, later).unwrap();
                assert!(got.data() == fresh.data(), "{x} {y} at {k}");
            }
        }
    }
    /// the script with a home of its own and stand-ins for the programs that touch the session
    #[test]
    fn stored_copied_told() {
        let d = std::env::temp_dir().join(format!("macbar-rs-shot-{}", std::process::id()));
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (n, c) in [("wl-copy", "cat > \"$HOME/copied\""), ("notify-send", "echo \"$3|$4\" >> \"$HOME/told\""), ("grim", "for l; do :; done; echo \"$2\" > \"$l\"")] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(bin.join(n), format!("#!/bin/sh\n{c}\n")).unwrap();
            std::fs::set_permissions(bin.join(n), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |dir: &str, save: &str, tell: &str, geom: &str| {
            let tmp = d.join("tmp.png");
            if geom == "@" { std::fs::write(&tmp, "png").unwrap(); }
            let ok = std::process::Command::new("sh").args(["-c", FINISH, "sh", dir, save, "1", tell, tmp.to_str().unwrap(), geom]).env("HOME", &d).env("PATH", format!("{}:/usr/bin", bin.display())).status().unwrap().success();
            assert!(ok && !tmp.exists());
        };
        let read = |f: &str| std::fs::read_to_string(d.join(f)).unwrap_or_default();
        run("", "1", "1", "@");
        let f = std::fs::read_dir(d.join("Pictures/Screenshots")).unwrap().next().unwrap().unwrap().path();
        assert_eq!((std::fs::read_to_string(&f).unwrap(), read("copied")), ("png".into(), "png".into()));
        assert_eq!(read("told"), format!("Screenshot saved|{}\n", f.display()));
        run("~/a b", "1", "0", "10,20 30x40");
        assert_eq!((read("copied"), std::fs::read_dir(d.join("a b")).unwrap().count()), ("10,20 30x40\n".into(), 1));
        run("~/never", "0", "1", "@");
        assert!(!d.join("never").exists() && read("told").ends_with("Screenshot copied|Copied to the clipboard\n"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
