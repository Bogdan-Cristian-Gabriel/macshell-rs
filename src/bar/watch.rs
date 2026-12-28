//! Pictures of single windows, for the Dock's glass and its previews. The compositor copies a window into shared memory
//! or, if the Dock is drawn by the graphics chip, into memory of that,
//! at the pace it is asked to; what hasn't changed isn't passed on. Everything runs on a connection of its own: if the compositor ever
//! ends it, the bar doesn't notice and the thread starts over.

use super::gpu::{Dma, Gpu, Tex};
use resvg::tiny_skia::Pixmap;
use smithay_client_toolkit::reexports::{calloop, client};
use client::globals::{GlobalListContents, registry_queue_init};
use client::protocol::{wl_buffer::WlBuffer, wl_registry::{self, WlRegistry}, wl_shm::{Format, WlShm}, wl_shm_pool::WlShmPool};
use client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, backend::WaylandError, event_created_child};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1 as Params}, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 as Dmabuf};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1::{self as handle, ExtForeignToplevelHandleV1 as Handle}, ext_foreign_toplevel_list_v1::{self as list, ExtForeignToplevelListV1 as List}};
use wayland_protocols::ext::image_capture_source::v1::client::{ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1 as Sources, ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Source};
use wayland_protocols::ext::workspace::v1::client::{ext_workspace_group_handle_v1::{self as group, ExtWorkspaceGroupHandleV1 as Group}, ext_workspace_handle_v1::{self as workspace, ExtWorkspaceHandleV1 as Workspace}, ext_workspace_manager_v1::{self as workspaces, ExtWorkspaceManagerV1 as Workspaces}};
use hyprland::hyprland_workspace_image_capture_source_manager_v1::{CaptureMode, HyprlandWorkspaceImageCaptureSourceManagerV1 as Spaces};
use wayland_protocols::ext::image_copy_capture::v1::client::{ext_image_copy_capture_frame_v1::{self as frame, ExtImageCopyCaptureFrameV1 as Frame}, ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1 as Copier, Options}, ext_image_copy_capture_session_v1::{self as session, ExtImageCopyCaptureSessionV1 as Session}};

/// Hyprland's own extension: pictures of whole workspaces
#[allow(clippy::all, non_upper_case_globals, unused)]
mod hyprland {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::ext::{image_capture_source::v1::client::*, workspace::v1::client::*};
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::ext::{image_capture_source::v1::client::__interfaces::*, workspace::v1::client::__interfaces::*};
        wayland_scanner::generate_interfaces!("./protocols/hyprland-workspace-image-capture-source-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("./protocols/hyprland-workspace-image-capture-source-v1.xml");
}

/// the same window can be watched for several purposes at once
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    /// behind the glass
    Glass,
    /// behind the glass of a panel
    Pane,
    /// preview in the Dock
    Thumb,
    /// lifted out of the Dock
    Full,
    /// not a window: all of a workspace's as they are on the screen, animations included (`id` is its name). Always the same size,
    /// so it works while windows grow and shrink; but Hyprland draws the whole screen again for each: only for short moments
    Space,
    /// the same behind a panel, which needs another part than the Dock
    SpacePane,
}
impl What {
    pub fn space(self) -> bool { matches!(self, What::Space | What::SpacePane) }
}
/// `Want::every` of what is only kept ready
pub const ASLEEP: Duration = Duration::from_secs(1 << 20);
#[derive(Clone, PartialEq, Debug)]
pub struct Want {
    pub what: What,
    /// Hyprland's stableId of the window
    pub id: String,
    /// the part that is needed (x, y, w, h as fractions of the window) and the size it is wanted in
    pub part: [f32; 4],
    pub size: (u32, u32),
    /// not more often than this
    pub every: Duration,
}
pub enum Pic {
    /// the wanted part in the wanted size
    Cpu(Pixmap),
    /// the whole window, and the wanted size. It is drawn over once nobody holds it any more
    Dma(Arc<Dma>, (u32, u32)),
}
pub struct Shot {
    pub what: What,
    pub id: String,
    pub part: [f32; 4],
    pub pic: Pic,
}
/// wakes a thread that is waiting for files or sockets
pub struct Bell(OwnedFd);
impl Bell {
    pub fn new() -> Option<Bell> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        (fd >= 0).then(|| Bell(unsafe { OwnedFd::from_raw_fd(fd) }))
    }
    pub fn ring(&self) {
        let one = 1u64;
        unsafe { libc::write(self.0.as_raw_fd(), (&raw const one).cast(), 8) };
    }
    /// until it rings, one of `fds` has something or `ms` are over (-1 = never); which of them have
    pub fn wait<const N: usize>(&self, fds: [i32; N], ms: i32) -> [bool; N] {
        let mut p: Vec<libc::pollfd> = fds.iter().chain([&self.0.as_raw_fd()]).map(|f| libc::pollfd { fd: *f, events: libc::POLLIN, revents: 0 }).collect();
        unsafe { libc::poll(p.as_mut_ptr(), p.len() as _, ms) };
        let mut n = 0u64;
        if p[N].revents != 0 { unsafe { libc::read(self.0.as_raw_fd(), (&raw mut n).cast(), 8) }; }
        std::array::from_fn(|i| p[i].revents != 0)
    }
}

