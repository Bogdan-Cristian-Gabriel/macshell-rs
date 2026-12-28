//! The windows of the Clock app and "About This Linux" on Wayland, and the banner of a ringing alarm.

use super::about::{self, About, Facts};
use super::clock::{self, Bell, State};
use super::clockwin::{self, BANNER, Banner, Say, Ui};
use super::prefs::Out;
use super::prefwin::{Win, settle};
use super::*;
use sctk::shell::xdg::window::{Window, WindowConfigure};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct Small {
    pub state: State,
    /// alarms ring and changes are kept
    on: bool,
    keep: bool,
    clock: Option<(Win, Ui)>,
    about: Option<(Win, About)>,
    banner: Option<(Sheet, Banner)>,
    bell: Option<Bell>,
    /// nobody is there
    quiet_at: Option<Instant>,
    zones_at: Option<Instant>,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Which { Clock, About }

fn title(w: Which, overlay: bool) -> &'static str {
    // the original's windows are the user's own: the trial must not touch them
    match (w, overlay) { (Which::Clock, false) => "Clock", (Which::Clock, true) => "macshell-rs Clock", (Which::About, false) => "About This Linux", _ => "macshell-rs About" }
}

impl Small {
    /// `on`: alarms ring; `keep`: the file may be written
    pub fn start(&mut self, on: bool, keep: bool, set: &model::Settings) {
        (self.on, self.keep, self.state.h24) = (on, keep, set.use24h);
        if let Some(v) = std::fs::read(clock::file()).ok().and_then(|b| serde_json::from_slice(&b).ok()) { self.state.read(&v); }
    }
    fn save(&self) { if self.keep { clock::save(&self.state); } }
    pub fn which(&self, s: &WlSurface) -> Option<Which> {
        if self.clock.as_ref().is_some_and(|w| w.0.window.wl_surface() == s) { Some(Which::Clock) } else if self.about.as_ref().is_some_and(|w| w.0.window.wl_surface() == s) { Some(Which::About) } else { None }
    }
    pub fn win(&mut self, s: &WlSurface) -> Option<&mut Win> {
        self.clock.iter_mut().map(|w| &mut w.0).chain(self.about.iter_mut().map(|w| &mut w.0)).find(|w| w.window.wl_surface() == s)
    }
    pub fn sheets(&mut self) -> impl Iterator<Item = &mut Sheet> { self.banner.iter_mut().map(|b| &mut b.0) }
    pub fn redraw(&mut self) {
        if let Some(w) = &mut self.clock { (w.0.dirty, w.1.ticked) = (true, false); }
        if let Some(w) = &mut self.about { w.0.dirty = true; }
    }
    pub fn gone(&mut self, o: &wl_output::WlOutput) { if self.banner.as_ref().is_some_and(|b| b.0.output == *o) { self.banner = None; } }
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let unix = cards::unix_ms();
        let win = self.clock.as_ref().filter(|w| w.0.ready && !w.0.waiting).and_then(|w| w.1.next(&self.state, now, unix));
        // looking at the time once a second also finds what became due while the computer slept
        let due = (self.on && self.state.armed()).then(|| now + Duration::from_millis((1000 - unix.rem_euclid(1000)) as u64 + 1));
        [win, due, self.quiet_at].into_iter().flatten().min()
    }
}

