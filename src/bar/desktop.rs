//! The widgets on the desktop: one small surface for each, all of them on one large surface while they are being arranged.

use super::cards::{self, Card, Data, Date, Do, Kind, Skin, Spec, Style};
use super::panel::{Curve, Ease, rgba};
use super::panes::File;
use super::*;
use model::Pic;
use sctk::reexports::calloop::channel::Sender;
use serde_json::Value;
use std::collections::HashMap;

/// a picture for a widget: file, width, height, radius
pub type Key = (String, u32, u32, u32);
/// room around a widget for smooth edges; a whole number of pixels at every usual scale
const ROOM: i32 = 5;

/// a widget drawn for the large surface
enum Face { Cpu(Arc<Pixmap>), Gpu(std::rc::Rc<gpu::Tex>) }
struct Item {
    card: Card,
    sheet: Option<Sheet>,
    /// something has been drawn on it
    shown: bool,
    face: Option<Face>,
    /// something on it has changed
    dirty: bool,
    due: Option<Instant>,
}
#[derive(Clone, Copy, PartialEq)]
enum Part { Body, Remove, Choose }
struct Hold { i: usize, part: Part, from: (f32, f32), off: (f32, f32) }
#[derive(Default)]
pub struct Desk {
    tx: Option<Sender<(Key, Option<Pixmap>)>>,
    sky: Option<mpsc::Sender<weather::Ask>>,
    asked: Option<weather::Ask>,
    words: Option<mpsc::Sender<lyrics::Song>>,
    /// the song whose lyrics were asked for
    song: String,
    /// macwidgets/settings.json, and what the Settings window had of it last
    wid: Value,
    file: u32,
    save_at: Option<Instant>,
    chosen: u32,
    items: Vec<Item>,
    /// the list is as the settings have it
    fitted: bool,
    /// name, size, scale of the screen
    screen: (String, (i32, i32), f64),
    skin: Option<Skin>,
    pictures: HashMap<Key, Option<Option<Pic>>>,
    editing: bool,
    /// what the Settings window thought last
    told: bool,
    edit: Option<Sheet>,
    dim: Option<Ease>,
    hold: Option<Hold>,
    lift: Option<Ease>,
    /// the widget let go of last, still shrinking
    last: usize,
    /// of the last pointer entry
    serial: u32,
}

fn load() -> Option<Value> { serde_json::from_slice::<Value>(&std::fs::read(File::Wid.path()).ok()?).ok().filter(Value::is_object) }