/// what is wanted now; an empty list costs nothing
#[derive(Clone)]
pub struct Watch(Arc<(Mutex<Vec<Want>>, Bell, AtomicBool)>);
impl Watch {
    pub fn start(tx: calloop::channel::Sender<Shot>) -> Option<Watch> {
        let w = Watch(Arc::new((Mutex::new(vec![]), Bell::new()?, AtomicBool::new(false))));
        let c = w.clone();
        std::thread::spawn(move || loop {
            // no connection while there is nothing to look at
            while c.wanted().is_empty() { c.0.1.wait([], -1); }
            if run(&c, &tx).is_none() { std::thread::sleep(Duration::from_secs(2)); }
        });
        Some(w)
    }
    /// pictures in the graphics memory from now on, or no longer
    pub fn on_chip(&self, on: bool) { if self.0.2.swap(on, Ordering::Relaxed) != on { self.0.1.ring(); } }
    pub fn want(&self, v: Vec<Want>) {
        let mut w = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if *w == v { return; }
        *w = v;
        self.0.1.ring();
    }
    fn wanted(&self) -> Vec<Want> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct Buffer {
    pool: WlShmPool,
    buf: WlBuffer,
    map: *mut u8,
    len: usize,
    w: u32,
    h: u32,
    format: Format,
}
impl Buffer {
    fn new(shm: &WlShm, qh: &QueueHandle<State>, w: u32, h: u32, format: Format) -> Option<Buffer> {
        let len = w as usize * h as usize * 4;
        if len == 0 { return None; }
        unsafe {
            let fd = libc::memfd_create(c"macbar-rs".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 { return None; }
            let fd = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(fd.as_raw_fd(), len as i64) != 0 { return None; }
            let map = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0);
            if map == libc::MAP_FAILED { return None; }
            let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
            let buf = pool.create_buffer(0, w as i32, h as i32, w as i32 * 4, format, qh, ());
            Some(Buffer { pool, buf, map: map.cast(), len, w, h, format })
        }
    }
    /// the wanted part, every pixel the average of what it covers
    fn part(&self, [x, y, w, h]: [f32; 4], size: (u32, u32)) -> Option<Pixmap> {
        let from = unsafe { std::slice::from_raw_parts(self.map, self.len) };
        crop(from, (self.w as usize, self.h as usize), self.format, [x, y, w, h], size)
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        self.buf.destroy();
        self.pool.destroy();
        unsafe { libc::munmap(self.map.cast(), self.len) };
    }
}
fn crop(from: &[u8], (sw, sh): (usize, usize), format: Format, [x, y, w, h]: [f32; 4], size: (u32, u32)) -> Option<Pixmap> {
    let mut o = Pixmap::new(size.0.max(1), size.1.max(1))?;
    let (ow, oh) = (o.width() as usize, o.height() as usize);
    // whole source pixels: this runs for every picture of a playing video
    let span = |i: usize, a: f32, l: f32, n: usize, m: usize| {
        let s = ((a + l * i as f32 / m as f32) * n as f32).round().clamp(0.0, n as f32 - 1.0) as usize;
        let e = ((a + l * (i + 1) as f32 / m as f32) * n as f32).round() as usize;
        (s, e.clamp(s + 1, n))
    };
    let cols: Vec<_> = (0..ow).map(|i| span(i, x, w, sw, ow)).collect();
    let (left, right) = (cols[0].0, cols[ow - 1].1);
    // the rows of one line added up first: that goes many bytes at a time
    let mut sum = vec![0u32; (right - left) * 4];
    let opaque = matches!(format, Format::Xrgb8888 | Format::Xbgr8888);
    let swap = matches!(format, Format::Argb8888 | Format::Xrgb8888);
    for (j, row) in o.data_mut().chunks_exact_mut(ow * 4).enumerate() {
        let (y0, y1) = span(j, y, h, sh, oh);
        sum.fill(0);
        for r in y0..y1 {
            for (s, p) in sum.iter_mut().zip(&from[(r * sw + left) * 4..(r * sw + right) * 4]) { *s += *p as u32; }
        }
        for (d, (x0, x1)) in row.chunks_exact_mut(4).zip(&cols) {
            let mut s = [0u32; 4];
            for p in sum[(x0 - left) * 4..(x1 - left) * 4].chunks_exact(4) {
                for c in 0..4 { s[c] += p[c]; }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let mut q = s.map(|v| ((v + n / 2) / n) as u8);
            if swap { q.swap(0, 2); }
            if opaque { q[3] = 255; }
            for c in 0..3 { d[c] = q[c].min(q[3]); }
            d[3] = q[3];
        }
    }
    Some(o)
}

/// a buffer of the graphics chip
struct Chip { dma: Arc<Dma>, buf: WlBuffer, tex: Tex }
impl Drop for Chip { fn drop(&mut self) { self.buf.destroy(); } }

struct Cap {
    chips: Vec<Chip>,
    /// the one being written, the one that was handed over
    turn: usize,
    given: Option<(usize, Want)>,
    /// layouts the compositor can write
    layouts: Vec<(u32, u64)>,
    dev: Option<u64>,
    id: String,
    what: What,
    source: Source,
    session: Session,
    frame: Option<Frame>,
    buf: Option<Buffer>,
    size: (u32, u32),
    format: Option<Format>,
    /// the compositor has said what it needs
    ready: bool,
    next: Instant,
    /// the newest picture was handed over for this
    sent: Option<(Want, Pixmap)>,
    /// how many in a row were the same: the compositor doesn't wait for a change by itself
    same: u32,
    /// failures in a row
    bad: u32,
}
impl Drop for Cap {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() { f.destroy(); }
        self.session.destroy();
        self.source.destroy();
    }
}
#[derive(Default)]
struct State {
    windows: Vec<(Handle, String)>,
    caps: Vec<Cap>,
    spaces: Vec<(Workspace, String)>,
    /// sessions with a finished picture
    done: Vec<Session>,
}

/// longest pause between two looks at a window that doesn't change
const REST: Duration = Duration::from_millis(100);

fn run(w: &Watch, tx: &calloop::channel::Sender<Shot>) -> Option<()> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).ok()?;
    let _list: List = globals.bind(&qh, 1..=1, ()).ok()?;
    let dmabuf: Option<Dmabuf> = globals.bind(&qh, 3..=4, ()).ok();
    let on_chip = w.0.2.load(Ordering::Relaxed) && dmabuf.is_some();
    let mut gpu: Option<Gpu> = None;
    let mut small: Option<Tex> = None;
    let sources: Sources = globals.bind(&qh, 1..=1, ()).ok()?;
    let copier: Copier = globals.bind(&qh, 1..=1, ()).ok()?;
    let whole: Option<Spaces> = globals.bind(&qh, 1..=1, ()).ok();
    let _spaces: Option<Workspaces> = whole.as_ref().and_then(|_| globals.bind(&qh, 1..=1, ()).ok());
    let mut st = State::default();
    queue.roundtrip(&mut st).ok()?;
    let mut idle: Option<Instant> = None;
    let mut had: Vec<Want> = vec![];
    loop {
        queue.dispatch_pending(&mut st).map_err(|e| eprintln!("macbar-rs: pictures of windows: {e}")).ok()?;
        if on_chip != (w.0.2.load(Ordering::Relaxed) && dmabuf.is_some()) || gpu.as_ref().is_some_and(|g| g.failed()) {
            if gpu.as_ref().is_some_and(|g| g.failed()) { w.0.2.store(false, Ordering::Relaxed); }
            st.caps.clear();
            return conn.flush().ok();
        }
        let wants = w.wanted();
        let now = Instant::now();
        // a window came, went or changed its place: the others are likely to change as well, so none of them rests
        if wants != had {
            for c in &mut st.caps { (c.same, c.next) = (0, c.next.min(now)); }
            had = wants.clone();
        }
        // nothing wanted for a while: give everything back
        if wants.is_empty() {
            if idle.get_or_insert(now).elapsed() > Duration::from_secs(10) {
                st.caps.clear();
                conn.flush().ok()?;
                return Some(());
            }
        } else { idle = None; }
        for s in std::mem::take(&mut st.done) {
            let Some(c) = st.caps.iter_mut().find(|c| c.session == s) else { continue };
            if let Some(want) = wants.iter().find(|w| (&w.id, w.what) == (&c.id, c.what)) {
                if let Some(g) = &gpu { if small.is_none() { small = g.canvas(64, 32, false); } }
                match (&gpu, &small) { (Some(g), Some(s)) => hand(c, want, tx, g, s), _ => deliver(c, want, tx) }
            }
        }
        // a window that is no longer wanted keeps its buffers for the moment only if one is under way
        st.caps.retain(|c| wants.iter().any(|w| (&w.id, w.what) == (&c.id, c.what)) || c.frame.is_some());
        let mut wake: Option<Instant> = idle.map(|i| i + Duration::from_secs(10));
        for want in &wants {
            let Some(i) = st.caps.iter().position(|c| (&c.id, c.what) == (&want.id, want.what)) else {
                let source = if want.what.space() {
                    whole.as_ref().zip(st.spaces.iter().find(|w| w.1 == want.id)).map(|(m, w)| m.create_source(&w.0, CaptureMode::WindowsOnly, &qh, ()))
                } else { st.windows.iter().find(|w| w.1 == want.id).map(|w| sources.create_source(&w.0, &qh, ())) };
                if let Some(source) = source {
                    let session = copier.create_session(&source, Options::empty(), &qh, ());
                    st.caps.push(Cap { chips: vec![], turn: 0, given: None, layouts: vec![], dev: None, id: want.id.clone(), what: want.what, source, session, frame: None, buf: None, size: (0, 0), format: None, ready: false, next: now, sent: None, same: 0, bad: 0 });
                }
                continue;
            };
            let c = &mut st.caps[i];
            // another part of a picture that is there already
            if c.sent.as_ref().is_some_and(|s| (s.0.part, s.0.size) != (want.part, want.size)) && c.frame.is_none() { deliver(c, want, tx); }
            if let Some(i) = c.given.as_ref().filter(|g| (g.1.part, g.1.size) != (want.part, want.size)).map(|g| g.0) { give(c, i, want, tx); }
            if c.frame.is_some() || !c.ready { continue; }
            if want.every == ASLEEP {
                // it is likely to be needed again soon, but not for ever
                if !c.chips.is_empty() || c.buf.is_some() {
                    let end = c.next + Duration::from_secs(10);
                    if now >= end { c.chips.clear(); (c.buf, c.given, c.sent) = (None, None, None); } else { wake = Some(wake.map_or(end, |w| w.min(end))); }
                }
                continue;
            }
            if now < c.next {
                wake = Some(wake.map_or(c.next, |w| w.min(c.next)));
                continue;
            }
            let size = c.size;
            let buf = if on_chip {
                if gpu.is_none() {
                    gpu = Gpu::open(c.dev);
                    if gpu.is_none() { w.0.2.store(false, Ordering::Relaxed); return conn.flush().ok(); }
                }
                let (Some(g), Some(d)) = (&gpu, &dmabuf) else { continue };
                if c.chips.first().is_some_and(|b| (b.dma.w, b.dma.h) != size) { c.chips.clear(); c.given = None; }
                let last = c.given.as_ref().map(|g| g.0);
                // neither the last one, for comparing, nor one that is still being looked at
                c.turn = match (0..c.chips.len()).find(|i| Some(*i) != last && Arc::strong_count(&c.chips[*i].dma) == 1) {
                    Some(i) => i,
                    None if c.chips.len() < 3 => match Chip::new(g, d, &qh, size, &c.layouts) {
                        Some(b) => { c.chips.push(b); c.chips.len() - 1 }
                        None => { eprintln!("macbar-rs: windows can't be copied into the graphics memory"); w.0.2.store(false, Ordering::Relaxed); return conn.flush().ok(); }
                    },
                    None => { c.next = now + Duration::from_millis(8); wake = Some(wake.map_or(c.next, |w| w.min(c.next))); continue }
                };
                &c.chips[c.turn].buf
            } else {
                let Some(f) = c.format else { continue };
                if c.buf.as_ref().is_none_or(|b| (b.w, b.h) != size || b.format != f) { c.buf = Buffer::new(&shm, &qh, size.0, size.1, f); }
                match &c.buf { Some(b) => &b.buf, None => continue }
            };
            let fr = c.session.create_frame(&qh, c.session.clone());
            fr.attach_buffer(buf);
            fr.damage_buffer(0, 0, size.0 as i32, size.1 as i32);
            fr.capture();
            c.frame = Some(fr);
            // from when it was due: being a little late each time would add up to fewer pictures
            let due = if now.duration_since(c.next) < want.every { c.next } else { now };
            c.next = due + if want.what.space() { want.every } else { (want.every * (1 + c.same.saturating_sub(4))).min(REST.max(want.every)) };
        }
        conn.flush().map_err(|e| eprintln!("macbar-rs: pictures of windows, sending: {e}")).ok()?;
        let Some(guard) = queue.prepare_read() else { continue };
        let ms = wake.map_or(-1, |t| t.saturating_duration_since(Instant::now()).as_millis() as i32 + 1);
        if w.0.1.wait([guard.connection_fd().as_raw_fd()], ms)[0] { match guard.read() {
            // woken for nothing: no reason to give up (and to start again only 2 s later)
            Err(WaylandError::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
            Err(e) => { eprintln!("macbar-rs: pictures of windows, reading: {e}"); return None; }
            Ok(_) => {}
        } }
    }
}
fn deliver(c: &mut Cap, want: &Want, tx: &calloop::channel::Sender<Shot>) {
    let Some(pic) = c.buf.as_ref().and_then(|b| b.part(want.part, want.size)) else { return };
    if c.sent.as_ref().is_some_and(|s| s.0.part == want.part && s.1 == pic) {
        c.same += 1;
        return;
    }
    c.same = 0;
    c.sent = Some((want.clone(), pic.clone()));
    let _ = tx.send(Shot { id: c.id.clone(), what: c.what, part: want.part, pic: Pic::Cpu(pic) });
}
fn give(c: &mut Cap, i: usize, want: &Want, tx: &calloop::channel::Sender<Shot>) {
    c.given = Some((i, want.clone()));
    let _ = tx.send(Shot { id: c.id.clone(), what: c.what, part: want.part, pic: Pic::Dma(c.chips[i].dma.clone(), (want.size.0.max(1), want.size.1.max(1))) });
}
/// a new picture in the graphics memory: pass it on if it isn't the same as the last one
fn hand(c: &mut Cap, want: &Want, tx: &calloop::channel::Sender<Shot>, g: &Gpu, small: &Tex) {
    let i = c.turn;
    let Some(new) = c.chips.get(i) else { return };
    if let Some(old) = c.given.as_ref().filter(|o| o.1.part == want.part).and_then(|o| c.chips.get(o.0)) {
        if !g.differ(&new.tex, &old.tex, want.part, small) { c.same += 1; return; }
    }
    c.same = 0;
    give(c, i, want, tx);
}
impl Cap {
    /// the first word of new conditions (in any order, up to `Done`): the old ones are void
    fn renew(&mut self) { if std::mem::take(&mut self.ready) { self.layouts.clear(); } }
}
impl Chip {
    fn new(g: &Gpu, d: &Dmabuf, qh: &QueueHandle<State>, (w, h): (u32, u32), layouts: &[(u32, u64)]) -> Option<Chip> {
        if super::gpu::pretend("capture") { return None; }
        // with transparency if there is a choice
        let format = [u32::from_le_bytes(*b"AR24"), u32::from_le_bytes(*b"XR24")].into_iter().find(|f| layouts.iter().any(|l| l.0 == *f))?;
        let m: Vec<u64> = layouts.iter().filter(|l| l.0 == format && l.1 != 0x00ff_ffff_ffff_ffff).map(|l| l.1).collect();
        if m.is_empty() || w == 0 || h == 0 { return None; }
        let dma = g.share(w, h, format, &m)?;
        let tex = g.import(&dma, false)?;
        let p = d.create_params(qh, ());
        for (i, (fd, off, stride)) in dma.planes.iter().enumerate() { p.add(fd.as_fd(), i as u32, *off, *stride, (dma.modifier >> 32) as u32, dma.modifier as u32); }
        let buf = p.create_immed(w as i32, h as i32, format, Flags::empty(), qh, ());
        p.destroy();
        Some(Chip { dma: Arc::new(dma), buf, tex })
    }
}

