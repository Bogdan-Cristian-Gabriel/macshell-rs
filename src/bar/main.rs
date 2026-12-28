#![recursion_limit = "512"]
//! macbar-rs: MacShell's menu bar strip in Rust.
//!
//!   macbar-rs                    run as the bar (reserves its height)
//!   macbar-rs --overlay          run without reserving space, for comparing next to MacShell
//!   macbar-rs --glass            Liquid Glass popovers whatever barStyle says
//!   macbar-rs --notifications    receive notifications even with --overlay (when no other program does)
//!   macbar-rs --open NAME        open a popover at start (cc, cc-edit, cc-wifi, cc-bluetooth, notif, volume, keyboard, calendar, wifi, bluetooth, tray, apple, app, file, ...)
//!                                also spotlight, apps, files, actions, clipboard, emoji, switcher, osd, wallpapers, screenshot, dock, dock-hover, dock-menu, dock-trash
//!   macbar-rs call TARGET FN [ARG]  tell the running bar to do something (see ipc.rs), for key bindings
//!   macbar-rs --render F W H K   draw one W x H screen's bar at scale K to a PNG and exit

mod about;
mod barglass;
mod apps;
mod appwin;
mod cc;
mod clock;
mod clockwin;
mod control;
mod dock;
mod desktop;
mod docks;
mod field;
mod find;
mod glass;
mod glyph;
mod canvas;
mod cards;
mod gpu;
mod ipc;
mod lang;
mod list;
mod live;
mod lyrics;
mod model;
mod morph;
mod net;
mod notes;
mod notif;
mod osd;
mod panel;
mod panes;
mod prefs;
mod prefwin;
mod scene;
mod shot;
mod sources;
mod spot;
mod switch;
mod text;
mod tray;
mod wall;
mod wallfilm;
mod watch;
mod weather;
mod widgets;

use sctk::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use sctk::seat::pointer::cursor_shape::CursorShapeManager;
use model::{Model, clock_text};
use resvg::tiny_skia::{Pixmap, Transform};
use list::{Act, Kind, List};
use scene::{Anim, Hit, Scene};
use smithay_client_toolkit as sctk;
use sctk::compositor::{CompositorHandler, CompositorState, Region};
use sctk::output::{OutputHandler, OutputState};
use sctk::reexports::calloop::{self, EventLoop, timer::{TimeoutAction, Timer}};
use sctk::reexports::calloop_wayland_source::WaylandSource;
use canvas::Canvas;
use sctk::dmabuf::{DmabufFeedback, DmabufHandler, DmabufState};
use sctk::reexports::client::globals::registry_queue_init;
use sctk::reexports::client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface::WlSurface};
use sctk::reexports::client::{Connection, QueueHandle};
use sctk::dispatch2::Dispatch2;
use sctk::registry::{ProvidesRegistryState, RegistryState};
use sctk::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use sctk::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use sctk::seat::{Capability, SeatHandler, SeatState};
use sctk::shell::WaylandSurface;
use sctk::shell::xdg::XdgShell;
use sctk::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure};
use sctk::shm::{Shm, ShmHandler, slot::SlotPool};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::{self, WpFractionalScaleV1}};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

struct Bar {
    output: wl_output::WlOutput,
    name: String,
    layer: LayerSurface,
    viewport: Option<WpViewport>,
    frac: Option<WpFractionalScaleV1>,
    /// logical size from the compositor; 0 until configured
    w: u32,
    h: u32,
    scale: f64,
    ws: Vec<(i64, f32)>,
    dirty: bool,
    waiting: bool,
    /// Liquid Glass strip: what it was drawn from, and the drawing
    glass: Option<(u64, Arc<Pixmap>)>,
}

/// the open sound popover: its own surface plus a full-screen one that catches clicks outside
struct Pop {
    chain: gpu::Chain,
    /// the last picture, while its glass is live
    film: Option<canvas::Film>,
    panel: panel::Panel,
    output: wl_output::WlOutput,
    scale: f64,
    /// (surface, its viewport); dropped as soon as the popover starts to close
    catcher: Option<(LayerSurface, Option<WpViewport>)>,
    layer: Option<(LayerSurface, Option<WpViewport>)>,
    /// place on screen, whole logical pixels
    at: [i32; 4],
    /// the part that takes clicks
    region: [i32; 4],
    /// the network list inside the Control Center is open
    page: Arc<std::sync::atomic::AtomicBool>,
    ready: bool,
    dirty: bool,
    waiting: bool,
    /// value being set by hand: shown until the server has caught up
    held: Option<(panel::Slider, f32, Instant)>,
    /// where the button went down: a click counts only if it is released there
    down: Option<panel::Hit>,
    /// bar item it belongs to
    from: Hit,
    /// what is behind it, and behind the ones it replaced (their pictures and where they are drawn)
    clean: Option<sources::Clean>,
    under: Vec<sources::Clean>,
    /// takes the place of a menu of its kind without an animation; until its first picture
    instant: bool,
    /// its glass is live: never more than one picture per frame
    pace: bool,
    /// tells the thread that refreshes its lists to stop
    alive: Arc<std::sync::atomic::AtomicBool>,
}
impl Pop {
    /// only what is behind the glass has changed
    fn again(&mut self, c: &gpu::Out, dma: &DmabufState, qh: &QueueHandle<App>, t: &std::rc::Rc<gpu::Tex>) {
        let (Some(f), Some((l, _)), true) = (&mut self.film, &self.layer, self.ready && !self.dirty) else { return self.dirty = true };
        f.behind(t);
        let size = |v: i32| (v as f64 * self.scale).round() as u32;
        let (pw, ph) = (size(self.at[2]), size(self.at[3]));
        let Some((buf, tex)) = self.chain.next(c, dma, qh, pw, ph) else { return self.dirty = true };
        f.show(&c.g.on(tex, true));
        c.g.flush();
        let surf = l.wl_surface();
        surf.attach(Some(buf), 0, 0);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone()));
        surf.commit();
        self.waiting = true;
    }
}
impl Drop for Pop {
    fn drop(&mut self) {
        self.alive.store(false, std::sync::atomic::Ordering::Relaxed);
        self.page.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// a surface somewhere on the screen: notification popups, Spotlight, window switcher, volume display
struct Sheet {
    layer: LayerSurface,
    viewport: Option<WpViewport>,
    output: wl_output::WlOutput,
    scale: f64,
    at: [i32; 4],
    region: [i32; 4],
    ready: bool,
    dirty: bool,
    waiting: bool,
    /// follows the pointer: never more than one picture per frame
    pace: bool,
    /// its buffers when the graphics chip draws it
    chain: gpu::Chain,
    /// the last picture, while its glass is live
    film: Option<canvas::Film>,
}

impl Sheet {
    /// `at` and `region` (the part that takes clicks) in whole logical pixels
    fn place(&mut self, comp: &CompositorState, at: [i32; 4], region: [i32; 4]) {
        if at == self.at && region == self.region { return; }
        self.dirty = true;
        if region != self.region {
            if let Ok(r) = Region::new(comp) {
                r.add(region[0], region[1], region[2], region[3]);
                self.layer.wl_surface().set_input_region(Some(r.wl_region()));
            }
        }
        (self.at, self.region) = (at, region);
        self.layer.set_margin(at[1], 0, 0, at[0]);
        self.layer.set_size(at[2] as u32, at[3] as u32);
        self.layer.commit();
    }
    fn due(&self) -> bool {
        self.dirty && !self.waiting && self.ready
    }
    fn canvas(&self) -> Option<Pixmap> {
        Pixmap::new((self.at[2] as f64 * self.scale).round() as u32, (self.at[3] as f64 * self.scale).round() as u32)
    }
    /// screen → buffer
    fn out(&self) -> Transform {
        Transform::from_scale(self.scale as f32, self.scale as f32).pre_translate(-self.at[0] as f32, -self.at[1] as f32)
    }
    /// draw it, with the graphics chip if there is one, and show it. False: there was no buffer for it, it stays due
    fn paint(&mut self, chip: Option<(&gpu::Out, &DmabufState)>, pool: &mut SlotPool, qh: &QueueHandle<App>, more: bool, draw: impl FnOnce(&mut gpu::Brush)) -> bool {
        let Some((o, dma)) = chip else {
            let Some(mut pm) = self.canvas() else { return false };
            draw(&mut gpu::Brush::Cpu(&mut pm));
            self.present(pool, qh, &pm, more);
            return true;
        };
        let (pw, ph) = ((self.at[2] as f64 * self.scale).round() as u32, (self.at[3] as f64 * self.scale).round() as u32);
        if pw == 0 || ph == 0 { return false; }
        let surf = self.layer.wl_surface().clone();
        let Some((buf, tex)) = self.chain.next(o, dma, qh, pw, ph) else { return false };
        draw(&mut gpu::Brush::Gpu(o.g.on(tex, true)));
        o.g.flush();
        if let Some(v) = &self.viewport { v.set_destination(self.at[2], self.at[3]); }
        surf.attach(Some(buf), 0, 0);
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        (self.dirty, self.waiting) = (more, more || self.pace);
        if self.waiting { surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone())); }
        surf.commit();
        true
    }
    /// the same for a panel; `draw` says whether another picture follows with the next frame
    fn lay(&mut self, chip: Option<(&gpu::Out, &DmabufState)>, pool: &mut SlotPool, qh: &QueueHandle<App>, draw: impl FnOnce(&mut Canvas) -> bool) {
        let size = |v: i32| (v as f64 * self.scale).round() as u32;
        let Some(mut c) = Canvas::new(size(self.at[2]), size(self.at[3]), chip.map(|o| o.0.g.clone())) else { return };
        let more = draw(&mut c);
        if chip.is_none() { return self.present(pool, qh, &c, more); }
        if !self.pace { self.paint(chip, pool, qh, more, |b| if let gpu::Brush::Gpu(p) = b { c.show(p) }); return; }
        let Some(f) = canvas::Film::new(c) else { return };
        self.paint(chip, pool, qh, more, |b| if let gpu::Brush::Gpu(p) = b { f.show(p) });
        self.film = Some(f);
    }
    /// only what is behind the glass has changed
    fn again(&mut self, chip: (&gpu::Out, &DmabufState), pool: &mut SlotPool, qh: &QueueHandle<App>, t: &std::rc::Rc<gpu::Tex>) {
        let Some(mut f) = self.film.take().filter(|_| self.ready && !self.dirty) else { return self.dirty = true };
        f.behind(t);
        if !self.paint(Some(chip), pool, qh, false, |b| if let gpu::Brush::Gpu(p) = b { f.show(p) }) { self.dirty = true; }
        self.film = Some(f);
    }
    /// show a picture; `more`: another one follows with the next frame
    fn present(&mut self, pool: &mut SlotPool, qh: &QueueHandle<App>, pm: &Pixmap, more: bool) {
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let Ok((buf, canvas)) = pool.create_buffer(pw, ph, pw * 4, wl_shm::Format::Argb8888) else { return };
        for (d, s) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        let surf = self.layer.wl_surface();
        if let Some(v) = &self.viewport { v.set_destination(self.at[2], self.at[3]); }
        surf.damage_buffer(0, 0, pw, ph);
        (self.dirty, self.waiting) = (more, more || self.pace);
        if self.waiting { surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone())); }
        if buf.attach_to(surf).is_ok() { surf.commit(); }
    }
}
type Cover = Option<(LayerSurface, Option<WpViewport>)>;

/// whose background a picture shows
#[derive(Clone, Copy, PartialEq, Debug)]
enum For {
    Pop,
    Spot,
    Switch,
    Osd,
    Wall,
    Toasts,
}

struct App {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    comp: CompositorState,
    shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    dmabuf: DmabufState,
    /// the graphics chip, once the compositor has said which one
    chip: Option<std::rc::Rc<gpu::Out>>,
    viewporter: Option<WpViewporter>,
    fractional: Option<WpFractionalScaleManagerV1>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    ctrl: bool,
    shift: bool,
    alt: bool,
    /// the keyboard has just come to one of our surfaces
    entered: bool,
    bars: Vec<Bar>,
    overlay: bool,
    glass: bool,
    pop: Option<Pop>,
    /// closing while another one is already open
    fading: Vec<Pop>,
    /// what is behind the panels, live
    lives: Vec<(For, live::Live)>,
    toasts: notif::Toasts,
    stack: Option<Sheet>,
    /// Spotlight, its surface, and the one that catches clicks outside and all keys
    spot: Option<(spot::Spot, Option<Sheet>, Cover)>,
    spot_on: Option<wl_output::WlOutput>,
    pasted: u64,
    switch: Option<(switch::Switch, Option<Sheet>, Cover)>,
    switch_on: Option<wl_output::WlOutput>,
    /// the wallpaper picker, with buffers of its own: they go with it
    wall: Option<(wall::Wall, Option<(Sheet, SlotPool)>, Cover)>,
    wall_on: Option<wl_output::WlOutput>,
    wall_back: u32,
    /// the frozen screens a part is being chosen from
    shots: Vec<(shot::Frozen, Sheet)>,
    shot_pool: Option<SlotPool>,
    freezing: bool,
    frozen: calloop::channel::Sender<Vec<(String, Pixmap)>>,
    /// surface with the keyboard
    typing_in: Option<WlSurface>,
    cursors: Option<CursorShapeManager>,
    cursor: Option<WpCursorShapeDeviceV1>,
    calls: Vec<ipc::Call>,
    grab: bool,
    /// opened with a key: letting go of it chooses
    switch_key: bool,
    osd: Option<(osd::Osd, Sheet)>,
    dock: Option<docks::Docks>,
    /// the widgets on the desktop
    desk: desktop::Desk,
    /// the Settings window
    settings: prefwin::Settings,
    small: appwin::Small,
    xdg: Option<XdgShell>,
    /// network whose password is asked for next
    join: Option<String>,
    /// changes until then were made in the bar itself: volume, brightness
    quiet: [Instant; 2],
    started: Instant,
    popped: Instant,
    clip_watch: Vec<std::process::Child>,
    /// newest notification that has been dealt with
    seen: u32,
    helpers: control::Helpers,
    was_gaming: bool,
    behind: calloop::channel::Sender<(For, sources::Behind)>,
    /// the wallpaper behind each bar: monitor, what it was read for, the picture
    bar_walls: std::collections::HashMap<String, (u64, Option<Arc<glass::Backdrop>>)>,
    bar_tx: calloop::channel::Sender<(String, u64, Option<glass::Backdrop>)>,
    fonts: text::Fonts,
    logo: [Option<Arc<Pixmap>>; 3],
    shared: sources::Shared,
    audio: mpsc::Sender<sources::Audio>,
    m: Model,
    clock: String,
    light: f32,
    /// running colour fade: start value and time
    fade: Option<(f32, Instant)>,
    last_frame: Instant,
    hover: Option<(usize, Hit)>,
    /// bar and item whose menu is open
    lit: Option<(usize, Hit)>,
    wheel: f64,
}

/// Apple's in white and black, and the user's own
fn logos(own: &str) -> [Option<Arc<Pixmap>>; 3] {
    let apple = |c: &str| {
        let f = model::config_dir().join(format!("quickshell/MacShell/apple-logo-{c}.svg"));
        tray::svg(&std::fs::read(f).ok()?, 160).map(Arc::new)
    };
    [apple("white"), apple("black"), own_logo(own)]
}
fn own_logo(path: &str) -> Option<Arc<Pixmap>> {
    let p = path.trim().trim_start_matches("file://");
    if p.is_empty() { return None; }
    let p = match p.strip_prefix("~/") { Some(r) => format!("{}/{r}", std::env::var("HOME").ok()?), None => p.to_owned() };
    if !std::path::Path::new(&p).is_file() { return None; }
    tray::picture(std::fs::read(p).ok()?, 160, false).map(Arc::new)
}

fn hypr_dispatch(cmd: String) {
    std::thread::spawn(move || macshelld::sys::run("hyprctl", &cmd.split('\n').collect::<Vec<_>>()));
}

