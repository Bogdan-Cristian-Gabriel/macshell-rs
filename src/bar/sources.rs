//! Threads that keep the Model current. Hyprland and audio are event driven; the rest is a cheap poll.

use super::model::{AppAudio, Device, Model, Settings, Sound, Workspace, config_dir};
use libpulse_binding as pulse;
use macshelld::{bus, sys, tone};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Shared {
    model: Arc<Mutex<Model>>,
    wake: smithay_client_toolkit::reexports::calloop::channel::Sender<()>,
}
impl Shared {
    pub fn new(wake: smithay_client_toolkit::reexports::calloop::channel::Sender<()>) -> Shared {
        Shared { model: Arc::new(Mutex::new(Model::new())), wake }
    }
    pub fn get(&self) -> Model {
        self.model.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// apply a change; the bar is only woken when something visible differs
    pub fn update(&self, f: impl FnOnce(&mut Model)) {
        let mut m = self.model.lock().unwrap_or_else(|e| e.into_inner());
        let old = m.clone();
        f(&mut m);
        if *m != old {
            let _ = self.wake.send(());
        }
    }
}

pub enum Audio {
    /// relative change of the output volume
    Step(f32),
    Out(f32),
    /// like Out, but what is muted stays muted
    Level(f32),
    OutMute(bool),
    Mic(f32),
    MicMute(bool),
    App(Vec<u32>, f32),
    DefaultSink(String),
    DefaultSource(String),
}

pub fn json(what: &str) -> Option<Value> {
    serde_json::from_str(&sys::hypr(what)?).ok()
}

// ── Hyprland ──

/// desktop entry names by id and by StartupWMClass, lower case
fn app_names() -> HashMap<String, String> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut dirs = vec![std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or(home.join(".local/share"))];
    let sys_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or("/usr/local/share:/usr/share".into());
    dirs.extend(sys_dirs.split(':').map(PathBuf::from));
    let (mut ids, mut classes) = (HashMap::new(), HashMap::new());
    for d in dirs {
        for e in std::fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "desktop") {
                continue;
            }
            let Ok(t) = std::fs::read(&p) else { continue };
            let t = String::from_utf8_lossy(&t);
            let main = t.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('['));
            let (mut name, mut class) = (None, None);
            for l in main {
                match l.split_once('=') {
                    Some((k, v)) if k.trim() == "Name" => name = Some(v.trim().to_owned()),
                    Some((k, v)) if k.trim() == "StartupWMClass" => class = Some(v.trim().to_lowercase()),
                    _ => {}
                }
            }
            let (Some(name), Some(id)) = (name, p.file_stem()) else { continue };
            // the first directory wins, as in XDG
            ids.entry(id.to_string_lossy().to_lowercase()).or_insert(name.clone());
            if let Some(c) = class {
                classes.entry(c).or_insert(name);
            }
        }
    }
    classes.extend(ids);
    classes
}

