//! The Settings window on Wayland: a normal window, unlike everything else here. `prefs.rs` has what is in it.

use super::panes::{self, AudioTo, Do, File};
use super::prefs::{H, MIN, Out, Prefs, W};
use super::sources::Audio;
use super::*;
use sctk::reexports::client::protocol::wl_seat::WlSeat;
use sctk::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use sctk::shell::xdg::window::{Window, WindowConfigure, WindowDecorations, WindowHandler};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub struct Win {
    pub window: Window,
    pub viewport: Option<WpViewport>,
    pub frac: Option<WpFractionalScaleV1>,
    pub scale: f64,
    /// logical size
    pub size: (i32, i32),
    pub ready: bool,
    pub dirty: bool,
    pub waiting: bool,
    pub full: bool,
    pool: SlotPool,
    /// serials of the last pointer entry and button press
    pub entry: u32,
    pub pressed: u32,
    pub shape: &'static str,
    /// stops the thread that puts the window in its place
    pub alive: Arc<AtomicBool>,
}
impl Win {
    pub fn due(&self) -> bool { self.dirty && !self.waiting && self.ready }
    pub fn canvas(&self) -> Option<Pixmap> { Pixmap::new((self.size.0 as f64 * self.scale).round() as u32, (self.size.1 as f64 * self.scale).round() as u32) }
    /// show a picture; `more`: another one follows with the next frame
    pub fn present(&mut self, qh: &QueueHandle<App>, pm: &Pixmap, more: bool) { self.present_parts(qh, pm, more, &[[0, 0, pm.width() as i32, pm.height() as i32]]); }
    /// only these places are different
    pub fn present_parts(&mut self, qh: &QueueHandle<App>, pm: &Pixmap, more: bool, parts: &[[i32; 4]]) {
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let Ok((buf, canvas)) = self.pool.create_buffer(pw, ph, pw * 4, wl_shm::Format::Argb8888) else { return };
        for (d, s) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            // whole numbers: several at a time on any processor
            let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            d.copy_from_slice(&(v & 0xFF00_FF00 | v >> 16 & 0xFF | (v & 0xFF) << 16).to_le_bytes());
        }
        let surf = self.window.wl_surface();
        if let Some(v) = &self.viewport { v.set_destination(self.size.0, self.size.1); }
        for r in parts { surf.damage_buffer(r[0], r[1], r[2], r[3]); }
        self.dirty = more;
        // also follows the pointer: never more than one picture per frame
        self.waiting = true;
        surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone()));
        if buf.attach_to(surf).is_ok() { surf.commit(); }
    }
    pub fn resized(&mut self, c: &WindowConfigure) {
        let pick = |n: Option<std::num::NonZeroU32>, was: i32| n.map_or(was, |n| n.get() as i32);
        self.size = (pick(c.new_size.0, self.size.0), pick(c.new_size.1, self.size.1));
        self.full = c.is_fullscreen();
        (self.ready, self.dirty) = (true, true);
    }
    pub fn pull(&self, s: &WlSeat, edges: u8) {
        // the bits are those of the protocol
        let e = match edges { 1 => ResizeEdge::Top, 2 => ResizeEdge::Bottom, 4 => ResizeEdge::Left, 5 => ResizeEdge::TopLeft, 6 => ResizeEdge::BottomLeft, 8 => ResizeEdge::Right, 9 => ResizeEdge::TopRight, _ => ResizeEdge::BottomRight };
        self.window.resize(s, self.pressed, e);
    }
}
impl Drop for Win { fn drop(&mut self) { self.alive.store(false, Ordering::Relaxed); } }

/// everything about it that outlives the window
#[derive(Default)]
pub struct Settings {
    pub prefs: Option<Prefs>,
    pub win: Option<Win>,
    pub seat: Option<WlSeat>,
    turn: Arc<AtomicU32>,
    pane: &'static str,
}

/// the original's window is the user's own: the trial must never move it
fn title(overlay: bool) -> &'static str { if overlay { "macshell-rs Settings" } else { "macshell Settings" } }

