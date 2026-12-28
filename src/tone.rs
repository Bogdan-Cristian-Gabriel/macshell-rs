//! Brightness and spread of a screen area (assets/tone.sh without the ImageMagick processes; grim still grabs).

const LUMA: [f64; 3] = [0.299, 0.587, 0.114];

pub struct Area {
    scale: String,
    outer: [i64; 4],
    inner: Option<[i64; 4]>,
}

impl Area {
    /// SCALE X Y W H [IX IY IW IH]
    pub fn parse(a: &[String]) -> Option<Area> {
        a.first()?.parse::<f64>().ok()?;
        let n: Vec<i64> = a[1..].iter().map(|s| s.parse().ok()).collect::<Option<_>>()?;
        let outer: [i64; 4] = n.get(..4)?.try_into().ok()?;
        if outer[2] <= 0 || outer[3] <= 0 {
            return None;
        }
        let inner = n.get(4..8).and_then(|s| <[i64; 4]>::try_from(s).ok()).filter(|i| i[2] > 0);
        Some(Area { scale: a[0].clone(), outer, inner })
    }
}

pub fn tone(args: &[String]) -> Option<String> {
    let a = Area::parse(args)?;
    let [x, y, w, h] = a.outer;
    let ppm = crate::sys::run("grim", &["-t", "ppm", "-s", &a.scale, "-g", &format!("{x},{y} {w}x{h}"), "-"])?;
    tone_of(&ppm, &a)
}

struct Img<'a> {
    w: usize,
    h: usize,
    px: &'a [u8],
}

fn ppm(b: &[u8]) -> Option<Img<'_>> {
    let (mut i, mut f) = (0, Vec::new());
    while f.len() < 4 {
        while b.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        if b[i] == b'#' {
            while *b.get(i)? != b'\n' {
                i += 1;
            }
            continue;
        }
        let s = i;
        while !b.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        f.push(std::str::from_utf8(&b[s..i]).ok()?);
    }
    if f[0] != "P6" || f[3] != "255" {
        return None;
    }
    let (w, h): (usize, usize) = (f[1].parse().ok()?, f[2].parse().ok()?);
    let px = b.get(i + 1..)?.get(..w.checked_mul(h)?.checked_mul(3)?)?;
    (w > 0 && h > 0).then_some(Img { w, h, px })
}

/// (width, height, RGB bytes) of a binary PPM
pub fn ppm_rgb(b: &[u8]) -> Option<(usize, usize, &[u8])> {
    ppm(b).map(|i| (i.w, i.h, i.px))
}

/// mean luma (0..1) of a rectangle after a 3x3 median per channel; edges repeat, as in ImageMagick
fn median_mean(m: &Img, x0: usize, y0: usize, w: usize, h: usize) -> f64 {
    let mut sum = [0u64; 3];
    for y in 0..h {
        for x in 0..w {
            for (c, s) in sum.iter_mut().enumerate() {
                let mut v = [0u8; 9];
                for (k, p) in v.iter_mut().enumerate() {
                    let xx = x0 + (x + k % 3).saturating_sub(1).min(w - 1);
                    let yy = y0 + (y + k / 3).saturating_sub(1).min(h - 1);
                    *p = m.px[(yy * m.w + xx) * 3 + c];
                }
                v.sort_unstable();
                *s += v[4] as u64;
            }
        }
    }
    (0..3).map(|c| LUMA[c] * sum[c] as f64).sum::<f64>() / (w * h) as f64 / 255.0
}

pub fn tone_of(data: &[u8], a: &Area) -> Option<String> {
    let m = ppm(data)?;
    let n = (m.w * m.h) as f64;
    let mut sd = 0.0;
    for (c, l) in LUMA.iter().enumerate() {
        let (mut s, mut q) = (0.0, 0.0);
        for p in m.px.iter().skip(c).step_by(3) {
            let v = *p as f64 / 255.0;
            s += v;
            q += v * v;
        }
        sd += l * (q / n - (s / n).powi(2)).max(0.0).sqrt();
    }
    let mut mean = median_mean(&m, 0, 0, m.w, m.h);
    if let Some([ix, iy, iw, ih]) = a.inner {
        let [x, y, w, h] = a.outer;
        // the inner rectangle in image pixels, clipped to the image
        let clip = |pos: i64, len: i64, size: i64, img: usize| {
            let r = img as f64 / size as f64;
            let (mut p, mut l) = ((pos as f64 * r) as i64, (len as f64 * r) as i64);
            if p < 0 {
                l += p;
                p = 0;
            }
            (p, l.min(img as i64 - p))
        };
        let (cx, cw) = clip(ix - x, iw, w, m.w);
        let (cy, ch) = clip(iy - y, ih, h, m.h);
        if cw > 0 && ch > 0 {
            let inn = (cw * ch) as f64;
            if n - inn >= n * 0.08 {
                let mi = median_mean(&m, cx as usize, cy as usize, cw as usize, ch as usize);
                mean = (mean * n - mi * inn) / (n - inn);
            }
        }
    }
    Some(format!("{mean:.6} {sd:.6}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn area(s: &str) -> Area {
        Area::parse(&s.split(' ').map(String::from).collect::<Vec<_>>()).unwrap()
    }
    #[test]
    fn flat_and_truncated() {
        let mut p = b"P6\n4 2\n255\n".to_vec();
        p.extend([255u8; 24]);
        assert_eq!(tone_of(&p, &area("1 0 0 4 2")).unwrap(), "1.000000 0.000000");
        p.pop();
        assert!(tone_of(&p, &area("1 0 0 4 2")).is_none());
    }
    #[test]
    fn inner_is_left_out() {
        // left half black, right half white; leaving out the right half gives black
        let mut p = b"P6 8 4 255\n".to_vec();
        for _ in 0..4 {
            p.extend([0u8; 12]);
            p.extend([255u8; 12]);
        }
        assert_eq!(tone_of(&p, &area("1 0 0 8 4 4 0 4 4")).unwrap().split(' ').next(), Some("0.000000"));
        assert!(tone_of(&p, &area("1 0 0 8 4 -9 -9 5 5")).is_some());
    }
}