fn hyprland(s: &Shared, tone: &mpsc::Sender<()>) -> Option<()> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("hypr").join(std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?);
    let events = BufReader::new(UnixStream::connect(dir.join(".socket2.sock")).ok()?);
    let mut names = app_names();
    let game = || {
        let g = json("activewindow").is_some_and(|w| super::control::is_game(&w));
        s.update(|m| m.game = g);
    };
    game();
    let mut set_app = |class: &str, title: &str| {
        let key = class.to_lowercase();
        if !key.is_empty() && !names.contains_key(&key) {
            names = app_names(); // installed since
        }
        let n = if key.is_empty() { super::lang::tr("Desktop") } else if key == "org.quickshell" { match title { "Clock" | "App Store" => super::lang::tr(title), "macshell Settings" => super::lang::tr("System Settings"), _ => "MacShell".into() } } else { names.get(&key).cloned().unwrap_or(class.to_owned()) };
        s.update(|m| m.app = n);
    };
    let spaces = || {
        let (Some(w), Some(mon)) = (serde_json::from_str::<Value>(&sys::hypr("workspaces")?).ok(), json("monitors")) else { return None };
        s.update(|m| {
            m.workspaces = w.as_array().into_iter().flatten().filter_map(|w| Some(Workspace { id: w["id"].as_i64()?, windows: w["windows"].as_i64()? > 0 })).collect();
            m.active = mon.as_array().into_iter().flatten().filter_map(|m| Some((m["name"].as_str()?.to_owned(), m["activeWorkspace"]["id"].as_i64()?))).collect();
        });
        Some(())
    };
    let first = json("activewindow").unwrap_or_default();
    set_app(first["class"].as_str().unwrap_or(""), first["title"].as_str().unwrap_or(""));
    spaces();
    keyboard(s);
    for line in events.split(b'\n') {
        let line = line.ok()?;
        let line = String::from_utf8_lossy(&line);
        let Some((ev, data)) = line.split_once(">>") else { continue };
        if matches!(ev, "fullscreen" | "activewindowv2" | "closewindow" | "workspacev2") {
            game();
        }
        match ev {
            "activewindow" => { let (c, t) = data.split_once(',').unwrap_or((data, "")); set_app(c, t) }
            "workspacev2" | "focusedmonv2" | "createworkspacev2" | "destroyworkspacev2" | "moveworkspacev2" | "renameworkspace" | "openwindow"
            | "closewindow" | "movewindowv2" | "monitoraddedv2" | "monitorremovedv2" => {
                spaces();
                let _ = tone.send(());
            }
            "activelayout" | "configreloaded" => keyboard(s),
            "fullscreen" | "changefloatingmode" => drop(tone.send(())),
            _ => {}
        }
    }
    None
}

/// layout code → name, from the XKB rules
fn layout_names() -> &'static HashMap<String, String> {
    static N: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    N.get_or_init(|| {
        let t = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.lst").unwrap_or_default();
        t.lines().skip_while(|l| l.trim() != "! layout").skip(1).take_while(|l| !l.starts_with('!')).filter_map(|l| {
            let (c, n) = l.trim().split_once(char::is_whitespace)?;
            Some((c.to_owned(), n.trim().to_owned()))
        }).collect()
    })
}

/// command that starts a new window of the application with this window class
pub fn launch(class: &str) -> Option<String> {
    let want = class.to_lowercase();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut found = None;
    for d in [home.join(".local/share"), "/usr/local/share".into(), "/usr/share".into(), "/var/lib/flatpak/exports/share".into()] {
        for e in std::fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
            let p = e.path();
            let Some(id) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".desktop")) else { continue };
            let by_id = id.to_lowercase() == want;
            let by_class = || std::fs::read_to_string(&p).is_ok_and(|t| t.lines().any(|l| l.strip_prefix("StartupWMClass=").is_some_and(|c| c.trim().to_lowercase() == want)));
            if by_id || (found.is_none() && by_class()) {
                found = Some(id.to_owned());
                if by_id { return found.map(|i| format!("gtk-launch '{i}'")); }
            }
        }
    }
    found.map(|i| format!("gtk-launch '{i}'"))
}

pub fn keyboard(s: &Shared) {
    let Some(d) = json("devices") else { return };
    let Some(ks) = d["keyboards"].as_array() else { return };
    let codes = |k: &Value| -> Vec<String> { k["layout"].as_str().unwrap_or("").split(',').map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect() };
    let Some(mut k) = ks.iter().find(|k| k["main"] == true).or(ks.first()) else { return };
    let mut list = codes(k);
    if list.len() <= 1 {
        for o in ks {
            let c = codes(o);
            if c.len() > list.len() {
                (list, k) = (c, o);
            }
        }
    }
    let names = layout_names();
    let i = k["active_layout_index"].as_u64().unwrap_or(0) as usize;
    s.update(|m| {
        m.layouts = list.len();
        m.layout_list = list.iter().map(|c| (c.clone(), names.get(c).cloned().unwrap_or(c.to_uppercase()))).collect();
        m.layout_index = i;
        m.layout = list.get(i).map(|c| c.chars().take(2).collect::<String>().to_uppercase()).unwrap_or("??".into());
    });
}