impl App {
    /// logical size of the smallest screen: it decides the UI scale
    fn smallest(&self) -> (f64, f64) {
        self.outputs.outputs().filter_map(|o| self.outputs.info(&o)?.logical_size).min_by_key(|s| s.0 as i64 * s.1 as i64).map_or((1920.0, 1080.0), |s| (s.0 as f64, s.1 as f64))
    }
    fn metrics(&self) -> (u32, f32) {
        let (w, h) = self.smallest();
        self.m.set.metrics(w, h)
    }
    fn add(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let name = self.outputs.info(&output).and_then(|i| i.name).unwrap_or_default();
        let surface = self.comp.create_surface(qh);
        let layer = self.shell.create_layer_surface(qh, surface, Layer::Top, Some("macbar-rs"), Some(&output));
        let h = self.metrics().0;
        layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, h);
        layer.set_exclusive_zone(if self.overlay || !self.m.set.bar { 0 } else { h as i32 });
        let s = layer.wl_surface();
        let viewport = self.viewporter.as_ref().map(|v| v.get_viewport(s, qh, Silent));
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(s, qh, ScaleOf(s.clone())));
        layer.commit();
        self.bars.push(Bar { output, name, layer, viewport, frac, w: 0, h, scale: 1.0, ws: vec![], dirty: true, waiting: false, glass: None });
    }
    fn hit(&self, i: usize, x: f64) -> Option<Hit> {
        let b = &self.bars[i];
        let sc = Scene { m: &self.m, fonts: &self.fonts, logo: &self.logo, output: &b.name, clock: &self.clock, w: b.w as f32, h: b.h as f32, s: self.metrics().1, hover: None, open: None };
        sc.hit(x as f32)
    }
    fn changed(&mut self, qh: &QueueHandle<Self>) {
        let (was, h) = (self.m.dark_text(), self.metrics().0);
        let old = (self.m.unread, self.m.notes.len());
        let dark = self.m.set.dark;
        let look = (self.m.set.bar, self.m.set.logo_file.clone(), self.m.set.font.clone(), self.m.set.language.clone());
        let level = |m: &Model| (if m.volume.1 { 0.0 } else { m.volume.0 }, m.bright, m.battery.is_some_and(|b| b.1));
        let (vol, bright, charging) = level(&self.m);
        self.m = self.shared.get();
        let new = level(&self.m);
        // the first values aren't changes
        if self.started.elapsed() > Duration::from_millis(1200) {
            if new.0 != vol { self.level(qh, osd::Level::Volume, new.0); }
            if new.1 != bright { self.level(qh, osd::Level::Brightness, new.1); }
            if new.2 && !charging && !self.overlay && self.m.set.ui_sounds && !self.m.gaming() { sound("charge", 1.0) }
        }
        if let Some((s, sheet, _)) = &mut self.spot {
            if self.m.find.pasted.0 != self.pasted {
                let o = s.type_text(&self.m.find.pasted.1, &self.m);
                find_more(&self.shared, o);
            }
            s.update(&self.m);
            if let Some(s) = sheet { s.dirty = true; }
        }
        if let Some((w, sheet, _)) = &mut self.wall {
            if self.m.find.pasted.0 != self.pasted && w.editing() { w.type_text(&self.m.find.pasted.1); }
            w.update(&self.m);
            if let Some((s, _)) = sheet { s.dirty = true; }
        }
        if self.m.walls.back != self.wall_back {
            self.wall_back = self.m.walls.back;
            self.open_wall(qh);
        }
        if self.m.find.pasted.0 != self.pasted { let t = self.m.find.pasted.1.clone(); self.prefs_paste(&t); self.small_paste(&t); }
        self.pasted = self.m.find.pasted.0;
        if look.1 != self.m.set.logo_file { self.logo[2] = own_logo(&self.m.set.logo_file); }
        if look.2 != self.m.set.font { if let Some(f) = text::Fonts::family(&model::config_dir().join("quickshell/MacShell"), &self.m.set.font) { self.fonts = f; } }
        if look.3 != self.m.set.language { lang::choose(&self.m.set.language); }
        if look.0 != self.m.set.bar { self.resize(); }
        self.prefs_changed();
        self.small_changed();
        if let Some((_, Some(s), _)) = &mut self.switch { s.dirty = true; }
        self.apps_changed();
        self.desk_changed();
        self.hold();
        self.receive(qh);
        if !self.overlay {
            if dark != self.m.set.dark && self.m.set.wall.mode == "auto" { wall::appearance(&self.shared, false); }
            self.helpers.apply(&self.m.set);
            self.watch_clipboard();
            if self.m.gaming() != self.was_gaming {
                self.was_gaming = self.m.gaming();
                self.game_mode(self.was_gaming);
            }
            if self.m.set.notifications && old != (self.m.unread, self.m.notes.len()) {
                let (n, u) = (self.m.notes.clone(), self.m.unread);
                std::thread::spawn(move || {
                    let dir = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".cache/macshell");
                    std::fs::create_dir_all(&dir).ok()?;
                    let tmp = dir.join("lock-notifs.json.tmp");
                    std::fs::write(&tmp, format!("{}\n", notes::for_lock_screen(&n, u))).ok()?;
                    std::fs::rename(tmp, dir.join("lock-notifs.json")).ok()
                });
            }
        }
        self.place_pop();
        self.clock = clock_text(&self.m.set);
        if self.m.dark_text() != was {
            self.fade = Some((self.light, Instant::now()));
        }
        if self.metrics().0 != h {
            self.resize();
        }
        self.redraw();
    }
    fn watch_clipboard(&mut self) {
        if self.m.set.clip_history == !self.clip_watch.is_empty() { return; }
        for mut c in self.clip_watch.drain(..) {
            unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
            std::thread::spawn(move || c.wait());
        }
        if self.m.set.clip_history { self.clip_watch = find::watch_clipboard(); }
    }

    // ── Spotlight, window switcher, volume display ──

    fn liquid(&self) -> bool {
        self.glass || self.m.set.liquid
    }
    /// the screen in use: output, its rectangle, scale
    fn screen(&self) -> Option<(wl_output::WlOutput, [i32; 4], f64)> {
        let name = sources::focused_output().unwrap_or_default();
        let b = self.bars.iter().find(|b| b.name == name).or(self.bars.first())?;
        let i = self.outputs.info(&b.output)?;
        let ((w, h), (x, y)) = (i.logical_size?, i.logical_position?);
        Some((b.output.clone(), [x, y, w, h], b.scale))
    }
    fn sheet(&self, qh: &QueueHandle<Self>, layer: Layer, name: &str, output: &wl_output::WlOutput, scale: f64) -> Sheet {
        let l = self.shell.create_layer_surface(qh, self.comp.create_surface(qh), layer, Some(name), Some(output));
        l.set_anchor(Anchor::TOP | Anchor::LEFT);
        l.set_exclusive_zone(-1);
        l.set_keyboard_interactivity(KeyboardInteractivity::None);
        let v = self.viewporter.as_ref().map(|v| v.get_viewport(l.wl_surface(), qh, Silent));
        Sheet { layer: l, viewport: v, output: output.clone(), scale, at: [0; 4], region: [0; 4], ready: false, dirty: true, waiting: false, pace: false, chain: Default::default(), film: None }
    }
    /// an invisible surface over the whole screen that takes the keyboard and the clicks outside
    fn cover(&self, qh: &QueueHandle<Self>, layer: Layer, output: &wl_output::WlOutput) -> Cover {
        let l = self.shell.create_layer_surface(qh, self.comp.create_surface(qh), layer, Some("macbar-rs-catcher"), Some(output));
        l.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        l.set_exclusive_zone(-1);
        l.set_size(0, 0);
        // a demonstration must not take the keyboard away
        l.set_keyboard_interactivity(if self.grab { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
        let v = self.viewporter.as_ref().map(|v| v.get_viewport(l.wl_surface(), qh, Silent));
        l.commit();
        Some((l, v))
    }
    /// look at what is behind a rectangle of a screen, then `arrived`
    fn look(&self, who: For, [x, y, w, h]: [i32; 4], screen: [i32; 4]) {
        let tx = self.behind.clone();
        std::thread::spawn(move || drop(tx.send((who, sources::look_behind([x + screen[0], y + screen[1], w, h], screen)))));
    }
    /// a panel with this picture behind it opens: from now on its glass is live
    fn live(&mut self, who: For, b: Option<&glass::Backdrop>, output: &wl_output::WlOutput) {
        self.lives.retain(|l| l.0 != who);
        if self.chip.is_none() || self.m.gaming() { return; }
        let (Some(b), Some(k), Some(name)) = (b, &self.dock, self.bars.iter().find(|b| b.output == *output).map(|b| &b.name)) else { return };
        self.lives.extend(live::Live::new(b, name, &k.d).map(|l| (who, l)));
        self.ask_dock();
    }
    fn flush_live(&mut self, qh: &QueueHandle<Self>) {
        if self.lives.is_empty() { return; }
        let (now, gaming) = (Instant::now(), self.m.gaming());
        let mut all = std::mem::take(&mut self.lives);
        let before = all.len();
        let under = self.desk.faces();
        let (Some(c), Some(k)) = (&self.chip, &self.dock) else { return };
        all.retain_mut(|(who, l)| {
            enum To<'a> { Pop(&'a mut Pop), Sheet(&'a mut Sheet, &'a mut glass::Backdrop, Option<&'a mut bool>) }
            fn sheet<'a>(b: &'a mut Option<glass::Backdrop>, s: Option<&'a mut Sheet>, white: Option<&'a mut bool>) -> Option<To<'a>> { Some(To::Sheet(s?, b.as_mut()?, white)) }
            let to = match who {
                For::Pop => self.pop.as_mut().filter(|p| p.panel.backdrop.is_some()).map(To::Pop),
                For::Spot => self.spot.as_mut().and_then(|(s, l, _)| sheet(&mut s.backdrop, l.as_mut(), Some(&mut s.white))),
                For::Switch => self.switch.as_mut().and_then(|(s, l, _)| sheet(&mut s.backdrop, l.as_mut(), Some(&mut s.white))),
                For::Osd => self.osd.as_mut().and_then(|(o, l)| sheet(&mut o.backdrop, Some(l), None)),
                For::Toasts => sheet(&mut self.toasts.backdrop, self.stack.as_mut(), Some(&mut self.toasts.white)),
                For::Wall => self.wall.as_mut().and_then(|(w, l, _)| sheet(&mut w.backdrop, l.as_mut().map(|l| &mut l.0), Some(&mut w.white))),
            };
            let Some(mut to) = to.filter(|_| !gaming) else { return false };
            // not more pictures than are shown
            let waiting = match &mut to { To::Pop(p) => { p.pace = true; p.waiting } To::Sheet(s, ..) => { s.pace = true; s.waiting } };
            if waiting { return true; }
            let Some(size) = self.bars.iter().find(|b| b.name == l.screen).and_then(|b| self.outputs.info(&b.output)?.logical_size) else { return false };
            if let Some(t) = l.tone(&c.g, (size.0 as f32, size.1 as f32), now).filter(|_| self.m.set.auto_contrast) {
                let white = match &mut to { To::Pop(p) => Some(&mut p.panel.white), To::Sheet(_, _, w) => w.as_deref_mut() };
                if let Some(w) = white {
                    let new = sources::pick_tone(if *w { -1 } else { 1 }, t.0, t.1, self.m.set.dark) == -1;
                    if std::mem::replace(w, new) != new { match &mut to { To::Pop(p) => p.dirty = true, To::Sheet(s, ..) => s.dirty = true } }
                }
            }
            let back = match &mut to { To::Pop(p) => p.panel.backdrop.as_mut().unwrap(), To::Sheet(_, b, _) => &mut **b };
            match l.refresh(&c.g, &k.d, (size.0 as f32, size.1 as f32), if self.desk.on(&l.screen) { &under } else { &[] }, back, now) {
                Some(true) => {
                    let Some(t) = c.g.backdrop(back) else { return false };
                    match to { To::Pop(p) => p.again(c, &self.dmabuf, qh, &t), To::Sheet(s, ..) => s.again((c, &self.dmabuf), &mut self.pool, qh, &t) }
                    true
                }
                Some(false) => true,
                None => false,
            }
        });
        let less = all.len() < before;
        self.lives = all;
        if less { self.ask_dock(); }
    }
    fn arrived(&mut self, qh: &QueueHandle<Self>, who: For, b: sources::Behind) {
        let liquid = self.liquid();
        match who {
            For::Pop => self.show_pop(qh, b),
            For::Spot => {
                let Some(o) = self.spot_on.clone().filter(|_| self.spot.as_ref().is_some_and(|s| s.1.is_none())) else { return };
                let sheet = self.sheet(qh, Layer::Top, "macspot", &o, self.scale_of(&o));
                if liquid { self.live(who, b.shot.as_ref(), &o); }
                if let Some((s, l, _)) = &mut self.spot {
                    s.start(b, &self.m.set, liquid);
                    *l = Some(sheet);
                }
                self.place_spot();
            }
            For::Switch => {
                let Some(o) = self.switch_on.clone().filter(|_| self.switch.as_ref().is_some_and(|s| s.1.is_none())) else { return };
                let mut sheet = self.sheet(qh, Layer::Overlay, "macswitch", &o, self.scale_of(&o));
                if liquid { self.live(who, b.shot.as_ref(), &o); }
                if let Some((s, l, _)) = &mut self.switch {
                    s.start(b, &self.m.set, liquid);
                    let at = s.bounds();
                    sheet.place(&self.comp, at, [0, 0, at[2], at[3]]);
                    *l = Some(sheet);
                }
            }
            For::Wall => {
                let Some(o) = self.wall_on.clone().filter(|_| self.wall.as_ref().is_some_and(|s| s.1.is_none())) else { return };
                let mut sheet = self.sheet(qh, Layer::Overlay, "macwall", &o, self.scale_of(&o));
                sheet.pace = true;
                if liquid { self.live(who, b.shot.as_ref(), &o); }
                if let (Some((w, l, _)), Ok(pool)) = (&mut self.wall, SlotPool::new(4096, &self.shm)) {
                    w.start(b, &self.m.set, liquid);
                    let at = w.bounds();
                    sheet.place(&self.comp, at, [0, 0, at[2], at[3]]);
                    *l = Some((sheet, pool));
                }
            }
            For::Toasts => {}
            For::Osd => if let Some((o, s)) = &mut self.osd { (o.border, s.dirty) = (panel::edge_colour(b.accent, self.m.set.dark), true) },
        }
    }
    fn sheets(&mut self) -> impl Iterator<Item = &mut Sheet> {
        self.stack.iter_mut().chain(self.spot.iter_mut().flat_map(|s| s.1.iter_mut())).chain(self.switch.iter_mut().flat_map(|s| s.1.iter_mut())).chain(self.osd.iter_mut().map(|o| &mut o.1)).chain(self.wall.iter_mut().flat_map(|s| s.1.iter_mut().map(|s| &mut s.0))).chain(self.shots.iter_mut().map(|s| &mut s.1)).chain(self.dock.iter_mut().flat_map(|d| d.sheets())).chain(self.desk.sheets()).chain(self.small.sheets())
    }
    fn scale_of(&self, o: &wl_output::WlOutput) -> f64 {
        self.bars.iter().find(|b| b.output == *o).map_or(1.0, |b| b.scale)
    }
    fn open_spot(&mut self, qh: &QueueHandle<Self>, mode: spot::Mode) {
        if !self.m.set.spotlight { return; }
        if let Some((s, sheet, _)) = self.spot.as_mut().filter(|s| s.0.opening) {
            // the same shortcut again closes it, another one switches over
            if s.mode == mode { return self.close_spot(); }
            let o = s.set_mode(mode, &self.m);
            if let Some(s) = sheet { s.dirty = true; }
            find_more(&self.shared, o);
            return self.place_spot();
        }
        let Some((o, r, _)) = self.screen() else { return };
        self.close_pop();
        self.cancel_switch();
        self.close_wall();
        let (sw, sh) = self.smallest();
        let s = spot::Spot::new(mode, &self.m, (r[2] as f32, r[3] as f32), self.m.set.popup_scale(sw, sh));
        find::refresh(&self.shared);
        if mode == spot::Mode::Clip { find_more(&self.shared, spot::Out::LoadClips); }
        self.look(For::Spot, s.behind_rect(), r);
        self.spot = Some((s, None, self.cover(qh, Layer::Top, &o)));
        self.spot_on = Some(o);
    }
    fn close_spot(&mut self) {
        let Some((s, sheet, cover)) = self.spot.as_mut().filter(|s| s.0.opening) else { return };
        *cover = None;
        s.close(&self.m.set);
        match sheet {
            Some(l) => {
                let at = l.at;
                l.place(&self.comp, at, [0; 4]);
                l.dirty = true;
            }
            None => self.spot = None,
        }
    }
    fn place_spot(&mut self) {
        let Some((s, Some(l), _)) = &mut self.spot else { return };
        let at = s.bounds().map(|v| v as i32);
        if s.opening { l.place(&self.comp, at, [0, 0, at[2], at[3]]); }
        l.dirty = true;
    }
    /// what Spotlight asks for
    fn spot_out(&mut self, o: spot::Out) {
        use spot::Out;
        match o {
            Out::Close => self.close_spot(),
            Out::Run(r) => {
                self.close_spot();
                if matches!(r, find::Run::Settings) { self.calls.push(("settings", "pane", "menubar".into())); }
                find::run(r, &self.m, &self.shared);
            }
            // the trial shares the history with MacShell: leave it alone
            Out::Delete(_) | Out::Clear if self.overlay => eprintln!("macbar-rs: --overlay deletes nothing"),
            Out::Delete(id) => find::clip_delete(&self.shared, id),
            Out::Clear => find::clip_clear(&self.shared),
            Out::AutoPaste(on) => {
                model::store(&[("clipAutoPaste", on.into())]);
                self.shared.update(|m| m.set.clip_paste = on);
            }
            o => find_more(&self.shared, o),
        }
        self.place_spot();
    }
    fn spot_key(&mut self, e: &KeyEvent) {
        let Some((s, _, _)) = self.spot.as_mut().filter(|s| s.0.opening) else { return };
        let k = match named(e.keysym, self.shift) {
            Some(k) => k,
            None => {
                let k = e.keysym;
                let o = match k {
                    Keysym::a | Keysym::A if self.ctrl => { s.field.select_all(); spot::Out::Nothing }
                    Keysym::c | Keysym::C | Keysym::x | Keysym::X if self.ctrl => {
                        let t = s.field.selected().to_owned();
                        if t.is_empty() { return; }
                        list::spawn(vec!["wl-copy".into(), "--".into(), t]);
                        if matches!(k, Keysym::x | Keysym::X) { s.cut(&self.m) } else { spot::Out::Nothing }
                    }
                    Keysym::v | Keysym::V if self.ctrl => { find::paste(&self.shared); spot::Out::Nothing }
                    _ if self.ctrl || self.alt => return,
                    _ => match &e.utf8 { Some(t) => s.type_text(t, &self.m), None => return },
                };
                return self.spot_out(o);
            }
        };
        let o = s.key(k, self.ctrl, self.shift, &self.m);
        self.spot_out(o);
    }
    fn spot_pointer(&mut self, e: &PointerEvent) {
        let Some((s, Some(l), _)) = &mut self.spot else { return };
        if !s.opening { return; }
        let (x, y) = (e.position.0 as f32 + l.at[0] as f32, e.position.1 as f32 + l.at[1] as f32);
        let o = match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if s.motion(x, y, &self.fonts) { l.dirty = true; }
                // a dragged clipboard entry may go anywhere
                if s.bounds()[2] as i32 != l.at[2] { self.place_spot(); }
                return;
            }
            PointerEventKind::Leave { .. } => { s.leave(); spot::Out::Nothing }
            PointerEventKind::Press { button, .. } => s.press(x, y, *button == 0x110, &self.fonts),
            PointerEventKind::Release { button: 0x110, .. } => s.release(x, y, &self.fonts, &self.m),
            PointerEventKind::Axis { vertical: v, .. } => {
                s.wheel(if v.value120 != 0 { v.value120 as f32 / 120.0 * 60.0 } else { v.absolute as f32 });
                spot::Out::Nothing
            }
            _ => return,
        };
        self.spot_out(o);
    }
    fn flush_spot(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        let Some((s, Some(l), _)) = &mut self.spot else { return };
        if s.gone(now) {
            self.spot = None;
            // the pictures of a big panel aren't needed any more
            self.fonts.forget();
            unsafe { libc::malloc_trim(0) };
            return;
        }
        if let Some(c) = s.landed() { return self.spot_out(spot::Out::Run(find::Run::ClipOpen(c))); }
        if !l.due() { return; }
        // back to its own size once nothing is being dragged any more
        if s.opening {
            let at = s.bounds().map(|v| v as i32);
            l.place(&self.comp, at, [0, 0, at[2], at[3]]);
        }
        let to = l.out();
        l.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), &mut self.pool, qh, |c| { s.draw(c, &self.m, &self.fonts, to, now); s.moving(now) || !s.opening });
    }
    /// Alt+Tab; `key`: called by a binding, so its keys may still be held
    fn step_switch(&mut self, qh: &QueueHandle<Self>, d: i64, key: bool) {
        if let Some((s, l, _)) = self.switch.as_mut().filter(|s| s.0.opening) {
            s.step(d);
            if let Some(l) = l { l.dirty = true; }
            return;
        }
        let Some((o, r, _)) = self.screen() else { return };
        let list = switch::entries(&find::windows(), &self.m.find.apps);
        if list.is_empty() { return; }
        self.close_pop();
        self.close_spot();
        self.close_wall();
        let s = switch::Switch::new(list, d, (r[2] as f32, r[3] as f32));
        let (names, shared) = (s.names(), self.shared.clone());
        std::thread::spawn(move || apps::load_icons(names, &shared));
        self.look(For::Switch, s.behind_rect(), r);
        (self.switch_key, self.entered) = (key, false);
        self.switch = Some((s, None, self.cover(qh, Layer::Overlay, &o)));
        self.switch_on = Some(o);
    }
    fn cancel_switch(&mut self) {
        let Some((s, sheet, cover)) = self.switch.as_mut().filter(|s| s.0.opening) else { return };
        *cover = None;
        s.close();
        match sheet {
            Some(l) => {
                let at = l.at;
                l.place(&self.comp, at, [0; 4]);
                l.dirty = true;
            }
            None => self.switch = None,
        }
    }
    fn commit_switch(&mut self) {
        let Some(w) = self.switch.as_ref().filter(|s| s.0.opening).and_then(|s| s.0.list.get(s.0.sel)).map(|e| e.win.clone()) else { return };
        self.cancel_switch();
        find::focus(w);
    }
    fn switch_press(&mut self, qh: &QueueHandle<Self>, k: Keysym) {
        match k {
            Keysym::ISO_Left_Tab | Keysym::Left => self.step_switch(qh, -1, false),
            Keysym::Tab => self.step_switch(qh, if self.shift { -1 } else { 1 }, false),
            Keysym::Right => self.step_switch(qh, 1, false),
            Keysym::Escape => self.cancel_switch(),
            Keysym::Return | Keysym::KP_Enter => self.commit_switch(),
            _ => {}
        }
    }
    fn switch_pointer(&mut self, e: &PointerEvent) {
        let Some((s, Some(l), _)) = &mut self.switch else { return };
        if !s.opening { return; }
        let (x, y) = (e.position.0 as f32 + l.at[0] as f32, e.position.1 as f32 + l.at[1] as f32);
        match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => l.dirty |= s.motion(x, y),
            PointerEventKind::Press { .. } => match s.hit(x, y) {
                Some(i) => {
                    s.step(i as i64 - s.sel as i64);
                    self.commit_switch();
                }
                None => self.cancel_switch(),
            },
            _ => {}
        }
    }
    fn flush_switch(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        let Some((s, Some(l), _)) = &mut self.switch else { return };
        if s.gone(now) {
            self.switch = None;
            return;
        }
        if !l.due() { return; }
        let to = l.out();
        l.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), &mut self.pool, qh, |c| { s.draw(c, &self.m, &self.fonts, to, now); s.moving(now) || !s.opening });
    }
    // ── wallpaper picker ──

    fn open_wall(&mut self, qh: &QueueHandle<Self>) {
        if self.wall.as_ref().is_some_and(|w| w.0.opening) { return; }
        let Some((o, r, _)) = self.screen() else { return };
        self.close_pop();
        self.close_spot();
        self.cancel_switch();
        self.wall = None;
        let w = wall::Wall::new(&self.m, (r[2] as f32, r[3] as f32));
        wall::scan(&self.shared);
        self.look(For::Wall, w.behind_rect(), r);
        self.wall = Some((w, None, self.cover(qh, Layer::Overlay, &o)));
        self.wall_on = Some(o);
    }
    fn close_wall(&mut self) {
        let Some((w, sheet, cover)) = self.wall.as_mut().filter(|w| w.0.opening) else { return };
        *cover = None;
        w.close();
        match sheet {
            Some((l, _)) => {
                let at = l.at;
                l.place(&self.comp, at, [0; 4]);
                l.dirty = true;
            }
            None => self.wall = None,
        }
    }
    fn wall_out(&mut self, o: wall::Out) {
        if let Some((_, Some((l, _)), _)) = &mut self.wall { l.dirty = true; }
        match o {
            wall::Out::Nothing => {}
            wall::Out::Close => self.close_wall(),
            wall::Out::Apply(p) => {
                self.close_wall();
                self.set_wall(&p);
            }
            wall::Out::Fav(p) => wall::favourite(&self.shared, &p),
            wall::Out::Folder(d) => wall::set_folder(&self.shared, &d),
            wall::Out::Pick => {
                // the dialog would open underneath
                self.close_wall();
                wall::pick(&self.shared, &self.m.set);
            }
        }
    }
    fn set_wall(&self, path: &str) {
        // next to MacShell it is MacShell that changes it, or it would put its own back
        if self.overlay { macshell(&["wallpapers", "set", path]) } else { wall::apply(&self.shared, path) }
    }
    fn wall_key(&mut self, e: &KeyEvent) {
        let Some((w, _, _)) = self.wall.as_mut().filter(|w| w.0.opening) else { return };
        let o = match (named(e.keysym, self.shift), e.keysym) {
            (Some(k), _) => w.key(k, self.ctrl, self.shift),
            (_, Keysym::a | Keysym::A) if self.ctrl => { w.select_all(); wall::Out::Nothing }
            (_, k @ (Keysym::c | Keysym::C | Keysym::x | Keysym::X)) if self.ctrl => {
                let t = w.selected();
                if t.is_empty() { return; }
                list::spawn(vec!["wl-copy".into(), "--".into(), t]);
                if matches!(k, Keysym::x | Keysym::X) { w.cut(); }
                wall::Out::Nothing
            }
            (_, Keysym::v | Keysym::V) if self.ctrl => { find::paste(&self.shared); wall::Out::Nothing }
            _ if self.ctrl || self.alt => return,
            _ => match &e.utf8 { Some(t) => w.type_text(t), None => return },
        };
        self.wall_out(o);
    }
    fn wall_pointer(&mut self, e: &PointerEvent) {
        let Some((w, Some((l, _)), _)) = &mut self.wall else { return };
        if !w.opening { return; }
        let (x, y) = (e.position.0 as f32 + l.at[0] as f32, e.position.1 as f32 + l.at[1] as f32);
        let o = match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                l.dirty |= w.motion(&self.fonts, x, y, matches!(e.kind, PointerEventKind::Motion { .. }));
                return;
            }
            PointerEventKind::Leave { .. } => { w.leave(); wall::Out::Nothing }
            // everything that isn't a control closes it
            PointerEventKind::Press { button: 0x110, .. } => {
                w.press(&self.fonts, x, y);
                if w.busy_at(&self.fonts, x, y) { wall::Out::Nothing } else { wall::Out::Close }
            }
            PointerEventKind::Release { button: 0x110, .. } => w.release(&self.fonts, x, y),
            PointerEventKind::Axis { vertical: v, .. } => {
                w.wheel(if v.value120 != 0 { v.value120 as f32 / 120.0 * 72.0 } else { v.absolute as f32 });
                wall::Out::Nothing
            }
            _ => return,
        };
        self.wall_out(o);
    }
    fn flush_wall(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        let Some((w, Some((l, pool)), _)) = &mut self.wall else { return };
        if w.gone(now) {
            self.wall = None;
            self.fonts.forget();
            unsafe { libc::malloc_trim(0) };
            return;
        }
        if !l.due() { return; }
        let to = l.out();
        l.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), pool, qh, |c| { w.draw(c, &self.m, &self.fonts, to, &self.shared, now); w.moving(now) || !w.opening });
    }

    // ── screenshots ──

    fn screenshot(&mut self, f: &str) {
        match f {
            "record" => return control::toggle_recording(&self.shared),
            "region" if !self.shots.is_empty() => return self.close_shots(),
            "region" if self.freezing => return,
            "region" => {
                self.freezing = true;
                let (names, tx): (Vec<_>, _) = (self.bars.iter().map(|b| b.name.clone()).collect(), self.frozen.clone());
                std::thread::spawn(move || {
                    let p = shot::freeze(&names).unwrap_or_default();
                    drop(tx.send(names.into_iter().zip(p).collect()));
                });
            }
            "screen" => self.finish_shot(shot::What::Screens),
            _ => self.finish_shot(shot::What::Window),
        }
    }
    fn finish_shot(&self, w: shot::What) {
        if self.m.set.ui_sounds && !self.m.gaming() { sound("shutter", 0.8) }
        shot::finish(w, &self.m.set);
    }
    fn show_shots(&mut self, qh: &QueueHandle<Self>, v: Vec<(String, Pixmap)>) {
        self.freezing = false;
        self.shot_pool = SlotPool::new(4096, &self.shm).ok();
        for (name, p) in v {
            let Some(b) = self.bars.iter().find(|b| b.name == name) else { continue };
            let Some((w, h)) = self.outputs.info(&b.output).and_then(|i| i.logical_size) else { continue };
            let mut s = self.sheet(qh, Layer::Overlay, "macshot", &b.output, b.scale);
            s.pace = true;
            // a demonstration must not take the keyboard away
            if self.grab { s.layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive); }
            s.place(&self.comp, [0, 0, w, h], [0, 0, w, h]);
            self.shots.push((shot::Frozen::new(p, w as f32, h as f32), s));
        }
    }
    fn close_shots(&mut self) {
        self.shots.clear();
        self.shot_pool = None;
        unsafe { libc::malloc_trim(0) };
    }
    fn shot_out(&mut self, o: shot::Out) {
        match o {
            shot::Out::Nothing => {}
            shot::Out::Close => self.close_shots(),
            shot::Out::Take(p) => {
                self.close_shots();
                if self.grab { self.finish_shot(shot::What::Picture(p)) } else { eprintln!("macbar-rs: --open keeps no screenshot ({}x{})", p.width(), p.height()) }
            }
        }
    }
    fn shot_key(&mut self, k: Keysym) {
        let on = self.shots.iter().find(|s| Some(s.1.layer.wl_surface()) == self.typing_in.as_ref()).or(self.shots.first());
        let o = match (k, on) {
            (Keysym::Escape, _) => shot::Out::Close,
            (Keysym::Return | Keysym::KP_Enter | Keysym::space, Some(s)) => s.0.whole(),
            _ => return,
        };
        self.shot_out(o);
    }
    fn shot_pointer(&mut self, i: usize, e: &PointerEvent) {
        let (z, l) = &mut self.shots[i];
        let (x, y) = (e.position.0 as f32, e.position.1 as f32);
        let o = match &e.kind {
            PointerEventKind::Motion { .. } => { l.dirty |= z.motion(x, y); return; }
            PointerEventKind::Press { button: 0x111, .. } => shot::Out::Close,
            PointerEventKind::Press { button: 0x110, .. } => { z.press(x, y); l.dirty = true; return; }
            PointerEventKind::Release { button: 0x110, .. } => { l.dirty = true; z.release() }
            _ => return,
        };
        self.shot_out(o);
    }
    fn flush_shots(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        let Some(pool) = &mut self.shot_pool else { return };
        for (z, l) in &mut self.shots {
            if !l.due() { continue; }
            let size = ((l.at[2] as f64 * l.scale).round() as u32, (l.at[3] as f64 * l.scale).round() as u32);
            let Some(pm) = z.draw(size, &self.fonts, l.out(), now) else { continue };
            l.present(pool, qh, &pm, z.moving(now));
        }
    }
    /// show the volume or the brightness, unless the change was made in the bar itself
    fn level(&mut self, qh: &QueueHandle<Self>, kind: osd::Level, v: f32) {
        let now = Instant::now();
        if now < self.quiet[(kind == osd::Level::Brightness) as usize] { return; }
        if kind == osd::Level::Volume && !self.overlay && self.m.set.ui_sounds && !self.m.gaming() && now.duration_since(self.popped) > Duration::from_millis(90) {
            self.popped = now;
            sound("pop", 0.55 + 0.45 * v);
        }
        if let Some((o, s)) = &mut self.osd {
            o.show(kind, v);
            s.dirty = true;
            return;
        }
        let Some((o, r, k)) = self.screen() else { return };
        let top = self.metrics().0 as i32 * if self.overlay { 2 } else { 1 } + 14;
        let x = r[2] - osd::W as i32 - 22;
        let mut sheet = self.sheet(qh, Layer::Top, "macbar-rs-osd", &o, k);
        sheet.place(&self.comp, [x - 2, top - 2, osd::W as i32 + 4, osd::H as i32 + 4], [0; 4]);
        // taken before it is there; only Liquid Glass needs it
        let shot = self.liquid().then(|| sources::look_behind([r[0] + x - 40, r[1] + top - 40, osd::W as i32 + 80, osd::H as i32 + 80], r).shot).flatten();
        if let Ok(r) = Region::new(&self.comp) { sheet.layer.wl_surface().set_input_region(Some(r.wl_region())); }
        self.live(For::Osd, shot.as_ref(), &o);
        self.osd = Some((osd::Osd::new(kind, v, shot), sheet));
        let tx = self.behind.clone();
        std::thread::spawn(move || if let Some(accent) = sources::accent() { let _ = tx.send((For::Osd, sources::Behind { shot: None, tone: (0.0, 0.0), accent })); });
    }
    fn flush_osd(&mut self, qh: &QueueHandle<Self>) {
        let now = Instant::now();
        let Some((o, l)) = &mut self.osd else { return };
        l.dirty |= o.tick(now);
        if o.gone(now) {
            self.osd = None;
            return;
        }
        if !l.due() { return; }
        let at = (l.at[0] as f32 + 2.0, l.at[1] as f32 + 2.0);
        let to = l.out().pre_translate(at.0, at.1);
        l.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), &mut self.pool, qh, |c| { o.draw(c, to, at, &self.m.set, now); o.moving(now) });
    }
    /// changes made with the bar's own controls don't need the display
    fn send_audio(&mut self, a: sources::Audio) {
        use sources::Audio::*;
        let ms = match a { Step(_) | Out(_) | OutMute(_) => 600, DefaultSink(_) | DefaultSource(_) => 1500, _ => 0 };
        self.quiet[0] = self.quiet[0].max(Instant::now() + Duration::from_millis(ms));
        let _ = self.audio.send(a);
    }
    /// `macbar-rs call …`
    fn call(&mut self, qh: &QueueHandle<Self>, (target, f, arg): ipc::Call) {
        let round = |v: f32| (v * 100.0).round() / 100.0;
        match (target, f) {
            ("spotlight", "toggle") if !self.m.set.launcher.trim().is_empty() => control::sh(&self.m.set.launcher),
            ("spotlight", f) => self.open_spot(qh, match f { "clipboard" => spot::Mode::Clip, "emoji" => spot::Mode::Emoji, "apps" => spot::Mode::Apps, "actions" => spot::Mode::Actions, _ => {
                // the main shortcut closes it whatever it shows
                if self.spot.as_ref().is_some_and(|s| s.0.opening) { return self.close_spot(); }
                spot::Mode::Home
            } }),
            ("switcher", "next") => self.step_switch(qh, 1, true),
            ("switcher", "prev") => self.step_switch(qh, -1, true),
            ("switcher", "commit") => self.commit_switch(),
            ("switcher", _) => self.cancel_switch(),
            ("widgets", "refresh") => self.desk.refresh(),
            ("widgets", _) => self.edit_desk(matches!(arg.as_str(), "true" | "1")),
            ("hardware", "volumeUp" | "volumeDown") => {
                let up = f == "volumeUp";
                let v = round(self.m.volume.0 + if up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
                // held keys count from the value just asked for
                self.m.volume = (v, self.m.volume.1 && !up);
                let _ = self.audio.send(if up { sources::Audio::Out(v) } else { sources::Audio::Level(v) });
                self.level(qh, osd::Level::Volume, if self.m.volume.1 { 0.0 } else { v });
            }
            ("hardware", "mute") => {
                self.m.volume.1 = !self.m.volume.1;
                let _ = self.audio.send(sources::Audio::OutMute(self.m.volume.1));
                self.level(qh, osd::Level::Volume, if self.m.volume.1 { 0.0 } else { self.m.volume.0 });
            }
            ("hardware", "micMute") => drop(self.audio.send(sources::Audio::MicMute(!self.m.sound.mic.1))),
            ("hardware", _) => {
                let v = round(self.m.bright + if f == "brightnessUp" { 0.05 } else { -0.05 }).clamp(0.01, 1.0);
                self.m.bright = v;
                control::set_brightness(&self.shared, v);
                self.level(qh, osd::Level::Brightness, v);
            }
            ("screenshot", f) => self.screenshot(f),
            ("wallpapers", "set") => self.set_wall(&arg),
            // next to MacShell only the picker is ours
            ("wallpapers", "appearance") if self.overlay => {}
            ("wallpapers", "appearance") => wall::set_mode(&self.shared, &arg),
            ("wallpapers", f) => if f == "close" || f == "toggle" && self.wall.as_ref().is_some_and(|w| w.0.opening) { self.close_wall() } else { self.open_wall(qh) },
            ("settings", f) => self.prefs_call(qh, f, &arg),
            ("clock", f) => self.clock_call(qh, f, &arg),
            ("about", f) => self.about_call(qh, f),
            ("notifications", f) => self.notif_call(qh, f, &arg),
            ("theme", _) => if let Some(m) = ["light", "dark", "auto"].into_iter().find(|m| *m == arg) { self.set_appearance(m) },
            // like shell.qml: toggle and on leave a detected game alone, off forgets it too
            // next to MacShell it is MacShell that switches, or the two would disagree
            ("gaming", f) if self.overlay => macshell(&["gaming", f]),
            ("gaming", f) => self.set_gaming(match f { "on" => true, "off" => false, _ => !self.m.gaming() }, f == "off"),
            ("glass", _) => match arg.as_str() { "true" | "1" => self.set_capture(true), "false" | "0" => self.set_capture(false), _ => {} },
            ("controlcenter", f) => {
                let open = self.pop.as_ref().is_some_and(|p| p.catcher.is_some() && p.from == Hit::ControlCenter);
                if open == (f == "open") && f != "toggle" || !open && f == "close" { return; }
                let name = sources::focused_output().unwrap_or_default();
                let i = self.bars.iter().position(|b| b.name == name).unwrap_or(0);
                if i < self.bars.len() { self.toggle(qh, i, Hit::ControlCenter); }
            }
            _ => {}
        }
        self.redraw();
    }
    /// the Wi-Fi menu with the field for this network's password
    fn ask_password(&mut self, qh: &QueueHandle<Self>, ssid: String) {
        let name = sources::focused_output().unwrap_or_default();
        let i = self.bars.iter().position(|b| b.name == name).unwrap_or(0);
        if self.bars.is_empty() { return; }
        self.close_pop();
        self.toggle(qh, i, Hit::Wifi);
        if let Some(l) = self.pop.as_mut().and_then(|p| p.panel.list.as_mut()) { l.prompt = Some((ssid, String::new())); }
    }
    /// Game Mode by hand; `forget` also drops a game that switched it on by itself
    fn set_gaming(&mut self, on: bool, forget: bool) {
        model::store(&[("gamingMode", on.into())]);
        self.shared.update(|m| (m.set.gaming, m.game) = (on, m.game && !forget));
    }
    /// `call notifications …`: notifPopRequest, notifClearAnimated and notifDelete of MacBar.qml
    fn notif_call(&mut self, qh: &QueueHandle<Self>, f: &str, arg: &str) {
        let open = self.pop.as_ref().is_some_and(|p| p.catcher.is_some() && p.from == Hit::Bell);
        match f {
            // openPop: asked to open while open, it closes
            "open" => {
                let name = sources::focused_output().unwrap_or_default();
                let i = self.bars.iter().position(|b| b.name == name).unwrap_or(0);
                if i < self.bars.len() { self.toggle(qh, i, Hit::Bell); }
            }
            "close" => if open { self.close_pop() },
            "clear" if open => {
                let now = Instant::now();
                if let Some(p) = &mut self.pop { if let Some(c) = &mut p.panel.centre { c.clear(&self.m, now); p.dirty = true; } }
                self.place_pop();
            }
            // nothing on screen turns to dust: the cards go at once
            "clear" => {
                let all: Vec<u32> = self.m.notes.iter().map(|n| n.id).collect();
                if all.is_empty() { return; }
                notes::delete(&self.shared, &all);
                self.shared.update(|m| m.unread = 0);
            }
            "dismiss" => {
                let Ok(id) = arg.trim().parse::<u32>() else { return };
                notes::delete(&self.shared, &[id]);
                // the lock screen counts it as read even when it was gone already, as the original does
                self.shared.update(|m| m.unread = m.unread.saturating_sub(1));
            }
            _ => {}
        }
    }
    fn game_mode(&self, on: bool) {
        let script = model::config_dir().join("hypr-macshell/scripts/macshell-gaming.sh");
        list::spawn(vec![script.to_string_lossy().into_owned(), if on { "on" } else { "off" }.into()]);
        if self.m.set.ui_sounds { sound("tink", 0.6) }
    }
    /// new notifications: count them, show the popups
    fn receive(&mut self, qh: &QueueHandle<Self>) {
        let new: Vec<_> = self.m.notes.iter().filter(|n| n.id > self.seen).rev().cloned().collect();
        let open = self.pop.as_ref().is_some_and(|p| p.panel.centre.is_some() && p.catcher.is_some());
        let mut unread = self.m.unread;
        for n in new {
            self.seen = n.id;
            if open { continue; }
            unread += 1;
            if !self.m.set.dnd || n.urgency == 2 {
                if n.sound && self.m.set.ui_sounds && !self.m.gaming() { sound("glass", 0.7) }
                self.toasts.add(&n, Instant::now());
            }
        }
        if open { unread = 0; }
        unread = unread.min(self.m.notes.len());
        if unread != self.m.unread {
            self.m.unread = unread;
            self.shared.update(|m| m.unread = unread);
        }
        if let Some(s) = &mut self.stack { s.dirty = true; }
        if !self.toasts.list.is_empty() && self.stack.is_none() { self.show_stack(qh); }
        self.place_stack();
    }
    fn show_stack(&mut self, qh: &QueueHandle<Self>) {
        let name = sources::focused_output().unwrap_or_default();
        let Some(b) = self.bars.iter().find(|b| b.name == name).or(self.bars.first()) else { return };
        let Some(info) = self.outputs.info(&b.output) else { return };
        let (Some((ow, oh)), Some((ox, oy))) = (info.logical_size, info.logical_position) else { return };
        let top = (if self.overlay { 2 * b.h } else { b.h }) as i32;
        // the picture is taken before the first popup covers it
        let look = sources::look_behind([ox + ow - 480, oy + top - 100, 480, 700], [ox, oy, ow, oh]);
        self.toasts.white = if self.m.set.auto_contrast { sources::pick_tone(0, look.tone.0, look.tone.1, self.m.set.dark) == -1 } else { self.m.set.dark };
        self.toasts.border = panel::edge_colour(look.accent, self.m.set.dark);
        let (o, k) = (b.output.clone(), b.scale);
        if self.liquid() { self.live(For::Toasts, look.shot.as_ref(), &o); }
        self.toasts.backdrop = look.shot.filter(|_| self.glass || self.m.set.liquid).map(|mut s| { s.soften(14.0 * 1.4 / 64.0); s });
        self.toasts.y = panel::Ease::still(8.0);
        let mut sheet = self.sheet(qh, Layer::Top, "macbar-rs-toasts", &o, k);
        sheet.at = [ow - 374, top, 0, 0];
        self.stack = Some(sheet);
    }
    /// size of the popups' surface; an open popover pushes them down
    fn place_stack(&mut self) {
        let Some(s) = &mut self.stack else { return };
        let now = Instant::now();
        let mut y = 8.0;
        if let Some(p) = self.pop.as_ref().filter(|p| p.layer.is_some() && p.output == s.output && p.panel.centre.is_none() && !p.panel.gone(now)) {
            let [px, py, w, h] = p.panel.rect(&self.m, &self.fonts);
            if px + w > s.at[0] as f32 && p.panel.opening { y = py + h + 12.0 - s.at[1] as f32; }
        }
        self.toasts.y.go(now, y, 770.0, panel::Curve::OutQuint);
        let full = self.toasts.full(&self.m.notes, &self.fonts);
        let h = (y.max(self.toasts.y.at(now)) + full + 14.0).ceil() as i32;
        let at = [s.at[0], s.at[1], 374, h];
        // while something leaves, the room stays
        let at = if self.toasts.moving(now) { [at[0], at[1], at[2], h.max(s.at[3])] } else { at };
        let region = [0, y as i32, 364, full as i32];
        s.place(&self.comp, at, region);
    }
    fn flush_stack(&mut self, qh: &QueueHandle<Self>) {
        if self.stack.is_none() { return; }
        let now = Instant::now();
        let was = (self.toasts.list.len(), self.toasts.moving(now));
        self.toasts.tick(&self.m.notes, now);
        if self.toasts.list.is_empty() {
            self.stack = None;
            self.toasts.backdrop = None;
            (self.toasts.hover, self.toasts.down) = (None, None);
            return;
        }
        if was != (self.toasts.list.len(), self.toasts.moving(now)) { self.place_stack(); if let Some(s) = &mut self.stack { s.dirty = true; } }
        let Some(s) = &mut self.stack else { return };
        if !s.due() { return; }
        let (k, at) = (s.scale as f32, (s.at[0] as f32, s.at[1] as f32));
        let liquid = (self.glass || self.m.set.liquid) && !self.m.gaming();
        s.lay(self.chip.as_deref().map(|c| (c, &self.dmabuf)), &mut self.pool, qh, |c| {
            self.toasts.draw(c, &self.m.notes, &self.fonts, Transform::from_scale(k, k), at, &self.m.set, now, liquid);
            self.toasts.moving(now)
        });
    }
    fn stack_pointer(&mut self, e: &PointerEvent) {
        let hit = self.toasts.hit(&self.m.notes, &self.fonts, e.position.0 as f32, e.position.1 as f32);
        match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } if self.toasts.hover != hit => {
                self.toasts.tick(&self.m.notes, Instant::now());
                self.toasts.hover = hit;
            }
            PointerEventKind::Leave { .. } => {
                self.toasts.tick(&self.m.notes, Instant::now());
                self.toasts.hover = None;
            }
            PointerEventKind::Press { button: 0x110, .. } => self.toasts.down = hit,
            PointerEventKind::Release { button: 0x110, .. } => if let Some((id, close)) = hit.filter(|h| self.toasts.down.take() == Some(*h)) {
                if !close { notes::activate(&self.shared, id); }
                self.toasts.dismiss(id, Instant::now());
            },
            _ => return,
        }
        if let Some(s) = &mut self.stack { s.dirty = true; }
    }
    fn resize(&mut self) {
        let h = self.metrics().0;
        for b in &self.bars {
            b.layer.set_size(0, h);
            b.layer.set_exclusive_zone(if self.overlay || !self.m.set.bar { 0 } else { h as i32 });
            // switched off, clicks go through it
            let none = if self.m.set.bar { None } else { Region::new(&self.comp).ok() };
            b.layer.wl_surface().set_input_region(none.as_ref().map(|r| r.wl_region()));
            b.layer.commit();
        }
    }
    /// the Liquid Glass strip of bar `i`: asks for the wallpaper behind it, draws the glass when that changed
    fn bar_strip(&mut self, i: usize) -> Option<Arc<Pixmap>> {
        let b = &self.bars[i];
        let info = self.outputs.info(&b.output)?;
        let screen = info.logical_size.map(|s| (s.0.max(1) as u32, s.1.max(1) as u32))?;
        // what is on the screen, which another program may have set
        let hint = self.dock.as_ref().and_then(|k| k.files.get(&b.name)).unwrap_or(&self.m.set.wall.path);
        let key = barglass::key(&self.m.set, &b.name, hint, screen);
        if self.bar_walls.get(&b.name).is_none_or(|w| w.0 != key) {
            self.bar_walls.insert(b.name.clone(), (key, None));
            let (tx, name, hint, h, blur) = (self.bar_tx.clone(), b.name.clone(), hint.clone(), b.h, self.m.set.glass_blur);
            std::thread::spawn(move || drop(tx.send((name.clone(), key, barglass::load(&name, &hint, screen, h, blur)))));
        }
        let bd = self.bar_walls.get(&b.name)?.1.clone()?;
        let dark = !self.m.dark_text();
        let look = barglass::look(&bd, &self.m.set, (b.w, b.h), b.scale, dark);
        let b = &mut self.bars[i];
        if b.glass.as_ref().is_none_or(|g| g.0 != look) {
            b.glass = barglass::render(&bd, &self.m.set, b.w as f32, b.h as f32, dark, b.scale as f32, self.chip.as_ref().map(|c| c.g.clone())).map(|p| (look, Arc::new(p)));
        }
        b.glass.as_ref().map(|g| g.1.clone())
    }
    fn redraw(&mut self) {
        self.bars.iter_mut().for_each(|b| b.dirty = true);
    }
    /// draw every bar that needs it and isn't waiting for a frame callback
    fn flush(&mut self, qh: &QueueHandle<Self>) {
        let lit = self.pop.as_ref().filter(|p| p.catcher.is_some()).and_then(|p| Some((self.bars.iter().position(|b| b.output == p.output)?, p.from.clone())));
        if lit != self.lit {
            for (i, _) in [&self.lit, &lit].into_iter().flatten() { if let Some(b) = self.bars.get_mut(*i) { b.dirty = true; } }
            self.lit = lit;
        }
        if !self.bars.iter().any(|b| b.dirty && !b.waiting && b.w > 0) {
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let goal = if self.m.dark_text() { 0.0 } else { 1.0 };
        let mut moving = false;
        match self.fade {
            Some((from, t0)) if t0.elapsed() < Duration::from_millis(320) => {
                let t = 1.0 - (1.0 - t0.elapsed().as_secs_f32() / 0.32).powi(3);
                self.light = from + (goal - from) * t;
                moving = true;
            }
            _ => (self.light, self.fade) = (goal, None),
        }
        let s = self.metrics().1;
        for i in 0..self.bars.len() {
            if !self.bars[i].dirty || self.bars[i].waiting || self.bars[i].w == 0 {
                continue;
            }
            let strip = if barglass::wanted(&self.m) { self.bar_strip(i) } else { self.bars[i].glass = None; None };
            let b = &mut self.bars[i];
            // the highlight fades over 140 ms
            let act = self.m.active.iter().find(|a| a.0 == b.name).map_or(-1, |a| a.1);
            let first = b.ws.is_empty();
            let mut ws: Vec<(i64, f32)> = self.m.workspaces.iter().map(|w| (w.id, b.ws.iter().find(|o| o.0 == w.id).map_or(0.0, |o| o.1))).collect();
            if act > 0 && ws.iter().all(|w| w.0 != act) {
                ws.push((act, 0.0));
            }
            let mut more = moving;
            for w in &mut ws {
                let g = if w.0 == act { 1.0 } else { 0.0 };
                let step = if first { 1.0 } else { dt / 0.14 };
                w.1 += (g - w.1).clamp(-step, step);
                more |= w.1 != g;
            }
            b.ws = ws;
            let (pw, ph) = ((b.w as f64 * b.scale).round() as u32, (b.h as f64 * b.scale).round() as u32);
            let Some(mut pm) = Pixmap::new(pw, ph) else { continue };
            let sc = Scene {
                m: &self.m, fonts: &self.fonts, logo: &self.logo, output: &b.name, clock: &self.clock, w: b.w as f32, h: b.h as f32, s,
                hover: self.hover.as_ref().filter(|v| v.0 == i).map(|v| &v.1),
                open: self.lit.as_ref().filter(|v| v.0 == i).map(|v| &v.1),
            };
            if self.m.set.bar { sc.draw(&mut pm, Transform::from_scale(b.scale as f32, b.scale as f32), &Anim { light: self.light, ws: b.ws.clone() }, strip.as_deref()); }
            let Ok((buf, canvas)) = self.pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, wl_shm::Format::Argb8888) else { continue };
            for (d, s) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
            }
            let surf = b.layer.wl_surface();
            if let Some(v) = &b.viewport {
                v.set_destination(b.w as i32, b.h as i32);
            }
            surf.damage_buffer(0, 0, pw as i32, ph as i32);
            if more {
                surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone()));
                b.waiting = true;
            }
            b.dirty = more;
            if buf.attach_to(surf).is_ok() {
                surf.commit();
            }
        }
    }
    fn click(&mut self, qh: &QueueHandle<Self>, i: usize, hit: Hit, button: u32) {
        const LEFT: u32 = 0x110;
        const RIGHT: u32 = 0x111;
        const MIDDLE: u32 = 0x112;
        match (hit, button) {
            (Hit::Workspace(id), LEFT) => hypr_dispatch(format!("dispatch\nhl.dsp.focus({{ workspace = \"{id}\" }})")),
            (h @ (Hit::Volume | Hit::Menu(_) | Hit::Clock | Hit::Wifi | Hit::Bluetooth | Hit::ControlCenter | Hit::Bell), LEFT) => self.toggle(qh, i, h),
            (Hit::Keyboard, RIGHT) => self.toggle(qh, i, Hit::Keyboard),
            (Hit::Keyboard, LEFT) => self.layout(1),
            (Hit::Tray(n), b) => {
                if let Some(t) = self.m.tray.get(n) {
                    match b {
                        LEFT if !t.only_menu => tray::call(t, "Activate"),
                        MIDDLE => tray::call(t, "SecondaryActivate"),
                        LEFT | RIGHT => self.toggle(qh, i, Hit::Tray(n)),
                        _ => {}
                    }
                }
            }
            (Hit::Search, LEFT) => self.call(qh, ("spotlight", "toggle", String::new())),
            _ => {}
        }
        self.bars[i].dirty = true;
    }
    /// open the popover of a bar item, or close it when it is already open
    fn toggle(&mut self, qh: &QueueHandle<Self>, i: usize, from: Hit) {
        if self.pop.as_ref().is_some_and(|p| p.catcher.is_some() && p.from == from) {
            return self.close_pop();
        }
        let list = match &from {
            Hit::Volume | Hit::ControlCenter | Hit::Bell => None,
            Hit::Menu(n) => Some(Kind::Menu(n)),
            Hit::Tray(n) => Some(Kind::Tray(*n)),
            Hit::Keyboard => Some(Kind::Keyboard),
            Hit::Clock => Some(Kind::Calendar),
            Hit::Wifi => Some(Kind::Wifi),
            Hit::Bluetooth => Some(Kind::Bluetooth),
            _ => return,
        }.map(|k| List::new(k, &self.m));
        if list.as_ref().is_some_and(|l| l.is_empty()) {
            return self.close_pop();
        }
        let instant = self.retire_pop(&from);
        let b = &self.bars[i];
        let Some(info) = self.outputs.info(&b.output) else { return };
        let (Some((ow, oh)), Some((ox, oy))) = (info.logical_size, info.logical_position) else { return };
        let sc = Scene { m: &self.m, fonts: &self.fonts, logo: &self.logo, output: &b.name, clock: &self.clock, w: b.w as f32, h: b.h as f32, s: self.metrics().1, hover: None, open: None };
        let Some(mx) = sc.place_of(&from) else { return };
        // the network items count from their left edge, menus open under it
        let mx = match &from { Hit::Wifi | Hit::Bluetooth | Hit::Bell => mx.0 + 14.0, Hit::Menu(_) | Hit::Tray(_) => mx.0, _ => (mx.0 + mx.1) / 2.0 };
        // next to MacShell the bar sits below its reserved strip
        let top = if self.overlay { b.h as f32 } else { 0.0 };
        let (sw, sh) = self.smallest();
        let mut panel = panel::Panel::new(mx, (top, b.h as f32), (ow as f32, oh as f32), self.m.set.popup_scale(sw, sh), list);
        match from {
            Hit::ControlCenter => panel.cc = Some(Box::new(cc::Cc::new())),
            Hit::Bell => {
                panel.centre = Some(notif::Centre::new(&self.m, &self.fonts, &[], (0.0, 0.0), 1.0));
                self.m.unread = 0;
                self.shared.update(|m| m.unread = 0);
            }
            _ => {}
        }
        let [x, y, w, h] = panel.behind_rect(&self.m, &self.fonts);
        let tx = self.behind.clone();
        std::thread::spawn(move || drop(tx.send((For::Pop, sources::look_behind([x + ox, y + oy, w, h], [ox, oy, ow, oh])))));

        let surface = self.comp.create_surface(qh);
        let l = self.shell.create_layer_surface(qh, surface, Layer::Top, Some("macbar-rs-catcher"), Some(&b.output));
        l.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        l.set_exclusive_zone(-1);
        l.set_size(0, 0);
        // the bar itself stays clickable
        if let Ok(r) = Region::new(&self.comp) {
            let end = (top + b.h as f32) as i32;
            r.add(0, end, ow, oh - end);
            l.wl_surface().set_input_region(Some(r.wl_region()));
        }
        let v = self.viewporter.as_ref().map(|v| v.get_viewport(l.wl_surface(), qh, Silent));
        l.commit();
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        if matches!(from, Hit::Wifi | Hit::Bluetooth) {
            let a = alive.clone();
            net::watch(&self.shared, from == Hit::Wifi, move || a.load(std::sync::atomic::Ordering::Relaxed));
        }
        if from == Hit::ControlCenter {
            let a = alive.clone();
            control::watch(&self.shared, move || a.load(std::sync::atomic::Ordering::Relaxed));
        }
        let under = self.fading.iter().filter(|p| p.output == b.output).filter_map(|p| p.clean.clone()).collect();
        self.pop = Some(Pop { clean: None, under, instant, pace: false, chain: Default::default(), film: None, alive, region: [0; 4], page: Default::default(), from, panel, output: b.output.clone(), scale: b.scale, catcher: Some((l, v)), layer: None, at: [0; 4], ready: false, dirty: false, waiting: false, held: None, down: None });
    }
    /// the picture behind the popover is there: show it
    fn show_pop(&mut self, qh: &QueueHandle<Self>, mut b: sources::Behind) {
        let Some(p) = &mut self.pop else { return };
        if p.catcher.is_none() || p.layer.is_some() {
            return;
        }
        let surface = self.comp.create_surface(qh);
        let l = self.shell.create_layer_surface(qh, surface, Layer::Top, Some("macbar-rs-pop"), Some(&p.output));
        l.set_anchor(Anchor::TOP | Anchor::LEFT);
        l.set_exclusive_zone(-1);
        // it may open with a password field
        l.set_keyboard_interactivity(if p.panel.list.as_ref().is_some_and(|l| l.prompt.is_some()) { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
        let v = self.viewporter.as_ref().map(|v| v.get_viewport(l.wl_surface(), qh, Silent));
        p.layer = Some((l, v));
        if let Some(s) = self.stack.as_ref().filter(|s| p.panel.centre.is_some() && s.output == p.output) {
            // the popups on screen become cards of the centre
            let from: Vec<_> = self.toasts.hand_over(&self.m.notes, &self.fonts, Instant::now()).into_iter().map(|(i, x, y)| (i, s.at[0] as f32 + x, s.at[1] as f32 + self.toasts.y.at(Instant::now()) + y)).collect();
            p.panel.merged = !from.is_empty();
            p.panel.centre = Some(notif::Centre::new(&self.m, &self.fonts, &from, p.panel.dst(), p.panel.ps));
        }
        b.uncover(&std::mem::take(&mut p.under));
        p.clean = b.clean();
        let (o, on) = (p.output.clone(), if p.panel.cc.is_some() { p.panel.cc_liquid(&self.m) } else { self.glass || self.m.set.liquid });
        self.live(For::Pop, b.shot.as_ref().filter(|_| on), &o);
        let Some(p) = &mut self.pop else { return };
        p.panel.start(b, &self.m.set);
        if p.instant { p.panel.freeze(1.0); }
        self.place_pop();
        if let Some(p) = &mut self.pop { let [x, y, w, h] = p.panel.bounds(&self.m, &self.fonts); if let Some(c) = &mut p.clean { c.shown = [x, y, x + w, y + h]; } }
        self.place_stack();
    }
    /// size and position of the popover's surface; they change when apps start or stop playing
    fn place_pop(&mut self) {
        let Some(p) = &mut self.pop else { return };
        let Some((l, _)) = &p.layer else { return };
        let [x, y, w, h] = p.panel.bounds(&self.m, &self.fonts);
        let at = [x.floor() as i32, y.floor() as i32, w.ceil() as i32 + 1, h.ceil() as i32 + 1];
        let region = p.panel.rect(&self.m, &self.fonts).map(|v| v.round() as i32);
        p.dirty = true;
        if at == p.at && region == p.region {
            return;
        }
        (p.at, p.region) = (at, region);
        l.set_margin(at[1], 0, 0, at[0]);
        l.set_size(at[2] as u32, at[3] as u32);
        if let Ok(r) = Region::new(&self.comp) {
            let [x, y, w, h] = region;
            r.add(x - at[0], y - at[1], w, h);
            l.wl_surface().set_input_region(Some(r.wl_region()));
        }
        l.commit();
    }
    fn close_pop(&mut self) {
        let Some(mut p) = self.pop.take() else { return };
        if self.end_pop(&mut p) { self.pop = Some(p); }
        self.place_stack();
    }
    /// starts to close it; false: it was never shown
    fn end_pop(&self, p: &mut Pop) -> bool {
        p.catcher = None;
        p.panel.let_go();
        p.alive.store(false, std::sync::atomic::Ordering::Relaxed);
        p.page.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(c) = &mut p.panel.centre {
            // don't wait for the dust
            let gone = c.leaving();
            c.clearing = None;
            if !gone.is_empty() { notes::delete(&self.shared, &gone); }
        }
        if let Some(c) = &mut p.panel.cc { (c.drag, c.down) = (None, None); }
        let Some((l, _)) = &p.layer else { return false };
        // clicks go through while it shrinks back into the icon
        l.set_keyboard_interactivity(KeyboardInteractivity::None);
        if let Ok(r) = Region::new(&self.comp) {
            l.wl_surface().set_input_region(Some(r.wl_region()));
        }
        p.panel.close();
        p.dirty = true;
        true
    }
    /// makes room for another popover: the current one goes on folding away behind it. The same kind of menu changes at
    /// once: the old one stays until the new one is there (true)
    fn retire_pop(&mut self, next: &Hit) -> bool {
        let same = |p: &Pop| std::mem::discriminant(&p.from) == std::mem::discriminant(next);
        self.fading.retain(|p| !same(p));
        let Some(mut p) = self.pop.take() else { return false };
        let (open, same) = (p.panel.opening, same(&p));
        if same && !open || !p.ready || (open && !self.end_pop(&mut p)) { return false; }
        if same { p.panel.freeze(1.0); p.panel.opening = true; }
        self.fading.push(p);
        same
    }
    /// keep showing the value being dragged instead of slightly older ones from the server
    fn hold(&mut self) {
        let Some(p) = &mut self.pop else { return };
        let Some((s, v, t)) = &p.held else { return };
        if p.panel.pressed.is_none() && t.elapsed() > Duration::from_millis(250) {
            p.held = None;
            return;
        }
        match s {
            panel::Slider::Out => self.m.volume = (*v, false),
            panel::Slider::Bright => self.m.bright = *v,
            panel::Slider::Mic => self.m.sound.mic = (*v, false),
            panel::Slider::App(k) => if let Some(a) = self.m.sound.apps.iter_mut().find(|a| a.key == *k) { a.volume = *v },
        }
    }
    fn slide(&mut self, s: panel::Slider, x: f32) {
        let Some(p) = &mut self.pop else { return };
        let v = p.panel.drag(&s, x);
        if p.held.as_ref().is_some_and(|h| h.0 == s && h.1 == v) {
            return;
        }
        let cmd = match &s {
            panel::Slider::Out => Some(sources::Audio::Out(v)),
            panel::Slider::Bright => {
                self.quiet[1] = self.quiet[1].max(Instant::now() + Duration::from_millis(1800));
                control::set_brightness(&self.shared, v);
                None
            }
            panel::Slider::Mic => Some(sources::Audio::Mic(v)),
            panel::Slider::App(k) => {
                let Some(a) = self.m.sound.apps.iter().find(|a| a.key == *k) else { return };
                Some(sources::Audio::App(a.streams.clone(), v))
            }
        };
        p.held = Some((s, v, Instant::now()));
        p.dirty = true;
        if let Some(c) = cmd { self.send_audio(c); }
        self.hold();
        self.redraw();
    }
    fn pop_pointer(&mut self, e: &PointerEvent) {
        const LEFT: u32 = 0x110;
        let Some(p) = &mut self.pop else { return };
        let (x, y) = (e.position.0 as f32 + p.at[0] as f32, e.position.1 as f32 + p.at[1] as f32);
        let hit = p.panel.hit(&self.m, &self.fonts, x, y);
        match &e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                p.dirty |= p.panel.set_hover(hit) | p.panel.pull(x);
                let (ix, iy) = p.panel.inner(x, y);
                if let Some(c) = &mut p.panel.cc {
                    let over = if c.page.goal() < 0.5 { c.tile_at(&self.m, &self.fonts, ix, iy) } else { None };
                    p.dirty |= over != c.over;
                    c.over = over;
                    if let Some(d) = &mut c.drag {
                        d.2 = (ix, iy);
                        p.dirty = true;
                    }
                }
                if let Some(s) = p.panel.pressed.clone() {
                    self.slide(s, x);
                }
            }
            PointerEventKind::Leave { .. } => {
                p.dirty |= p.panel.set_hover(None);
                if let Some(c) = &mut p.panel.cc { p.dirty |= c.over.take().is_some(); }
            }
            PointerEventKind::Press { button: LEFT, .. } => {
                p.down = hit.clone();
                if hit.as_ref().is_some_and(panel::Hit::is_switch) { p.panel.grab(x); p.dirty = true; }
                let at = p.panel.inner(x, y);
                if let Some(c) = p.panel.cc.as_mut().filter(|c| c.page.goal() < 0.5) {
                    p.dirty = true;
                    match &hit {
                        Some(panel::Hit::Cc(cc::Do::Grab(id))) => c.drag = Some((id, at, at)),
                        Some(panel::Hit::Cc(d)) => c.down = Some(*d),
                        // between the controls there is nothing: like a click outside
                        None if c.tile_at(&self.m, &self.fonts, at.0, at.1).is_none() => return self.close_pop(),
                        _ => {}
                    }
                }
                if let Some(panel::Hit::Slider(s)) = hit {
                    p.panel.pressed = Some(s.clone());
                    p.dirty = true;
                    self.slide(s, x);
                }
            }
            PointerEventKind::Release { button: LEFT, .. } => {
                p.dirty = true;
                let down = p.down.take();
                if let Some(flip) = p.panel.release() {
                    return match down {
                        Some(panel::Hit::Act(a)) if flip => self.act(a),
                        Some(panel::Hit::Note(d)) if flip => self.note(d),
                        _ => {}
                    };
                }
                let at = p.panel.inner(x, y);
                if let Some(c) = &mut p.panel.cc {
                    c.down = None;
                    if let Some((id, ..)) = c.drag.take() {
                        let (gx, gy) = c.grid_point(&self.m, &self.fonts, at.0, at.1);
                        if let Some(v) = cc::dropped(&self.m.set.cc_controls, id, gx, gy) { control::controls(&self.shared, v); }
                        return;
                    }
                }
                if p.panel.pressed.take().is_none() && down == hit {
                    if let Some(panel::Hit::Act(a)) = hit {
                        return self.act(a);
                    }
                    if let Some(panel::Hit::Cc(d)) = hit { return self.control(d); }
                    if let Some(panel::Hit::Note(d)) = hit { return self.note(d); }
                    if let Some(c) = hit.and_then(|h| panel::Panel::command(&self.m, &h)) {
                        p.held = None;
                        self.send_audio(c);
                    }
                }
            }
            PointerEventKind::Axis { vertical: v, .. } => {
                let d = if v.value120 != 0 { v.value120 as f32 / 120.0 * 40.0 } else { v.absolute as f32 };
                p.panel.wheel(&self.m, &self.fonts, d);
                p.dirty = true;
            }
            _ => {}
        }
    }
    fn control(&mut self, d: cc::Do) {
        let Some(p) = &mut self.pop else { return };
        let Some(c) = &mut p.panel.cc else { return };
        let (s, set) = (&self.shared, &self.m.set);
        match d {
            cc::Do::Toggle(id) => match id {
                "wifi" => net::wifi_power(s, !self.m.wifi_on),
                "bluetooth" => net::bt_power(s, !self.m.net.bt_on),
                "airplane" => control::airplane(s, self.m.wifi_on || self.m.net.bt_on),
                "focus" => control::dnd(s, !set.dnd),
                "darkmode" => control::dark(s, !set.dark),
                "record" => control::toggle_recording(s),
                "nightshift" | "keepawake" => {
                    let mut n = set.clone();
                    if id == "nightshift" { n.night = !n.night } else { n.awake = !n.awake }
                    self.helpers.apply(&n);
                    model::store(&[("nightOn", n.night.into()), ("keepAwake", n.awake.into())]);
                    s.update(|m| (m.set.night, m.set.awake) = (n.night, n.awake));
                }
                "gaming" if self.overlay => macshell(&["gaming", "toggle"]),
                "gaming" => { let on = !self.m.gaming(); self.set_gaming(on, !on); }
                _ => {}
            },
            cc::Do::Wifi | cc::Do::Bluetooth => {
                let wifi = d == cc::Do::Wifi;
                let mut l = List::new(if wifi { Kind::Wifi } else { Kind::Bluetooth }, &self.m);
                l.inside = true;
                p.panel.list = Some(l);
                c.page.go(Instant::now(), 1.0, 180.0, panel::Curve::OutCubic);
                p.page.store(false, std::sync::atomic::Ordering::Relaxed);
                let a = Arc::new(std::sync::atomic::AtomicBool::new(true));
                p.page = a.clone();
                net::watch(s, wifi, move || a.load(std::sync::atomic::Ordering::Relaxed));
            }
            cc::Do::Media(f) => if let Some(q) = &self.m.player { control::media(q.dest.clone(), f) },
            cc::Do::Edit => c.editing = !c.editing,
            cc::Do::Reset => control::controls(s, model::CC_DEFAULT.map(String::from).to_vec()),
            cc::Do::Remove(id) => control::controls(s, set.cc_controls.iter().filter(|c| *c != id).cloned().collect()),
            cc::Do::Add(id) => control::controls(s, set.cc_controls.iter().cloned().chain([id.to_owned()]).collect()),
            cc::Do::Grab(_) => {}
        }
        self.place_pop();
    }
    fn note(&mut self, d: notif::Do) {
        let Some(c) = self.pop.as_mut().and_then(|p| p.panel.centre.as_mut()) else { return };
        let now = Instant::now();
        match d {
            notif::Do::Clear => c.clear(&self.m, now),
            notif::Do::Close(id) => c.dissolve(id, now),
            notif::Do::Dnd => control::dnd(&self.shared, !self.m.set.dnd),
            notif::Do::Open(id) => {
                notes::activate(&self.shared, id);
                self.close_pop();
            }
        }
    }
    fn act(&mut self, a: Act) {
        let Some(p) = &mut self.pop else { return };
        if a == Act::Back {
            p.page.store(false, std::sync::atomic::Ordering::Relaxed);
            if let Some(c) = &mut p.panel.cc { c.page.go(Instant::now(), 0.0, 180.0, panel::Curve::OutCubic); }
            if let (Some((s, _)), Some(l)) = (&p.layer, &mut p.panel.list) {
                l.prompt = None;
                s.set_keyboard_interactivity(KeyboardInteractivity::None);
                s.commit();
            }
            return self.place_pop();
        }
        if let Act::Layout(i) = a {
            self.close_pop();
            return self.set_layout(i as i64);
        }
        let stays = a.stays();
        let Some(l) = &mut p.panel.list else { return };
        let armed = matches!(a, Act::Confirm(..));
        let left = l.click(a);
        // a confirmed entry is done as well
        let done = !stays || (armed && left != Act::None);
        if let Act::Shell(t, f, arg) = left {
            // once the popover is out of the way
            self.calls.push((t, f, arg.into()));
        } else if let Act::Appearance(mode) = left {
            // not a `macbar-rs call`: only the menu asks for it
            self.calls.push(("theme", "set", mode.into()));
        } else if left != Act::None {
            list::run(left.clone(), &self.m, l, &self.shared);
        }
        if matches!(left, Act::WifiJoin(_) | Act::WifiPick(_)) {
            l.prompt = None;
        }
        // the password field needs the keyboard
        if let Some((s, _)) = &p.layer {
            s.set_keyboard_interactivity(if l.prompt.is_some() { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
            s.commit();
        }
        if done { self.close_pop() } else { self.place_pop() }
    }
    fn key(&mut self, qh: &QueueHandle<Self>, e: &KeyEvent) {
        if !self.shots.is_empty() { return self.shot_key(e.keysym); }
        if self.switch.as_ref().is_some_and(|s| s.0.opening) { return self.switch_press(qh, e.keysym); }
        if self.spot.as_ref().is_some_and(|s| s.0.opening) { return self.spot_key(e); }
        if self.wall.as_ref().is_some_and(|s| s.0.opening) { return self.wall_key(e); }
        if self.typing_in.as_ref().is_some_and(|s| self.prefs_has(s)) { return self.prefs_key(e); }
        if let Some(k) = self.typing_in.as_ref().and_then(|s| self.small.which(s)) { return self.small_key(k, e); }
        let Some(l) = self.pop.as_mut().and_then(|p| p.panel.list.as_mut()) else { return };
        let Some((ssid, text)) = &mut l.prompt else { return };
        match e.keysym {
            Keysym::Return | Keysym::KP_Enter => {
                let a = Act::WifiJoin(ssid.clone());
                return self.act(a);
            }
            Keysym::Escape => {
                l.prompt = None;
                return self.act(Act::None);
            }
            Keysym::BackSpace if self.ctrl => text.clear(),
            Keysym::BackSpace => drop(text.pop()),
            _ if !self.ctrl => text.extend(e.utf8.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control())),
            _ => {}
        }
        if let Some(p) = &mut self.pop {
            p.dirty = true;
        }
    }
    fn flush_pop(&mut self, qh: &QueueHandle<Self>) {
        let Some(p) = &mut self.pop else { return };
        if !p.dirty || p.waiting || !p.ready {
            return;
        }
        let now = Instant::now();
        if let Some(c) = &mut p.panel.centre {
            let done = c.tick(&self.m, &self.fonts, now);
            if !done.is_empty() {
                notes::delete(&self.shared, &done);
                self.m.notes.retain(|n| !done.contains(&n.id));
                c.tick(&self.m, &self.fonts, now);
            }
        }
        if p.panel.opening && (p.panel.centre.is_some() || p.panel.cc.is_some()) { self.place_pop(); }
        if let Some(mut p) = self.pop.take() {
            let first = p.instant;
            if self.paint_pop(&mut p, qh) { self.pop = Some(p); }
            if first && self.pop.as_ref().is_some_and(|p| !p.instant) { self.fading.retain(|p| !p.panel.opening); }
        }
        let Some(p) = &self.pop else { return };
        if p.panel.merged && p.panel.opening && self.stack.is_some() {
            self.toasts.list.clear();
        }
    }
    /// the popovers folding away behind the current one
    fn flush_fading(&mut self, qh: &QueueHandle<Self>) {
        let keep = self.pop.as_ref().is_some_and(|p| p.instant);
        for mut p in std::mem::take(&mut self.fading) {
            // its successor never came
            if p.panel.opening && !keep { p.panel.close(); p.dirty = true; }
            if !p.dirty || p.waiting || self.paint_pop(&mut p, qh) { self.fading.push(p); }
        }
    }
    /// false: it has finished closing
    fn paint_pop(&mut self, p: &mut Pop, qh: &QueueHandle<Self>) -> bool {
        let now = Instant::now();
        if p.panel.gone(now) { return false; }
        let Some((l, v)) = &p.layer else { return true };
        let k = p.scale as f32;
        let (pw, ph) = ((p.at[2] as f64 * p.scale).round() as u32, (p.at[3] as f64 * p.scale).round() as u32);
        let chip = self.chip.as_deref();
        let Some(mut pm) = Canvas::new(pw, ph, chip.map(|c| c.g.clone())) else { return true };
        let out = Transform::from_scale(k, k).pre_translate(-p.at[0] as f32, -p.at[1] as f32);
        p.panel.draw(&mut pm, &self.m, &self.fonts, out, now, self.glass || self.m.set.liquid);
        let surf = l.wl_surface();
        if let Some(c) = chip {
            let Some((buf, tex)) = p.chain.next(c, &self.dmabuf, qh, pw, ph) else { return true };
            if p.pace {
                p.film = canvas::Film::new(pm);
                if let Some(f) = &p.film { f.show(&c.g.on(tex, true)); }
            } else { pm.show(&c.g.on(tex, true)); }
            c.g.flush();
            surf.attach(Some(buf), 0, 0);
        } else {
            let Ok((buf, canvas)) = self.pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, wl_shm::Format::Argb8888) else { return true };
            for (d, s) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
            }
            if buf.attach_to(surf).is_err() { return true; }
        }
        if let Some(v) = v {
            v.set_destination(p.at[2], p.at[3]);
        }
        surf.damage_buffer(0, 0, pw as i32, ph as i32);
        p.dirty = p.panel.moving(now, &self.m) || !p.panel.opening;
        if p.dirty || p.pace {
            surf.frame(qh, sctk::compositor::FrameCallbackData(surf.clone()));
            p.waiting = true;
        }
        surf.commit();
        p.instant = false;
        true
    }
    fn layout(&mut self, step: i64) {
        let n = self.m.layouts as i64;
        if n < 2 {
            return;
        }
        self.set_layout((self.m.layout_index as i64 + step).rem_euclid(n));
    }
    fn set_layout(&mut self, i: i64) {
        let s = self.shared.clone();
        std::thread::spawn(move || {
            macshelld::sys::run("hyprctl", &["switchxkblayout", "all", &i.to_string()]);
            sources::keyboard(&s);
        });
    }
    /// one wheel notch: `up` = away from the user
    fn scroll(&mut self, hit: Hit, up: bool) {
        match hit {
            Hit::Workspace(_) => hypr_dispatch(format!("dispatch\nhl.dsp.focus({{ workspace = \"{}\" }})", if up { "e-1" } else { "e+1" })),
            Hit::Volume => self.send_audio(sources::Audio::Step(if up { 0.03 } else { -0.03 })),
            Hit::Keyboard => self.layout(if up { -1 } else { 1 }),
            _ => {}
        }
    }
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let shot = self.shots.iter().position(|s| *s.1.layer.wl_surface() == e.surface);
            if let (PointerEventKind::Enter { serial }, Some(c)) = (&e.kind, &self.cursor) {
                c.set_shape(*serial, if shot.is_some() { Shape::Crosshair } else { Shape::Default });
            }
            if let Some(i) = shot { self.shot_pointer(i, e); continue; }
            if self.prefs_has(&e.surface) { self.prefs_pointer(e); continue; }
            if self.small_pointer(qh, e) { continue; }
            if self.dock_pointer(e) { continue; }
            if self.desk_pointer(e) { continue; }
            let on = |l: &Option<(LayerSurface, Option<WpViewport>)>| l.as_ref().is_some_and(|l| *l.0.wl_surface() == e.surface);
            if self.pop.as_ref().is_some_and(|p| on(&p.layer)) {
                self.pop_pointer(e);
                continue;
            }
            if self.pop.as_ref().is_some_and(|p| on(&p.catcher)) {
                if matches!(e.kind, PointerEventKind::Press { .. }) {
                    self.close_pop();
                }
                continue;
            }
            if self.stack.as_ref().is_some_and(|s| *s.layer.wl_surface() == e.surface) {
                self.stack_pointer(e);
                continue;
            }
            let mine = |l: &Option<Sheet>| l.as_ref().is_some_and(|l| *l.layer.wl_surface() == e.surface);
            let pressed = matches!(e.kind, PointerEventKind::Press { .. });
            if self.spot.as_ref().is_some_and(|s| mine(&s.1)) { self.spot_pointer(e); continue; }
            if self.switch.as_ref().is_some_and(|s| mine(&s.1)) { self.switch_pointer(e); continue; }
            if self.wall.as_ref().is_some_and(|s| s.1.as_ref().is_some_and(|l| *l.0.layer.wl_surface() == e.surface)) { self.wall_pointer(e); continue; }
            if self.wall.as_ref().is_some_and(|s| on(&s.2)) { if pressed { self.close_wall(); } continue; }
            if self.spot.as_ref().is_some_and(|s| on(&s.2)) { if pressed { self.close_spot(); } continue; }
            if self.switch.as_ref().is_some_and(|s| on(&s.2)) { if pressed { self.cancel_switch(); } continue; }
            let Some(i) = self.bars.iter().position(|b| *b.layer.wl_surface() == e.surface) else { continue };
            let hit = self.hit(i, e.position.0);
            match &e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } | PointerEventKind::Leave { .. } => {
                    let new = if matches!(e.kind, PointerEventKind::Leave { .. }) { None } else { hit.map(|h| (i, h)) };
                    if new != self.hover {
                        // only the keyboard item reacts to hovering
                        let k = |h: &Option<(usize, Hit)>| h.as_ref().is_some_and(|h| h.1 == Hit::Keyboard);
                        self.bars[i].dirty |= k(&new) || k(&self.hover);
                        // with a menu open, the neighbours open by hovering
                        if let Some((_, h @ Hit::Menu(_))) = &new {
                            if self.pop.as_ref().is_some_and(|p| p.catcher.is_some() && matches!(p.from, Hit::Menu(_)) && p.from != *h) {
                                self.toggle(qh, i, h.clone());
                            }
                        }
                        self.hover = new;
                        self.wheel = 0.0;
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if let Some(h) = hit {
                        self.click(qh, i, h, *button);
                    }
                }
                PointerEventKind::Axis { vertical: v, .. } => {
                    // 1.0 = one notch; a touchpad reports about 15 px for the same distance
                    self.wheel += if v.value120 != 0 { v.value120 as f64 / 120.0 } else if v.discrete != 0 { v.discrete as f64 } else { v.absolute / 15.0 };
                    while self.wheel.abs() >= 1.0 {
                        let up = self.wheel < 0.0;
                        self.wheel -= self.wheel.signum();
                        if let Some(h) = hit.clone() {
                            self.scroll(h, up);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, l: &LayerSurface) {
        self.bars.retain(|b| b.layer.wl_surface() != l.wl_surface());
        if let Some(d) = &mut self.dock { d.gone(l); }
        self.desk.gone(l);
        if self.stack.as_ref().is_some_and(|s| s.layer.wl_surface() == l.wl_surface()) {
            self.stack = None;
        }
        let same = |s: &Option<Sheet>, c: &Cover| s.as_ref().is_some_and(|s| s.layer.wl_surface() == l.wl_surface()) || c.as_ref().is_some_and(|c| c.0.wl_surface() == l.wl_surface());
        if self.spot.as_ref().is_some_and(|s| same(&s.1, &s.2)) { self.spot = None; }
        if self.switch.as_ref().is_some_and(|s| same(&s.1, &s.2)) { self.switch = None; }
        if self.osd.as_ref().is_some_and(|o| o.1.layer.wl_surface() == l.wl_surface()) { self.osd = None; }
        if self.wall.as_ref().is_some_and(|s| s.1.as_ref().is_some_and(|s| s.0.layer.wl_surface() == l.wl_surface()) || same(&None, &s.2)) { self.wall = None; }
        if self.shots.iter().any(|s| s.1.layer.wl_surface() == l.wl_surface()) { self.close_shots(); }
        if self.pop.as_ref().is_some_and(|p| [&p.catcher, &p.layer].iter().any(|s| s.as_ref().is_some_and(|s| s.0.wl_surface() == l.wl_surface()))) {
            self.pop = None;
        }
        self.fading.retain(|p| p.layer.as_ref().is_none_or(|s| s.0.wl_surface() != l.wl_surface()));
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, l: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        if let Some(s) = self.sheets().find(|s| s.layer.wl_surface() == l.wl_surface()) {
            (s.ready, s.dirty) = (true, true);
            return;
        }
        let covers = [self.pop.as_ref().map(|p| &p.catcher), self.spot.as_ref().map(|s| &s.2), self.switch.as_ref().map(|s| &s.2), self.wall.as_ref().map(|s| &s.2)];
        if let Some((s, v)) = covers.into_iter().flatten().chain(self.dock.iter().flat_map(|d| d.covers())).flatten().find(|s| s.0.wl_surface() == l.wl_surface()) {
            // one transparent pixel stretched over the screen
            if let Ok((buf, canvas)) = self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) {
                canvas[..4].fill(0);
                if let Some(v) = v {
                    v.set_destination(c.new_size.0.max(1) as i32, c.new_size.1.max(1) as i32);
                }
                if buf.attach_to(s.wl_surface()).is_ok() {
                    s.wl_surface().damage_buffer(0, 0, 1, 1);
                    s.commit();
                }
            }
            return;
        }
        if let Some(p) = &mut self.pop {
            if p.layer.as_ref().is_some_and(|s| s.0.wl_surface() == l.wl_surface()) {
                (p.ready, p.dirty) = (true, true);
                return;
            }
        }
        if let Some(b) = self.bars.iter_mut().find(|b| b.layer.wl_surface() == l.wl_surface()) {
            (b.w, b.h, b.dirty) = (c.new_size.0, c.new_size.1.max(1), true);
        }
    }
}
impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, s: &WlSurface, k: i32) {
        // integer scales only matter without the fractional protocol
        if let Some(b) = self.bars.iter_mut().find(|b| b.frac.is_none() && b.viewport.is_some() && b.layer.wl_surface() == s) {
            (b.scale, b.dirty) = (k as f64, true);
        }
        if let Some(w) = self.settings.win.as_mut().filter(|w| w.frac.is_none() && w.window.wl_surface() == s) { (w.scale, w.dirty) = (k as f64, true); }
        if let Some(w) = self.small.win(s).filter(|w| w.frac.is_none()) { (w.scale, w.dirty) = (k as f64, true); }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, s: &WlSurface, _: u32) {
        if let Some(b) = self.bars.iter_mut().find(|b| b.layer.wl_surface() == s) {
            b.waiting = false;
        }
        if let Some(p) = self.pop.iter_mut().chain(&mut self.fading).find(|p| p.layer.as_ref().is_some_and(|l| l.0.wl_surface() == s)) {
            p.waiting = false;
        }
        if let Some(t) = self.sheets().find(|t| t.layer.wl_surface() == s) {
            t.waiting = false;
        }
        if let Some(w) = self.settings.win.as_mut().filter(|w| w.window.wl_surface() == s) { w.waiting = false; }
        if let Some(w) = self.small.win(s) { w.waiting = false; }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}
}
impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, o: wl_output::WlOutput) {
        self.add(qh, o);
        self.resize();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.desk.moved();
        self.resize();
        self.redraw();
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, o: wl_output::WlOutput) {
        self.bars.retain(|b| b.output != o);
        if let Some(d) = &mut self.dock { d.lost(&o); }
        self.fading.retain(|p| p.output != o);
        if self.pop.as_ref().is_some_and(|p| p.output == o) {
            self.pop = None;
        }
        if self.stack.as_ref().is_some_and(|s| s.output == o) {
            self.stack = None;
        }
        if self.osd.as_ref().is_some_and(|s| s.1.output == o) { self.osd = None; }
        if self.spot_on.as_ref() == Some(&o) { (self.spot, self.spot_on) = (None, None); }
        if self.wall_on.as_ref() == Some(&o) { (self.wall, self.wall_on) = (None, None); }
        if self.shots.iter().any(|s| s.1.output == o) { self.close_shots(); }
        if self.switch_on.as_ref() == Some(&o) { (self.switch, self.switch_on) = (None, None); }
        self.small.gone(&o);
        self.hover = None;
    }
}
impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, c: Capability) {
        if c == Capability::Pointer && self.pointer.is_none() {
            self.settings.seat = Some(seat.clone());
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
            self.cursor = self.cursors.as_ref().zip(self.pointer.as_ref()).map(|(c, p)| c.get_shape_device(p, qh));
        }
        if c == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, c: Capability) {
        if c == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
        if c == Capability::Pointer {
            if let Some(c) = self.cursor.take() { c.destroy(); }
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}
impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, s: &WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        (self.entered, self.typing_in) = (true, Some(s.clone()));
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &WlSurface, _: u32) {
        (self.ctrl, self.shift, self.alt) = (false, false, false);
    }
    fn press_key(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(qh, &e);
    }
    fn repeat_key(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(qh, &e);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        if matches!(e.keysym, Keysym::Alt_L | Keysym::Alt_R | Keysym::Meta_L) { self.commit_switch(); }
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        (self.ctrl, self.shift, self.alt) = (m.ctrl, m.shift, m.alt);
        // a quick Alt+Tab: the keys were let go before the keyboard came to us
        if std::mem::take(&mut self.entered) && self.switch_key && !(m.alt || m.ctrl || m.logo) { self.commit_switch(); }
    }
}
impl DmabufHandler for App {
    fn dmabuf_state(&mut self) -> &mut DmabufState { &mut self.dmabuf }
    fn dmabuf_feedback(&mut self, _: &Connection, _: &QueueHandle<Self>, f: &sctk::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, b: DmabufFeedback) {
        f.destroy();
        self.chip = gpu::Out::open(&b);
        if self.chip.is_some() { self.dock_chip(); }
    }
    fn created(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &sctk::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, b: sctk::reexports::client::protocol::wl_buffer::WlBuffer) { b.destroy(); }
    fn failed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &sctk::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1) { self.lose_chip(); }
    fn released(&mut self, _: &Connection, _: &QueueHandle<Self>, b: &sctk::reexports::client::protocol::wl_buffer::WlBuffer) { if let Some(c) = &self.chip { c.released(b); } }
}
impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    sctk::registry_handlers![OutputState, SeatState];
}
sctk::delegate_registry!(App);

