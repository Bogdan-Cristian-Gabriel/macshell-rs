//! The Dock on the screen: its surfaces, the threads that feed it, and carrying out what was clicked.

use super::dock::{self, Desk, Do, Dock, View};
use super::wallfilm;
use super::watch::{Bell, Shot, Watch};
use super::*;
use sctk::reexports::calloop::channel::Sender;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Mutex;

pub enum News {
    /// settings or pinned applications were changed
    Files,
    Trash(bool),
    /// windows begin to move
    Stir,
    Desk(Desk),
    Icons(Vec<(String, Option<Arc<Pixmap>>)>),
    /// by screen: the pictures, and the files they came from
    Walls(HashMap<String, Arc<Pixmap>>, Option<[f32; 3]>, HashMap<String, String>),
    Shot(Shot),
    /// next picture of the animated wallpaper
    Frame(wallfilm::Frame),
}
/// what the feeding thread has to know
#[derive(Clone, PartialEq, Default)]
struct Ask {
    /// there is a Dock to be seen, over windows that can move
    seen: bool,
    moving: bool,
    /// the wallpaper chosen here, and whether it is only the still picture of a video
    wallpaper: String,
    video: bool,
    liquid: bool,
    screens: Vec<(String, u32, u32)>,
    /// glass on the desktop as well
    desk: bool,
    /// a panel with real-time glass is open
    panel: bool,
}
struct Screen {
    view: View,
    output: wl_output::WlOutput,
    sheet: Sheet,
    /// nothing is drawn at the moment
    blank: bool,
    /// has been on screen, if only empty: before that the edge that calls a hidden Dock feels no pointer
    mapped: bool,
    menu: Option<(Sheet, Cover)>,
    tear: Option<(Sheet, SlotPool)>,
    /// keeps the room free when it never hides
    zone: Option<LayerSurface>,
}
pub struct Docks {
    pub d: Dock,
    screens: Vec<Screen>,
    tx: Sender<News>,
    watch: Option<Watch>,
    /// the wallpaper's file on every screen
    pub files: HashMap<String, String>,
    /// the wallpapers as files, for when the video in the glass is switched off
    stills: HashMap<String, Arc<Pixmap>>,
    film: wallfilm::Film,
    ask: Arc<(Mutex<Ask>, Bell)>,
    asked: HashSet<String>,
    strangers: HashSet<String>,
    hypr: mpsc::Sender<String>,
    raise: f32,
    /// only the wallpaper is wanted: next to MacShell, with nothing but widgets
    pub hidden: bool,
}

// ── feeding ──

fn trash() -> PathBuf { apps::data_dirs().remove(0).join("Trash/files") }
fn trash_full() -> bool { std::fs::read_dir(trash()).is_ok_and(|mut d| d.next().is_some()) }