// ── audio (PipeWire through its PulseAudio interface) ──

fn audio(s: &Shared, rx: &mpsc::Receiver<Audio>) -> Option<()> {
    use pulse::callbacks::ListResult::Item;
    use pulse::context::{Context, FlagSet, State, subscribe::InterestMaskSet as I};
    use pulse::mainloop::standard::Mainloop;
    use pulse::volume::{ChannelVolumes, Volume};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let mut ml = Mainloop::new()?;
    let mut cx = Context::new(&ml, "macbar-rs")?;
    cx.connect(None, FlagSet::NOAUTOSPAWN, None).ok()?;
    let step = |ml: &mut Mainloop, us: u64| -> Option<()> {
        ml.prepare(Some(pulse::time::MicroSeconds(us))).ok()?;
        ml.poll().ok()?;
        ml.dispatch().ok()?;
        Some(())
    };
    while cx.get_state() != State::Ready {
        step(&mut ml, 200_000)?;
        if matches!(cx.get_state(), State::Failed | State::Terminated) {
            return None;
        }
    }
    let dirty = Rc::new(Cell::new(true));
    let d = dirty.clone();
    cx.set_subscribe_callback(Some(Box::new(move |_, _, _| d.set(true))));
    cx.subscribe(I::SINK | I::SOURCE | I::SERVER | I::SINK_INPUT | I::SOURCE_OUTPUT, |_| {});

    /// one round of answers; they arrive in the order of the questions
    #[derive(Default)]
    struct Round {
        sound: Sound,
        volume: (f32, bool),
        /// sources that are monitors of a sink
        monitors: Vec<u32>,
        mic_used: bool,
    }
    let level = |v: &ChannelVolumes| v.avg().0 as f32 / Volume::NORMAL.0 as f32;
    // channel volumes of the default devices, to keep their balance
    let vols: Rc<RefCell<(ChannelVolumes, ChannelVolumes)>> = Default::default();
    let mut busy = Instant::now();
    loop {
        if !matches!(cx.get_state(), State::Ready) {
            return None;
        }
        if dirty.replace(false) {
            let ask = cx.introspect();
            let r: Rc<RefCell<Round>> = Default::default();
            let c = r.clone();
            ask.get_server_info(move |i| {
                let mut r = c.borrow_mut();
                r.sound.sink = i.default_sink_name.as_deref().unwrap_or("").into();
                r.sound.source = i.default_source_name.as_deref().unwrap_or("").into();
            });
            let (c, v) = (r.clone(), vols.clone());
            ask.get_sink_info_list(move |i| {
                let Item(i) = i else { return };
                let mut r = c.borrow_mut();
                let (name, desc) = (i.name.as_deref().unwrap_or(""), i.description.as_deref().unwrap_or(""));
                if name == r.sound.sink {
                    r.volume = (level(&i.volume), i.mute);
                    v.borrow_mut().0 = i.volume;
                }
                let kind = output_kind(&i.proplist.get_str("device.form_factor").unwrap_or_default(), &format!("{desc} {name}"));
                r.sound.outputs.push(Device { name: name.into(), desc: desc.into(), kind });
            });
            let (c, v) = (r.clone(), vols.clone());
            ask.get_source_info_list(move |i| {
                let Item(i) = i else { return };
                let mut r = c.borrow_mut();
                if i.monitor_of_sink.is_some() {
                    return r.monitors.push(i.index);
                }
                let name = i.name.as_deref().unwrap_or("");
                if name == r.sound.source {
                    r.sound.mic = (level(&i.volume), i.mute);
                    v.borrow_mut().1 = i.volume;
                }
                r.sound.inputs.push(Device { name: name.into(), desc: i.description.as_deref().unwrap_or("").into(), kind: "mic" });
            });
            let c = r.clone();
            ask.get_sink_input_info_list(move |i| {
                let Item(i) = i else { return };
                let p = |k: &str| i.proplist.get_str(k).filter(|v| !v.is_empty());
                let name = p("application.name").or_else(|| p("node.description")).or_else(|| p("application.process.binary")).or_else(|| p("node.name")).unwrap_or("App".into());
                if name.eq_ignore_ascii_case("peak detect") {
                    return;
                }
                let key = p("application.id").or_else(|| p("application.process.binary")).unwrap_or(name.clone()).to_lowercase();
                let v = level(&i.volume).clamp(0.0, 1.0);
                let apps = &mut c.borrow_mut().sound.apps;
                match apps.iter_mut().find(|a| a.key == key) {
                    Some(a) => {
                        // running mean over the app's streams
                        let n = a.streams.len() as f32;
                        a.volume = (a.volume * n + v) / (n + 1.0);
                        a.streams.push(i.index);
                    }
                    None => apps.push(AppAudio { key, name, volume: v, streams: vec![i.index] }),
                }
            });
            let (c, s) = (r.clone(), s.clone());
            ask.get_source_output_info_list(move |i| {
                let mut r = c.borrow_mut();
                if let Item(o) = i {
                    let p = |k: &str| o.proplist.get_str(k).unwrap_or_default();
                    // an app recording from a real source; monitors of a sink and level meters don't count
                    r.mic_used |= !o.corked && !r.monitors.contains(&o.source) && !p("media.name").eq_ignore_ascii_case("peak detect") && !p("application.id").contains("pavucontrol");
                    return;
                }
                let mut r = std::mem::take(&mut *r);
                for l in [&mut r.sound.outputs, &mut r.sound.inputs] {
                    l.sort_by_key(|d| d.desc.to_lowercase());
                }
                r.sound.apps.sort_by_key(|a| a.name.to_lowercase());
                s.update(|m| (m.volume, m.sound, m.mic_used) = (r.volume, r.sound, r.mic_used));
            });
        }
        while let Ok(cmd) = rx.try_recv() {
            busy = Instant::now();
            let snd = s.get().sound;
            let names = (snd.sink, snd.source);
            let mut ask = cx.introspect();
            let mut v = vols.borrow_mut();
            let to = |v: &mut ChannelVolumes, x: f32| {
                let n = Volume((x.clamp(0.0, 1.0) * Volume::NORMAL.0 as f32).round() as u32);
                if v.len() == 0 { v.set(2, n); } else { v.scale(n); }
                *v
            };
            match cmd {
                Audio::Step(_) | Audio::Out(_) => {
                    let x = match cmd { Audio::Step(d) => level(&v.0) + d, Audio::Out(x) => x, _ => 0.0 };
                    ask.set_sink_mute_by_name(&names.0, false, None);
                    ask.set_sink_volume_by_name(&names.0, &to(&mut v.0, x), None);
                }
                Audio::Level(x) => drop(ask.set_sink_volume_by_name(&names.0, &to(&mut v.0, x), None)),
                Audio::Mic(x) => {
                    ask.set_source_mute_by_name(&names.1, false, None);
                    ask.set_source_volume_by_name(&names.1, &to(&mut v.1, x), None);
                }
                Audio::OutMute(m) => drop(ask.set_sink_mute_by_name(&names.0, m, None)),
                Audio::MicMute(m) => drop(ask.set_source_mute_by_name(&names.1, m, None)),
                Audio::App(ids, x) => {
                    for i in ids {
                        ask.set_sink_input_mute(i, false, None);
                        ask.set_sink_input_volume(i, &to(&mut ChannelVolumes::default(), x), None);
                    }
                }
                Audio::DefaultSink(n) => drop(cx.set_default_sink(&n, |_| {})),
                Audio::DefaultSource(n) => drop(cx.set_default_source(&n, |_| {})),
            }
        }
        // commands are picked up between polls: quickly while a slider is in use
        step(&mut ml, if busy.elapsed() < Duration::from_secs(5) { 8_000 } else { 60_000 })?;
    }
}