sctk::delegate_dispatch2!(App);

/// user data of the protocol objects the toolkit doesn't cover
struct ScaleOf(WlSurface);
struct Silent;

impl Dispatch2<WpFractionalScaleV1, App> for ScaleOf {
    fn event(&self, app: &mut App, _: &WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            if let Some(b) = app.bars.iter_mut().find(|b| *b.layer.wl_surface() == self.0) {
                (b.scale, b.dirty) = (scale as f64 / 120.0, true);
            }
            if let Some(w) = app.settings.win.as_mut().filter(|w| *w.window.wl_surface() == self.0) { (w.scale, w.dirty) = (scale as f64 / 120.0, true); }
            if let Some(w) = app.small.win(&self.0) { (w.scale, w.dirty) = (scale as f64 / 120.0, true); }
        }
    }
}
macro_rules! no_events {
    ($($t:ty),*) => {$(
        impl Dispatch2<$t, App> for Silent {
            fn event(&self, _: &mut App, _: &$t, _: <$t as sctk::reexports::client::Proxy>::Event, _: &Connection, _: &QueueHandle<App>) {}
        }
    )*};
}
no_events!(WpFractionalScaleManagerV1, WpViewporter, WpViewport);

/// keys that mean the same everywhere text is entered
fn named(k: Keysym, shift: bool) -> Option<field::Key> {
    use field::Key;
    Some(match k {
        Keysym::Escape => Key::Esc,
        Keysym::Up | Keysym::KP_Up => Key::Up,
        Keysym::Down | Keysym::KP_Down => Key::Down,
        Keysym::Left | Keysym::KP_Left => Key::Left,
        Keysym::Right | Keysym::KP_Right => Key::Right,
        Keysym::Home | Keysym::KP_Home => Key::Home,
        Keysym::End | Keysym::KP_End => Key::End,
        Keysym::ISO_Left_Tab => Key::BackTab,
        Keysym::Tab => if shift { Key::BackTab } else { Key::Tab },
        Keysym::BackSpace => Key::Back,
        Keysym::Delete | Keysym::KP_Delete => Key::Delete,
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        _ => return None,
    })
}
/// start gathering what Spotlight needs next
fn find_more(s: &sources::Shared, o: spot::Out) {
    match o {
        spot::Out::LoadClips => find::clips(s),
        spot::Out::Recents => find::recents(s),
        spot::Out::Files(q) => find::files(s, &q),
        _ => {}
    }
}