impl App {
    pub fn clock_call(&mut self, qh: &QueueHandle<Self>, f: &str, arg: &str) {
        match f {
            "stop" => { self.small.state.ringing = None; self.rang(qh); }
            "snooze" => { self.small.state.snooze(cards::unix_ms()); self.rang(qh); }
            _ => self.open_clock(qh, clockwin::NAMES.iter().position(|n| *n == arg)),
        }
    }
    fn open_clock(&mut self, qh: &QueueHandle<Self>, tab: Option<usize>) {
        if !clock::enabled(self.m.set.clock_app) { return; }
        let name = title(Which::Clock, self.overlay);
        if let Some((w, ui)) = &mut self.small.clock {
            if let Some(t) = tab { ui.show(t, Instant::now()); }
            w.dirty = true;
            std::thread::spawn(move || macshelld::sys::dispatch(&format!("hl.dsp.focus({{ window = \"title:^({name})$\" }})")));
            return;
        }
        let i = |v: (f32, f32)| (v.0 as i32, v.1 as i32);
        let Some(w) = self.new_window(qh, name, i((clockwin::W, clockwin::H)), i(clockwin::MIN), false) else { return };
        let mut ui = Ui::new(&self.small.state);
        if let Some(t) = tab { ui.show(t, Instant::now() - Duration::from_secs(1)); }
        if let Some(c) = self.m.prefs.edge { ui.border = panel::edge_colour(c, self.m.set.dark); }
        self.small.clock = Some((w, ui));
        self.small.zones_at = None;
        let s = self.shared.clone();
        std::thread::spawn(move || if let Some(c) = sources::accent() { s.update(|m| m.prefs.edge = Some(c)); });
    }
    pub fn about_call(&mut self, qh: &QueueHandle<Self>, f: &str) {
        let open = self.small.about.is_some();
        if f == "close" || f == "toggle" && open { return self.shut(Which::About); }
        let name = title(Which::About, self.overlay);
        if open { std::thread::spawn(move || macshelld::sys::dispatch(&format!("hl.dsp.focus({{ window = \"title:^({name})$\" }})"))); return; }
        let mut a = About::default();
        // how high it gets
        let mut p = Pixmap::new(1, 1);
        if let Some(p) = &mut p { a.draw(p, self.m.facts.as_deref(), &self.fonts, true, 100.0, Transform::identity()); }
        let ui = self.ui();
        let size = ((about::W as f64 * ui).round() as i32, (a.height as f64 * ui).round() as i32);
        let Some(w) = self.new_window(qh, name, size, size, true) else { return };
        settle(name, size, (18.0 * ui).round() as i32, true, w.alive.clone());
        let px = (112.0 * ui * w.scale).round() as u32;
        self.small.about = Some((w, a));
        // the free space changes
        let s = self.shared.clone();
        std::thread::spawn(move || { let f = Arc::new(Facts::read(px)); s.update(|m| m.facts = Some(f)); });
    }
    fn shut(&mut self, w: Which) {
        match w { Which::Clock => self.small.clock = None, Which::About => self.small.about = None }
        self.fonts.forget();
        unsafe { libc::malloc_trim(0) };
    }
    pub fn close_small(&mut self, w: &Window) -> bool {
        let Some(k) = self.small.which(w.wl_surface()) else { return false };
        self.shut(k);
        true
    }
    pub fn small_configure(&mut self, w: &Window, c: &WindowConfigure) -> bool {
        match self.small.which(w.wl_surface()) {
            Some(Which::Clock) => if let Some((w, ui)) = &mut self.small.clock { w.resized(c); ui.ticked = false; (ui.size, ui.active) = ((w.size.0 as f32, w.size.1 as f32), c.is_activated()); },
            Some(Which::About) => if let Some((w, a)) = &mut self.small.about { w.resized(c); a.active = c.is_activated(); },
            None => return false,
        }
        true
    }
    /// settings or facts changed
    pub fn small_changed(&mut self) {
        let ui = self.ui();
        self.small.state.h24 = self.m.set.use24h;
        if let (Some((_, u)), Some(c)) = (&mut self.small.clock, self.m.prefs.edge) { u.border = panel::edge_colour(c, self.m.set.dark); }
        if let Some((w, a)) = &mut self.small.about {
            let was = a.height;
            if let Some(mut p) = Pixmap::new(1, 1) { a.draw(&mut p, self.m.facts.as_deref(), &self.fonts, true, 100.0, Transform::identity()); }
            let size = ((about::W as f64 * ui).round() as i32, (a.height as f64 * ui).round() as i32);
            if a.height != was || size.0 != w.size.0 {
                w.size = size;
                w.window.set_min_size(Some((size.0 as u32, size.1 as u32)));
                w.window.set_max_size(Some((size.0 as u32, size.1 as u32)));
                w.window.commit();
                w.alive.store(false, Ordering::Relaxed);
                w.alive = Arc::new(AtomicBool::new(true));
                settle(title(Which::About, self.overlay), size, (18.0 * ui).round() as i32, true, w.alive.clone());
            }
        }
        self.small.redraw();
    }
    fn small_out(&mut self, k: Which, out: Vec<Out>) {
        for o in out {
            let Some(w) = (match k { Which::Clock => self.small.clock.as_ref().map(|w| &w.0), _ => self.small.about.as_ref().map(|w| &w.0) }) else { return };
            match (o, &self.settings.seat) {
                (Out::Close, _) => self.shut(k),
                (Out::Full, _) => if w.full { w.window.unset_fullscreen() } else { w.window.set_fullscreen(None) },
                (Out::Move, Some(s)) => w.window.move_(s, w.pressed),
                (Out::Resize(e), Some(s)) => w.pull(s, e),
                _ => {}
            }
        }
    }
    /// true = the event was for one of these
    pub fn small_pointer(&mut self, qh: &QueueHandle<Self>, e: &PointerEvent) -> bool {
        use PointerEventKind::*;
        if let Some((s, b)) = self.small.banner.as_mut().filter(|b| *b.0.layer.wl_surface() == e.surface) {
            let h = Banner::hit(e.position.0 as f32, e.position.1 as f32);
            match &e.kind {
                Enter { serial } => if let Some(c) = &self.cursor { c.set_shape(*serial, Shape::Pointer); },
                Press { button: 0x110, .. } => (b.down, s.dirty) = (h, true),
                Release { button: 0x110, .. } => {
                    s.dirty = true;
                    let (hit, st) = (b.down.take().filter(|d| Some(*d) == h), &mut self.small.state);
                    let now = cards::unix_ms();
                    match hit {
                        None => return true,
                        Some(Say::Other) if st.ringing.as_ref().is_some_and(|r| !r.timer) => st.snooze(now),
                        Some(Say::Other) if st.ringing.is_some() => { st.ringing = None; let (t, l) = (st.timer.total, st.timer.label.clone()); st.start_timer(t, l, now); }
                        _ => st.ringing = None,
                    }
                    self.rang(qh);
                    self.small.redraw();
                }
                _ => {}
            }
            return true;
        }
        let Some(k) = self.small.which(&e.surface) else { return false };
        let ui = if k == Which::About { self.ui() } else { 1.0 };
        let (x, y) = ((e.position.0 / ui) as f32, (e.position.1 / ui) as f32);
        let leave = matches!(e.kind, Leave { .. });
        let (out, shape) = match k {
            Which::Clock => {
                let Small { clock: Some((w, u)), state, .. } = &mut self.small else { return true };
                u.ticked = false;
                match &e.kind {
                    Enter { serial } => { (w.entry, w.shape) = (*serial, ""); w.dirty |= u.motion(&self.fonts, x, y); }
                    Motion { .. } => w.dirty |= u.motion(&self.fonts, x, y),
                    Leave { .. } => { u.leave(); w.dirty = true; }
                    Press { button: 0x110, serial, .. } => { w.pressed = *serial; u.press(&self.fonts, x, y); w.dirty = true; }
                    Release { button: 0x110, .. } => { u.release(&self.fonts, x, y, state, cards::unix_ms()); w.dirty = true; }
                    Axis { vertical: v, .. } => { let n = v.value120 as f32 / 120.0; u.wheel(if n != 0.0 { n * 72.0 } else { v.absolute as f32 }, if n != 0.0 { n.signum() } else { (v.absolute / 15.0).round() as f32 }); w.dirty = true; }
                    _ => {}
                }
                (std::mem::take(&mut u.out), u.cursor())
            }
            Which::About => {
                let Some((w, a)) = &mut self.small.about else { return true };
                match &e.kind {
                    Enter { serial } => { (w.entry, w.shape) = (*serial, ""); w.dirty |= a.motion(x, y); }
                    Motion { .. } => w.dirty |= a.motion(x, y),
                    Leave { .. } => w.dirty |= a.leave(),
                    Press { button: 0x110, serial, .. } => { w.pressed = *serial; a.press(x, y); w.dirty = true; }
                    Release { button: 0x110, .. } => { a.release(x, y, self.m.facts.as_deref(), &self.m.set); w.dirty = true; }
                    _ => {}
                }
                (std::mem::take(&mut a.out), a.cursor())
            }
        };
        if let Some(w) = self.small.win(&e.surface).filter(|w| w.shape != shape && !leave) {
            w.shape = shape;
            if let Some(c) = &self.cursor { c.set_shape(w.entry, match shape { "text" => Shape::Text, "hand" => Shape::Pointer, "ns" => Shape::NsResize, "ew" => Shape::EwResize, "nwse" => Shape::NwseResize, _ => Shape::Default }); }
        }
        self.small_out(k, out);
        self.small_kept();
        true
    }
    /// changes made in the window
    fn small_kept(&mut self) {
        let Some((_, u)) = self.small.clock.as_mut().filter(|c| c.1.changed) else { return };
        u.changed = false;
        self.small.zones_at = None;
        self.small.save();
    }
    pub fn small_key(&mut self, k: Which, e: &KeyEvent) {
        let key = named(e.keysym, self.shift);
        if k == Which::About {
            if key == Some(field::Key::Esc) || self.ctrl && matches!(e.keysym, Keysym::w | Keysym::W) { self.shut(k); }
            return;
        }
        let Some((w, u)) = &mut self.small.clock else { return };
        (w.dirty, u.ticked) = (true, false);
        if let Some(k) = key { return u.key(k, self.ctrl, self.shift); }
        let Some(f) = u.field() else { return };
        match e.keysym {
            Keysym::a | Keysym::A if self.ctrl => f.select_all(),
            Keysym::v | Keysym::V if self.ctrl => find::paste(&self.shared),
            Keysym::c | Keysym::C | Keysym::x | Keysym::X if self.ctrl && !f.selected().is_empty() => {
                list::spawn(vec!["wl-copy".into(), "--".into(), f.selected().into()]);
                if matches!(e.keysym, Keysym::x | Keysym::X) { f.insert(""); }
            }
            _ if self.ctrl || self.alt => {}
            _ => if let Some(t) = &e.utf8 { let t: String = t.chars().filter(|c| !c.is_control()).collect(); if !t.is_empty() { f.insert(&t); } },
        }
    }
    pub fn small_paste(&mut self, t: &str) {
        if let Some((w, u)) = self.small.clock.as_mut().filter(|c| c.1.active) { if let Some(f) = u.field() { f.insert(&t.replace(char::is_control, " ")); (w.dirty, u.ticked) = (true, false); } }
    }
    /// something started or stopped ringing
    fn rang(&mut self, qh: &QueueHandle<Self>) {
        self.small.save();
        let ring = self.small.state.ringing.clone();
        self.small.bell = None;
        self.small.quiet_at = ring.is_some().then(|| Instant::now() + Duration::from_secs(300));
        match (ring, &mut self.small.banner) {
            (None, b) => if let Some((s, b)) = b { b.go(false); s.dirty = true; },
            (Some(r), b) => {
                // the trial stays silent next to the original
                if !self.overlay { self.small.bell = Bell::new(r.timer); }
                if let Some((s, b)) = b { b.ring = r; b.go(true); s.dirty = true; return; }
                let Some((o, screen, k)) = self.screen() else { return };
                let mut s = self.sheet(qh, Layer::Overlay, "macshell-clock-alert", &o, k);
                let (w, h) = (BANNER.0 as i32, BANNER.1 as i32);
                s.place(&self.comp, [screen[2] - 12 - w, 38, w, h], [0, 0, w, h]);
                self.small.banner = Some((s, Banner::new(r)));
            }
        }
    }
    pub fn flush_small(&mut self, qh: &QueueHandle<Self>) {
        let (now, unix) = (Instant::now(), cards::unix_ms());
        if self.small.on && self.small.state.check(unix, cards::Date::at(unix)) && clock::enabled(self.m.set.clock_app) { self.rang(qh); self.small.redraw(); }
        if self.small.quiet_at.is_some_and(|t| now >= t) { self.small.state.ringing = None; self.rang(qh); }
        if self.small.clock.is_some() && self.small.zones_at.is_none_or(|t| now >= t) {
            self.small.zones_at = Some(now + Duration::from_secs(3600));
            let (z, s) = (self.small.state.cities.iter().map(|c| c.tz.clone()).collect(), self.shared.clone());
            std::thread::spawn(move || { let z = clock::zones(z); s.update(|m| m.zones = z); });
        }
        if self.small.banner.as_ref().is_some_and(|b| b.1.gone(now)) { self.small.banner = None; }
        if let Some((s, b)) = self.small.banner.as_mut().filter(|b| b.0.due()) {
            let t = Transform::from_scale(s.scale as f32, s.scale as f32);
            let (f, dark) = (&self.fonts, self.m.set.dark);
            s.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), &mut self.pool, qh, |c| { b.draw(c, f, dark, t, now, cards::Date::at(unix)); b.moving(now) });
        }
        if let Some((w, u)) = self.small.clock.as_mut().filter(|w| w.0.due()) {
            let t = Transform::from_scale(w.scale as f32, w.scale as f32);
            if let Some((pm, parts)) = u.tick(&self.small.state, &self.m, &self.fonts, t, now, unix) {
                w.present_parts(qh, pm, false, &parts);
            } else if let Some(mut pm) = w.canvas() {
                u.draw(&mut pm, &self.small.state, &self.m, &self.fonts, t, now, unix);
                let more = u.moving(now);
                w.present(qh, &pm, more);
                u.keep(pm, &self.small.state);
            }
        }
        let ui = self.ui();
        if let Some((w, a)) = self.small.about.as_mut().filter(|w| w.0.due()) {
            if let Some(mut pm) = w.canvas() {
                let k = (w.scale * ui) as f32;
                a.draw(&mut pm, self.m.facts.as_deref(), &self.fonts, self.m.set.dark, (w.size.1 as f64 / ui) as f32, Transform::from_scale(k, k));
                w.present(qh, &pm, false);
            }
        }
    }
    /// one of its deadlines has passed
    pub fn small_tick(&mut self) { if let Some(w) = &mut self.small.clock { w.1.ticked = !w.0.dirty; w.0.dirty = true; } }
}