fn output_kind(form: &str, text: &str) -> &'static str {
    let (f, t) = (form.to_lowercase(), text.to_lowercase());
    let any = |w: &[&str]| w.iter().any(|w| t.contains(w));
    if f == "headphone" || f == "headset" || any(&["headphone", "headset", "airpods", "buds", "bluez"]) {
        "headphones"
    } else if f == "hdmi" || f == "tv" || f == "monitor" || any(&["hdmi", "displayport", "display port"]) {
        "monitor"
    } else {
        "speaker"
    }
}

// ── start everything ──

pub fn start(s: &Shared) -> mpsc::Sender<Audio> {
    let (tone_tx, tone_rx) = mpsc::channel();
    let c = s.clone();
    thread::spawn(move || loop {
        hyprland(&c, &tone_tx);
        thread::sleep(Duration::from_secs(1));
    });
    let c = s.clone();
    thread::spawn(move || loop {
        super::net::wifi_state(&c);
        super::net::bt_state(&c);
        let bat = bus::battery();
        c.update(|m| m.battery = bat);
        thread::sleep(Duration::from_secs(5));
    });
    let c = s.clone();
    thread::spawn(move || {
        let file = config_dir().join("macbar/settings.json");
        let (mut stamp, mut desk, mut clock) = (None, None, false);
        let wid = config_dir().join("macwidgets/settings.json");
        loop {
            let now = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
            if now != stamp {
                stamp = now;
                let n = Settings::load();
                c.update(|m| m.set = n);
            }
            measure(&c);
            // the widgets' settings; something on them moves all the time
            let now = std::fs::metadata(&wid).and_then(|m| m.modified()).ok();
            if now != desk {
                desk = now;
                clock = std::fs::read(&wid).is_ok_and(|b| [&b"clock"[..], b"player"].iter().any(|k| b.windows(k.len()).any(|w| w == *k)));
                c.update(|m| m.desk_file += 1);
            }
            super::wall::pause_hidden(&c, &c.get().set, clock);
            // right after a window change settles, else every 1.2 s
            let end = Instant::now() + Duration::from_millis(1200);
            if tone_rx.recv_timeout(end - Instant::now()).is_ok() {
                thread::sleep(Duration::from_millis(350));
                while tone_rx.try_recv().is_ok() {}
            }
        }
    });
    let (tx, rx) = mpsc::channel();
    let c = s.clone();
    thread::spawn(move || loop {
        audio(&c, &rx);
        thread::sleep(Duration::from_secs(2));
    });
    let c = s.clone();
    thread::spawn(move || super::tray::run(&c));
    let c = s.clone();
    thread::spawn(move || super::control::players(&c));
    thread::spawn(accent); // ready before the first popover
    tx
}