/// floating, without the borders of tiled windows, in the middle: rules of the user may say otherwise, so several times
pub fn settle(title: &'static str, (w, h): (i32, i32), round: i32, size: bool, alive: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let sel = format!("window = \"title:^({title})$\"");
        for n in 0..12 {
            std::thread::sleep(Duration::from_millis(60));
            if !alive.load(Ordering::Relaxed) { return; }
            let mut v = vec![
                format!("hl.dsp.window.float({{ action = \"enable\", {sel} }})"), format!("hl.dsp.window.fullscreen({{ mode = \"maximized\", action = \"unset\", {sel} }})"),
                format!("hl.dsp.window.set_prop({{ prop = \"border_size\", value = \"0\", {sel} }})"), format!("hl.dsp.window.set_prop({{ prop = \"rounding\", value = \"{round}\", {sel} }})"),
            ];
            if n >= 2 && size { v.extend([format!("hl.dsp.window.resize({{ x = {w}, y = {h}, \"exact\", {sel} }})"), format!("hl.dsp.window.center({{ {sel} }})")]); }
            for c in v { macshelld::sys::dispatch(&c); }
        }
    });
}

impl App {
    /// a window without the frame of the system, not drawn yet
    pub fn new_window(&self, qh: &QueueHandle<Self>, title: &str, size: (i32, i32), min: (i32, i32), fixed: bool) -> Option<Win> {
        let Some(x) = &self.xdg else { eprintln!("macbar-rs: the compositor has no windows"); return None };
        let pool = SlotPool::new(4096, &self.shm).ok()?;
        let window = x.create_window(self.comp.create_surface(qh), WindowDecorations::ClientOnly, qh);
        window.set_title(title);
        // like the original: Dock, switcher and the user's rules know it by that
        window.set_app_id("org.quickshell");
        window.set_min_size(Some((min.0 as u32, min.1 as u32)));
        if fixed { window.set_max_size(Some((size.0 as u32, size.1 as u32))); }
        let s = window.wl_surface();
        let viewport = self.viewporter.as_ref().map(|v| v.get_viewport(s, qh, Silent));
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(s, qh, ScaleOf(s.clone())));
        window.commit();
        let scale = self.screen().map_or(1.0, |s| s.2);
        Some(Win { window, viewport, frac, scale, size, ready: false, dirty: true, waiting: false, full: false, pool, entry: 0, pressed: 0, shape: "arrow", alive: Arc::new(AtomicBool::new(true)) })
    }
    pub fn ui(&self) -> f64 { let (w, h) = self.smallest(); self.m.set.ui(w, h) }
    fn ensure_prefs(&mut self) -> &mut Prefs {
        let s = &self.shared;
        self.settings.prefs.get_or_insert_with(|| Prefs::new(Some(s.clone())))
    }
    /// `macbar-rs call settings …`
    pub fn open_prefs(&mut self, qh: &QueueHandle<Self>, pane: &str) {
        let now = Instant::now();
        let (ui, overlay) = (self.ui(), self.overlay);
        let pins = self.dock.as_ref().map(|d| d.d.pins.clone());
        let p = self.ensure_prefs();
        p.local.ui = ui;
        if let Some(v) = pins { p.local.pins = v; }
        if self.settings.win.is_some() {
            if let Some(p) = self.settings.prefs.as_mut().filter(|_| !pane.is_empty()) { p.show(pane, now); }
            if let Some(w) = &mut self.settings.win { w.dirty = true; }
            // bring it to the front
            std::thread::spawn(move || macshelld::sys::dispatch(&format!("hl.dsp.focus({{ window = \"title:^({})$\" }})", title(overlay))));
            return;
        }
        let u = |v: f32| (v as f64 * ui).round() as i32;
        let size = (u(W), u(H));
        let Some(win) = self.new_window(qh, title(overlay), size, (u(MIN.0), u(MIN.1)), false) else { return };
        settle(title(overlay), size, (12.0 * ui).round() as i32, true, win.alive.clone());
        self.settings.win = Some(win);
        if let Some(p) = &mut self.settings.prefs {
            if !pane.is_empty() { p.show(pane, now); }
            p.opened(now);
        }
        // an update that is already known is shown at once, a new one when it is found
        self.shared.update(|m| m.prefs.update.dialog = m.prefs.update.state == "available");
        panes::check_update(&self.shared, true);
        if self.m.prefs.user.is_empty() { panes::start(&self.shared); }
        let s = self.shared.clone();
        std::thread::spawn(move || if let Some(c) = sources::accent() { s.update(|m| m.prefs.edge = Some(c)); });
        self.settings.pane = "";
        self.follow();
    }
    pub fn close_prefs(&mut self) {
        if self.settings.win.take().is_none() { return; }
        self.settings.turn.fetch_add(1, Ordering::Relaxed);
        self.settings.pane = "";
        if let Some(p) = &mut self.settings.prefs { p.closed(); }
        self.prefs_out();
        self.fonts.forget();
        unsafe { libc::malloc_trim(0) };
    }
    pub fn prefs_call(&mut self, qh: &QueueHandle<Self>, f: &str, arg: &str) {
        match f {
            "toggle" if self.settings.win.is_some() => self.close_prefs(),
            // the Dock's "Settings…": whatever page it was on (an empty pane leaves it)
            "pane" => self.open_prefs(qh, arg),
            // like shell.qml: open and toggle always go to General
            _ => self.open_prefs(qh, "general"),
        }
    }
    /// `call glass captures true|false`: the Dock's "Live window capture", saved like the switch in Settings
    pub fn set_capture(&mut self, on: bool) { self.prefs_do(Do::Set(File::Dock, "windowCapture", on.into())); }
    /// View > Dark Mode: setAppearance in MacBar.qml, the same as the buttons in Appearance
    pub fn set_appearance(&mut self, mode: &'static str) { self.prefs_do(Do::Appearance(mode)); }
    /// keep what the page shows up to date
    fn follow(&mut self) {
        let Some(id) = self.settings.prefs.as_ref().filter(|_| self.settings.win.is_some()).map(|p| p.id()) else { return };
        if id == self.settings.pane { return; }
        self.settings.pane = id;
        panes::follow(id, &self.shared, &self.settings.turn);
    }
    /// the model changed
    pub fn prefs_changed(&mut self) {
        let ui = self.ui();
        let dark = self.m.set.dark;
        let edge = self.m.prefs.edge;
        let Some(p) = &mut self.settings.prefs else { return };
        if let Some(c) = edge { p.border = panel::edge_colour(c, dark); }
        if !self.overlay { p.reload(); }
        p.tick(&self.m, Instant::now());
        if let Some(w) = &mut self.settings.win {
            w.dirty = true;
            if ui != p.local.ui {
                let u = |v: f32| (v as f64 * ui).round();
                w.window.set_min_size(Some((u(MIN.0) as u32, u(MIN.1) as u32)));
                w.alive.store(false, Ordering::Relaxed);
                w.alive = Arc::new(AtomicBool::new(true));
                settle(title(self.overlay), (u(W) as i32, u(H) as i32), (12.0 * ui).round() as i32, !w.full, w.alive.clone());
                p.size = ((w.size.0 as f64 / ui) as f32, (w.size.1 as f64 / ui) as f32);
            }
        }
        p.local.ui = ui;
        self.prefs_out();
    }
    /// other programs decide when it is dark
    pub fn auto_dark(&mut self) {
        if self.overlay || self.m.set.appearance != "auto" || panes::auto_dark() == self.m.set.dark { return; }
        let d = Do::Appearance("auto");
        self.prefs_do(d);
    }
    fn prefs_do(&mut self, d: Do) {
        let now = Instant::now();
        self.ensure_prefs();
        let Some(p) = &mut self.settings.prefs else { return };
        if !self.overlay { p.reload(); }
        let keys = p.carry_out(&d, &self.m, now);
        if !keys.is_empty() { self.prefs_apply(&keys); }
        if self.overlay && matches!(d, Do::Lock | Do::Mode(..) | Do::Profile(_) | Do::Main(_) | Do::Pins(_) | Do::DefaultPins | Do::ClearNotes | Do::Picture | Do::AddWidget(4)) {
            return eprintln!("macbar-rs: --overlay leaves the system alone: {d:?}");
        }
        let Some(p) = &mut self.settings.prefs else { return };
        match panes::act(d, &self.shared, &self.m, &mut p.local) {
            Some(Do::Audio(a)) => {
                match &a {
                    AudioTo::Out(v) => self.m.volume = (*v, false),
                    AudioTo::Mute(on) => self.m.volume.1 = *on,
                    AudioTo::Mic(v) => self.m.sound.mic.0 = *v,
                    AudioTo::Sink(s) => self.m.sound.sink = s.clone(),
                    AudioTo::Source(s) => self.m.sound.source = s.clone(),
                }
                self.send_audio(Audio::from(a));
            }
            Some(Do::Join(ssid)) => self.join = Some(ssid),
            Some(Do::Pins(v)) => self.set_pins(v),
            Some(Do::DefaultPins) => self.set_pins(dock::PINNED.map(serde_json::Value::from).to_vec()),
            Some(Do::Lock) => control::sh(find::LOCK),
            Some(Do::ClearNotes) => {
                let all: Vec<u32> = self.m.notes.iter().map(|n| n.id).collect();
                notes::delete(&self.shared, &all);
            }
            Some(Do::Wall(p)) => self.set_wall(&p),
            _ => {}
        }
        if let Some(w) = &mut self.settings.win { w.dirty = true; }
    }
    fn set_pins(&mut self, v: Vec<serde_json::Value>) {
        dock::store_pins(&v);
        if let Some(p) = &mut self.settings.prefs { p.local.pins = v.clone(); }
        self.set_dock(None, Some(v));
    }
    /// changed settings take effect at once; the files follow a moment later
    fn prefs_apply(&mut self, keys: &[(File, &'static str)]) {
        let Some(p) = &self.settings.prefs else { return };
        let v = p.vals.clone();
        // the widgets see it in `flush_desk`
        if keys.iter().any(|k| k.0 == File::Dock) { self.set_dock(Some(dock::Set::read(&v.dock)), None); }
        if keys.iter().any(|k| k.0 == File::Bar) {
            let set = model::Settings::read(&v.bar);
            panes::effects(keys, &v, &set);
            // `changed` does the rest
            let usage = self.m.set.usage.clone();
            self.shared.update(|m| m.set = model::Settings { usage, ..set });
            if !self.overlay && keys.iter().any(|k| k.1 == "wallpaperAppearance") { wall::set_mode(&self.shared, v.bar["wallpaperAppearance"].as_str().unwrap_or("auto")); }
        }
    }
    /// carry out what the window asked for
    pub fn prefs_out(&mut self) {
        loop {
            let Some(p) = &mut self.settings.prefs else { return };
            let all = std::mem::take(&mut p.out);
            if all.is_empty() { break; }
            for o in all { match o {
                Out::Do(d) => self.prefs_do(d),
                Out::Close => self.close_prefs(),
                Out::Full => if let Some(w) = &self.settings.win { if w.full { w.window.unset_fullscreen() } else { w.window.set_fullscreen(None) } },
                Out::Move => if let (Some(w), Some(s)) = (&self.settings.win, &self.settings.seat) { w.window.move_(s, w.pressed); },
                Out::Resize(e) => if let (Some(w), Some(s)) = (&self.settings.win, &self.settings.seat) { w.pull(s, e); },
            } }
        }
        self.follow();
    }
    pub fn prefs_has(&self, s: &WlSurface) -> bool { self.settings.win.as_ref().is_some_and(|w| w.window.wl_surface() == s) }
    pub fn prefs_pointer(&mut self, e: &PointerEvent) {
        let ui = self.ui();
        let (Some(p), Some(w)) = (&mut self.settings.prefs, &mut self.settings.win) else { return };
        let (x, y) = ((e.position.0 / ui) as f32, (e.position.1 / ui) as f32);
        let info = &self.m.prefs;
        match &e.kind {
            PointerEventKind::Enter { serial } => { (w.entry, w.shape) = (*serial, ""); w.dirty |= p.motion(&self.fonts, info, x, y); }
            PointerEventKind::Motion { .. } => w.dirty |= p.motion(&self.fonts, info, x, y),
            PointerEventKind::Leave { .. } => w.dirty |= p.leave(),
            PointerEventKind::Press { button: 0x110, serial, .. } => { w.pressed = *serial; p.press(&self.fonts, info, x, y); w.dirty = true; }
            PointerEventKind::Release { button: 0x110, .. } => { p.release(&self.fonts, info, x, y); w.dirty = true; }
            // the buttons on the side of a mouse
            PointerEventKind::Axis { vertical: v, .. } => { p.wheel(if v.value120 != 0 { v.value120 as f32 / 120.0 * 72.0 } else { (v.absolute / ui) as f32 }); w.dirty = true; }
            _ => return,
        }
        let shape = p.cursor();
        if shape != w.shape && !matches!(e.kind, PointerEventKind::Leave { .. }) {
            w.shape = shape;
            if let Some(c) = &self.cursor {
                c.set_shape(w.entry, match shape { "text" => Shape::Text, "hand" => Shape::Pointer, "ns" => Shape::NsResize, "ew" => Shape::EwResize, "nwse" => Shape::NwseResize, "nesw" => Shape::NeswResize, _ => Shape::Default });
            }
        }
        self.prefs_out();
    }
    pub fn prefs_key(&mut self, e: &KeyEvent) {
        let Some(p) = &mut self.settings.prefs else { return };
        match (named(e.keysym, self.shift), e.keysym) {
            (_, Keysym::w | Keysym::W) if self.ctrl => p.out.push(Out::Close),
            (Some(k), _) => p.key(k, self.ctrl, self.shift),
            (_, Keysym::a | Keysym::A) if self.ctrl => p.select_all(),
            (_, k @ (Keysym::c | Keysym::C | Keysym::x | Keysym::X)) if self.ctrl => {
                let t = p.selected();
                if t.is_empty() { return; }
                list::spawn(vec!["wl-copy".into(), "--".into(), t]);
                if matches!(k, Keysym::x | Keysym::X) { p.cut(); }
            }
            (_, Keysym::v | Keysym::V) if self.ctrl => if p.editing() { find::paste(&self.shared) },
            _ if self.ctrl || self.alt => return,
            _ => match &e.utf8 { Some(t) => p.type_text(t), None => return },
        }
        if let Some(w) = &mut self.settings.win { w.dirty = true; }
        self.prefs_out();
    }
    /// text from the clipboard has arrived
    pub fn prefs_paste(&mut self, t: &str) {
        if self.settings.win.is_none() { return; }
        if let Some(p) = self.settings.prefs.as_mut().filter(|p| p.active && p.editing()) { p.type_text(t); }
        self.prefs_out();
    }
    pub fn prefs_next(&self, now: Instant) -> Option<Instant> { self.settings.prefs.as_ref()?.next(now, self.settings.win.is_some()) }
    /// one of its deadlines has passed
    pub fn prefs_tick(&mut self) {
        let Some(p) = &mut self.settings.prefs else { return };
        p.tick(&self.m, Instant::now());
        if let Some(w) = &mut self.settings.win { w.dirty = true; }
        self.prefs_out();
    }
    pub fn flush_prefs(&mut self, qh: &QueueHandle<Self>) {
        let ui = self.ui();
        let (Some(p), Some(w)) = (&mut self.settings.prefs, &mut self.settings.win) else { return };
        if !w.due() { return; }
        let Some(mut pm) = w.canvas() else { return };
        let now = Instant::now();
        let k = (w.scale * ui) as f32;
        p.draw(&mut pm, &self.m, &self.fonts, Transform::from_scale(k, k), now);
        w.present(qh, &pm, p.moving(now));
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, w: &Window) { if !self.close_small(w) { self.close_prefs(); } }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, win: &Window, c: WindowConfigure, _: u32) {
        if self.small_configure(win, &c) { return; }
        let ui = self.ui();
        let (Some(p), Some(w)) = (&mut self.settings.prefs, &mut self.settings.win) else { return };
        if w.window != *win { return; }
        w.resized(&c);
        p.size = ((w.size.0 as f64 / ui) as f32, (w.size.1 as f64 / ui) as f32);
        p.active = c.is_activated();
    }
}