/// Hyprland's events, the settings files and the trash; asks for the windows after every change and, while the Dock can be
/// seen above some, a few times a second: moving a window announces nothing
fn feed(tx: &Sender<News>, ask: &(Mutex<Ask>, Bell)) -> Option<()> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("hypr").join(std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?);
    let mut events = UnixStream::connect(dir.join(".socket2.sock")).ok()?;
    let files = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    let mut files = (files >= 0).then(|| unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(files) })?;
    let add = |p: PathBuf, what: u32| {
        let _ = std::fs::create_dir_all(&p);
        std::ffi::CString::new(p.into_os_string().into_encoded_bytes()).map_or(-1, |c| unsafe { libc::inotify_add_watch(files.as_raw_fd(), c.as_ptr(), what) })
    };
    let bin = add(trash(), libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM);
    add(dock::dir(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO);
    tx.send(News::Trash(trash_full())).ok()?;
    let (mut last, mut had) = (Desk::default(), Ask::default());
    let mut path = None;
    // what was found on the screen last, and whether that is newer than what was chosen here: another program may set it too
    let (mut found, mut theirs) = (None::<String>, false);
    let start = Instant::now();
    // when to look: at the windows, at the wallpaper, at the files
    let (mut due, mut wall, mut read) = (Some(start), Some(start), [None::<Instant>; 2]);
    let mut hot = start;
    let mut rest = String::new();
    loop {
        let a = ask.0.lock().ok()?.clone();
        let now = Instant::now();
        if a != had {
            if (&a.screens, &a.wallpaper, a.liquid) != (&had.screens, &had.wallpaper, had.liquid) { (path, wall) = (None, Some(now)); }
            if a.wallpaper != had.wallpaper { theirs = false; }
            if a.seen && !had.seen { due = Some(now); }
            if (a.seen || a.desk) && !(had.seen || had.desk) { wall = wall.or(Some(now)); }
            had = a.clone();
        }
        if a.moving && due.is_none() { due = Some(now + Duration::from_millis(if now < hot { 90 } else { 250 })); }
        let next = [due, wall.filter(|_| a.seen || a.desk || path.is_none()), read[0], read[1]].into_iter().flatten().min();
        let ms = next.map_or(-1, |t| t.saturating_duration_since(now).as_millis() as i32 + 1);
        let [e, f] = ask.1.wait([events.as_raw_fd(), files.as_raw_fd()], if next.is_some_and(|t| t <= now) { 0 } else { ms });
        let now = Instant::now();
        let mut buf = [0u8; 8192];
        if e {
            let n = events.read(&mut buf).ok().filter(|n| *n > 0)?;
            rest.push_str(&String::from_utf8_lossy(&buf[..n]));
            let end = rest.rfind('\n').map_or(0, |i| i + 1);
            let (mut some, mut stir) = (false, false);
            for l in rest[..end].lines() {
                stir |= matches!(l.split_once(">>").map_or("", |l| l.0), "openwindow" | "closewindow" | "movewindowv2" | "changefloatingmode" | "fullscreen" | "workspacev2");
                some |= match l.split_once(">>").map_or("", |l| l.0) {
                    "openwindow" | "closewindow" | "movewindowv2" | "workspacev2" | "focusedmonv2" | "activewindowv2" | "changefloatingmode" | "fullscreen" | "activespecialv2" | "moveworkspacev2" | "monitoraddedv2" | "monitorremovedv2" | "minimized" | "pin" => true,
                    // some programs change it all the time; it is only shown in labels and menus
                    "windowtitlev2" => a.seen,
                    _ => false,
                };
            }
            rest.drain(..end);
            // without waiting for the new places
            if stir && (a.seen || a.panel) { tx.send(News::Stir).ok()?; }
            // several events come together
            if some && due.is_none_or(|d| d > now + Duration::from_millis(20)) { due = Some(now + Duration::from_millis(20)); }
        }
        if f {
            let n = files.read(&mut buf).unwrap_or(0);
            let mut i = 0;
            while i + 16 <= n {
                let wd = i32::from_ne_bytes(buf[i..i + 4].try_into().ok()?);
                read[(wd == bin) as usize] = Some(now + Duration::from_millis(150));
                i += 16 + u32::from_ne_bytes(buf[i + 12..i + 16].try_into().ok()?) as usize;
            }
        }
        let over = |t: &mut Option<Instant>| t.take_if(|t| *t <= now).is_some();
        if over(&mut read[0]) { tx.send(News::Files).ok()?; }
        if over(&mut read[1]) { tx.send(News::Trash(trash_full())).ok()?; }
        if over(&mut due) {
            if let Some(d) = Desk::now().filter(|d| *d != last) {
                (last, hot) = (d.clone(), now + Duration::from_millis(1500));
                tx.send(News::Desk(d)).ok()?;
            }
        }
        if over(&mut wall) {
            let set = macshelld::sys::wallpaper().unwrap_or_default();
            if !set.is_empty() && found.as_ref() != Some(&set) {
                // a video plays above whatever picture is set
                theirs = !a.video;
                found = Some(set.clone());
            }
            let entry = |k: &str| set.lines().find_map(|l| l.split_once('\t').filter(|l| l.0 == k && !l.1.trim().is_empty())).map(|l| l.1.trim().to_owned());
            let of = |s: &str| if a.wallpaper.is_empty() || theirs { entry(&format!("wallpaper.monitors.{s}")).or_else(|| entry("wallpaper.last")).or_else(|| entry("wallpaper.default")).unwrap_or_default() } else { a.wallpaper.clone() };
            let new: Vec<String> = a.screens.iter().map(|s| of(&s.0)).chain([set.clone()]).collect();
            if !a.screens.is_empty() && path.as_ref() != Some(&new) {
                let mut l = HashMap::new();
                for (s, p) in a.screens.iter().zip(&new).filter(|_| a.liquid) {
                    let p = p.strip_prefix("file://").unwrap_or(p);
                    let p = p.strip_prefix("~/").map_or_else(|| PathBuf::from(p), |r| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(r));
                    if let Some(w) = std::fs::read(p).ok().and_then(|b| tray::picture_in(b, s.1 / 2, s.2 / 2, true)) { l.insert(s.0.clone(), Arc::new(w)); }
                }
                let files = a.screens.iter().zip(&new).filter(|x| !x.1.is_empty()).map(|(s, p)| (s.0.clone(), p.clone())).collect();
                path = Some(new);
                tx.send(News::Walls(l, sources::accent(), files)).ok()?;
            }
            wall = Some(now + Duration::from_secs(4));
        }
    }
}