/// name of the monitor with the focus
pub fn focused_output() -> Option<String> {
    json("monitors")?.as_array()?.iter().find(|m| m["focused"] == true)?["name"].as_str().map(String::from)
}

/// what is behind the bar strip of the first screen → dark or light text
fn measure(s: &Shared) {
    let m = s.get();
    if !m.set.auto_contrast {
        return s.update(|m| m.tone = 0);
    }
    let Some(mon) = json("monitors").and_then(|v| v.as_array()?.first().cloned()) else { return };
    let f = |k: &str| mon[k].as_f64().unwrap_or(0.0);
    let k = f("scale").max(0.1);
    let (w, h) = (f("width") / k, f("height") / k);
    let (bar, _) = m.set.metrics(w, h);
    let args = ["0.25".to_owned(), format!("{}", f("x")), format!("{}", f("y")), format!("{}", w.round()), bar.to_string()];
    let Some(t) = tone::tone(&args) else { return };
    let v: Vec<f64> = t.split(' ').filter_map(|x| x.parse().ok()).collect();
    if let [v, sd] = v[..] {
        s.update(|m| m.tone = pick_tone(m.tone, v, sd, m.set.dark));
    }
}

/// what a popover needs to know about the screen behind it
pub struct Behind {
    pub shot: Option<super::glass::Backdrop>,
    /// brightness and spread, 0..1
    pub tone: (f64, f64),
    /// most common wallpaper colour
    pub accent: [f32; 3],
}