/// one of MacShell's own sounds
/// only next to a running MacShell (`--overlay`): what MacShell must do itself, or the two would disagree
fn macshell(call: &[&str]) {
    list::spawn(["qs", "-c", "MacShell", "ipc", "call"].iter().chain(call).map(|s| s.to_string()).collect());
}
fn sound(name: &str, volume: f32) {
    let f = format!("{}/.local/share/sounds/macshell/{name}.wav", std::env::var("HOME").unwrap_or_default());
    list::spawn(vec!["pw-play".into(), format!("--volume={volume}"), f]);
}

fn until_next(seconds: bool) -> Duration {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let p = if seconds { 1000 } else { 60_000 };
    Duration::from_millis(p - ms % p + 5)
}

fn render(args: &[String]) -> Option<()> {
    let n = |i: usize| args.get(i)?.parse::<f32>().ok();
    let (w, h, k) = (n(1)?, n(2)?, n(3)?);
    let (tx, _rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let _audio = sources::start(&shared);
    std::thread::sleep(Duration::from_millis(1500));
    let m = shared.get();
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let (bh, s) = m.set.metrics(w as f64, h as f64);
    let clock = std::env::var("MACBAR_CLOCK").unwrap_or_else(|_| clock_text(&m.set));
    let output = m.active.first().map(|a| a.0.clone()).unwrap_or_default();
    let ws = m.active.first().map(|a| (a.1, 1.0)).into_iter().collect();
    let logo = logos("");
    let sc = Scene { m: &m, fonts: &fonts, logo: &logo, output: &output, clock: &clock, w, h: bh as f32, s, hover: None, open: None };
    let mut pm = Pixmap::new((w * k).round() as u32, (bh as f32 * k).round() as u32)?;
    sc.draw(&mut pm, Transform::from_scale(k, k), &Anim { light: if m.dark_text() { 0.0 } else { 1.0 }, ws }, None);
    pm.save_png(&args[0]).ok()?;
    eprintln!("{:?}", Model { tray: vec![], ..m });
    Some(())
}

/// an empty one for a test; GPU=1: glass and blur by the graphics chip
fn easel(w: u32, h: u32) -> Option<Canvas> {
    thread_local!(static G: Option<std::rc::Rc<gpu::Gpu>> = if std::env::var_os("GPU").is_some() { gpu::Gpu::open(None).map(std::rc::Rc::new) } else { None });
    let g = G.with(Clone::clone);
    glass::CHIP.store(g.is_some(), std::sync::atomic::Ordering::Relaxed);
    Canvas::new(w, h, g)
}
/// time of a picture in milliseconds, all of it
fn timed(mut c: Canvas, draw: impl FnOnce(&mut Canvas)) -> Option<f32> {
    let t = c.chip().map(|g| (g.clone(), g.canvas(c.width(), c.height(), false)));
    let t0 = Instant::now();
    draw(&mut c);
    if let Some((g, Some(t))) = &t { c.show(&g.on(t, true)); g.flush(); }
    Some(t0.elapsed().as_secs_f32() * 1000.0)
}

/// a widget with made up data: OUT TYPE STYLE SIZE SCALE dark|light WALLPAPER.ppm X Y [cover.png] [state…]
fn render_widget(a: &[String]) -> Option<()> {
    use cards::{Card, Data, Date};
    let n = |i: usize| a.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    let has = |s: &str| a.iter().skip(9).any(|v| v == s);
    let dark = a[5] == "dark";
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let v = serde_json::json!({"widgetScale": n(4), "widgets": [{"id": "a", "type": a[1], "style": a[2], "size": a[3], "src": a.get(9)}]});
    let mut sp = widgets::shown(&v, (1600, 900)).pop()?;
    (sp.at[0], sp.at[1]) = (n(7) as i32, n(8) as i32);
    let (iw, ih, px) = macshelld::tone::ppm_rgb(&std::fs::read(&a[6]).ok()?).map(|(w, h, p)| (w as u32, h as u32, p.to_vec()))?;
    let mut wall = Pixmap::new(iw, ih)?;
    for (d, s) in wall.data_mut().chunks_exact_mut(4).zip(px.chunks_exact(3)) { d.copy_from_slice(&[s[0], s[1], s[2], 255]); }
    let half = glyph::resize(&wall, 800, 450)?;
    let set = dock::files().0;
    let skin = cards::Skin { dark, opacity: set.opacity, blur: set.blur, liquid: set.strength, rim: set.rim, grain: 0.0, edge: panel::edge_colour([0.557, 0.557, 0.576], dark), wall: Some(Arc::new(half)) };
    let k = 1.2;
    let size = |v: i32| (v as f32 * k).round() as u32;
    let cover = a.get(9).filter(|f| f.ends_with(".png")).and_then(|f| tray::picture(std::fs::read(f).ok()?, 400, true)).map(|p| model::Pic(Arc::new(p)));
    let now = Instant::now();
    let mut player = model::Player { title: "A Song Title".into(), artist: if has("long") { "An Artist With a Long Name and Others".into() } else { "Artist".into() }, album: "Album".into(), playing: has("playing"), length: 215.0, was: (83.2, Some(now)), rate: 1.0, can_seek: true, shuffle: Some(true), repeat: Some(1), ..Default::default() };
    player.tint = cover.as_ref().and_then(|p| cards::tint(&p.0));
    player.cover = cover;
    let hours = ["Now", "3PM", "4PM", "5PM", "6PM", "7PM"].iter().zip([(21, "sun"), (22, "partly"), (20, "cloud"), (18, "rain"), (9, "moon"), (-4, "snow")]).map(|(h, t)| weather::Hour { at: h.to_string(), temp: t.0, kind: t.1 }).collect();
    let days = ["Today", "Mon", "Tue", "Wed", "Thu"].iter().zip([(12, 24, "sun"), (10, 22, "rain"), (8, 15, "sun"), (-2, 9, "snow"), (3, 17, "storm")]).map(|(d, t)| weather::Day { name: d.to_string(), lo: t.0, hi: t.1, kind: t.2 }).collect();
    let w = weather::Weather { ready: true, failed: false, city: "Bucharest".into(), located: true, temp: 21, hi: 24, lo: 12, code: if has("cloud") { 2 } else { 0 }, day: true, hours, days };
    let words = lyrics::State { key: String::new(), synced: true, none: false, lines: (0..12).map(|i| lyrics::Line { at: 60.0 + i as f64 * 6.0, text: ["First line of the song", "The second one is a good deal longer than the first", "Short", ""][i % 4].into() }).collect() };
    let image = tray::picture_in(std::fs::read(a.get(9).map_or("", String::as_str)).unwrap_or_default(), size(sp.at[2]), size(sp.at[3]), true).map(|mut p| { cards::rounded(&mut p, sp.radius() * k); model::Pic(Arc::new(p)) });
    let d = Data { skin: &skin, weather: &w, player: (!has("none")).then_some(&player), words: &words, image: Some(&image), now: Date { year: 2026, month: 11, day: 27, weekday: 0, hour: 9, min: 41, sec: 23.4 }, hidden: false };
    let (sw, sh) = (size(sp.at[2]), size(sp.at[3]));
    let mut card = Card::new(sp.clone());
    card.deck.follow(&d, &fonts, &sp, now);
    if has("lyrics") {
        let p = [sp.at[2] as f32, 0.0];
        // the button in the upper right corner
        let at = (0..40).find_map(|i| { let x = p[0] - i as f32 * 2.0; (0..40).find_map(|j| (card.deck.hit(&sp, d.player, x, j as f32 * 2.0) == Some(cards::Btn::Lyrics)).then_some((x, j as f32 * 2.0))) })?;
        card.deck.press(&sp, &d, at.0 - 4.0, at.1 + 4.0, now);
        card.deck.release(&sp, &d, &fonts, at.0 - 4.0, at.1 + 4.0, now);
        card.deck.follow(&d, &fonts, &sp, now);
    }
    let then = if has("lyrics") { now + Duration::from_millis(700) } else { now };
    let mut back = Pixmap::new(sw, sh)?;
    back.draw_pixmap(0, 0, wall.as_ref(), &resvg::tiny_skia::PixmapPaint { quality: resvg::tiny_skia::FilterQuality::Bilinear, ..Default::default() }, Transform::from_translate(-n(7) * k, -n(8) * k).pre_scale(1600.0 * k / iw as f32, 900.0 * k / ih as f32), None);
    let mut ms = vec![];
    for _ in 0..5 { ms.push(timed(easel(sw, sh)?, |c| { card.draw(c, &d, &fonts, Transform::from_scale(k, k), (n(7), n(8)), then); })?); }
    let mut c = easel(sw, sh)?;
    card.draw(&mut c, &d, &fonts, Transform::from_scale(k, k), (n(7), n(8)), then);
    back.draw_pixmap(0, 0, c.finish()?.as_ref(), &Default::default(), Transform::identity(), None);
    println!("{ms:.2?} ms");
    back.save_png(&a[0]).ok()
}

/// a frozen popover over a given picture of the screen (1 px per logical px), for comparing with the original
fn render_panel(a: &[String]) -> Option<()> {
    easel(1, 1)?;
    let n = |i: usize| a.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    let (tx, _rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let _audio = sources::start(&shared);
    std::thread::sleep(Duration::from_millis(1200));
    let mut m = shared.get();
    (m.volume, m.sound.mic) = ((0.6, false), (0.4, false));
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let (w, h) = (1600.0, 900.0);
    let (bh, _) = m.set.metrics(w as f64, h as f64);
    let mut p = panel::Panel::new(1300.0, (0.0, bh as f32), (w, h), m.set.popup_scale(w as f64, h as f64), None);
    let bytes = std::fs::read(&a[1]).ok()?;
    let (iw, ih, px) = macshelld::tone::ppm_rgb(&bytes)?;
    let [x, y, rw, rh] = p.behind_rect(&m, &fonts);
    let mut shot = glass::Backdrop { x: x as f32, y: y as f32, w: rw as usize, h: rh as usize, px: vec![[0.0; 3]; (rw * rh) as usize], k: 1.0, id: glass::fresh(), todo: None, ready: Default::default() };
    for r in 0..rh {
        for c in 0..rw {
            let (sx, sy) = (x + c, y + r);
            if sx >= 0 && sy >= 0 && (sx as usize) < iw && (sy as usize) < ih {
                let q = &px[(sy as usize * iw + sx as usize) * 3..][..3];
                shot.px[(r * rw + c) as usize] = [q[0], q[1], q[2]].map(|v| v as f32 / 255.0);
            }
        }
    }
    p.start(sources::Behind { shot: Some(shot), tone: (0.0, 0.0), accent: [0.541, 0.604, 0.710] }, &m.set);
    p.freeze(n(3));
    p.knob_for_test(panel::Slider::Out, n(4), n(5));
    let mut pm = easel(1920, 1080)?;
    let t0 = Instant::now();
    p.draw(&mut pm, &m, &fonts, Transform::from_scale(1.2, 1.2), Instant::now(), n(2) > 0.5);
    eprintln!("first {:?}", t0.elapsed());
    let t0 = Instant::now();
    p.draw(&mut pm, &m, &fonts, Transform::from_scale(1.2, 1.2), Instant::now(), n(2) > 0.5);
    eprintln!("again {:?} full_h {}", t0.elapsed(), p.full_h(&m, &fonts));
    // cost of the opening animation on a surface of the real size
    let [bx, by, bw, bh] = p.bounds(&m, &fonts);
    let out = Transform::from_scale(1.2, 1.2).pre_translate(-bx, -by);
    let mut ms: Vec<f32> = (1..40).filter_map(|i| {
        p.freeze(i as f32 / 40.0);
        timed(easel((bw * 1.2) as u32, (bh * 1.2) as u32)?, |f| p.draw(f, &m, &fonts, out, Instant::now(), n(2) > 0.5))
    }).collect();
    ms.sort_by(f32::total_cmp);
    eprintln!("animation frame: median {:.1} ms, worst {:.1} ms", ms[ms.len() / 2], ms[ms.len() - 1]);
    let list = |v: &[model::Device]| serde_json::Value::from(v.iter().map(|d| serde_json::json!({"name": d.name, "description": d.desc})).collect::<Vec<_>>());
    println!("{}", serde_json::json!({"outputs": list(&m.sound.outputs), "inputs": list(&m.sound.inputs), "sink": m.sound.sink, "source": m.sound.source}));
    pm.finish()?.save_png(&a[0]).ok()
}

/// the Control Center with fixed contents over a given picture, for comparing with the original:
/// OUT BACKDROP.ppm OPEN_T
fn render_cc(a: &[String]) -> Option<()> {
    easel(1, 1)?;
    let mut m = Model::new();
    (m.bright, m.volume, m.wifi_on, m.ssid, m.signal, m.net.ssid, m.net.bt_on) = (0.7, (0.6, false), true, true, 80, "Home".into(), false);
    (m.set.night, m.set.awake, m.set.dnd, m.set.dark, m.set.gaming, m.set.gaming_auto) = (true, false, false, true, false, true);
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let (w, h) = (1600.0, 900.0);
    let mut p = panel::Panel::new(0.0, (0.0, m.set.metrics(1600.0, 900.0).0 as f32), (w, h), m.set.popup_scale(1600.0, 900.0), None);
    p.cc = Some(Box::new(cc::Cc::new()));
    let bytes = std::fs::read(a.get(1)?).ok()?;
    let (iw, ih, px) = macshelld::tone::ppm_rgb(&bytes)?;
    let shot = glass::Backdrop { x: 0.0, y: 0.0, w: iw, h: ih, k: 1.0, id: glass::fresh(), todo: None, ready: Default::default(), px: px.chunks_exact(3).map(|q| [q[0], q[1], q[2]].map(|v| v as f32 / 255.0)).collect() };
    p.start(sources::Behind { shot: Some(shot), tone: (0.0, 0.0), accent: [0.541, 0.604, 0.710] }, &m.set);
    if let Some(c) = &mut p.cc { c.settle(); }
    let t = a.get(2)?.parse().ok()?;
    p.freeze(t);
    let mut pm = easel(1920, 1080)?;
    let out = Transform::from_scale(1.2, 1.2);
    p.draw(&mut pm, &m, &fonts, out, Instant::now(), false);
    let [bx, by, bw, bh] = p.bounds(&m, &fonts);
    if let Some(c) = &mut p.cc { *c = Box::new(cc::Cc::new()); }
    let small = out.pre_translate(-bx.floor(), -by.floor());
    let mut ms = vec![];
    for i in 1..40 {
        p.freeze(i as f32 / 40.0);
        std::thread::sleep(Duration::from_millis(8));
        ms.push(timed(easel((bw * 1.2) as u32, (bh * 1.2) as u32)?, |f| p.draw(f, &m, &fonts, small, Instant::now(), false))?);
    }
    if let Ok(v) = std::env::var("FLY") {
        // the last picture of the opening against the one that replaces it
        p.freeze(1.0);
        let mut a = easel(1920, 1080)?;
        p.draw(&mut a, &m, &fonts, out, Instant::now(), false);
        a.finish()?.save_png(v).ok()?;
    }
    let first = ms[0];
    ms.sort_by(f32::total_cmp);
    eprintln!("animation frame: first {first:.1} ms, median {:.1} ms, worst {:.1} ms; height {}", ms[ms.len() / 2], ms[ms.len() - 1], p.full_h(&m, &fonts));
    // the same three notifications as the reference, to the left
    let pal = panel::palette(&m.set, true);
    for (i, n) in notif::samples().iter().enumerate() {
        notif::draw_sample(&mut pm, &fonts, out.pre_translate(20.0, 40.0 + 140.0 * i as f32), n, &pal);
    }
    pm.finish()?.save_png(&a[0]).ok()
}

/// Spotlight, the switcher or the volume display with fixed contents, for comparing with the original:
/// OUT home|actions|apps|clipboard|emoji|switcher|osd|wallpapers|screenshot [TEXT]
fn render_spot(a: &[String]) -> Option<()> {
    easel(1, 1)?;
    model::SAVE.store(false, std::sync::atomic::Ordering::Relaxed);
    let (tx, _rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let l = apps::refresh(&shared);
    let mut names: Vec<_> = l.iter().map(|a| a.icon.clone()).collect();
    names.push("preferences-system".into());
    (text::emoji_font(), find::emoji());
    let t0 = Instant::now();
    apps::load_icons(names, &shared);
    eprintln!("{} applications, icons in {:?}", l.len(), t0.elapsed());
    let mut m = shared.get();
    (m.set.usage, m.set.emoji_recent, m.set.clip_paste) = (Default::default(), vec!["😀".into(), "❤️".into(), "🇷🇴".into(), "👩‍💻".into()], true);
    m.find.clips = Some(Arc::new(find::samples()));
    let win = |c: &str, t: &str| find::Win { class: c.into(), title: t.into(), ..Default::default() };
    m.find.windows = Arc::new(vec![win("kitty", "kitty"), win("org.quickshell", "macshell Settings"), win("org.quickshell", "Clock"), win("firefox", "Mozilla Firefox")]);
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let (screen, out) = ((1600.0, 900.0), Transform::from_scale(1.2, 1.2));
    let ps = m.set.popup_scale(1600.0, 900.0);
    let mut pm = easel(1920, 1080)?;
    // BACK: a picture of the screen (ppm) to see the glass in front of
    let back = std::env::var("BACK").ok().and_then(|f| std::fs::read(f).ok());
    let back = back.as_ref().and_then(|b| macshelld::tone::ppm_rgb(b));
    let glassy = back.is_some();
    let look = || sources::Behind { shot: back.as_ref().map(|(w, h, px)| glass::Backdrop { x: 0.0, y: 0.0, w: *w, h: *h, k: *w as f32 / 1600.0, id: glass::fresh(), todo: None, ready: Default::default(), px: px.chunks_exact(3).map(|q| [q[0], q[1], q[2]].map(|v| v as f32 / 255.0)).collect() }), tone: (0.0, 0.0), accent: [0.541, 0.604, 0.710] };
    let mut ms = vec![];
    // the opening, on a surface of the real size
    let mut cost = |r: [i32; 4], draw: &mut dyn FnMut(&mut Canvas, Transform)| for _ in 0..30 {
        let Some(p) = easel((r[2] as f32 * 1.2) as u32, (r[3] as f32 * 1.2) as u32) else { return };
        ms.extend(timed(p, |p| draw(p, out.pre_translate(-r[0] as f32, -r[1] as f32))));
        std::thread::sleep(Duration::from_millis(8));
    };
    let text = a.get(2).map_or("", |s| s);
    match a.get(1)?.as_str() {
        "osd" => {
            let o = osd::Osd::new(osd::Level::Volume, text.parse().unwrap_or(0.6), look().shot);
            cost([1320, 30, 264, 80], &mut |p, t| o.draw(p, t.pre_translate(1322.0, 37.0), (1322.0, 37.0), &m.set, Instant::now()));
            o.draw(&mut pm, out.pre_translate(1322.0, 37.0), (1322.0, 37.0), &m.set, Instant::now() + Duration::from_secs(1));
        }
        "switcher" => {
            let mut s = switch::Switch::new(switch::entries(&m.find.windows, &m.find.apps), 1, screen);
            s.start(look(), &m.set, glassy);
            cost(s.bounds(), &mut |p, t| s.draw(p, &m, &fonts, t, Instant::now()));
            s.settle();
            s.draw(&mut pm, &m, &fonts, out, Instant::now());
            std::thread::sleep(Duration::from_millis(400));
            pm.wipe();
            s.draw(&mut pm, &m, &fonts, out, Instant::now());
        }
        // TEXT: a folder; its second picture is a favourite, its third one on the desktop
        "wallpapers" => {
            m.set.wall = model::Wall { dir: text.into(), mode: "auto".into(), ..Default::default() };
            shared.update(|s| s.set.wall = m.set.wall.clone());
            wall::scan(&shared);
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                m = shared.get();
                let l = wall::files(&m.walls, &[]);
                if !l.is_empty() && l.iter().all(|f| !f.video || !f.preview.is_empty()) {
                    (m.set.wall.favs, m.set.wall.path) = (vec![l[1].path.clone()], l[2].path.clone());
                    break;
                }
            }
            let mut w = wall::Wall::new(&m, screen);
            w.start(look(), &m.set, glassy);
            if let Some(i) = a.get(3).and_then(|i| i.parse().ok()) { w.sel = i; }
            cost(w.bounds(), &mut |p, t| w.draw(p, &m, &fonts, t, &shared, Instant::now()));
            w.settle();
            while !wall::loaded() { std::thread::sleep(Duration::from_millis(20)); }
            w.draw(&mut pm, &m, &fonts, out, &shared, Instant::now());
        }
        // TEXT: a picture of the screen (ppm); a part of it is marked with a fourth argument
        "screenshot" => {
            let bytes = std::fs::read(text).ok()?;
            let (iw, ih, px) = macshelld::tone::ppm_rgb(&bytes)?;
            let mut p = Pixmap::new(iw as u32, ih as u32)?;
            p.data_mut().chunks_exact_mut(4).zip(px.chunks_exact(3)).for_each(|(d, s)| d.copy_from_slice(&[s[0], s[1], s[2], 255]));
            let mut z = shot::Frozen::new(p, 1600.0, 900.0);
            if a.len() > 3 { z.press(300.0, 200.0); z.motion(900.0, 520.0); }
            let mut n = 0.0;
            cost([0, 0, 1600, 900], &mut |p, t| {
                if a.len() > 3 { n += 1.0; z.motion(900.0 + n, 520.0 + n); }
                if let Some(q) = z.draw((p.width(), p.height()), &fonts, t, Instant::now()) { **p = q; }
            });
            if a.len() > 3 { z.motion(900.0, 520.0); }
            *pm = z.draw((1920, 1080), &fonts, out, Instant::now())?;
        }
        mode => {
            let mode = match mode { "actions" => spot::Mode::Actions, "apps" => spot::Mode::Apps, "clipboard" => spot::Mode::Clip, "emoji" => spot::Mode::Emoji, _ => spot::Mode::Home };
            let mut s = spot::Spot::new(mode, &m, screen, ps);
            s.start(look(), &m.set, glassy);
            s.type_text(text, &m);
            cost(s.bounds().map(|v| v as i32), &mut |p, t| s.draw(p, &m, &fonts, t, Instant::now()));
            for _ in 0..3 {
                pm.wipe();
                s.draw(&mut pm, &m, &fonts, out, Instant::now());
                s.settle();
            }
        }
    }
    let first = ms[0];
    ms.sort_by(f32::total_cmp);
    eprintln!("frame: first {first:.1} ms, median {:.1} ms, worst {:.1} ms", ms[ms.len() / 2], ms[ms.len() - 1]);
    pm.finish()?.save_png(&a[0]).ok()
}

/// the Dock with fixed windows, for comparing with the original: OUT rest|hover|label|menu|trash|bounce flat|liquid [X]
/// prints what is in it, for tests/reference/make_dock.py
fn render_dock(a: &[String]) -> Option<()> {
    model::SAVE.store(false, std::sync::atomic::Ordering::Relaxed);
    let (tx, _rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let apps = apps::refresh(&shared);
    let m = shared.get();
    let fonts = text::Fonts::open(&model::config_dir().join("quickshell/MacShell"))?;
    let (set, pins) = dock::files();
    let mut d = dock::Dock::new(set, pins);
    let (w, h, k) = (1600.0, 900.0, 1.2);
    let win = |id: &str, class: &str, title: &str, focus: i64| dock::Client { id: id.into(), addr: format!("0x{id}"), class: class.into(), title: title.into(), ws: 1, mon: 0, at: [100.0, 100.0, 300.0, 200.0], floating: true, focus, ..Default::default() };
    d.desk = dock::Desk { mons: vec![dock::Mon { name: "X".into(), ws: 1, ..Default::default() }], wins: vec![win("1", "kitty", "~/Projects", 0), win("2", "chromium", "News - Chromium", 1), win("3", "io.github.unknown", "A window with a title", 2)] };
    d.apps = apps;
    // the same as make_dock.py does with TINT
    if std::env::var_os("TINT").is_some() { d.set.tint = Some(([10.0 / 255.0, 132.0 / 255.0, 1.0], 1.0)); }
    d.icon_px = (d.set.icon * d.set.mag * k).ceil() as u32;
    let t0 = Instant::now();
    d.rebuild(t0);
    for n in d.missing() { let p = apps::picture(&n, d.icon_px).map(Arc::new); d.icons.insert(n, p); }
    let bytes = std::fs::read(&d.set.wallpaper).ok()?;
    d.walls.insert("X".into(), Arc::new(tray::picture_in(bytes, 800, 450, true)?));
    if let Some(c) = sources::accent() { d.edge = panel::edge_colour(c, true); }
    eprintln!("icons and wallpaper: {:?}", t0.elapsed());
    let (mode, liquid) = (a.get(1)?.as_str(), a.get(2)? == "liquid");
    let mut v = dock::View::new("X", w, h, k, 0.0);
    let wait = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
    v.settle(&mut d, Instant::now());
    let key = a.get(3).map_or("kitty", |s| s);
    let at = v.place_of(&d, key, Instant::now())?;
    d.set.labels = matches!(mode, "label");
    if matches!(mode, "hover" | "label") { v.motion(&mut d, at, Instant::now()); }
    v.settle(&mut d, Instant::now());
    wait(200);
    match mode { "menu" => v.demo(&d, key, &fonts, Instant::now()), "trash" => v.demo(&d, "__trash", &fonts, Instant::now()), _ => {} }
    // what one step of the magnification costs
    let high = d.set.surface();
    let out = Transform::from_scale(k, k).pre_translate(0.0, -(h - high));
    let chip = if std::env::var_os("GPU").is_some() { gpu::Gpu::open(None) } else { None };
    if let Some(g) = &chip { eprintln!("drawn by {}", g.name()); }
    let on = match &chip { Some(g) => Some(g.canvas(1920, (high * k) as u32, false)?), None => None };
    let mut ms = vec![];
    let mut cpu = Duration::ZERO;
    for i in 0..if mode == "hover" { 60 } else { 40 } {
        if mode == "hover" { v.motion(&mut d, (at.0 + i as f32 * 9.0, at.1), Instant::now()); wait(8); }
        if mode == "rest" { d.moved(); }
        let mut p = Pixmap::new(1920, (high * k) as u32)?;
        let (t0, c0) = (Instant::now(), macshelld::sys::cpu_time());
        v.settle(&mut d, t0);
        match (&chip, &on) {
            (Some(g), Some(t)) => {
                v.prepare(g, &d, liquid);
                v.draw(&mut gpu::Brush::Gpu(g.on(t, true)), &mut d, &m.set, &fonts, out, liquid, t0);
                g.flush();
            }
            _ => v.draw(&mut gpu::Brush::Cpu(&mut p), &mut d, &m.set, &fonts, out, liquid, t0),
        }
        ms.push(t0.elapsed().as_secs_f32() * 1000.0);
        // the first one also draws all the icons
        if i > 1 { cpu += macshelld::sys::cpu_time() - c0; }
    }
    eprintln!("processor per frame {:.1} ms", cpu.as_secs_f32() * 1000.0 / (ms.len() - 2) as f32);
    let first = ms[0];
    ms.sort_by(f32::total_cmp);
    eprintln!("frame: first {first:.1} ms, median {:.1} ms, worst {:.1} ms", ms[ms.len() / 2], ms[ms.len() - 1]);
    if mode == "hover" { v.motion(&mut d, at, Instant::now()); }
    wait(200);
    let now = Instant::now();
    v.settle(&mut d, now);
    let mut pm = Pixmap::new(1920, 1080)?;
    let t0 = Instant::now();
    let to = Transform::from_scale(k, k);
    if let Some(g) = &chip {
        let t = g.canvas(1920, 1080, false)?;
        v.prepare(g, &d, liquid);
        let mut b = gpu::Brush::Gpu(g.on(&t, true));
        v.draw(&mut b, &mut d, &m.set, &fonts, to, liquid, now);
        v.draw_menu(&mut b, &d, &m.set, &fonts, to, liquid, now);
        pm = g.read(&t)?;
        if g.failed() { return None; }
    } else {
        let mut b = gpu::Brush::Cpu(&mut pm);
        v.draw(&mut b, &mut d, &m.set, &fonts, to, liquid, now);
        v.draw_menu(&mut b, &d, &m.set, &fonts, to, liquid, now);
    }
    eprintln!("whole picture {:?}", t0.elapsed());
    let (mut na, mut ns) = (0, 0);
    let items: Vec<_> = d.items.iter().map(|i| {
        let line = i.kind == dock::Kind::Sep;
        let o = serde_json::json!({"kind": match i.kind { dock::Kind::Sep => "sep", dock::Kind::Win => "win", _ => "app" }, "key": i.key, "name": i.name, "icon": i.icon, "running": i.running, "pinned": i.pinned, "special": if i.kind == dock::Kind::Trash { "trash" } else { "" }, "nA": na, "nS": ns, "title": d.desk.wins.iter().find(|w| w.id == i.win).map(|w| &w.title)});
        if line { ns += 1 } else { na += 1 }
        o
    }).collect();
    let menu = d.items.iter().find(|i| i.key == if mode == "trash" { "__trash" } else { key }).map(|i| d.menu(i)).unwrap_or_default();
    let menu: Vec<_> = menu.iter().map(|r| serde_json::json!({"kind": if r.act.is_some() { "item" } else { "sep" }, "label": r.label, "confirm": r.confirm, "disabled": r.off})).collect();
    println!("{}", serde_json::json!({"items": items, "menu": menu, "mx": at.0, "key": key, "edge": d.edge.to_vec()}));
    pm.save_png(&a[0]).ok()
}

/// --render-app OUT.png about|TAB dark|light [STATE.json city|alarm|edit|- UNIX_MS]: the About window or a page of the Clock app at the scale of the screen
fn render_app(a: &[String]) -> Option<()> {
    let (what, dark) = (a.get(1)?.as_str(), a.get(2)? == "dark");
    let (tx, _rx) = calloop::channel::channel();
    let mut m = sources::Shared::new(tx).get();
    m.set.dark = dark;
    if std::env::var_os("H12").is_some() { m.set.use24h = false; }
    let fonts = text::Fonts::family(&model::config_dir().join("quickshell/MacShell"), &m.set.font)?;
    let k = 1.2f32;
    let t = Transform::from_scale(k, k);
    let t0 = Instant::now() - Duration::from_secs(5);
    if what == "about" {
        let facts = about::Facts::read((112.0 * k).round() as u32);
        let mut w = about::About::default();
        w.active = true;
        w.draw(&mut Pixmap::new(1, 1)?, Some(&facts), &fonts, dark, 100.0, t);
        let mut pm = Pixmap::new((about::W * k).round() as u32, (w.height * k).round() as u32)?;
        w.draw(&mut pm, Some(&facts), &fonts, dark, w.height, t);
        println!("{} high", w.height);
        return pm.save_png(&a[0]).ok();
    }
    let mut s = clock::State::default();
    s.h24 = m.set.use24h;
    if let Some(v) = a.get(3).and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()) { s.read(&v); }
    let unix = a.get(5).and_then(|v| v.parse().ok()).unwrap_or_else(cards::unix_ms);
    if what == "banner" {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(a.get(3)?).ok()?).ok()?;
        let g = |k: &str| v["ringing"][k].as_str().unwrap_or("").to_owned();
        let mut b = clockwin::Banner::new(clock::Ring { timer: g("kind") == "timer", label: g("label"), time: g("time") });
        b.settle();
        let mut c = canvas::Canvas::new((clockwin::BANNER.0 * k).round() as u32, (clockwin::BANNER.1 * k).round() as u32, None)?;
        b.draw(&mut c, &fonts, dark, t, Instant::now(), cards::Date::at(unix));
        return c.finish()?.save_png(&a[0]).ok();
    }
    m.zones = clock::zones(s.cities.iter().map(|c| c.tz.clone()).collect());
    let mut u = clockwin::Ui::new(&s);
    u.show(clockwin::NAMES.iter().position(|n| *n == what)?, t0);
    let mut pm = Pixmap::new((clockwin::W * k).round() as u32, (clockwin::H * k).round() as u32)?;
    u.draw(&mut pm, &s, &m, &fonts, t, t0, unix);
    u.demo(a.get(4).map_or("", String::as_str), &s, t0);
    let mut ms = vec![];
    for i in 0..20 {
        pm.fill(resvg::tiny_skia::Color::TRANSPARENT);
        let b = Instant::now();
        u.draw(&mut pm, &s, &m, &fonts, t, b, unix);
        if i > 3 { ms.push(b.elapsed().as_secs_f32() * 1000.0); }
    }
    ms.sort_by(f32::total_cmp);
    println!("{what}: median {:.1} ms, worst {:.1} ms", ms[8], ms[15]);
    // the same picture a little later, by the short way
    if let Some(d) = std::env::var("TICK").ok().and_then(|v| v.parse::<i64>().ok()) {
        u.keep(pm.clone(), &s);
        u.ticked = true;
        let b = Instant::now();
        let (p, at) = u.tick(&s, &m, &fonts, t, b, unix + d)?;
        println!("tick: {:.1} ms, {at:?}", b.elapsed().as_secs_f32() * 1000.0);
        return p.save_png(&a[0]).ok();
    }
    pm.save_png(&a[0]).ok()
}

/// --render-prefs OUT.png PANE [WIDTH HEIGHT SCROLL]: a page of the Settings window with what is on this computer now
fn render_prefs(a: &[String]) -> Option<()> {
    use std::sync::atomic::Ordering;
    model::SAVE.store(false, Ordering::Relaxed);
    let (tx, _rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let _audio = sources::start(&shared);
    apps::refresh(&shared);
    lang::choose(&shared.get().set.language);
    let mut p = prefs::Prefs::new(None);
    let pane = a.get(1)?.as_str();
    if !panes::PANES.iter().any(|p| p.id == pane) { return None; }
    p.show(pane, Instant::now());
    panes::start(&shared);
    let turn = Arc::new(std::sync::atomic::AtomicU32::new(0));
    panes::follow(p.id(), &shared, &turn);
    control::read_brightness(&shared);
    std::thread::sleep(Duration::from_millis(if matches!(pane, "wifi" | "bluetooth" | "wallpaper") { 4000 } else { 1200 }));
    turn.fetch_add(1, Ordering::Relaxed);
    let m = shared.get();
    if let Some(c) = sources::accent() { p.border = panel::edge_colour(c, m.set.dark); }
    let n = |i: usize, d: f32| a.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(d);
    p.size = (n(2, 800.0), n(3, 880.0));
    let fonts = text::Fonts::family(&model::config_dir().join("quickshell/MacShell"), &m.set.font)?;
    // the reference is drawn on a screen with this scale
    let k = std::env::var("SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.2f32);
    let mut pm = Pixmap::new((p.size.0 * k).round() as u32, (p.size.1 * k).round() as u32)?;
    let t = Transform::from_scale(k, k);
    p.draw(&mut pm, &m, &fonts, t, Instant::now());
    if n(4, 0.0) > 0.0 { p.motion(&fonts, &m.prefs, 500.0, 300.0); p.wheel(n(4, 0.0)); p.leave(); }
    std::thread::sleep(Duration::from_millis(700));
    let (mut ms, c0) = (vec![], macshelld::sys::cpu_time());
    for _ in 0..20 {
        pm.fill(resvg::tiny_skia::Color::TRANSPARENT);
        let t0 = Instant::now();
        p.draw(&mut pm, &m, &fonts, t, t0);
        ms.push(t0.elapsed().as_secs_f32() * 1000.0);
    }
    eprintln!("processor per frame {:.1} ms", (macshelld::sys::cpu_time() - c0).as_secs_f32() * 50.0);
    ms.sort_by(f32::total_cmp);
    eprintln!("frame: median {:.1} ms, worst {:.1} ms; page {} high", ms[10], ms[19], p.height());
    pm.save_png(&a[0]).ok()?;
    // the same while the page scrolls
    let room = p.height() + 88.0 - p.size.1;
    if n(4, 0.0) == 0.0 && room > 200.0 {
        p.motion(&fonts, &m.prefs, 500.0, 300.0);
        p.draw(&mut pm, &m, &fonts, t, Instant::now());
        let mut ms = vec![];
        for i in 0..24 {
            if i % 4 == 0 { p.wheel(if i % 8 < 4 { 72.0 } else { -72.0 }); }
            std::thread::sleep(Duration::from_millis(12));
            let t0 = Instant::now();
            p.draw(&mut pm, &m, &fonts, t, t0);
            ms.push(t0.elapsed().as_secs_f32() * 1000.0);
        }
        ms.sort_by(f32::total_cmp);
        eprintln!("scrolling: median {:.1} ms, worst {:.1} ms", ms[12], ms[23]);
    }
    // what the original gets from its menu bar, for make_prefs.py
    let set = &m.set.wall;
    println!("{}", serde_json::json!({
        "user": m.prefs.user, "bright": m.bright, "volume": m.volume.0, "muted": m.volume.1, "wifiOn": m.wifi_on, "wifiSsid": m.net.ssid, "btOn": m.net.bt_on, "monList": sources::json("monitors"),
        "wifiNets": m.net.wifi.iter().map(|n| serde_json::json!({"ssid": n.ssid, "signal": n.signal, "secure": n.secure, "saved": n.saved, "inUse": n.in_use})).collect::<Vec<_>>(),
        "btDevices": m.net.bt.iter().map(|d| serde_json::json!({"mac": d.mac, "name": d.name, "paired": d.paired, "connected": d.connected})).collect::<Vec<_>>(),
        "wpFiles": wall::files(&m.walls, &set.favs).iter().map(|f| serde_json::json!({"path": f.path, "name": f.name, "fav": f.fav, "video": f.video, "thumb": f.thumb, "preview": f.preview})).collect::<Vec<_>>(),
        "wallpaperPath": set.path, "wallpaperVideo": set.video, "pair": !set.pair.0.is_empty() && !set.pair.1.is_empty(), "wpDirEff": wall::folder(&m.set), "border": p.border.to_vec(),
        "pins": p.local.pins.iter().filter_map(|v| m.find.apps.iter().find(|a| a.id == dock::pin_id(v))).map(|a| serde_json::json!({"key": a.id, "name": a.name, "icon": a.icon, "pinned": true})).collect::<Vec<_>>(),
    }));
    Some(())
}

fn main() {
    unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
    // pictures go back to the system when they are dropped; otherwise every thread keeps a few of them for good
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--render") {
        std::process::exit(if render(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-widget") {
        std::process::exit(if render_widget(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-panel") {
        std::process::exit(if render_panel(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-cc") {
        std::process::exit(if render_cc(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-spot") {
        std::process::exit(if render_spot(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-dock") {
        std::process::exit(if render_dock(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-app") {
        std::process::exit(if render_app(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--render-prefs") {
        std::process::exit(if render_prefs(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "--watch") {
        std::process::exit(if watch::probe(&args[1..]).is_some() { 0 } else { 1 });
    }
    if args.first().is_some_and(|a| a == "call") {
        let w = |i: usize| args.get(i).map_or("", |s| s);
        std::process::exit(if ipc::call(w(1), w(2), w(3)) { 0 } else { 1 });
    }
    // a misspelt option must not start a second bar over the first one
    const OPTIONS: [&str; 7] = ["--overlay", "--glass", "--notifications", "--open", "--type", "--save", "--help"];
    let mut value = false;
    for a in &args {
        if std::mem::take(&mut value) { continue; }
        value = matches!(a.as_str(), "--open" | "--type");
        if !OPTIONS.contains(&a.as_str()) || a == "--help" {
            eprintln!("macbar-rs: {a}? The options are {}", OPTIONS.join(" "));
            std::process::exit(2);
        }
    }
    if let Err(e) = run(&args) {
        eprintln!("macbar-rs: {e}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let flag = |f: &str| args.iter().any(|a| a == f);
    let conn = Connection::connect_to_env()?;
    model::SAVE.store(!flag("--overlay") || flag("--save"), std::sync::atomic::Ordering::Relaxed);
    let (globals, queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let mut ev: EventLoop<App> = EventLoop::try_new()?;
    let (tx, rx) = calloop::channel::channel();
    let shared = sources::Shared::new(tx);
    let (behind, behind_rx) = calloop::channel::channel();
    let (bar_tx, bar_rx) = calloop::channel::channel::<(String, u64, Option<glass::Backdrop>)>();
    let (frozen, frozen_rx) = calloop::channel::channel();
    let m = shared.get();
    let shm = Shm::bind(&globals, &qh)?;
    lang::choose(&m.set.language);
    let mut app = App {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        comp: CompositorState::bind(&globals, &qh)?,
        shell: LayerShell::bind(&globals, &qh)?,
        pool: SlotPool::new(1920 * 32 * 4 * 2, &shm)?,
        shm,
        dmabuf: DmabufState::new(&globals, &qh),
        chip: None,
        viewporter: globals.bind(&qh, 1..=1, Silent).ok(),
        fractional: globals.bind(&qh, 1..=1, Silent).ok(),
        pointer: None,
        keyboard: None,
        ctrl: false,
        shift: false,
        alt: false,
        entered: false,
        bars: vec![],
        overlay: flag("--overlay"),
        glass: flag("--glass"),
        pop: None,
        fading: vec![],
        lives: vec![],
        toasts: notif::Toasts::new(),
        stack: None,
        spot: None,
        spot_on: None,
        pasted: 0,
        switch: None,
        switch_on: None,
        wall: None,
        wall_on: None,
        wall_back: 0,
        shots: vec![],
        shot_pool: None,
        freezing: false,
        frozen,
        typing_in: None,
        cursors: CursorShapeManager::bind(&globals, &qh).ok(),
        cursor: None,
        calls: vec![],
        grab: !flag("--open"),
        switch_key: false,
        osd: None,
        dock: None,
        desk: Default::default(),
        settings: Default::default(),
        small: Default::default(),
        xdg: XdgShell::bind(&globals, &qh).ok(),
        join: None,
        quiet: [Instant::now(); 2],
        started: Instant::now(),
        popped: Instant::now(),
        clip_watch: vec![],
        seen: 0,
        helpers: control::Helpers::new(),
        was_gaming: false,
        behind,
        bar_walls: Default::default(),
        bar_tx,
        fonts: text::Fonts::family(&model::config_dir().join("quickshell/MacShell"), &m.set.font).ok_or("Open Runde not found in the MacShell folder")?,
        logo: logos(&m.set.logo_file),
        audio: sources::start(&shared),
        shared,
        clock: clock_text(&m.set),
        light: if m.dark_text() { 0.0 } else { 1.0 },
        m,
        fade: None,
        last_frame: Instant::now(),
        hover: None,
        lit: None,
        wheel: 0.0,
    };
    if let Err(e) = app.dmabuf.get_default_feedback(&qh) { eprintln!("macbar-rs: drawing with the processor: {e}"); }
    WaylandSource::new(conn, queue).insert(ev.handle())?;
    if app.m.set.notifications && (!app.overlay || flag("--notifications")) {
        let s = app.shared.clone();
        std::thread::spawn(move || notes::run(&s));
    }
    if !app.overlay {
        // a crash with Game Mode on leaves Hyprland without its effects
        let script = model::config_dir().join("hypr-macshell/scripts/macshell-gaming.sh");
        if !app.m.gaming() { list::spawn(vec![script.to_string_lossy().into_owned(), "off".into()]); }
        app.helpers.apply(&app.m.set);
        app.watch_clipboard();
        control::finish_orphans();
        wall::start(&app.shared);
    }
    if !app.overlay { panes::start(&app.shared); }
    let s = app.shared.clone();
    std::thread::spawn(move || {
        apps::refresh(&s);
        // keys handled by the firmware change it without telling anybody
        while macshelld::sys::brightness().is_some() {
            std::thread::sleep(Duration::from_millis(850));
            control::read_brightness(&s);
        }
    });
    let (tx, calls) = calloop::channel::channel();
    if let Err(e) = ipc::serve(app.overlay, tx) { eprintln!("macbar-rs: no key bindings: {e}"); }
    let q = qh.clone();
    ev.handle().insert_source(calls, move |e, _, app| {
        if let calloop::channel::Event::Msg(c) = e { app.call(&q, c); }
    })?;
    let q = qh.clone();
    ev.handle().insert_source(rx, move |e, _, app| {
        if let calloop::channel::Event::Msg(()) = e {
            app.changed(&q);
        }
    })?;
    ev.handle().insert_source(Timer::from_duration(until_next(app.m.set.show_seconds)), |_, _, app| {
        let c = clock_text(&app.m.set);
        if c != app.clock {
            app.clock = c;
            app.redraw();
            app.auto_dark();
        }
        TimeoutAction::ToDuration(until_next(app.m.set.show_seconds))
    })?;
    let q = qh.clone();
    ev.handle().insert_source(bar_rx, move |e, _, app: &mut App| {
        if let calloop::channel::Event::Msg((name, key, b)) = e {
            // only what was asked for last
            if app.bar_walls.get(&name).is_some_and(|w| w.0 == key) {
                app.bar_walls.insert(name, (key, b.map(Arc::new)));
                app.redraw();
            }
        }
    })?;
    ev.handle().insert_source(behind_rx, move |e, _, app| {
        if let calloop::channel::Event::Msg((who, b)) = e {
            app.arrived(&q, who, b);
        }
    })?;
    let q = qh.clone();
    ev.handle().insert_source(frozen_rx, move |e, _, app| {
        if let calloop::channel::Event::Msg(v) = e { app.show_shots(&q, v); }
    })?;
    // next to MacShell only on request: its own Dock is there already
    let shown = args.windows(2).any(|a| a[0] == "--open" && a[1].starts_with("dock"));
    let widgets = args.windows(2).any(|a| a[0] == "--open" && a[1].starts_with("widgets"));
    if !app.overlay || widgets {
        let (tx, news) = calloop::channel::channel();
        app.desk.start(&app.shared, tx, args.iter().any(|a| a == "widgets-edit"));
        ev.handle().insert_source(news, |e, _, app| {
            if let calloop::channel::Event::Msg((key, p)) = e { app.desk.painted(key, p); }
        })?;
    }
    if !app.overlay || shown || widgets {
        let (tx, news) = calloop::channel::channel();
        app.dock = docks::Docks::start(tx, if app.overlay { 130.0 } else { 0.0 });
        if let Some(d) = &mut app.dock { d.hidden = app.overlay && !shown; }
        ev.handle().insert_source(news, |e, _, app| {
            if let calloop::channel::Event::Msg(n) = e { app.dock_news(n); }
        })?;
    }
    // next to MacShell the alarms are its business, unless they are tried out
    let tried = args.windows(2).any(|a| a[0] == "--open" && a[1].starts_with("clock"));
    app.small.start(!app.overlay || tried, !app.overlay || flag("--save"), &app.m.set);
    let after = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1));
    let own = ["spotlight", "apps", "files", "actions", "clipboard", "emoji", "switcher", "osd", "wallpapers", "screenshot", "dock", "dock-hover", "dock-menu", "dock-trash"];
    if let Some(name) = after("--open").and_then(|n| own.into_iter().find(|o| o == n)) {
        let (q, text) = (qh.clone(), after("--type").cloned().unwrap_or(if name == "files" { "file ".into() } else { String::new() }));
        ev.handle().insert_source(Timer::from_duration(Duration::from_secs(2)), move |_, _, app| {
            match name {
                "switcher" => app.step_switch(&q, 1, false),
                "osd" => app.level(&q, osd::Level::Volume, app.m.volume.0),
                "spotlight" | "files" => app.open_spot(&q, spot::Mode::Home),
                "wallpapers" => app.open_wall(&q),
                "screenshot" => app.screenshot("region"),
                n if n.starts_with("dock") => app.dock_demo(n),
                n => app.call(&q, ("spotlight", n, String::new())),
            }
            if let Some((w, _, _)) = app.wall.as_mut().filter(|_| !text.is_empty()) { w.type_text(&text); }
            if let Some((s, _, _)) = app.spot.as_mut().filter(|_| !text.is_empty()) {
                let o = s.type_text(&text, &app.m);
                app.spot_out(o);
            }
            TimeoutAction::Drop
        })?;
    } else if let Some(name) = after("--open").filter(|n| n.starts_with("widgets")) {
        let _ = name;
    } else if let Some(name) = after("--open").filter(|n| *n == "about" || n.starts_with("clock")) {
        let (q, name) = (qh.clone(), name.clone());
        ev.handle().insert_source(Timer::from_duration(Duration::from_secs(1)), move |_, _, app| {
            if name == "about" { app.about_call(&q, "open"); } else { app.clock_call(&q, "tab", name.strip_prefix("clock-").unwrap_or("")); }
            TimeoutAction::Drop
        })?;
    } else if let Some(name) = after("--open").filter(|n| n.starts_with("settings")) {
        let (q, pane) = (qh.clone(), name.strip_prefix("settings-").unwrap_or("").to_owned());
        ev.handle().insert_source(Timer::from_duration(Duration::from_secs(2)), move |_, _, app| {
            app.open_prefs(&q, &pane);
            TimeoutAction::Drop
        })?;
    } else if let Some(name) = after("--open") {
        let what = match name.as_str() {
            "cc" | "cc-edit" | "cc-wifi" | "cc-bluetooth" => Hit::ControlCenter,
            "notif" => Hit::Bell,
            "volume" => Hit::Volume,
            "keyboard" => Hit::Keyboard,
            "calendar" => Hit::Clock,
            "wifi" => Hit::Wifi,
            "bluetooth" => Hit::Bluetooth,
            "tray" => Hit::Tray(0),
            n => Hit::Menu(["apple", "app", "file", "edit", "view", "window", "help"].into_iter().find(|m| *m == n).ok_or("--open: no such popover")?),
        };
        let q = qh.clone();
        ev.handle().insert_source(Timer::from_duration(Duration::from_secs(2)), move |_, _, app| {
            if !app.bars.is_empty() {
                app.toggle(&q, 0, what.clone());
            }
            TimeoutAction::Drop
        })?;
        if let Some(d) = match name.as_str() { "cc-edit" => Some(cc::Do::Edit), "cc-wifi" => Some(cc::Do::Wifi), "cc-bluetooth" => Some(cc::Do::Bluetooth), _ => None } {
            ev.handle().insert_source(Timer::from_duration(Duration::from_secs(3)), move |_, _, app| {
                app.control(d);
                TimeoutAction::Drop
            })?;
        }
    }
    loop {
        app.flush(&qh);
        app.ask_film();
        app.flush_live(&qh);
        app.flush_pop(&qh);
        app.flush_fading(&qh);
        app.flush_stack(&qh);
        app.flush_spot(&qh);
        app.flush_switch(&qh);
        app.flush_osd(&qh);
        app.flush_wall(&qh);
        app.flush_shots(&qh);
        app.flush_dock(&qh);
        app.flush_desk(&qh);
        app.flush_prefs(&qh);
        app.flush_small(&qh);
        if app.pop.is_none() && app.fading.is_empty() && app.stack.is_none() && app.spot.is_none() && app.switch.is_none() && app.osd.is_none() && app.wall.is_none() {
            if let Some(c) = &app.chip { c.g.forget(); }
        }
        // popups and the volume display leave by themselves, the caret blinks
        let now = Instant::now();
        let blink = app.spot.as_ref().filter(|s| s.1.is_some() && s.0.opening).map(|s| s.0.next(now));
        let wall = app.wall.as_ref().filter(|s| s.1.is_some() && s.0.opening).and_then(|s| s.0.next(now));
        let prefs = app.prefs_next(now);
        let small = app.small.next(now);
        let next = [prefs, small, app.desk.next(), app.toasts.next(), app.osd.as_ref().and_then(|o| o.0.next()), blink, wall, app.dock.as_ref().and_then(|d| d.next()), app.lives.iter().filter_map(|l| l.1.next()).min()].into_iter().flatten().min();
        ev.dispatch(next.map(|t| t.saturating_duration_since(now) + Duration::from_millis(1)), &mut app)?;
        if let Some((_, Some(l), _)) = app.spot.as_mut().filter(|_| blink.is_some_and(|b| Instant::now() >= b)) { l.dirty = true; }
        if let Some((_, Some((l, _)), _)) = app.wall.as_mut().filter(|_| wall.is_some_and(|b| Instant::now() >= b)) { l.dirty = true; }
        if prefs.is_some_and(|t| Instant::now() >= t) { app.prefs_tick(); }
        if small.is_some_and(|t| Instant::now() >= t) { app.small_tick(); }
        if let Some(ssid) = app.join.take() { app.ask_password(&qh, ssid); }
        for c in std::mem::take(&mut app.calls) {
            // a menu that is still closing doesn't belong in the picture
            if c.0 == "screenshot" && (app.pop.is_some() || !app.fading.is_empty()) { app.calls.push(c) } else { app.call(&qh, c) }
        }
    }
}