impl Dispatch<List, ()> for State {
    fn event(s: &mut State, _: &List, e: list::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        if let list::Event::Toplevel { toplevel } = e { s.windows.push((toplevel, String::new())); }
    }
    event_created_child!(State, List, [list::EVT_TOPLEVEL_OPCODE => (Handle, ())]);
}
impl Dispatch<Handle, ()> for State {
    fn event(s: &mut State, h: &Handle, e: handle::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        match e {
            handle::Event::Identifier { identifier } => if let Some(w) = s.windows.iter_mut().find(|w| w.0 == *h) { w.1 = identifier },
            handle::Event::Closed => {
                if let Some(i) = s.windows.iter().position(|w| w.0 == *h) {
                    let id = s.windows.remove(i).1;
                    s.caps.retain(|c| c.id != id);
                }
                h.destroy();
            }
            _ => {}
        }
    }
}
impl Dispatch<Workspaces, ()> for State {
    fn event(s: &mut State, _: &Workspaces, e: workspaces::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        if let workspaces::Event::Workspace { workspace } = e { s.spaces.push((workspace, String::new())); }
    }
    event_created_child!(State, Workspaces, [workspaces::EVT_WORKSPACE_GROUP_OPCODE => (Group, ()), workspaces::EVT_WORKSPACE_OPCODE => (Workspace, ())]);
}
impl Dispatch<Workspace, ()> for State {
    fn event(s: &mut State, h: &Workspace, e: workspace::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        match e {
            workspace::Event::Name { name } => if let Some(w) = s.spaces.iter_mut().find(|w| w.0 == *h) { w.1 = name },
            workspace::Event::Removed => {
                if let Some(i) = s.spaces.iter().position(|w| w.0 == *h) {
                    let name = s.spaces.remove(i).1;
                    s.caps.retain(|c| !c.what.space() || c.id != name);
                }
                h.destroy();
            }
            _ => {}
        }
    }
}
impl Dispatch<Group, ()> for State {
    fn event(_: &mut State, g: &Group, e: group::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        if matches!(e, group::Event::Removed) { g.destroy(); }
    }
}
impl Dispatch<Session, ()> for State {
    fn event(s: &mut State, o: &Session, e: session::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {
        let Some(i) = s.caps.iter().position(|c| c.session == *o) else { return };
        let c = &mut s.caps[i];
        match e {
            session::Event::BufferSize { width, height } => { c.renew(); c.size = (width, height); }
            session::Event::DmabufDevice { device } => c.dev = device.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_ne_bytes),
            session::Event::DmabufFormat { format, modifiers } => { c.renew(); c.layouts.extend(modifiers.chunks_exact(8).map(|b| (format, u64::from_ne_bytes(b.try_into().unwrap_or_default())))) }
            session::Event::ShmFormat { format: WEnum::Value(f @ (Format::Argb8888 | Format::Xrgb8888 | Format::Abgr8888 | Format::Xbgr8888)) } => c.format = Some(f),
            session::Event::Done => c.ready = true,
            // it can't be used any more; the next round makes a new one
            session::Event::Stopped => drop(s.caps.remove(i)),
            _ => {}
        }
    }
}
impl Dispatch<Frame, Session> for State {
    fn event(s: &mut State, f: &Frame, e: frame::Event, o: &Session, _: &Connection, _: &QueueHandle<State>) {
        if !matches!(e, frame::Event::Ready | frame::Event::Failed { .. }) { return; }
        if let Some(c) = s.caps.iter_mut().find(|c| c.session == *o) {
            c.frame = None;
            if matches!(e, frame::Event::Ready) { c.bad = 0; s.done.push(o.clone()) } else {
                // usually a window that has just changed its size
                c.buf = None;
                c.chips.clear();
                c.given = None;
                // while it grows or shrinks this happens at every step; what never works is tried less often
                (c.same, c.bad) = (0, c.bad + 1);
                c.next = Instant::now() + Duration::from_millis(if c.bad < 60 { 8 } else { 200 });
            }
        }
        f.destroy();
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut State, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<State>) {}
}
macro_rules! silent {
    ($($t:ty),*) => {$(impl Dispatch<$t, ()> for State { fn event(_: &mut State, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<State>) {} })*};
}
silent!(Spaces, Dmabuf, Params, WlShm, WlShmPool, WlBuffer, Sources, Source, Copier);