/// the picture behind a popover as it was taken; `shown`: left, top, right and bottom of what covers it now
#[derive(Clone)]
pub struct Clean { x: i32, y: i32, w: usize, h: usize, px: std::sync::Arc<Vec<[f32; 3]>>, pub shown: [f32; 4] }
impl Behind {
    pub fn clean(&self) -> Option<Clean> {
        self.shot.as_ref().map(|s| Clean { x: s.x as i32, y: s.y as i32, w: s.w, h: s.h, px: std::sync::Arc::new(s.px.clone()), shown: [0.0; 4] })
    }
    /// popovers that were still on the screen don't belong in the picture
    pub fn uncover(&mut self, old: &[Clean]) {
        let Some(s) = self.shot.as_mut().filter(|_| !old.is_empty()) else { return };
        for o in old {
            let (l, t) = ((o.shown[0].floor() as i32).max(o.x).max(s.x as i32), (o.shown[1].floor() as i32).max(o.y).max(s.y as i32));
            let (r, b) = ((o.shown[2].ceil() as i32).min(o.x + o.w as i32).min(s.x as i32 + s.w as i32), (o.shown[3].ceil() as i32).min(o.y + o.h as i32).min(s.y as i32 + s.h as i32));
            if r <= l { continue; }
            for y in t..b {
                let (to, from) = ((y - s.y as i32) as usize * s.w + (l - s.x as i32) as usize, (y - o.y) as usize * o.w + (l - o.x) as usize);
                let n = (r - l) as usize;
                s.px[to..to + n].copy_from_slice(&o.px[from..from + n]);
            }
        }
        let (mut a, mut q) = (0.0f64, 0.0f64);
        for v in &s.px { let l = (0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2]) as f64; (a, q) = (a + l, q + l * l); }
        let n = s.px.len().max(1) as f64;
        self.tone = (a / n, (q / n - (a / n).powi(2)).max(0.0).sqrt());
    }
}

/// picture of a screen rectangle (global logical coordinates), 1 px per logical px; parts outside the screen stay black
pub fn look_behind(rect: [i32; 4], screen: [i32; 4]) -> Behind {
    let accent = accent().unwrap_or([0.541, 0.604, 0.710]);
    let [x, y, w, h] = rect;
    let (x0, y0) = (x.max(screen[0]), y.max(screen[1]));
    let (x1, y1) = ((x + w).min(screen[0] + screen[2]), (y + h).min(screen[1] + screen[3]));
    let mut b = Behind { shot: None, tone: (0.0, 0.0), accent };
    if x1 <= x0 || y1 <= y0 {
        return b;
    }
    let Some(ppm) = sys::run("grim", &["-t", "ppm", "-s", "1", "-g", &format!("{x0},{y0} {}x{}", x1 - x0, y1 - y0), "-"]) else { return b };
    let Some((iw, ih, px)) = tone::ppm_rgb(&ppm) else { return b };
    let mut shot = super::glass::Backdrop { x: (x - screen[0]) as f32, y: (y - screen[1]) as f32, w: w as usize, h: h as usize, px: vec![[0.0; 3]; (w * h) as usize], k: 1.0, id: super::glass::fresh(), todo: None, ready: Default::default() };
    let (dx, dy) = ((x0 - x) as usize, (y0 - y) as usize);
    let (mut s, mut q, mut n) = (0.0f64, 0.0f64, 0.0f64);
    for r in 0..ih.min(h as usize - dy) {
        for c in 0..iw.min(w as usize - dx) {
            let p = &px[(r * iw + c) * 3..][..3];
            let v = [p[0], p[1], p[2]].map(|v| v as f32 / 255.0);
            shot.px[(r + dy) * w as usize + c + dx] = v;
            let l = (0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2]) as f64;
            (s, q, n) = (s + l, q + l * l, n + 1.0);
        }
    }
    b.tone = (s / n, (q / n - (s / n).powi(2)).max(0.0).sqrt());
    b.shot = Some(shot);
    b
}

