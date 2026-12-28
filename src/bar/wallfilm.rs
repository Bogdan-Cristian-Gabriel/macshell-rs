//! The animated wallpaper inside the glass (Settings → "Animated wallpaper in glass"). As in the original a small copy is played, never
//! the full video; but only once for everything that is glass, by a single ffmpeg that hands over plain pictures.

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use resvg::tiny_skia::{IntSize, Pixmap};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const FPS: u32 = 30;
/// builds the copy (the original's script, so both share it) and says where it is
const COPY: &str = r#"v="$1"; w=720; f=30
d="${XDG_CACHE_HOME:-$HOME/.cache}/macshell/glass"; mkdir -p "$d"
find "$d" -name "*.mp4" -mtime +60 -delete 2>/dev/null
k="$(printf "%s:%s:%s:%s" "$v" "$(stat -c %Y "$v" 2>/dev/null)" "$w" "$f" | md5sum | cut -c1-16)"
o="$d/$k.mp4"
if [ ! -s "$o" ]; then
  t="$d/$k.part.mp4"
  nice -n 15 ffmpeg -loglevel error -y -i "$v" -an -sn -dn -vf "fps=$f,scale='min($w,iw)':-2" -c:v libx264 -preset veryfast -crf 30 -pix_fmt yuv420p -g 60 -movflags +faststart -f mp4 "$t" </dev/null >/dev/null 2>&1 && mv -f "$t" "$o" || { rm -f "$t"; exit 1; }
fi
printf "%s" "$o""#;

/// a picture in half the size of the screen, as the still wallpaper is kept
pub struct Frame { pub size: (u32, u32), pub pic: Arc<Pixmap> }
#[derive(Clone, PartialEq, Debug)]
pub struct Play { pub video: String, pub size: (u32, u32) }
struct Shared { want: Mutex<(Option<Play>, bool)>, bell: Condvar, busy: AtomicBool }
/// plays what it is told to, until it is dropped
pub struct Film(Arc<Shared>);
impl Drop for Film { fn drop(&mut self) { self.tell(None, true); } }
impl Film {
    pub fn new(tx: Sender<Frame>) -> Film {
        let s = Arc::new(Shared { want: Default::default(), bell: Condvar::new(), busy: AtomicBool::new(false) });
        let c = s.clone();
        std::thread::spawn(move || run(&c, &tx));
        Film(s)
    }
    fn tell(&self, p: Option<Play>, end: bool) {
        let Ok(mut w) = self.0.want.lock() else { return };
        if *w != (p.clone(), end) { *w = (p, end); self.0.bell.notify_all(); }
    }
    /// None: nobody sees it, ffmpeg goes away
    pub fn play(&self, p: Option<Play>) { self.tell(p, false); }
    /// the last picture is on the screen, the next may come
    pub fn shown(&self) { self.0.busy.store(false, Ordering::Relaxed); }
}
struct Ffmpeg(Child);
impl Drop for Ffmpeg { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

fn run(s: &Shared, tx: &Sender<Frame>) -> Option<()> {
    let mut copy: Option<(String, String)> = None;
    loop {
        let play = {
            let mut w = s.want.lock().ok()?;
            loop {
                if w.1 { return None; }
                if let Some(p) = &w.0 { break p.clone(); }
                w = s.bell.wait(w).ok()?;
            }
        };
        let still = || s.want.lock().is_ok_and(|w| w.0.as_ref() == Some(&play));
        if copy.as_ref().is_none_or(|c| c.0 != play.video) {
            let o = Command::new("sh").args(["-c", COPY, "sh", &play.video]).stdin(Stdio::null()).output().ok();
            // without a copy the video itself, as in the original
            let to = o.filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_else(|| play.video.clone());
            copy = Some((play.video.clone(), to));
            if !still() { continue; }
        }
        let (w, h) = play.size;
        let file = &copy.as_ref()?.1;
        let look = format!("fps={FPS},scale={w}:{h}:flags=fast_bilinear:force_original_aspect_ratio=increase,crop={w}:{h},format=rgba");
        let child = Command::new("ffmpeg").args(["-nostdin", "-loglevel", "error", "-threads", "1", "-stream_loop", "-1", "-i", file, "-an", "-sn", "-dn", "-vf", &look, "-f", "rawvideo", "-"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let began = Instant::now();
        if let Ok(c) = child {
            let mut c = Ffmpeg(c);
            let mut out = c.0.stdout.take()?;
            // a picture is more than a megabyte: fewer, larger pieces
            unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&out), libc::F_SETPIPE_SZ, 1 << 20) };
            let mut due = Instant::now();
            while still() {
                let mut px = vec![0u8; (w * h * 4) as usize];
                if out.read_exact(&mut px).is_err() { break; }
                due += Duration::from_secs(1) / FPS;
                match due.checked_duration_since(Instant::now()) { Some(t) => std::thread::sleep(t), None => due = Instant::now() }
                // whoever draws is behind: this one is left out
                if s.busy.swap(true, Ordering::Relaxed) { continue; }
                let pic = Pixmap::from_vec(px, IntSize::from_wh(w, h)?)?;
                tx.send(Frame { size: play.size, pic: Arc::new(pic) }).ok()?;
            }
        }
        // a video that can't be played isn't tried all the time
        if still() && began.elapsed() < Duration::from_secs(2) {
            let w = s.want.lock().ok()?;
            drop(s.bell.wait_timeout(w, Duration::from_secs(30)).ok()?);
        }
    }
}