/// Hyprland's answers come in the order of the questions; of several moves in a row only the last counts
fn mover(rx: mpsc::Receiver<String>) {
    let moves = |c: &str| c.starts_with("hl.dsp.window.move({ x = ");
    let mut next = None;
    while let Some(c) = next.take().or_else(|| rx.recv().ok()) {
        next = rx.try_recv().ok();
        if moves(&c) && next.as_ref().is_some_and(|n: &String| moves(n)) { continue; }
        let _ = macshelld::sys::dispatch(&c);
    }
}

impl Docks {
    /// `raise`: how far above its place, for a demonstration
    pub fn start(tx: Sender<News>, raise: f32) -> Option<Docks> {
        let (set, pins) = dock::files();
        let ask = Arc::new((Mutex::new(Ask::default()), Bell::new()?));
        let (t, a) = (tx.clone(), ask.clone());
        std::thread::spawn(move || loop {
            feed(&t, &a);
            std::thread::sleep(Duration::from_secs(1));
        });
        let (hypr, rx) = mpsc::channel();
        std::thread::spawn(move || mover(rx));
        let (shots, t) = (calloop::channel::channel(), tx.clone());
        // the pictures come through a channel of their own type
        std::thread::spawn(move || {
            let Ok(mut ev) = EventLoop::<()>::try_new() else { return };
            let done = ev.handle().insert_source(shots.1, move |e, _, _| if let calloop::channel::Event::Msg(s) = e { let _ = t.send(News::Shot(s)); });
            if done.is_ok() { while ev.dispatch(None, &mut ()).is_ok() {} }
        });
        let (frames, t) = (calloop::channel::channel(), tx.clone());
        std::thread::spawn(move || {
            while let Ok(f) = frames.1.recv() { if t.send(News::Frame(f)).is_err() { break; } }
        });
        Some(Docks { files: HashMap::new(), stills: HashMap::new(), film: wallfilm::Film::new(frames.0), d: Dock::new(set, pins), screens: vec![], watch: Watch::start(shots.0), tx, ask, asked: HashSet::new(), strangers: HashSet::new(), hypr, raise, hidden: false })
    }
    pub fn sheets(&mut self) -> impl Iterator<Item = &mut Sheet> {
        self.screens.iter_mut().flat_map(|s| std::iter::once(&mut s.sheet).chain(s.menu.iter_mut().map(|m| &mut m.0)).chain(s.tear.iter_mut().map(|t| &mut t.0)))
    }
    pub fn covers(&self) -> impl Iterator<Item = &Cover> {
        self.screens.iter().flat_map(|s| s.menu.iter().map(|m| &m.1))
    }
    pub fn gone(&mut self, l: &LayerSurface) {
        self.screens.retain(|s| s.sheet.layer.wl_surface() != l.wl_surface() && s.zone.as_ref().is_none_or(|z| z.wl_surface() != l.wl_surface()));
    }
    pub fn lost(&mut self, o: &wl_output::WlOutput) { self.screens.retain(|s| s.output != *o); }
    /// the next moment something happens without anybody doing anything
    pub fn next(&self) -> Option<Instant> {
        self.screens.iter().filter_map(|s| s.view.next()).chain(self.d.next()).min()
    }
    fn dirty(&mut self) { self.screens.iter_mut().for_each(|s| s.sheet.dirty = true); }
    fn rebuild(&mut self) {
        self.d.rebuild(Instant::now());
        let todo: Vec<String> = self.d.missing().into_iter().filter(|n| self.asked.insert(n.clone())).collect();
        if !todo.is_empty() && self.d.icon_px > 0 {
            let (tx, px) = (self.tx.clone(), self.d.icon_px);
            std::thread::spawn(move || {
                let v = std::thread::scope(|s| {
                    let t: Vec<_> = todo.chunks(todo.len().div_ceil(6)).map(|p| s.spawn(move || p.iter().map(|n| (n.clone(), apps::picture(n, px).map(Arc::new))).collect::<Vec<_>>())).collect();
                    t.into_iter().filter_map(|t| t.join().ok()).flatten().collect()
                });
                let _ = tx.send(News::Icons(v));
                unsafe { libc::malloc_trim(0) };
            });
        }
        self.dirty();
    }
}