impl Desk {
    pub fn start(&mut self, s: &sources::Shared, tx: Sender<(Key, Option<Pixmap>)>, edit: bool) {
        (self.tx, self.sky, self.words) = (Some(tx), Some(weather::start(s)), Some(lyrics::start(s)));
        self.wid = load().unwrap_or(serde_json::json!({}));
        self.editing = edit;
    }
    pub fn sheets(&mut self) -> impl Iterator<Item = &mut Sheet> { self.items.iter_mut().filter_map(|i| i.sheet.as_mut()).chain(self.edit.iter_mut()) }
    pub fn gone(&mut self, l: &LayerSurface) {
        let mine = |s: &Option<Sheet>| s.as_ref().is_some_and(|s| s.layer.wl_surface() == l.wl_surface());
        for i in &mut self.items { if mine(&i.sheet) { i.sheet = None; } }
        if mine(&self.edit) { self.edit = None; }
    }
    /// everything has to be drawn anew: another look, wallpaper, or graphics chip
    pub fn skin(&mut self) { self.skin = None; }
    /// the screen whose wallpaper is needed for the glass
    pub fn glass(&self) -> Option<(String, u32, u32)> {
        self.items.iter().any(|i| i.card.spec.style == Style::Liquid).then(|| (self.screen.0.clone(), self.screen.1.0 as u32, self.screen.1.1 as u32))
    }
    /// the next picture of a wallpaper that is a video
    pub fn next_wall(&mut self, p: &Arc<Pixmap>) {
        let Some(s) = &mut self.skin else { return };
        s.wall = Some(p.clone());
        for i in self.items.iter_mut().filter(|i| i.card.spec.style == Style::Liquid) { i.card.next_wall(); i.dirty = true; }
    }
    pub fn on(&self, screen: &str) -> bool { self.screen.0 == screen }
    /// pictures of the widgets and where they are, for the glass of the panels
    pub fn faces(&self) -> Vec<(std::rc::Rc<gpu::Tex>, [f32; 4])> {
        self.items.iter().filter(|i| i.shown && i.sheet.is_some()).filter_map(|i| {
            let [x, y, w, h] = i.card.spec.at;
            Some((i.card.face()?.clone(), [x - ROOM, y - ROOM, w + 2 * ROOM, h + 2 * ROOM].map(|v| v as f32)))
        }).collect()
    }
    /// the screen may have another size
    pub fn moved(&mut self) { self.fitted = false; }
    pub fn refresh(&mut self) { self.asked = None; }
    pub fn painted(&mut self, k: Key, p: Option<Pixmap>) {
        for i in &mut self.items { if i.card.spec.src == k.0 { i.stale(); } }
        self.pictures.insert(k, Some(p.map(|p| Pic(Arc::new(p)))));
    }
    pub fn next(&self) -> Option<Instant> {
        // what waits for the compositor is woken by it
        let busy = |s: &Option<Sheet>| s.as_ref().is_some_and(|s| s.waiting);
        let (all, big) = (self.edit.is_some(), busy(&self.edit));
        self.items.iter().filter(|i| if all { !big } else { !busy(&i.sheet) }).filter_map(|i| i.due).chain(self.save_at).min()
    }
    fn room(&self) -> (i64, i64) { (self.screen.1.0 as i64, self.screen.1.1 as i64) }
    fn change(&mut self, l: Value) {
        self.wid["widgets"] = l;
        self.fitted = false;
        self.save_at = Some(Instant::now() + Duration::from_millis(400));
    }
    fn picture(&mut self, sp: &Spec) -> Key {
        let px = |v: i32| (v as f64 * self.screen.2).round() as u32;
        let k = (sp.src.clone(), px(sp.at[2]), px(sp.at[3]), (sp.radius() as f64 * self.screen.2 * 64.0) as u32);
        if sp.kind == Kind::Image && !sp.src.is_empty() && !self.pictures.contains_key(&k) {
            self.pictures.insert(k.clone(), None);
            if let Some(tx) = self.tx.clone() {
                let k = k.clone();
                std::thread::spawn(move || {
                    let file = k.0.strip_prefix("file://").unwrap_or(&k.0);
                    let p = std::fs::read(file).ok().and_then(|b| tray::picture_in(b, k.1, k.2, true)).map(|mut p| { cards::rounded(&mut p, k.3 as f32 / 64.0); p });
                    let _ = tx.send((k, p));
                });
            }
        }
        k
    }
    /// widget and part of it under the pointer, the last one drawn first
    fn under(&self, (x, y): (f32, f32), fonts: &text::Fonts) -> Option<(usize, Part)> {
        let inside = |r: [f32; 4]| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3];
        self.items.iter().enumerate().rev().find_map(|(i, it)| {
            let r = it.card.spec.at.map(|v| v as f32);
            if inside([r[0] - 8.0, r[1] - 8.0, 24.0, 24.0]) { return Some((i, Part::Remove)); }
            if it.card.spec.kind == Kind::Image && inside(pill(r, fonts)) { return Some((i, Part::Choose)); }
            inside(r).then_some((i, Part::Body))
        })
    }
}
impl Item {
    fn stale(&mut self) { self.card.stale(); self.dirty = true; }
    fn bare(&mut self) { self.card.bare(); self.dirty = true; }
}
/// "Choose Image…" at the lower edge of a widget
fn pill(r: [f32; 4], f: &text::Fonts) -> [f32; 4] {
    let w = f.line(&lang::tr("Choose Image…"), 12.0, false, 0.0).width.ceil() + 22.0;
    [r[0] + (r[2] - w) / 2.0, r[1] + r[3] - 36.0, w, 26.0]
}
fn shape(name: Option<Part>, down: bool) -> Shape { match name { Some(Part::Body) if down => Shape::Grabbing, Some(Part::Body) => Shape::Grab, _ => Shape::Default } }