/// the most common of 8 colours in the wallpaper, sampled once per picture
pub fn accent() -> Option<[f32; 3]> {
    static LAST: Mutex<Option<(String, [f32; 3])>> = Mutex::new(None);
    let w = sys::wallpaper()?;
    let path = w.lines().next()?.split_once('\t')?.1.to_owned();
    let mut last = LAST.lock().ok()?;
    if let Some((p, c)) = last.as_ref() {
        if *p == path {
            return Some(*c);
        }
    }
    let out = sys::run("magick", &[&format!("{path}[0]"), "-alpha", "off", "-resize", "64x64!", "-colors", "8", "-depth", "8", "-format", "%c", "histogram:info:-"])?;
    let out = String::from_utf8_lossy(&out).into_owned();
    let best = out.lines().filter_map(|l| {
        let (n, rest) = l.trim().split_once(':')?;
        Some((n.parse::<u32>().ok()?, super::model::rgb(&rest[rest.find('#')?..])?))
    }).fold(None, |b: Option<(u32, [f32; 3])>, v| if b.is_none_or(|b| v.0 > b.0) { Some(v) } else { b })?;
    *last = Some((path, best.1));
    Some(best.1)
}

/// port of pickTone(): worst-case contrast of white and dark text, with hysteresis
pub fn pick_tone(cur: i8, v: f64, sd: f64, dark: bool) -> i8 {
    let (v, sd) = (v.clamp(0.0, 1.0), sd.clamp(0.0, 0.5));
    let (hi, lo) = ((v + 0.6 * sd).min(1.0), (v - 0.6 * sd).max(0.0));
    let cw = 1.05 / (hi.powf(2.2) + 0.05);
    let cd = (lo.powf(2.2) + 0.05) / 0.0623;
    match cur {
        1 => if cw > cd * 1.2 { -1 } else { 1 },
        -1 => if cd > cw * 1.2 { 1 } else { -1 },
        _ if (cw - cd).abs() < 0.08 * cw.max(cd) => if dark { -1 } else { 1 },
        _ => if cd > cw { 1 } else { -1 },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tone_has_hysteresis() {
        use super::pick_tone as p;
        assert_eq!((p(0, 0.05, 0.0, true), p(0, 0.95, 0.0, true)), (-1, 1));
        // a middling backdrop keeps whatever is showing
        assert_eq!((p(1, 0.48, 0.0, true), p(-1, 0.48, 0.0, true)), (1, -1));
    }

    /// needs a playing stream called "macbar-test"; leaves the real devices at the values they have
    #[test]
    #[ignore]
    fn audio_commands_reach_the_server() {
        use super::*;
        let (tx, _rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
        let s = Shared::new(tx);
        let a = start(&s);
        let wait = || thread::sleep(Duration::from_millis(900));
        wait();
        let before = s.get();
        let app = before.sound.apps.iter().find(|a| a.name == "macbar-test").expect("no test stream").clone();
        a.send(Audio::App(app.streams.clone(), 0.37)).unwrap();
        a.send(Audio::DefaultSink(before.sound.sink.clone())).unwrap();
        a.send(Audio::DefaultSource(before.sound.source.clone())).unwrap();
        a.send(Audio::OutMute(before.volume.1)).unwrap();
        a.send(Audio::MicMute(before.sound.mic.1)).unwrap();
        if !before.volume.1 { a.send(Audio::Out(before.volume.0)).unwrap(); }
        if !before.sound.mic.1 { a.send(Audio::Mic(before.sound.mic.0)).unwrap(); }
        wait();
        let after = s.get();
        let v = after.sound.apps.iter().find(|a| a.name == "macbar-test").unwrap().volume;
        assert!((v - 0.37).abs() < 0.01, "app volume {v}");
        assert!((after.volume.0 - before.volume.0).abs() < 0.005 && (after.sound.mic.0 - before.sound.mic.0).abs() < 0.005);
        assert_eq!((after.volume.1, after.sound.mic.1, after.sound.sink, after.sound.source), (before.volume.1, before.sound.mic.1, before.sound.sink, before.sound.source));
    }
}