/// `--watch ID…`: what pictures of these windows cost; nothing is stored
pub fn probe(ids: &[String]) -> Option<()> {
    let mut ev: calloop::EventLoop<Vec<(f32, u32, bool)>> = calloop::EventLoop::try_new().ok()?;
    let (tx, rx) = calloop::channel::channel();
    let t0 = Instant::now();
    ev.handle().insert_source(rx, move |e, _, v: &mut Vec<_>| if let calloop::channel::Event::Msg(Shot { pic, .. }) = e {
        v.push((t0.elapsed().as_secs_f32() * 1000.0, match &pic { Pic::Cpu(p) => p.width(), Pic::Dma(d, _) => d.w }, matches!(pic, Pic::Dma(..))));
    }).ok()?;
    let w = Watch::start(tx)?;
    w.on_chip(std::env::var_os("MACBAR_NO_GPU").is_none());
    w.want(ids.iter().map(|i| Want { id: i.clone(), what: What::Glass, part: [0.0, 0.7, 1.0, 0.3], size: (800, 128), every: Duration::from_millis(33) }).collect());
    let mut v = vec![];
    while t0.elapsed() < Duration::from_secs(5) { ev.dispatch(Duration::from_millis(100), &mut v).ok()?; }
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    eprintln!("{} pictures in 5 s, first after {:?} ms (width, on the graphics chip: {:?}), cpu {:.0} ms", v.len(), v.first().map(|f| f.0), v.first().map(|f| (f.1, f.2)), (u.ru_utime.tv_sec + u.ru_stime.tv_sec) as f64 * 1000.0 + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) as f64 / 1000.0);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_part_is_averaged_and_reordered() {
        // 4 x 2, BGRX: left half blue, right half red
        let mut v = vec![];
        for _ in 0..2 { for x in 0..4 { v.extend(if x < 2 { [200, 0, 0, 0] } else { [0, 0, 100, 0] }); } }
        let p = crop(&v, (4, 2), Format::Xrgb8888, [0.0, 0.0, 1.0, 1.0], (2, 1)).unwrap();
        assert_eq!(p.data(), [0, 0, 200, 255, 100, 0, 0, 255]);
        let p = crop(&v, (4, 2), Format::Xrgb8888, [0.25, 0.5, 0.5, 0.5], (1, 1)).unwrap();
        assert_eq!(p.data(), [50, 0, 100, 255]);
    }
}