impl App {
    pub fn edit_desk(&mut self, on: bool) {
        self.desk.editing = on;
        self.desk.told = on;
        if let Some(p) = &mut self.settings.prefs { p.local.editing = on; p.again(); }
        if let Some(w) = &mut self.settings.win { w.dirty = true; }
    }
    /// after every change of the model
    pub fn desk_changed(&mut self) {
        if self.desk.tx.is_none() { return; }
        if self.m.desk_file != self.desk.file {
            self.desk.file = self.m.desk_file;
            if let Some(v) = load().filter(|_| self.desk.save_at.is_none()) { self.desk.wid = v; self.desk.fitted = false; self.tell_prefs(); }
        }
        let c = &self.m.prefs.chosen;
        if c.2 != self.desk.chosen {
            self.desk.chosen = c.2;
            if let Some((id, src)) = c.1.split_once('\n').filter(|_| c.0 == "desk") {
                let l = widgets::with_picture(&self.desk.wid, id, src);
                self.desk.change(l);
                self.tell_prefs();
            }
        }
        // only what a widget shows
        for i in &mut self.desk.items {
            match i.card.spec.kind {
                Kind::Weather => i.stale(),
                Kind::Player => i.stale(),
                _ => {}
            }
        }
    }
    /// the Settings window shows the same list
    fn tell_prefs(&mut self) {
        if let Some(p) = &mut self.settings.prefs { p.vals.wid = self.desk.wid.clone(); p.again(); }
        if let Some(w) = &mut self.settings.win { w.dirty = true; }
    }
    fn save_desk(&mut self) {
        self.desk.save_at = None;
        if !model::SAVE.load(std::sync::atomic::Ordering::Relaxed) { return; }
        if let Err(e) = prefs::store(&File::Wid.path(), &["widgets"], &self.desk.wid) { eprintln!("macbar-rs: widgets: {e}, not saved"); }
    }
    fn look_desk(&self) -> Skin {
        let k = self.dock.as_ref();
        let own;
        let set = match k { Some(k) => &k.d.set, None => { own = dock::files().0; &own } };
        Skin {
            dark: self.m.set.dark, opacity: set.opacity, blur: set.blur, liquid: set.strength, rim: set.rim, grain: set.grain,
            edge: k.map_or(panel::edge_colour(self.m.set.accent, self.m.set.dark), |k| k.d.edge),
            wall: k.and_then(|k| k.d.walls.get(&self.desk.screen.0)).cloned(),
        }
    }
    /// the widgets as the settings have them now
    fn fit_desk(&mut self) {
        // whoever changed something last is right: what is changed here is passed on at once
        if let Some(p) = &self.settings.prefs {
            if p.vals.wid.is_object() && p.vals.wid != self.desk.wid && self.desk.save_at.is_none() { (self.desk.wid, self.desk.fitted) = (p.vals.wid.clone(), false); }
            if p.local.editing != self.desk.told { (self.desk.told, self.desk.editing) = (p.local.editing, p.local.editing); }
        }
        let Some(b) = self.bars.first() else { return };
        // asking for the size copies all the modes of the screen
        if self.desk.fitted && b.scale == self.desk.screen.2 && b.name == self.desk.screen.0 && b.w as i32 == self.desk.screen.1.0 && self.desk.asked.is_some() && self.desk.skin.as_ref().is_some_and(|s| s.dark == self.m.set.dark) { return; }
        let Some((w, h)) = self.outputs.info(&b.output).and_then(|i| i.logical_size) else { return };
        let screen = (b.name.clone(), (w, h), b.scale);
        self.desk.fitted = true;
        if screen != self.desk.screen {
            self.desk.screen = screen;
            self.desk.items.clear();
            self.desk.edit = None;
            self.desk.skin();
        }
        let ask = weather::Ask::read(&self.desk.wid);
        if self.desk.asked.as_ref() != Some(&ask) {
            if let Some(t) = &self.desk.sky { let _ = t.send(ask.clone()); }
            self.desk.asked = Some(ask);
        }
        if self.desk.skin.is_none() || self.desk.skin.as_ref().is_some_and(|s| s.dark != self.m.set.dark) {
            self.desk.skin = Some(self.look_desk());
            self.desk.items.iter_mut().for_each(Item::bare);
        }
        let want = widgets::shown(&self.desk.wid, self.desk.room());
        if want.len() == self.desk.items.len() && self.desk.items.iter().zip(&want).all(|(i, s)| i.card.spec == *s) { return; }
        let mut old: Vec<Option<Item>> = std::mem::take(&mut self.desk.items).into_iter().map(Some).collect();
        self.desk.items = want.into_iter().map(|s| {
            let was = old.iter_mut().find(|o| o.as_ref().is_some_and(|o| o.card.spec.id == s.id)).and_then(Option::take);
            match was {
                Some(i) if i.card.spec == s => i,
                Some(mut i) => {
                    // a player goes on with what it was doing
                    let deck = std::mem::replace(&mut i.card.deck, cards::Deck::new());
                    i.card = Card::new(s);
                    i.card.deck = deck;
                    i.dirty = true;
                    i
                }
                None => Item { card: Card::new(s), sheet: None, shown: false, face: None, dirty: true, due: None },
            }
        }).collect();
        self.desk.hold = None;
        if self.desk.items.is_empty() { self.desk.pictures.clear(); }
    }
    pub fn flush_desk(&mut self, qh: &QueueHandle<Self>) {
        if self.desk.tx.is_none() { return; }
        let now = Instant::now();
        if self.desk.save_at.is_some_and(|t| now >= t) { self.save_desk(); }
        self.fit_desk();
        // most of the time somebody else was called
        let d = &mut self.desk;
        let calm = d.edit.is_none() && !d.editing && d.items.iter().all(|i| !i.dirty && i.due.is_none_or(|t| t > now) && i.sheet.as_ref().is_some_and(|s| !s.due()) && !i.card.deck.moving(now));
        if calm { return; }
        let Some(out) = self.bars.first().map(|b| b.output.clone()) else { return };
        let scale = self.desk.screen.2;
        // surfaces: the small ones, or the large one while editing and while its shade goes away
        let editing = self.desk.editing;
        if editing && self.desk.edit.is_none() {
            let mut s = self.sheet(qh, Layer::Bottom, "macwidgets", &out, scale);
            let (w, h) = self.desk.screen.1;
            s.pace = true;
            s.place(&self.comp, [0, 0, w, h], [0, 0, w, h]);
            self.desk.edit = Some(s);
            self.desk.dim = Some(Ease::still(0.0));
        }
        if let (Some(d), Some(s)) = (&mut self.desk.dim, &mut self.desk.edit) {
            let to = editing as u8 as f32;
            if d.goal() != to {
                d.go(now, to, 200.0, Curve::Linear);
                let at = s.at;
                s.place(&self.comp, at, if editing { [0, 0, at[2], at[3]] } else { [0; 4] });
                s.dirty = true;
                self.desk.hold = None;
            }
        }
        let small = !editing && self.desk.dim.as_ref().is_none_or(|d| d.done(now));
        if small {
            for i in 0..self.desk.items.len() {
                if self.desk.items[i].sheet.is_none() {
                    let mut s = self.sheet(qh, Layer::Bottom, "macwidgets", &out, scale);
                    s.pace = true;
                    // a new surface takes clicks everywhere
                    if let Ok(r) = Region::new(&self.comp) { s.layer.wl_surface().set_input_region(Some(r.wl_region())); }
                    self.desk.items[i].sheet = Some(s);
                    (self.desk.items[i].dirty, self.desk.items[i].shown) = (true, false);
                }
            }
        }
        let deaf = self.overlay && std::env::var_os("MACBAR_DEAF").is_some();
        let Some(skin) = self.desk.skin.clone() else { return };
        // glass comes with the wallpaper, not a moment before
        if skin.wall.is_none() && self.desk.glass().is_some() && self.dock.as_ref().is_some_and(|k| !k.d.ready) && self.started.elapsed() < Duration::from_secs(5) { return; }
        let player = self.m.player.clone();
        let wanted = self.desk.items.iter().any(|i| i.card.deck.lyrics);
        let key = player.as_ref().map(|p| lyrics::Song::of(p).key()).unwrap_or_default();
        let none = lyrics::State::default();
        let words = if self.m.words.key == key { &self.m.words } else { &none };
        if let (true, Some(p), Some(t)) = (wanted, &player, &self.desk.words) {
            if words.key.is_empty() && self.desk.song != key && !p.title.is_empty() {
                self.desk.song = key.clone();
                let _ = t.send(lyrics::Song::of(p));
            }
        }
        if self.m.words.key != key && !wanted { self.desk.song.clear(); }
        let hidden = self.m.covered.contains(&self.desk.screen.0) || self.m.gaming();
        let keys: Vec<Key> = (0..self.desk.items.len()).map(|i| { let s = self.desk.items[i].card.spec.clone(); self.desk.picture(&s) }).collect();
        let used = |k: &Key| keys.contains(k);
        self.desk.pictures.retain(|k, v| v.is_none() || used(k));
        let chip = self.chip.clone();
        let chip = chip.as_deref().map(|c| (c, &self.dmabuf));
        let desk = &mut self.desk;
        let mut any = false;
        for (n, i) in desk.items.iter_mut().enumerate() {
            let sp = i.card.spec.clone();
            let d = Data { skin: &skin, weather: &self.m.weather, player: player.as_ref(), words, image: desk.pictures.get(&keys[n]).and_then(|p| p.as_ref()), now: Date::now(), hidden };
            if i.due.is_some_and(|t| t <= now) {
                i.due = None;
                match sp.kind {
                    // without a change there is no new picture
                    Kind::Clock => if d.now.sec < 0.1 || hidden { i.stale() } else if i.card.ticked(d.now.sec).is_some() { i.dirty = true },
                    Kind::Calendar | Kind::Player => i.stale(),
                    _ => {}
                }
            }
            if sp.kind == Kind::Player { i.card.deck.follow(&d, &self.fonts, &sp, now); i.dirty |= i.card.deck.moving(now); }
            // when to look again
            if i.due.is_none() || sp.kind == Kind::Player {
                let ms = |v: f32| Some(now + Duration::from_millis(v.max(1.0) as u64));
                i.due = match sp.kind {
                    Kind::Clock => ms(if hidden { 1000.0 - d.now.sec.fract() * 1000.0 + 5.0 } else { 33.0f32.min((60.0 - d.now.sec) * 1000.0 + 1.0) }),
                    Kind::Calendar => ms(30_000.0),
                    Kind::Player => i.card.deck.next(player.as_ref(), words, now).map(|t| if hidden { t.max(now + Duration::from_secs(1)) } else { t }),
                    _ => None,
                };
            }
            if let (Some(s), true) = (&mut i.sheet, small || desk.edit.is_none()) {
                let [x, y, w, h] = sp.at;
                let hit = if sp.kind == Kind::Player && !deaf { [ROOM, ROOM, w, h] } else { [0; 4] };
                s.place(&self.comp, [x - ROOM, y - ROOM, w + 2 * ROOM, h + 2 * ROOM], hit);
                s.dirty |= std::mem::take(&mut i.dirty);
                if s.due() {
                    let to = s.out().pre_translate(x as f32, y as f32);
                    let (card, fonts) = (&mut i.card, &self.fonts);
                    if let (Some(_), true) = (chip, card.ready(to, now)) {
                        let mut more = false;
                        s.paint(chip, &mut self.pool, qh, false, |b| if let gpu::Brush::Gpu(g) = b { more = card.quick(g, &d, fonts, to, now).unwrap_or(true); });
                        s.dirty |= more;
                    } else { s.lay(chip, &mut self.pool, qh, |c| card.draw(c, &d, fonts, to, (x as f32, y as f32), now)); }
                    i.shown = true;
                    s.dirty |= s.waiting && i.card.deck.moving(now);
                    if sp.kind == Kind::Player { i.due = i.card.deck.next(player.as_ref(), words, now); }
                }
            } else if desk.edit.as_ref().is_some_and(|s| s.ready && !s.waiting) && (i.dirty || i.face.is_none() || desk.hold.as_ref().is_some_and(|h| h.i == n)) {
                // moved around, it shows what it passes
                let off = desk.hold.as_ref().filter(|h| h.i == n).map_or((0.0, 0.0), |h| h.off);
                if off != (0.0, 0.0) { i.card.bare(); }
                let k = scale as f32;
                let size = |v: i32| ((v + 2 * ROOM) as f32 * k).round() as u32;
                let Some(mut c) = Canvas::new(size(sp.at[2]), size(sp.at[3]), chip.map(|c| c.0.g.clone())) else { continue };
                let t = Transform::from_scale(k, k).pre_translate(ROOM as f32, ROOM as f32);
                let more = i.card.draw(&mut c, &d, &self.fonts, t, (sp.at[0] as f32 + off.0, sp.at[1] as f32 + off.1), now);
                i.face = if c.on_chip() { c.texture().map(Face::Gpu) } else { c.finish().map(|p| Face::Cpu(Arc::new(p))) };
                i.dirty = more;
                any = true;
            }
        }
        // the large one goes when all the small ones are there, and the other way round
        if small && desk.edit.is_some() && desk.items.iter().all(|i| i.sheet.as_ref().is_some() && i.shown) {
            (desk.edit, desk.dim) = (None, None);
            desk.items.iter_mut().for_each(|i| i.face = None);
            unsafe { libc::malloc_trim(0) };
        }
        let Some(s) = &mut desk.edit else { return };
        let dim = desk.dim.as_ref().map_or(1.0, |d| d.at(now));
        let moving = desk.dim.as_ref().is_some_and(|d| !d.done(now)) || desk.lift.as_ref().is_some_and(|l| !l.done(now));
        s.dirty |= any || moving;
        if !s.due() || small { return; }
        let to = s.out();
        let k = scale as f32;
        let (free, cell) = widgets::free(&desk.wid, (desk.screen.1.0 as i64, desk.screen.1.1 as i64));
        let (w, h) = (desk.screen.1.0 as f32, desk.screen.1.1 as f32);
        // the one in the hand on top
        let top = desk.hold.as_ref().map_or(desk.last, |h| h.i);
        let mut order: Vec<usize> = (0..desk.items.len()).filter(|i| *i != top).collect();
        if top < desk.items.len() { order.push(top); }
        let label = editing.then(|| {
            let l = self.fonts.line(&lang::tr("Choose Image…"), 12.0, false, 0.0);
            let mut p = Pixmap::new((l.width * k).ceil() as u32 + 2, (l.height * k).ceil() as u32 + 2)?;
            self.fonts.draw(&mut p, &l, 0.0, l.ascent, rgba(0.227, 0.227, 0.235, 1.0), Transform::from_scale(k, k));
            Some((Arc::new(p), l.height))
        }).flatten();
        let (items, hold, lift, fonts) = (&desk.items, &desk.hold, desk.lift.as_ref().map_or(0.0, |l| l.at(now)), &self.fonts);
        s.paint(chip, &mut self.pool, qh, moving, |b| {
            b.fill(0.0, 0.0, w, h, 0.0, rgba(0.0, 0.0, 0.0, 0.16 * dim), to);
            if editing { for (x, y) in &free {
                let (x, y, c) = (*x as f32, *y as f32, cell as f32);
                b.fill(x, y, c, c, 28.0, rgba(1.0, 1.0, 1.0, 0.018), to);
                b.border(x, y, c, c, 28.0, 1.0, rgba(1.0, 1.0, 1.0, 0.10), to);
            } }
            for n in order {
                let (i, held) = (&items[n], hold.as_ref().filter(|h| h.i == n));
                let sp = &i.card.spec;
                let off = held.map_or((0.0, 0.0), |h| h.off);
                let r = [sp.at[0] as f32 + off.0, sp.at[1] as f32 + off.1, sp.at[2] as f32, sp.at[3] as f32];
                let z = 1.0 + if n == top { 0.03 * lift } else { 0.0 };
                // its own coordinates, grown around its middle
                let t = to.pre_translate(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0).pre_scale(z, z).pre_translate(-r[2] / 2.0, -r[3] / 2.0);
                let m = ROOM as f32 * k * z;
                match &i.face {
                    Some(Face::Gpu(p)) => if let gpu::Brush::Gpu(g) = b { g.picture(p, [t.tx - m, t.ty - m, p.w as f32 * z, p.h as f32 * z], 1.0); },
                    Some(Face::Cpu(p)) => b.scaled(p, z, (t.tx - m, t.ty - m), 1.0),
                    None => {}
                }
                if !editing { continue; }
                let own = [0.0, 0.0, r[2], r[3]];
                b.border(0.0, 0.0, r[2], r[3], sp.radius(), 2.0, rgba(1.0, 1.0, 1.0, 0.55), t);
                let face = |p: Part| if held.is_some_and(|h| h.part == p) { rgba(0.847, 0.847, 0.863, 1.0) } else { rgba(0.949, 0.949, 0.961, 1.0) };
                if let (Kind::Image, Some((l, lh))) = (sp.kind, &label) {
                    let q = pill(own, fonts);
                    b.fill(q[0], q[1], q[2], q[3], 13.0, face(Part::Choose), t);
                    b.border(q[0], q[1], q[2], q[3], 13.0, 1.0, rgba(0.0, 0.0, 0.0, 0.18), t);
                    b.scaled(l, z, (t.tx + (q[0] + 11.0) * t.sx, t.ty + (q[1] + (26.0 - lh.ceil()) / 2.0) * t.sy), 1.0);
                }
                b.fill(-8.0, -8.0, 24.0, 24.0, 12.0, face(Part::Remove), t);
                b.border(-8.0, -8.0, 24.0, 24.0, 12.0, 1.0, rgba(0.0, 0.0, 0.0, 0.18), t);
                b.fill(-1.0, 3.0, 10.0, 2.0, 1.0, rgba(0.227, 0.227, 0.235, 1.0), t);
            }
        });
        // now the small ones aren't needed
        if !s.dirty || moving { desk.items.iter_mut().for_each(|i| i.sheet = None); }
    }
    /// true = the event belonged to a widget
    pub fn desk_pointer(&mut self, e: &PointerEvent) -> bool {
        let now = Instant::now();
        if self.desk.edit.as_ref().is_some_and(|s| *s.layer.wl_surface() == e.surface) {
            self.arrange(e, now);
            return true;
        }
        let Some(n) = self.desk.items.iter().position(|i| i.sheet.as_ref().is_some_and(|s| *s.layer.wl_surface() == e.surface)) else { return false };
        let (x, y) = (e.position.0 as f32 - ROOM as f32, e.position.1 as f32 - ROOM as f32);
        let Some(skin) = self.desk.skin.clone() else { return true };
        let player = self.m.player.clone();
        let none = lyrics::State::default();
        let words = if player.as_ref().is_some_and(|p| lyrics::Song::of(p).key() == self.m.words.key) { &self.m.words } else { &none };
        let d = Data { skin: &skin, weather: &self.m.weather, player: player.as_ref(), words, image: None, now: Date::now(), hidden: false };
        let i = &mut self.desk.items[n];
        let (sp, k) = (i.card.spec.clone(), &mut i.card.deck);
        let mut new = true;
        let out = match &e.kind {
            PointerEventKind::Enter { serial } => {
                new = k.motion(&sp, d.player, x, y, now);
                if let Some(c) = &self.cursor { c.set_shape(*serial, if k.hand(&sp, &d, x, y) { Shape::Pointer } else { Shape::Default }); }
                self.desk.serial = *serial;
                None
            }
            PointerEventKind::Motion { .. } => {
                new = k.motion(&sp, d.player, x, y, now);
                if let Some(c) = &self.cursor { c.set_shape(self.desk.serial, if k.hand(&sp, &d, x, y) { Shape::Pointer } else { Shape::Default }); }
                None
            }
            PointerEventKind::Leave { .. } => { new = k.leave(now); None }
            PointerEventKind::Press { button: 0x110, .. } => { k.press(&sp, &d, x, y, now); None }
            PointerEventKind::Release { button: 0x110, .. } => k.release(&sp, &d, &self.fonts, x, y, now),
            PointerEventKind::Axis { vertical: v, .. } => { new = k.wheel(if v.value120 != 0 { v.value120 as f32 / 2.0 } else { v.absolute as f32 }); None }
            _ => return true,
        };
        if new { i.stale(); }
        let (Some(o), Some(p)) = (out, player) else { return true };
        match o {
            Do::Play => control::media(p.dest, "PlayPause"),
            Do::Next => control::media(p.dest, "Next"),
            Do::Previous => control::media(p.dest, "Previous"),
            Do::Shuffle => control::media_set(p.dest, "Shuffle", (!p.shuffle.unwrap_or(false)).into()),
            Do::Loop => control::media_set(p.dest, "LoopStatus", match p.repeat { Some(0) => "Playlist", Some(2) => "Track", _ => "None" }.into()),
            Do::Seek(t) => control::seek(&p, t as f64),
            Do::Lyrics(_) => {}
        }
        true
    }
    fn arrange(&mut self, e: &PointerEvent, now: Instant) {
        if !self.desk.editing { return; }
        let at = (e.position.0 as f32, e.position.1 as f32);
        let (w, h) = (self.desk.screen.1.0 as f32, self.desk.screen.1.1 as f32);
        let on = self.desk.under(at, &self.fonts);
        let cursor = |s: &App, serial: u32, down: bool| if let Some(c) = &s.cursor { c.set_shape(serial, shape(on.map(|o| o.1), down)); };
        match &e.kind {
            PointerEventKind::Enter { serial } => { self.desk.serial = *serial; cursor(self, *serial, false); }
            PointerEventKind::Motion { .. } => {
                let serial = self.desk.serial;
                let d = &mut self.desk;
                let Some(o) = &mut d.hold else { return cursor(self, serial, false) };
                if o.part != Part::Body { return; }
                let r = d.items[o.i].card.spec.at.map(|v| v as f32);
                o.off = ((r[0] + at.0 - o.from.0).min(w - r[2]).max(0.0) - r[0], (r[1] + at.1 - o.from.1).min(h - r[3]).max(0.0) - r[1]);
            }
            PointerEventKind::Press { button: 0x110, .. } => {
                let Some((i, part)) = on else { return };
                self.desk.hold = Some(Hold { i, part, from: at, off: (0.0, 0.0) });
                if part == Part::Body {
                    self.desk.lift.get_or_insert(Ease::still(0.0)).go(now, 1.0, 120.0, Curve::OutCubic);
                    self.desk.last = i;
                    cursor(self, self.desk.serial, true);
                }
            }
            PointerEventKind::Release { button: 0x110, .. } => {
                let Some(o) = self.desk.hold.take() else { return };
                if let Some(l) = &mut self.desk.lift { l.go(now, 0.0, 120.0, Curve::OutCubic); }
                let sp = self.desk.items[o.i].card.spec.clone();
                // the glass belongs to another place again
                self.desk.items[o.i].bare();
                match o.part {
                    Part::Body => {
                        let to = ((sp.at[0] as f32 + o.off.0).round() as i64, (sp.at[1] as f32 + o.off.1).round() as i64);
                        if o.off != (0.0, 0.0) { if let Some(l) = widgets::moved(&self.desk.wid, self.desk.room(), &sp.id, to) { self.desk.change(l); } }
                        cursor(self, self.desk.serial, false);
                    }
                    Part::Remove => if on == Some((o.i, Part::Remove)) { let l = widgets::without(&self.desk.wid, &sp.id); self.desk.change(l); },
                    Part::Choose => if on == Some((o.i, Part::Choose)) && !self.overlay { panes::repaint(&self.shared, sp.id.clone()); },
                }
                self.tell_prefs();
            }
            _ => return,
        }
        if let Some(s) = &mut self.desk.edit { s.dirty = true; }
    }
}