impl App {
    /// the graphics chip is there, or no longer
    pub fn dock_chip(&mut self) {
        super::glass::CHIP.store(self.chip.is_some(), std::sync::atomic::Ordering::Relaxed);
        self.desk.skin();
        let Some(k) = &mut self.dock else { return };
        k.d.drop_pictures();
        if let Some(w) = &k.watch { w.on_chip(self.chip.is_some()); }
        k.dirty();
    }
    /// the processor takes over
    pub fn lose_chip(&mut self) {
        if self.chip.is_none() { return; }
        eprintln!("macbar-rs: the processor draws from now on");
        self.sheets().for_each(|s| (s.chain, s.dirty) = (Default::default(), true));
        for p in self.pop.iter_mut().chain(&mut self.fading) { (p.chain, p.dirty) = (Default::default(), true); }
        // pictures of windows in its memory go as well
        self.chip = None;
        self.dock_chip();
    }
    /// changed in the Settings window
    pub fn set_dock(&mut self, set: Option<dock::Set>, pins: Option<Vec<serde_json::Value>>) {
        let Some(k) = &mut self.dock else { return };
        if let Some(s) = set { k.d.set = s; }
        if let Some(p) = pins { k.d.pins = p; }
        self.desk.skin();
        k.d.forget();
        k.rebuild();
    }
    pub fn dock_news(&mut self, n: News) {
        let shared = self.shared.clone();
        let Some(k) = &mut self.dock else { return };
        match n {
            News::Files => {
                let (set, pins) = dock::files();
                if (&set, &pins) == (&k.d.set, &k.d.pins) { return; }
                // a file that is just being written reads as nothing
                (k.d.set, k.d.pins) = (set, pins);
                k.d.forget();
                k.rebuild();
                self.desk.skin();
            }
            News::Trash(f) => {
                k.d.full = f;
                k.dirty();
            }
            News::Stir => if k.d.ready && !k.d.items.is_empty() && (k.d.set.live || !self.lives.is_empty()) {
                k.d.stir = Some(Instant::now());
                k.dirty();
            }
            News::Desk(d) => {
                if !k.d.desk.same_windows(&d) { k.d.churn = Some(Instant::now()); }
                k.d.desk = d;
                k.d.moved();
                // perhaps installed since; ask once for every name
                if let Some(c) = k.d.stranger().map(String::from) {
                    if k.strangers.insert(c) { std::thread::spawn(move || apps::refresh(&shared)); }
                }
                k.rebuild();
            }
            News::Icons(v) => {
                k.d.icons.extend(v);
                k.dirty();
            }
            News::Walls(w, c, files) => {
                if k.files != files {
                    k.files = files;
                    self.bars.iter_mut().for_each(|b| b.dirty = true);
                }
                for (n, p) in &w { if !k.d.film.contains(n) { k.d.walls.insert(n.clone(), p.clone()); } }
                k.d.walls.retain(|n, _| w.contains_key(n) || k.d.film.contains(n));
                k.stills = w;
                if let Some(c) = c { k.d.edge = panel::edge_colour(c, self.m.set.dark); }
                k.d.ready = true;
                self.desk.skin();
                k.d.moved();
                k.dirty();
            }
            News::Frame(f) => {
                k.film.shown();
                if !self.m.set.glass_film || self.m.set.wall.video.is_empty() { return; }
                for b in &self.bars {
                    if self.outputs.info(&b.output).and_then(|i| i.logical_size).is_none_or(|s| (s.0 as u32 / 2, s.1 as u32 / 2) != f.size) { continue; }
                    k.d.walls.insert(b.name.clone(), f.pic.clone());
                    if !k.d.film.contains(&b.name) { k.d.film.push(b.name.clone()); }
                    if self.desk.on(&b.name) { self.desk.next_wall(&f.pic); }
                }
                k.d.frame += 1;
                k.d.moved();
                let now = Instant::now();
                for s in k.screens.iter_mut().filter(|s| s.view.seen(now)) { s.sheet.dirty = true; }
                // the strip is drawn by the processor: every other picture is enough for something this soft
                if super::barglass::wanted(&self.m) && k.d.frame % 2 == 0 {
                    for b in self.bars.iter_mut().filter(|b| k.d.film.contains(&b.name)) {
                        if let Some(w) = self.bar_walls.get_mut(&b.name) { w.1 = Some(Arc::new(super::barglass::of(&f.pic, b.h, self.m.set.glass_blur))); b.dirty = true; }
                    }
                }
            }
            News::Shot(s) => {
                let on = s.what;
                if matches!(on, watch::What::Pane | watch::What::SpacePane) { return k.d.take(s, self.chip.as_ref().map(|c| &*c.g)); }
                k.d.take(s, self.chip.as_ref().map(|c| &*c.g));
                for s in &mut k.screens {
                    match (&mut s.tear, on) { (Some(t), watch::What::Full) => t.0.dirty = true, (_, watch::What::Full) => {} _ => s.sheet.dirty = true }
                    if let (Some(m), watch::What::Glass) = (&mut s.menu, on) { m.0.dirty = true; }
                }
            }
        }
    }
    /// one Dock for every screen it belongs on
    fn fit_dock(&mut self, qh: &QueueHandle<Self>) {
        let Some(k) = &self.dock else { return };
        let all: Vec<_> = self.bars.iter().filter(|b| b.w > 0).filter_map(|b| Some((b.name.clone(), b.output.clone(), self.outputs.info(&b.output)?.logical_size?, b.scale))).collect();
        // on the chosen screen; on the first one while that isn't connected
        let there = all.iter().any(|a| a.0 == k.d.set.monitor);
        let first = all.first().map(|a| a.0.clone());
        let want: Vec<_> = all.into_iter().filter(|a| k.d.set.on && !k.hidden && (k.d.set.monitor.is_empty() || a.0 == k.d.set.monitor || (!there && Some(&a.0) == first.as_ref()))).collect();
        let same = |s: &Screen, w: &(String, wl_output::WlOutput, (i32, i32), f64)| s.view.name == w.0 && (s.view.w, s.view.h) == (w.2.0 as f32, w.2.1 as f32) && s.sheet.scale == w.3;
        let keep = k.d.set.hide == "never" && !self.overlay;
        let right = want.len() == k.screens.len() && k.screens.iter().zip(&want).all(|(s, w)| same(s, w) && s.zone.is_some() == keep);
        if right { return; }
        let raise = k.raise;
        let new: Vec<Screen> = want.into_iter().map(|(name, o, (w, h), scale)| {
            let mut sheet = self.sheet(qh, Layer::Top, "macdock", &o, scale);
            sheet.pace = true;
            let zone = keep.then(|| {
                let l = self.shell.create_layer_surface(qh, self.comp.create_surface(qh), Layer::Top, Some("macbar-rs-zone"), Some(&o));
                l.set_anchor(Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                l.set_size(0, 1);
                l.set_exclusive_zone(k.d.set.zone());
                if let Ok(r) = Region::new(&self.comp) { l.wl_surface().set_input_region(Some(r.wl_region())); }
                l.commit();
                l
            });
            Screen { view: View::new(&name, w as f32, h as f32, scale as f32, raise), output: o, sheet, blank: true, mapped: false, menu: None, tear: None, zone }
        }).collect();
        let Some(k) = &mut self.dock else { return };
        k.screens = new;
        let px = (k.d.set.icon * k.d.set.mag * k.screens.iter().map(|s| s.view.scale).fold(1.0, f32::max)).ceil() as u32;
        if px != k.d.icon_px {
            k.d.icon_px = px;
            k.d.icons.clear();
            k.asked.clear();
        }
        k.rebuild();
    }
    pub fn apps_changed(&mut self) {
        let Some(k) = &mut self.dock else { return };
        if Arc::ptr_eq(&k.d.apps, &self.m.find.apps) { return; }
        k.d.apps = self.m.find.apps.clone();
        k.rebuild();
    }
    pub fn flush_dock(&mut self, qh: &QueueHandle<Self>) {
        self.fit_dock(qh);
        let now = Instant::now();
        let gaming = self.m.gaming();
        if self.chip.as_ref().is_some_and(|c| c.g.failed()) { self.lose_chip(); }
        let chip = self.chip.clone();
        let out = chip.as_deref().map(|c| (c, &self.dmabuf));
        let Some(k) = &mut self.dock else { return };
        // it comes up complete
        if !k.d.ready || k.d.items.is_empty() { return self.ask_dock(); }
        let liquid = k.d.set.liquid && !gaming;
        if k.d.next().is_some_and(|t| t <= now) { k.rebuild(); }
        let icon = k.d.icon_px;
        let px = (k.d.set.icon * k.d.set.mag * k.screens.iter().map(|s| s.view.scale).fold(1.0, f32::max)).ceil() as u32;
        if icon != px { (k.d.icon_px, k.asked) = (px, HashSet::new()); k.d.icons.clear(); k.rebuild(); }
        let (mut open, mut lift) = (vec![], vec![]);
        for (n, s) in k.screens.iter_mut().enumerate() {
            s.view.settle(&mut k.d, now);
            let [x, y, w, h] = s.view.region(&k.d, now);
            let high = k.d.set.surface() as i32;
            let top = (s.view.h - s.view.raise) as i32 - high;
            // for measuring: clicks and the pointer go through to what is below
            let hit = if self.overlay && std::env::var_os("MACBAR_DEAF").is_some() { [0; 4] } else { [x, y - top, w, h] };
            s.sheet.place(&self.comp, [0, top, s.view.w as i32, high], hit);
            let moving = s.view.moving(&k.d, now);
            s.sheet.dirty |= moving;
            if s.view.seen(now) || !s.blank || !s.mapped {
                if s.sheet.due() {
                    let to = s.sheet.out();
                    s.blank = !s.view.seen(now);
                    if let (Some((c, _)), false) = (out, s.blank) { s.view.prepare(&c.g, &k.d, liquid); }
                    s.mapped |= s.sheet.paint(out, &mut self.pool, qh, moving, |b| if !s.blank { s.view.draw(b, &mut k.d, &self.m.set, &self.fonts, to, liquid, now); });
                }
            } else { s.sheet.dirty = false; }
            match (&mut s.menu, s.view.menu_bounds(&k.d)) {
                (Some(m), Some(at)) => {
                    if !s.view.menu_open() { m.1 = None; }
                    m.0.place(&self.comp, at, if s.view.menu_open() { [0, 0, at[2], at[3]] } else { [0; 4] });
                    m.0.dirty |= s.view.menu_moving(now);
                    if m.0.due() {
                        let (to, more) = (m.0.out(), s.view.menu_moving(now));
                        if let Some((c, _)) = out { s.view.prepare(&c.g, &k.d, liquid); }
                        m.0.paint(out, &mut self.pool, qh, more, |b| s.view.draw_menu(b, &k.d, &self.m.set, &self.fonts, to, liquid, now));
                    }
                }
                (None, Some(_)) => open.push(n),
                (m, None) => *m = None,
            }
            match (&mut s.tear, &s.view.tear) {
                (Some((l, pool)), Some(_)) => {
                    l.dirty = true;
                    if l.due() {
                        let to = l.out();
                        l.paint(out, pool, qh, true, |b| s.view.draw_tear(b, &k.d, to, now));
                    }
                }
                (None, Some(_)) => lift.push(n),
                (Some(_), None) => {
                    s.tear = None;
                    unsafe { libc::malloc_trim(0) };
                }
                (None, None) => {}
            }
        }
        for n in open {
            let Some(s) = self.dock.as_ref().and_then(|k| k.screens.get(n)) else { continue };
            let (o, scale, w, h) = (s.output.clone(), s.sheet.scale, s.view.w as i32, s.view.h as i32);
            let Some(k) = &self.dock else { continue };
            let high = k.d.set.menu_surface() as i32;
            // takes the clicks beside the menu, where the original's window would have
            let l = self.shell.create_layer_surface(qh, self.comp.create_surface(qh), Layer::Top, Some("macbar-rs-catcher"), Some(&o));
            l.set_anchor(Anchor::TOP | Anchor::LEFT);
            l.set_exclusive_zone(-1);
            l.set_margin(h - k.raise as i32 - high, 0, 0, 0);
            l.set_size(w as u32, high as u32);
            let v = self.viewporter.as_ref().map(|v| v.get_viewport(l.wl_surface(), qh, Silent));
            l.commit();
            let mut m = self.sheet(qh, Layer::Top, "macdock", &o, scale);
            m.pace = true;
            if let Some(s) = self.dock.as_mut().and_then(|k| k.screens.get_mut(n)) { s.menu = Some((m, Some((l, v)))); }
        }
        for n in lift {
            let Some(s) = self.dock.as_ref().and_then(|k| k.screens.get(n)) else { continue };
            let (o, scale, w, h) = (s.output.clone(), s.sheet.scale, s.view.w as i32, s.view.h as i32);
            let mut l = self.sheet(qh, Layer::Overlay, "macdock-drag", &o, scale);
            // clicks and the pointer go through
            if let Ok(r) = Region::new(&self.comp) { l.layer.wl_surface().set_input_region(Some(r.wl_region())); }
            l.pace = true;
            l.place(&self.comp, [0, 0, w, h], [0; 4]);
            let Ok(pool) = SlotPool::new(4096, &self.shm) else { continue };
            if let Some(s) = self.dock.as_mut().and_then(|k| k.screens.get_mut(n)) { s.tear = Some((l, pool)); }
        }
        self.ask_dock();
    }
    /// tell the threads what is needed now
    pub fn ask_dock(&mut self) {
        let (now, gaming) = (Instant::now(), self.m.gaming());
        let Some(k) = &self.dock else { return };
        let liquid = k.d.set.liquid && !gaming;
        let mut v: Vec<watch::Want> = vec![];
        for w in k.screens.iter().flat_map(|s| s.view.wants(&k.d, liquid, now)) {
            if v.iter().all(|o| (&o.id, o.what) != (&w.id, w.what)) { v.push(w); }
        }
        // behind the panels; one picture for all of them, of the part they need together
        let warm = self.warm_glass();
        let mut behind: Vec<(&dock::Client, [f32; 4])> = vec![];
        for (c, r) in self.lives.iter().flat_map(|l| l.1.wants(&k.d)) {
            match behind.iter_mut().find(|b| b.0.id == c.id) {
                Some(b) => b.1 = [b.1[0].min(r[0]), b.1[1].min(r[1]), b.1[2].max(r[2]), b.1[3].max(r[3])],
                None => behind.push((c, r)),
            }
        }
        if warm {
            for c in self.bars.iter().flat_map(|b| k.d.desk.visible(&b.name)) {
                if behind.iter().all(|b| b.0.id != c.id) { behind.push((c, [0.0, 0.0, 1.0, 1.0])); }
            }
        }
        let panes = !behind.is_empty();
        v.extend(behind.into_iter().map(|(c, r)| {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            watch::Want { id: c.id.clone(), what: watch::What::Pane, part: [r[0], r[1], w, h], size: (((w * c.at[2]) as u32).max(1), ((h * c.at[3]) as u32).max(1)), every: super::live::EVERY }
        }));
        // the workspace as a whole, for the moments when windows move; until then only kept ready
        let mut spaces: Vec<(&str, [f32; 4], (f32, f32))> = vec![];
        for l in &self.lives {
            let Some(size) = self.bars.iter().find(|b| b.name == l.1.screen).and_then(|b| self.outputs.info(&b.output)?.logical_size).map(|s| (s.0 as f32, s.1 as f32)) else { continue };
            let Some((id, r)) = l.1.space(&k.d, size) else { continue };
            match spaces.iter_mut().find(|s| s.0 == id) {
                Some(b) => b.1 = [b.1[0].min(r[0]), b.1[1].min(r[1]), b.1[2].max(r[2]), b.1[3].max(r[3])],
                None => spaces.push((id, r, size)),
            }
        }
        let every = if k.d.stir.is_some() { super::live::EVERY } else { watch::ASLEEP };
        v.extend(spaces.into_iter().map(|(id, r, s)| {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            watch::Want { id: id.into(), what: watch::What::SpacePane, part: [r[0], r[1], w, h], size: (((w * s.0) as u32).max(1), ((h * s.1) as u32).max(1)), every }
        }));
        let mut screens: Vec<_> = k.screens.iter().map(|s| (s.view.name.clone(), s.view.w as u32, s.view.h as u32)).collect();
        let desk = self.desk.glass();
        if let Some(d) = desk.clone().filter(|d| screens.iter().all(|s| s.0 != d.0)) { screens.push(d); }
        for l in &self.lives {
            if screens.iter().all(|s| s.0 != l.1.screen) { screens.extend(self.bars.iter().find(|b| b.name == l.1.screen).and_then(|b| self.outputs.info(&b.output)?.logical_size).map(|s| (l.1.screen.clone(), s.0 as u32, s.1 as u32))); }
        }
        let a = Ask {
            seen: k.screens.iter().any(|s| s.view.seen(now)),
            moving: v.iter().any(|w| w.what == watch::What::Glass) || !self.lives.is_empty() && panes,
            wallpaper: Some(&self.m.set.wall.path).filter(|p| !p.is_empty()).unwrap_or(&k.d.set.wallpaper).clone(),
            video: !self.m.set.wall.video.is_empty(),
            liquid: liquid || desk.is_some() || !self.lives.is_empty(),
            panel: !self.lives.is_empty(),
            desk: desk.is_some_and(|d| !self.m.covered.contains(&d.0)),
            screens,
        };
        let keep: HashSet<String> = v.iter().filter(|w| matches!(w.what, watch::What::Pane | watch::What::SpacePane)).map(|w| w.id.clone()).collect();
        if let Some(w) = &k.watch { w.want(v); }
        if let Ok(mut old) = k.ask.0.lock() {
            if *old != a {
                *old = a;
                k.ask.1.ring();
            }
        }
        if let Some(k) = &mut self.dock { k.d.drop_panes(|id| keep.contains(id)); }
    }
    /// play the animated wallpaper for the glass as long as somebody sees it
    pub fn ask_film(&mut self) {
        let Some(k) = &mut self.dock else { return };
        let on = self.m.set.glass_film && !self.m.set.wall.video.is_empty() && self.chip.is_some();
        if !on {
            k.film.play(None);
            if k.d.film.is_empty() { return; }
            k.d.film.clear();
            k.d.walls = k.stills.clone();
            k.d.moved();
            k.dirty();
            self.desk.skin();
            self.bar_walls.clear();
            self.bars.iter_mut().for_each(|b| b.dirty = true);
            return;
        }
        let now = Instant::now();
        let seen = !self.m.gaming() && self.bars.iter().any(|b| !self.m.covered.contains(&b.name))
            && (!self.lives.is_empty() || self.desk.glass().is_some() || super::barglass::wanted(&self.m) || k.d.set.liquid && k.d.set.live && k.screens.iter().any(|s| s.view.seen(now)));
        let size = self.bars.first().and_then(|b| self.outputs.info(&b.output)?.logical_size).map(|s| (s.0 as u32 / 2, s.1 as u32 / 2));
        k.film.play(size.filter(|_| seen).map(|size| wallfilm::Play { video: self.m.set.wall.video.clone(), size }));
    }
    /// Settings → Real-time glass: windows are pictured before a panel opens
    fn warm_glass(&self) -> bool {
        self.m.set.glass_live && self.chip.is_some() && !self.m.gaming() && self.m.recording.is_none() && (self.liquid() || self.m.set.cc_style == "dock")
    }
    /// true = the event belonged to the Dock
    pub fn dock_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(k) = &mut self.dock else { return false };
        let on = |l: &LayerSurface| *l.wl_surface() == e.surface;
        let high = k.d.set.menu_surface();
        let Some((s, at)) = k.screens.iter_mut().find_map(|s| {
            let at = if on(&s.sheet.layer) { [s.sheet.at[0], s.sheet.at[1]] } else {
                let m = s.menu.as_ref()?;
                if on(&m.0.layer) { [m.0.at[0], m.0.at[1]] } else if m.1.as_ref().is_some_and(|c| on(&c.0)) { [0, (s.view.h - s.view.raise - high) as i32] } else { return None }
            };
            Some((s, at))
        }) else { return false };
        let (p, now) = ((e.position.0 as f32 + at[0] as f32, e.position.1 as f32 + at[1] as f32), Instant::now());
        s.view.settle(&mut k.d, now);
        let out = match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => s.view.motion(&mut k.d, p, now),
            PointerEventKind::Leave { .. } => { s.view.leave(&k.d, now); vec![] }
            PointerEventKind::Press { button, .. } => { s.view.press(&k.d, p, *button, now); vec![] }
            PointerEventKind::Release { button, .. } => s.view.release(&mut k.d, p, *button, &self.fonts, now),
            _ => return true,
        };
        s.sheet.dirty = true;
        if let Some(m) = &mut s.menu { m.0.dirty = true; }
        for o in out { self.dock_do(o); }
        true
    }
    fn dock_do(&mut self, o: Do) {
        let Some(k) = &mut self.dock else { return };
        let addr = |id: &String| k.d.desk.wins.iter().find(|c| c.id == *id);
        match o {
            Do::Launch(id) => match k.d.apps.iter().find(|a| a.id == id).and_then(|a| apps::command(a, &self.m.set.terminal)) {
                Some(c) => list::spawn(c),
                None => list::spawn(["sh", "-c", "gtk-launch \"$1\" 2>/dev/null || gtk-launch \"$1.desktop\" 2>/dev/null || exec \"$1\"", "sh", &id].map(String::from).to_vec()),
            },
            Do::Focus(id) => if let Some(c) = addr(&id) { find::focus(find::Win { addr: c.addr.clone(), class: c.class.clone(), title: c.title.clone(), ws: c.ws }) },
            Do::Close(ids) => for c in ids.iter().filter_map(addr) { let _ = k.hypr.send(format!("hl.dsp.window.close({{ window = \"address:{}\" }})", c.addr)); },
            Do::Pins(p) => {
                dock::store_pins(&p);
                k.d.pins = p;
                k.rebuild();
            }
            Do::OpenTrash => control::sh("if [ -x ~/.local/bin/mac-files ]; then exec ~/.local/bin/mac-files --trash; fi; if command -v cosmic-files >/dev/null 2>&1; then exec cosmic-files --trash; fi; if command -v dolphin >/dev/null 2>&1; then exec dolphin trash:/; fi; for fm in nautilus thunar nemo pcmanfm-qt; do if command -v $fm >/dev/null 2>&1; then exec $fm trash:///; fi; done; exec xdg-open trash:///"),
            Do::EmptyTrash => {
                control::sh("command -v ktrash6 >/dev/null 2>&1 && ktrash6 --empty && exit 0; command -v ktrash5 >/dev/null 2>&1 && ktrash5 --empty && exit 0; d=\"${XDG_DATA_HOME:-$HOME/.local/share}/Trash\"; chmod -R u+w \"$d/files\" 2>/dev/null; find \"$d/files\" \"$d/info\" -mindepth 1 -delete 2>/dev/null; rm -f \"$d/directorysizes\"");
                if self.m.set.ui_sounds && !self.m.gaming() { sound("trash", 0.8) }
            }
            // openPrefs() with no page: it stays where it was
            Do::Settings => self.calls.push(("settings", "pane", String::new())),
            Do::Hypr(v) => for c in v { let _ = k.hypr.send(c); },
        }
    }
    /// `--open dock…`: as if the pointer were on an item, without touching the real one
    pub fn dock_demo(&mut self, what: &str) {
        let now = Instant::now();
        let Some(k) = &mut self.dock else { return };
        let Some(s) = k.screens.first_mut() else { return };
        let app = k.d.items.iter().find(|i| i.running).or(k.d.items.first()).map(|i| i.key.clone()).unwrap_or_default();
        match what {
            "dock-menu" => s.view.demo(&k.d, &app, &self.fonts, now),
            "dock-trash" => s.view.demo(&k.d, "__trash", &self.fonts, now),
            "dock-hover" => if let Some(p) = s.view.place_of(&k.d, &app, now) { s.view.motion(&mut k.d, p, now); },
            _ => {}
        }
        k.dirty();
    }
}
