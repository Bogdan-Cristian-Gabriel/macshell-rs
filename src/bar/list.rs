//! Popovers made of rows: menus, tray menu, keyboard layouts, calendar, Wi-Fi and Bluetooth (ports of menuPop, trayPop,
//! kbPop, cal, wifiContent and btContent in MacBar.qml). `build` turns state into drawing operations and click zones.

use super::glyph::{self, rrect};
use super::lang::tr;
use super::model::Model;
use super::net::{self, Wifi};
use super::panel::{Pal, centre};
use super::text::Fonts;
use super::tray::{self, MenuNode};
use macshelld::sys;
use resvg::tiny_skia::{Color, FillRule, Mask, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Menu(&'static str),
    Tray(usize),
    Keyboard,
    Calendar,
    Wifi,
    Bluetooth,
}
impl Kind {
    pub fn width(self) -> f32 {
        match self { Kind::Menu(_) | Kind::Tray(_) => 260.0, Kind::Keyboard => 250.0, Kind::Calendar => 310.0, _ => 320.0 }
    }
    /// grows out of its icon; the others fade in
    pub fn morphs(self) -> bool {
        matches!(self, Kind::Wifi | Kind::Bluetooth)
    }
    pub fn radius(self) -> f32 {
        match self { Kind::Keyboard => 22.0, Kind::Calendar => 24.0, _ => 14.0 }
    }
    pub fn is_menu(self) -> bool {
        matches!(self, Kind::Menu(_) | Kind::Tray(_))
    }
}

/// what a click does
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    None,
    Sh(String),
    /// program and arguments, no shell
    Exec(Vec<String>),
    /// Hyprland dispatcher expression
    Hypr(String),
    /// the same as `macbar-rs call TARGET FUNCTION ARGUMENT`, done once the popover is out of the way
    Shell(&'static str, &'static str, &'static str),
    /// light or dark for the whole shell (View > Dark Mode)
    Appearance(&'static str),
    /// close these windows
    Quit(Vec<String>),
    /// needs a second click
    Confirm(String, Box<Act>),
    Layout(usize),
    Month(i32),
    TrayClick(i32),
    TraySub(i32),
    TrayBack,
    WifiPower,
    WifiPick(Wifi),
    WifiJoin(String),
    Link(String, bool),
    BtPower,
    BtScan,
    BtDevice(String, bool),
    /// back to the Control Center's controls
    Back,
}
impl Act {
    /// the popover stays open after this one
    pub fn stays(&self) -> bool {
        matches!(self, Act::None | Act::Confirm(..) | Act::Month(_) | Act::TraySub(_) | Act::TrayBack | Act::WifiPower | Act::WifiPick(_) | Act::WifiJoin(_) | Act::Link(..) | Act::BtPower | Act::BtScan | Act::BtDevice(..) | Act::Back)
    }
}

enum Op {
    Rect([f32; 4], f32, Color),
    /// text, size, bold, x, y of the line's top, width, alignment (0 left, 1 centre, 2 right), colour
    Text(String, f32, bool, f32, f32, f32, u8, Color),
    /// kind, size, x, y, level, colour
    Glyph(&'static str, f32, f32, f32, f32, Color),
    Icon(Arc<Pixmap>, f32, f32, f32, f32),
    /// the operations of a scrolling list, visible between two heights
    Clip(f32, f32, Vec<Op>),
}

#[derive(Default)]
pub struct View {
    ops: Vec<Op>,
    zones: Vec<([f32; 4], Act)>,
    pub h: f32,
    /// scroll range of the inner list
    pub over: f32,
    /// the switch in its header, drawn by the panel
    pub toggle: Option<(&'static str, f32, f32, bool)>,
}

pub struct List {
    pub kind: Kind,
    pub hover: Option<Act>,
    armed: Option<String>,
    month: (i32, i32),
    /// Wi-Fi network waiting for its password, and what has been typed
    pub prompt: Option<(String, String)>,
    items: Vec<Entry>,
    tray: Option<MenuNode>,
    stack: Vec<i32>,
    pub scroll: f32,
    /// shown inside the Control Center
    pub inside: bool,
}

#[derive(Clone, Default)]
struct Entry {
    label: String,
    shortcut: &'static str,
    glyph: Option<&'static str>,
    checked: Option<bool>,
    off: bool,
    /// None = separator
    act: Option<Act>,
}

fn mi(label: impl Into<String>, shortcut: &'static str, act: Act) -> Entry {
    Entry { label: label.into(), shortcut, act: Some(act), ..Default::default() }
}
fn mc(label: impl Into<String>, act: Act) -> Entry {
    let label = label.into();
    mi(label.clone(), "", Act::Confirm(label, Box::new(act)))
}
fn chk(label: impl Into<String>, on: bool, act: Act) -> Entry {
    Entry { checked: Some(on), ..mi(label, "", act) }
}
fn sep() -> Entry {
    Entry::default()
}
fn hy(e: &str) -> Act {
    Act::Hypr(e.into())
}
fn exec(v: &[&str]) -> Act {
    Act::Exec(v.iter().map(|s| s.to_string()).collect())
}

/// a shortcut typed into the focused window, as in MacShell: wtype, else ydotool, else Hyprland
pub fn keys(addr: &str, mods: &[&str], k: &str) -> Act {
    let w: String = mods.iter().map(|m| format!(" -M {m}")).collect::<String>() + &format!(" -k {k}") + &mods.iter().rev().map(|m| format!(" -m {m}")).collect::<String>();
    let up = mods.iter().map(|m| m.to_uppercase()).collect::<Vec<_>>().join(" ");
    let pre = if up.is_empty() { String::new() } else { format!("{up}, ") };
    let focus = if addr.is_empty() { "sleep 0.03; ".into() } else { format!("hyprctl dispatch 'hl.dsp.focus({{ window = \"address:{addr}\" }})' >/dev/null 2>&1; sleep 0.04; ") };
    let y = if mods.is_empty() { String::new() } else { mods.join("+") + "+" };
    Act::Sh(format!(
        "{focus}if command -v wtype >/dev/null 2>&1; then wtype{w}; elif command -v ydotool >/dev/null 2>&1; then ydotool key {y}{k}; else hyprctl dispatch sendshortcut \"{pre}{k}, activewindow\"; fi"
    ))
}

pub fn app_kind(id: &str) -> &'static str {
    let any = |l: &[&str]| l.iter().any(|w| id.contains(w));
    if any(&["kitty", "alacritty", "foot", "wezterm", "ghostty", "konsole", "terminal", "xterm", "urxvt", "terminator", "tilix", "ptyxis"]) {
        "terminal"
    } else if id == "zen" || any(&["firefox", "chromium", "chrome", "brave", "zen-browser", "zen_browser", "vivaldi", "librewolf", "floorp", "waterfox", "opera", "epiphany", "falkon", "helium", "thorium", "microsoft-edge", "qutebrowser"]) {
        "browser"
    } else if any(&["macfiles", "cosmicfiles", "nautilus", "dolphin", "thunar", "nemo", "pcmanfm", "caja", "krusader"]) {
        "files"
    } else if any(&["code", "codium", "cursor", "dev.zed", "kate", "gedit", "sublime", "geany", "neovide", "emacs", "jetbrains", "pycharm", "intellij", "clion", "webstorm"]) {
        "editor"
    } else {
        ""
    }
}

fn menu(name: &str, m: &Model) -> Vec<Entry> {
    let win: Value = sys::hypr("activewindow").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let clients: Value = sys::hypr("clients").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    // Quickshell.screens.length; only the Window menu asks
    let screens = if name == "window" { sys::hypr("monitors").and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_array().map(|a| a.len())).unwrap_or(1) } else { 1 };
    let mut v = menu_from(name, &m.app, &win, &clients, m.set.dark, &m.set.terminal, &m.set.files, screens);
    if m.recording.is_some() || super::control::recorder().is_some() {
        if let Some(e) = v.iter_mut().find(|e| e.label == "Start Screen Recording") { e.label = "Stop Screen Recording".into(); }
    }
    v
}

#[allow(clippy::too_many_arguments)]
fn menu_from(name: &str, n: &str, win: &Value, clients: &Value, dark: bool, term_cmd: &str, files_cmd: &str, screens: usize) -> Vec<Entry> {
    let s = |k: &str| win[k].as_str().unwrap_or("").to_owned();
    let (class, addr) = (s("class"), s("address"));
    let id = class.to_lowercase();
    let has = !class.is_empty();
    let kind = app_kind(&id);
    let (term, browser, files, editor) = (kind == "terminal", kind == "browser", kind == "files", kind == "editor");
    let floating = win["floating"] == true;
    let fs = win["fullscreen"].as_i64().unwrap_or(0);
    let k = |mods: &[&str], key: &str| keys(&addr, mods, key);
    let (c, cs): (&[&str], &[&str]) = (&["ctrl"], &["ctrl", "shift"]);
    let search = || mi("Search…", "", Act::Shell("spotlight", "toggle", ""));
    let mut m = vec![];
    match name {
        "apple" => {
            let ico = |g: &'static str, e: Entry| Entry { glyph: Some(g), ..e };
            let lock = "sh ~/.config/quickshell/MacLock/lock-via-ipc.sh";
            m.extend([
                ico("m_about", mi("About This Linux", "", Act::Shell("about", "open", ""))),
                sep(),
                ico("gear", mi("System Settings…", "", Act::Shell("settings", "pane", "menubar"))),
                sep(),
                ico("moon", mi("Sleep", "", Act::Sh(format!("{lock}; sleep 0.5; systemctl suspend")))),
                ico("m_restart", mc("Restart…", Act::Sh("systemctl reboot".into()))),
                ico("m_power", mc("Shut Down…", Act::Sh("systemctl poweroff".into()))),
                sep(),
                ico("m_lock", mi("Lock Screen", "", Act::Sh(lock.into()))),
                ico("m_logout", mc("Log Out…", Act::Sh("if command -v uwsm >/dev/null 2>&1 && uwsm check is-active >/dev/null 2>&1; then uwsm stop; else hyprctl dispatch 'hl.dsp.exit()' || hyprctl dispatch exit; fi".into()))),
            ]);
        }
        "app" if !has => m.extend([mi("New Terminal", "", Act::Sh(term_cmd.into())), mi("Open Home Folder", "", Act::Sh(files_cmd.into())), sep(), search()]),
        "app" => {
            let mut about = format!("Class: {class}\nPID: {}", win["pid"]);
            if let Some(w) = win["workspace"]["name"].as_str() { about += &format!("\nWorkspace: {w}"); }
            if !s("title").is_empty() { about += &format!("\nTitle: {}", s("title")); }
            m.push(mi(format!("{}{n}", tr("About ")), "", exec(&["notify-send", "-a", "macbar", &format!("About {n}"), &about])));
            if editor || files { m.extend([sep(), mi("Preferences…", "Ctrl+,", k(c, "comma"))]); }
            let same = clients.as_array().into_iter().flatten().filter(|w| w["class"].as_str() == Some(&class)).filter_map(|w| Some(w["address"].as_str()?.to_owned())).collect();
            m.extend([
                sep(),
                mi(format!("{}{n}", tr("Hide ")), "", hy("hl.dsp.window.move({ workspace = \"special:hidden\", follow = false })")),
                mi("Show Hidden Windows", "", hy("hl.dsp.workspace.toggle_special(\"hidden\")")),
                sep(),
                mi(format!("{}{n}", tr("Quit ")), "Ctrl+Q", Act::Quit(same)),
                mc(format!("Force Quit {n}"), win["pid"].as_i64().filter(|p| *p > 0).map_or(Act::None, |p| exec(&["kill", "-9", &p.to_string()]))),
            ]);
        }
        "file" => {
            if !has {
                m.extend([mi("New Terminal", "", Act::Sh(term_cmd.into())), mi("New Files Window", "", Act::Sh(files_cmd.into()))]);
            } else {
                m.push(mi("New Window", "", super::sources::launch(&class).map_or(Act::None, Act::Sh)));
                if browser {
                    let ff = ["firefox", "librewolf", "floorp", "zen", "waterfox"].iter().any(|w| id.contains(w));
                    m.push(mi("New Private Window", if ff { "Ctrl+Shift+P" } else { "Ctrl+Shift+N" }, k(cs, if ff { "p" } else { "n" })));
                }
                if browser || files { m.push(mi("New Tab", "Ctrl+T", k(c, "t"))); }
                if term { m.push(mi("New Tab", "Ctrl+Shift+T", k(cs, "t"))); }
                if browser { m.push(mi("Reopen Closed Tab", "Ctrl+Shift+T", k(cs, "t"))); }
                if !term && !files {
                    m.extend([mi("Open…", "Ctrl+O", k(c, "o")), sep(), mi(if browser { "Save Page As…" } else { "Save" }, "Ctrl+S", k(c, "s"))]);
                    if !browser { m.push(mi("Save As…", "Ctrl+Shift+S", k(cs, "s"))); }
                    m.push(mi("Print…", "Ctrl+P", k(c, "p")));
                }
                m.push(sep());
                if browser || files || editor { m.push(mi("Close Tab", "Ctrl+W", k(c, "w"))); }
                if term { m.push(mi("Close Tab", "Ctrl+Shift+W", k(cs, "w"))); }
                m.push(mi("Close Window", "", hy("hl.dsp.window.close()")));
            }
            m.push(sep());
            if has { m.push(mi("Screenshot Window", "", Act::Shell("screenshot", "window", ""))); }
            m.extend([
                mi("Screenshot Selection…", "", Act::Shell("screenshot", "region", "")),
                mi("Screenshot Screen", "", Act::Shell("screenshot", "screen", "")),
                mi("Start Screen Recording", "", Act::Shell("screenshot", "record", "")),
                mi("Pick Color", "", Act::Sh("c=$(hyprpicker -a) && [ -n \"$c\" ] && notify-send -a macbar 'Color copied' \"$c\"".into())),
            ]);
        }
        "edit" => {
            if has && term {
                m.extend([mi("Copy", "Ctrl+Shift+C", k(cs, "c")), mi("Paste", "Ctrl+Shift+V", k(cs, "v"))]);
            } else if has {
                m.extend([mi("Undo", "Ctrl+Z", k(c, "z")), mi("Redo", "Ctrl+Shift+Z", k(cs, "z")), sep(), mi("Cut", "Ctrl+X", k(c, "x")), mi("Copy", "Ctrl+C", k(c, "c")), mi("Paste", "Ctrl+V", k(c, "v"))]);
                if browser || editor { m.push(mi("Paste and Match Style", "Ctrl+Shift+V", k(cs, "v"))); }
                m.extend([mi("Select All", "Ctrl+A", k(c, "a")), sep(), mi("Find…", "Ctrl+F", k(c, "f"))]);
            }
            if has { m.push(sep()); }
            m.extend([mi("Clipboard History…", "", Act::Shell("spotlight", "clipboard", "")), mi("Emoji & Symbols", "", Act::Shell("spotlight", "emoji", ""))]);
        }
        "view" => {
            if has {
                m.extend([mi(if fs == 2 { "Exit Full Screen" } else { "Enter Full Screen" }, "", hy("hl.dsp.window.fullscreen({ mode = \"fullscreen\", action = \"toggle\" })")), sep()]);
                m.push(chk("Floating", floating, hy("hl.dsp.window.float({ action = \"toggle\" })")));
                m.push(Entry { off: !floating, ..chk("Pin to All Workspaces", win["pinned"] == true, hy("hl.dsp.window.pin({ action = \"toggle\" })")) });
                m.push(Entry { off: !floating, ..mi("Center Window", "", hy("hl.dsp.window.center()")) });
                m.push(Entry { off: floating, ..mi("Toggle Split Direction", "", hy("hl.dsp.layout(\"togglesplit\")")) });
                if !term { m.extend([sep(), mi("Actual Size", "Ctrl+0", k(c, "0")), mi("Zoom In", "Ctrl+=", k(c, "equal")), mi("Zoom Out", "Ctrl+-", k(c, "minus"))]); }
                if browser || files { m.extend([sep(), mi("Reload", "F5", k(&[], "F5"))]); }
                if browser { m.extend([mi("Reload Ignoring Cache", "Ctrl+Shift+R", k(cs, "r")), mi("Developer Tools", "F12", k(&[], "F12"))]); }
                m.push(sep());
            }
            m.push(chk("Dark Mode", dark, Act::Appearance(if dark { "light" } else { "dark" })));
        }
        "window" => {
            if has {
                m.extend([
                    mi("Minimize", "", hy("hl.dsp.window.move({ workspace = \"special:minimized\", follow = false })")),
                    chk("Zoom", fs == 1, hy("hl.dsp.window.fullscreen({ mode = \"maximized\", action = \"toggle\" })")),
                    mi(if floating { "Tile Window" } else { "Float Window" }, "", hy("hl.dsp.window.float({ action = \"toggle\" })")),
                    sep(),
                    mi("Move Window Left", "", hy("hl.dsp.window.move({ direction = \"left\" })")),
                    mi("Move Window Right", "", hy("hl.dsp.window.move({ direction = \"right\" })")),
                    mi("Make Wider", "", hy("hl.dsp.window.resize({ x = 100, y = 0, relative = true })")),
                    mi("Make Narrower", "", hy("hl.dsp.window.resize({ x = -100, y = 0, relative = true })")),
                ]);
                if screens > 1 { m.push(mi("Move to Next Monitor", "", hy("hl.dsp.window.move({ monitor = \"+1\" })"))); }
                m.extend([
                    mi("Move to Next Workspace", "", hy("hl.dsp.window.move({ workspace = \"+1\" })")),
                    mi("Move to Previous Workspace", "", hy("hl.dsp.window.move({ workspace = \"-1\" })")),
                    sep(),
                ]);
            }
            m.extend([mi("Show Hidden Windows", "", hy("hl.dsp.workspace.toggle_special(\"hidden\")")), mi("Show Minimized Windows", "", hy("hl.dsp.workspace.toggle_special(\"minimized\")"))]);
            let w: Vec<&Value> = clients.as_array().into_iter().flatten().filter(|w| w["mapped"] != false).take(8).collect();
            if !w.is_empty() { m.push(sep()); }
            for w in w {
                let g = |k: &str| w[k].as_str().unwrap_or("");
                m.push(chk(if g("title").is_empty() { g("class") } else { g("title") }, g("address") == addr, hy(&format!("hl.dsp.focus({{ window = \"address:{}\" }})", g("address")))));
            }
        }
        _ => {
            m.push(search());
            let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c)).collect();
            if has && !safe.is_empty() {
                let q: String = format!("{n} linux help").bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
                m.push(mi(format!("{n} Help"), "", Act::Sh(format!("if man -w {safe} >/dev/null 2>&1; then {term_cmd} -e man {safe}; else xdg-open 'https://duckduckgo.com/?q={q}'; fi"))));
            }
            m.extend([
                sep(),
                mi("Hyprland Keybinds", "", exec(&["xdg-open", "https://github.com/0-ss/MacShell#hyprland-configuration-lua"])),
                mi("Reload Hyprland Config", "", exec(&["hyprctl", "reload"])),
                sep(),
                mi("Hyprland Wiki", "", exec(&["xdg-open", "https://wiki.hypr.land"])),
                mi("Quickshell Documentation", "", exec(&["xdg-open", "https://quickshell.org/docs"])),
            ]);
        }
    }
    m
}

/// days since 1970-01-01 of a date, and back
fn days(y: i32, m: i32, d: i32) -> i64 {
    let y = (if m <= 2 { y - 1 } else { y }) as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m as i64 + if m > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}
fn date(z: i64) -> (i32, i32, i32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as i32;
    ((yoe + era * 400) as i32 + (m <= 2) as i32, m, (doy - (153 * mp + 2) / 5 + 1) as i32)
}
fn weekday(z: i64) -> usize {
    (z + 4).rem_euclid(7) as usize // 0 = Sunday
}
fn today() -> (i32, i32, i32) {
    let v: Vec<i32> = strf("%Y %m %d", None).split(' ').filter_map(|x| x.parse().ok()).collect();
    (v[0], v[1], v[2])
}
/// localised date text, of now or of a given day
pub fn strf(f: &str, day: Option<(i32, i32, i32)>) -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        if let Some((y, m, d)) = day {
            (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_wday) = (y - 1900, m - 1, d, weekday(days(y, m, d)) as i32);
        }
        let mut b = [0u8; 128];
        let Ok(c) = std::ffi::CString::new(f) else { return String::new() };
        let n = libc::strftime(b.as_mut_ptr().cast(), b.len(), c.as_ptr(), &tm);
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
}


impl List {
    pub fn new(kind: Kind, m: &Model) -> List {
        let (y, mo, _) = today();
        let mut l = List { kind, hover: None, armed: None, month: (y, mo), prompt: None, items: vec![], tray: None, stack: vec![], scroll: 0.0, inside: false };
        match kind {
            Kind::Menu(n) => l.items = menu(n, m),
            Kind::Tray(i) => l.tray = m.tray.get(i).and_then(tray::menu),
            _ => {}
        }
        l
    }
    /// a tray icon without a menu opens nothing
    pub fn is_empty(&self) -> bool {
        matches!(self.kind, Kind::Tray(_)) && self.tray.as_ref().is_none_or(|t| t.children.is_empty())
    }
    /// what happens inside the popover itself; returns the action left for the caller
    pub fn click(&mut self, a: Act) -> Act {
        match a {
            Act::Confirm(l, run) if self.armed.as_ref() == Some(&l) => return *run,
            Act::Confirm(l, _) => self.armed = Some(l),
            Act::Month(d) => {
                let n = self.month.0 * 12 + self.month.1 - 1 + d;
                self.month = (n.div_euclid(12), n.rem_euclid(12) + 1);
            }
            Act::TraySub(i) => (self.stack.push(i), self.scroll = 0.0).1,
            Act::TrayBack => drop(self.stack.pop()),
            Act::WifiPick(ref n) if n.secure && !n.saved && !n.in_use => {
                self.prompt = if self.prompt.as_ref().is_some_and(|p| p.0 == n.ssid) { None } else { Some((n.ssid.clone(), String::new())) };
            }
            Act::WifiJoin(_) if self.prompt.as_ref().is_none_or(|p| p.1.is_empty()) => {}
            a => return a,
        }
        Act::None
    }

    pub fn build(&self, m: &Model, f: &Fonts, p: &Pal) -> View {
        let mut v = View::default();
        match self.kind {
            Kind::Menu(_) => self.menu(&mut v, f, p),
            Kind::Tray(_) => self.tray(&mut v, f, p),
            Kind::Keyboard => self.keyboard(&mut v, m, f, p),
            Kind::Calendar => self.calendar(&mut v, m, f, p),
            Kind::Wifi => self.wifi(&mut v, m, f, p),
            Kind::Bluetooth => self.bluetooth(&mut v, m, f, p),
        }
        v
    }
    fn hot(&self, a: &Act) -> bool {
        self.hover.as_ref() == Some(a)
    }

    fn menu(&self, v: &mut View, f: &Fonts, p: &Pal) {
        let lead = self.items.iter().any(|i| i.checked.is_some() || i.glyph.is_some());
        let (w, mut y) = (248.0, 7.0);
        for it in &self.items {
            let Some(act) = &it.act else {
                v.rect([14.0, y + 5.0, w - 16.0, 1.0], 0.0, p.sep);
                y += 11.0;
                continue;
            };
            let armed = matches!(act, Act::Confirm(l, _) if self.armed.as_ref() == Some(l));
            let hot = !it.off && self.hot(act);
            if hot { v.rect([6.0, y, w, 26.0], 6.0, if armed { Color::from_rgba8(0xFF, 0x45, 0x3A, 255) } else { p.accent }); }
            let c = if hot { Color::WHITE } else if it.off { p.fg2 } else { p.fg };
            if let Some(g) = it.glyph { v.glyph(g, 15.0, 16.0, y + centre(26.0, 15.0), 3.0, c); }
            if it.checked == Some(true) { v.text(f, "✓", 13.0, false, 17.0, y, 26.0, 40.0, 0, if hot { Color::WHITE } else { p.fg }); }
            let mut room = 12.0;
            if !it.shortcut.is_empty() {
                let s = f.line(it.shortcut, 12.0, false, 0.0).width;
                let c = if hot { Color::from_rgba8(255, 255, 255, 204) } else { p.fg2 };
                v.text(f, it.shortcut, 12.0, false, 6.0 + w - 12.0 - s, y, 26.0, s + 1.0, 0, c);
                room += s + 12.0;
            }
            let x = if lead { 28.0 } else { 12.0 };
            v.text(f, &tr(if armed { "Click again to confirm" } else { &it.label }), 13.0, false, 6.0 + x, y, 26.0, w - x - room, 0, c);
            if !it.off { v.zones.push(([6.0, y, w, 26.0], act.clone())); }
            y += 26.0;
        }
        v.h = y + 7.0;
    }

    fn tray(&self, v: &mut View, f: &Fonts, p: &Pal) {
        let Some(root) = &self.tray else { return v.h = 14.0 };
        let mut cur = root;
        for id in &self.stack {
            match cur.children.iter().find(|c| c.id == *id) { Some(c) => cur = c, None => break }
        }
        let clean = |t: &str| t.replace("__", "\u{1}").replace('_', "").replace('\u{1}', "_");
        let lead = cur.children.iter().any(|c| c.toggle != 0 || c.icon.is_some());
        let (w, mut y) = (248.0, 7.0 - self.scroll);
        let mut o = View::default();
        let line = |o: &mut View, y: &mut f32| { o.rect([14.0, *y + 5.0, w - 16.0, 1.0], 0.0, p.sep); *y += 11.0; };
        if !self.stack.is_empty() {
            let hot = self.hot(&Act::TrayBack);
            if hot { o.rect([6.0, y, w, 26.0], 6.0, p.accent); }
            o.text(f, &format!("‹  {}", clean(&cur.label)), 13.0, true, 18.0, y, 26.0, w - 24.0, 0, if hot { Color::WHITE } else { p.fg });
            o.zones.push(([6.0, y, w, 26.0], Act::TrayBack));
            y += 26.0;
            line(&mut o, &mut y);
        }
        for c in &cur.children {
            if c.separator { line(&mut o, &mut y); continue; }
            let act = if c.submenu { Act::TraySub(c.id) } else { Act::TrayClick(c.id) };
            let hot = c.enabled && self.hot(&act);
            let ink = if hot { Color::WHITE } else if c.enabled { p.fg } else { p.fg2 };
            if hot { o.rect([6.0, y, w, 26.0], 6.0, p.accent); }
            if c.toggle != 0 && c.on {
                let (t, px) = if c.toggle == 2 { (tr("●"), 8.0) } else { ("✓".into(), 13.0) };
                o.text(f, &t, px, false, 16.0, y, 26.0, 30.0, 0, ink);
            } else if let (0, Some(i)) = (c.toggle, &c.icon) {
                o.ops.push(Op::Icon(i.clone(), 16.0, y + 5.0, 16.0, if c.enabled { 1.0 } else { 0.4 }));
            }
            let x = if lead { 32.0 } else { 12.0 };
            o.text(f, &clean(&c.label), 13.0, false, 6.0 + x, y, 26.0, w - x - 12.0 - if c.submenu { 14.0 } else { 0.0 }, 0, ink);
            if c.submenu { o.text(f, "›", 15.0, false, 6.0, y, 26.0, w - 10.0, 2, if hot { Color::WHITE } else { p.fg2 }); }
            if c.enabled { o.zones.push(([6.0, y, w, 26.0], act)); }
            y += 26.0;
        }
        let full = y + self.scroll + 7.0;
        v.h = full.min(880.0);
        v.over = full - v.h;
        v.clip(7.0, v.h - 7.0, o);
    }

    fn keyboard(&self, v: &mut View, m: &Model, f: &Fonts, p: &Pal) {
        for (i, (code, name)) in m.layout_list.iter().enumerate() {
            let y = 8.0 + 40.0 * i as f32;
            let on = i == m.layout_index;
            if self.hot(&Act::Layout(i)) { v.rect([8.0, y, 234.0, 40.0], 12.0, p.hover); }
            v.text(f, name, 13.0, on, 20.0, y, 40.0, 150.0, 0, p.fg);
            v.text(f, &code.to_uppercase(), 11.0, false, 8.0, y, 40.0, 194.0, 2, p.fg2);
            if on { v.glyph("check", 16.0, 8.0 + 234.0 - 28.0, y + 12.0, 3.0, p.fg); }
            v.zones.push(([8.0, y, 234.0, 40.0], Act::Layout(i)));
        }
        v.h = 16.0 + 40.0 * m.layout_list.len() as f32;
    }

    fn calendar(&self, v: &mut View, m: &Model, f: &Fonts, p: &Pal) {
        let (x, w, mut y) = (16.0, 278.0, 14.0);
        let h = |px: f32, b: bool| f.line("X", px, b, 0.0).height.ceil();
        v.text(f, &strf("%A", None), 12.0, true, x, y, 0.0, w, 0, p.fg2);
        y += h(12.0, true) + 8.0;
        let now = today();
        v.text(f, &format!("{} {}", now.2, strf("%B %Y", None)), 22.0, true, x, y, 0.0, w, 0, p.fg);
        y += h(22.0, true) + 8.0 + 2.0 + 8.0;
        let (yy, mm) = self.month;
        v.text(f, &strf("%OB %Y", Some((yy, mm, 1))), 14.0, true, x, y, 26.0, 200.0, 0, p.fg);
        for (i, (g, d)) in [("chevL", -1), ("chevR", 1)].into_iter().enumerate() {
            let bx = x + w - 54.0 + 28.0 * i as f32;
            if self.hot(&Act::Month(d)) { v.rect([bx, y, 26.0, 26.0], 13.0, p.hover); }
            v.glyph(g, 13.0, bx + centre(26.0, 13.0), y + centre(26.0, 13.0), 3.0, p.fg);
            v.zones.push(([bx, y, 26.0, 26.0], Act::Month(d)));
        }
        y += 26.0 + 8.0;
        let cw = w / 7.0;
        let mon = m.set.monday;
        for i in 0..7 {
            // 2023-01-01 was a Sunday
            let n: String = strf("%a", Some(date(days(2023, 1, 1) + i + mon as i64))).chars().take(2).collect();
            v.text(f, &n, 11.0, true, x + cw * i as f32, y, 0.0, cw, 1, p.fg2);
        }
        y += h(11.0, true) + 8.0;
        let first = days(yy, mm, 1);
        let start = first - (weekday(first) as i64 + 7 - mon as i64) % 7;
        for i in 0..42 {
            let d = date(start + i);
            let (cx, cy) = (x + cw * (i % 7) as f32, y + 32.0 * (i / 7) as f32);
            let is = d == now;
            if is { v.rect([cx + (cw - 28.0) / 2.0, cy + 2.0, 28.0, 28.0], 14.0, p.accent); }
            v.text(f, &d.2.to_string(), 13.0, is, cx, cy, 32.0, cw, 1, if is { Color::WHITE } else if d.1 == mm { p.fg } else { p.fg3 });
        }
        v.h = y + 192.0 + 14.0;
    }

    /// title, switch and the line under them
    fn header(&self, v: &mut View, m: &Model, f: &Fonts, p: &Pal, title: &str, wifi: bool) -> f32 {
        let (x, w) = self.span();
        let top = x;
        if self.inside {
            v.glyph("chevL", 12.0, x + 9.0, top + 10.0, 3.0, p.fg);
            v.zones.push(([x, top, 30.0, 32.0], Act::Back));
        }
        v.text(f, &tr(title), 15.0, true, x + if self.inside { 30.0 } else { 6.0 }, top, 32.0, 200.0, 0, p.fg);
        let on = if wifi { m.wifi_on } else { m.net.bt_on };
        v.toggle = Some((if wifi { "wifi" } else { "bluetooth" }, x + w - 4.0 - 46.0, top + centre(32.0, 21.0), on));
        v.zones.push(([x + w - 55.0, top, 56.0, 32.0], if wifi { Act::WifiPower } else { Act::BtPower }));
        v.rect([x, top + 38.0, w, 1.0], 0.0, p.sep);
        top + 45.0
    }
    /// left edge (also the top) and width of the rows
    fn span(&self) -> (f32, f32) {
        if self.inside { (12.0, 276.0) } else { (11.0, 296.0) }
    }
    fn footer(&self, v: &mut View, f: &Fonts, p: &Pal, y: f32, err: &str, label: &str, pane: &'static str) {
        let ((x, w), mut y) = (self.span(), y);
        if !err.is_empty() {
            for l in wrap(f, err, 12.0, w - 12.0) {
                v.text(f, &l, 12.0, false, x + 6.0, y, 0.0, w, 0, Color::from_rgba8(0xFF, 0x69, 0x61, 255));
                y += f.line("X", 12.0, false, 0.0).height.ceil();
            }
            y += 6.0;
        }
        v.rect([x, y, w, 1.0], 0.0, p.sep);
        y += 7.0;
        let act = Act::Shell("settings", "pane", pane);
        let hot = self.hot(&act);
        if hot { v.rect([x, y, w, 30.0], 8.0, p.accent); }
        v.text(f, &tr(label), 13.0, false, x + 10.0, y, 30.0, w, 0, if hot { Color::WHITE } else { p.fg });
        v.zones.push(([x, y, w, 30.0], act));
        v.h = y + 30.0 + if self.inside { 12.0 } else { 13.0 };
    }

    fn wifi(&self, v: &mut View, m: &Model, f: &Fonts, p: &Pal) {
        let ((x, w), n) = (self.span(), &m.net);
        let mut y = self.header(v, m, f, p, "Wi-Fi", true);
        let small = |b: bool| f.line("X", 11.0, b, 0.0).height.ceil() + 6.0;
        if !n.ssid.is_empty() {
            let ip = if n.ip.is_empty() { String::new() } else { format!(" · {}", n.ip) };
            v.text(f, &format!("{} · {}%{ip}", n.ssid, m.signal), 11.0, false, x + 6.0, y, 0.0, w - 6.0, 0, p.fg2);
            y += small(false);
        }
        if !n.links.is_empty() {
            v.text(f, &tr("Ethernet & VPN"), 11.0, true, x + 6.0, y, 0.0, w, 0, p.fg2);
            y += small(true);
            for l in n.links.iter().take(5) {
                let act = Act::Link(l.name.clone(), l.active);
                if self.hot(&act) { v.rect([x, y, w, 30.0], 8.0, p.hover); }
                v.glyph(if l.vpn { "lock" } else { "wifi" }, 14.0, x + 8.0, y + 8.0, 3.0, p.fg);
                v.text(f, &format!("{}{}", l.name, if l.active { tr(" · Connected") } else { String::new() }), 12.0, false, x + 30.0, y, 30.0, w - 42.0, 0, p.fg);
                v.zones.push(([x, y, w, 30.0], act));
                y += 30.0;
            }
        }
        y += 6.0; // the column keeps the (possibly empty) list of other connections
        if !m.wifi_on || n.wifi.is_empty() {
            let t = if !m.wifi_on { "Wi-Fi is turned off" } else if n.scanning { "Searching…" } else { "No networks found" };
            v.text(f, &tr(t), 13.0, false, x, y, 56.0, w, 1, p.fg2);
            y += 62.0;
        } else {
            v.text(f, &tr("Networks"), 11.0, true, x + 6.0, y, 0.0, w, 0, p.fg2);
            y += small(true);
            let mut o = View::default();
            let (top, mut ry) = (y, y - self.scroll);
            for net in &n.wifi {
                let act = Act::WifiPick(net.clone());
                let busy = n.busy == net.ssid;
                let hot = !busy && self.hot(&act);
                let c = |c: Color| if hot { Color::WHITE } else { c };
                if hot { o.rect([x, ry, w, 38.0], 8.0, p.accent); }
                if net.in_use { o.glyph("check", 14.0, x + 9.0, ry + 12.0, 3.0, c(p.fg)); }
                o.text(f, &net.ssid, 13.0, net.in_use, x + 30.0, ry, 38.0, w - 126.0, 0, c(p.fg));
                if busy {
                    o.text(f, &tr("Connecting…"), 12.0, false, x, ry, 38.0, w - 12.0, 2, p.fg2);
                } else if net.in_use && hot {
                    o.text(f, &tr("Disconnect"), 12.0, false, x, ry, 38.0, w - 12.0, 2, Color::WHITE);
                } else {
                    o.glyph("wifi", 16.0, x + w - 26.0, ry + 11.0, if net.signal > 66 { 3.0 } else if net.signal > 33 { 2.0 } else { 1.0 }, c(p.fg));
                    if net.secure { o.glyph("lock", 13.0, x + w - 46.0, ry + centre(38.0, 13.0), 3.0, c(p.fg2)); }
                }
                if !busy { o.zones.push(([x, ry, w, 38.0], act)); }
                ry += 38.0;
                if let Some((_, typed)) = self.prompt.as_ref().filter(|q| q.0 == net.ssid) {
                    o.rect([x + 30.0, ry + 3.0, w - 34.0, 32.0], 10.0, p.btn_off);
                    let room = w - 104.0;
                    if typed.is_empty() {
                        o.text(f, &tr("Password"), 13.0, false, x + 42.0, ry + 3.0, 32.0, room, 0, p.fg3);
                        o.rect([x + 42.0, ry + 11.0, 1.0, 16.0], 0.0, p.fg);
                    } else {
                        // the end of the text stays visible
                        let dot = f.line("●", 9.0, false, 0.0).width + 1.0;
                        let k = typed.chars().count().min((room / dot) as usize - 1);
                        let l = f.line(&"●".repeat(k), 9.0, false, 1.0).width;
                        for i in 0..k { o.text(f, "●", 9.0, false, x + 42.0 + dot * i as f32, ry + 3.0, 32.0, 20.0, 0, p.fg); }
                        o.rect([x + 43.0 + l, ry + 11.0, 1.0, 16.0], 0.0, p.fg);
                    }
                    o.text(f, &tr("Join"), 13.0, true, x, ry + 3.0, 32.0, w - 16.0, 2, if typed.is_empty() { p.fg3 } else { p.accent });
                    o.zones.push(([x + w - 52.0, ry, 48.0, 38.0], Act::WifiJoin(net.ssid.clone())));
                    ry += 42.0;
                }
            }
            let full = ry + self.scroll - top;
            let shown = full.min(300.0);
            v.over = full - shown;
            v.clip(top, top + shown, o);
            y = top + shown + 6.0;
        }
        self.footer(v, f, p, y, &n.wifi_error, "Wi-Fi Settings…", "wifi");
    }

    fn bluetooth(&self, v: &mut View, m: &Model, f: &Fonts, p: &Pal) {
        let ((x, w), n) = (self.span(), &m.net);
        let mut y = self.header(v, m, f, p, "Bluetooth", false);
        if !n.bt_on || n.bt.is_empty() {
            let t = if !n.bt_on { "Bluetooth is turned off" } else if n.bt_scanning { "Searching for devices…" } else { "No devices found" };
            v.text(f, &tr(t), 13.0, false, x, y, 56.0, w, 1, p.fg2);
            y += 62.0;
        } else {
            v.text(f, &tr("Devices"), 11.0, true, x + 6.0, y, 22.0, w, 0, p.fg2);
            if n.bt_scanning {
                v.text(f, &tr("Scanning…"), 11.0, false, x, y, 22.0, w - 6.0, 2, p.fg2);
            } else {
                v.text(f, &tr("Scan"), 11.0, true, x, y, 22.0, w - 6.0, 2, p.accent);
                v.zones.push(([x + w - 40.0, y, 40.0, 22.0], Act::BtScan));
            }
            y += 28.0;
            let mut o = View::default();
            let (top, mut ry) = (y, y - self.scroll);
            for d in &n.bt {
                let act = Act::BtDevice(d.mac.clone(), d.connected);
                let busy = n.bt_busy == d.mac;
                let hot = !busy && self.hot(&act);
                let c = |c: Color| if hot { Color::WHITE } else { c };
                if hot { o.rect([x, ry, w, 38.0], 8.0, p.accent); }
                o.glyph(if d.connected { "check" } else { d.icon }, 14.0, x + 9.0, ry + 12.0, 3.0, c(if d.connected { p.fg } else { p.fg2 }));
                o.text(f, &d.name, 13.0, d.connected, x + 30.0, ry, 38.0, w - 130.0, 0, c(p.fg));
                let t = match (busy, d.connected, hot) {
                    (true, true, _) => "Disconnecting…",
                    (true, false, _) => "Connecting…",
                    (_, true, true) => "Disconnect",
                    (_, true, false) => "Connected",
                    (_, false, true) => "Connect",
                    _ => if d.paired { "Paired" } else { "" },
                };
                o.text(f, &tr(t), 12.0, false, x, ry, 38.0, w - 12.0, 2, c(p.fg2));
                if !busy { o.zones.push(([x, ry, w, 38.0], act)); }
                ry += 38.0;
            }
            let full = ry + self.scroll - top;
            let shown = full.min(300.0);
            v.over = full - shown;
            v.clip(top, top + shown, o);
            y = top + shown + 6.0;
        }
        self.footer(v, f, p, y, &n.bt_error, "Bluetooth Settings…", "bluetooth");
    }
}

fn wrap(f: &Fonts, t: &str, px: f32, w: f32) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for word in t.split_whitespace() {
        match v.last_mut() {
            Some(l) if f.line(&format!("{l} {word}"), px, false, 0.0).width <= w => *l += &format!(" {word}"),
            _ => v.push(word.into()),
        }
    }
    v
}

impl View {
    fn rect(&mut self, r: [f32; 4], radius: f32, c: Color) {
        self.ops.push(Op::Rect(r, radius, c));
    }
    fn glyph(&mut self, k: &'static str, size: f32, x: f32, y: f32, level: f32, c: Color) {
        self.ops.push(Op::Glyph(k, size, x, y, level, c));
    }
    /// text centred in a row of height `h` (0: `y` is its top)
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, f: &Fonts, s: &str, px: f32, bold: bool, x: f32, y: f32, h: f32, w: f32, align: u8, c: Color) {
        let dy = if h > 0.0 { centre(h, f.line(s, px, bold, 0.0).height.ceil()) } else { 0.0 };
        self.ops.push(Op::Text(s.into(), px, bold, x, y + dy, w, align, c));
    }
    fn clip(&mut self, a: f32, b: f32, o: View) {
        // only the visible part of a row can be clicked
        self.zones.extend(o.zones.into_iter().filter_map(|([x, y, w, h], act)| {
            let (t, e) = (y.max(a), (y + h).min(b));
            (e > t).then_some(([x, t, w, e - t], act))
        }));
        self.ops.push(Op::Clip(a, b, o.ops));
    }
    pub fn hit(&self, x: f32, y: f32) -> Option<Act> {
        self.zones.iter().rev().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|z| z.1.clone())
    }
    #[cfg(test)]
    pub fn zones(&self) -> &[([f32; 4], Act)] {
        &self.zones
    }
    pub fn draw(&self, pm: &mut Pixmap, f: &Fonts, t: Transform) {
        paint_ops(&self.ops, pm, f, t);
    }
}

fn paint_ops(ops: &[Op], pm: &mut Pixmap, f: &Fonts, t: Transform) {
    for o in ops {
        match o {
            Op::Rect([x, y, w, h], r, c) => {
                if let Some(p) = rrect(*x, *y, *w, *h, *r) {
                    pm.fill_path(&p, &glyph::paint(*c), FillRule::Winding, t, None);
                }
            }
            Op::Text(s, px, bold, x, y, w, align, c) => {
                let l = f.fit(s, *px, *bold, *w);
                let x = match align { 1 => x + (w - l.width) / 2.0, 2 => x + w - l.width, _ => *x };
                f.draw(pm, &l, x, y + l.ascent, *c, t);
            }
            Op::Glyph(k, size, x, y, level, c) => glyph::draw(pm, t.pre_translate(*x, *y), *size, k, *level, false, *c),
            Op::Icon(i, x, y, size, a) => {
                let k = size / i.width().max(i.height()) as f32;
                let at = t.pre_translate(x + (size - i.width() as f32 * k) / 2.0, y + (size - i.height() as f32 * k) / 2.0).pre_scale(k, k);
                pm.draw_pixmap(0, 0, (**i).as_ref(), &PixmapPaint { opacity: *a, quality: resvg::tiny_skia::FilterQuality::Bicubic, ..Default::default() }, at, None);
            }
            Op::Clip(a, b, ops) => {
                let (Some(mut l), Some(mut mask), Some(r)) = (Pixmap::new(pm.width(), pm.height()), Mask::new(pm.width(), pm.height()), Rect::from_ltrb(-50.0, *a, 2000.0, b.max(a + 0.01))) else { continue };
                paint_ops(ops, &mut l, f, t);
                mask.fill_path(&PathBuilder::from_rect(r), FillRule::Winding, true, t);
                pm.draw_pixmap(0, 0, l.as_ref(), &PixmapPaint::default(), Transform::identity(), Some(&mask));
            }
        }
    }
}

/// carry out what is left of a click
pub fn run(a: Act, m: &Model, l: &List, s: &super::sources::Shared) {
    let typed = l.prompt.as_ref().map(|p| p.1.clone()).unwrap_or_default();
    match a {
        Act::Sh(c) => spawn(vec!["sh".into(), "-c".into(), c]),
        Act::Exec(v) => spawn(v),
        Act::Hypr(e) => spawn(vec!["hyprctl".into(), "dispatch".into(), e]),
        Act::Quit(w) => w.into_iter().for_each(|a| spawn(vec!["hyprctl".into(), "dispatch".into(), format!("hl.dsp.window.close({{ window = \"address:{a}\" }})")])),
        Act::TrayClick(id) => if let Kind::Tray(i) = l.kind { if let Some(t) = m.tray.get(i) { tray::menu_click(t, id) } },
        Act::WifiPower => net::wifi_power(s, !m.wifi_on),
        Act::WifiPick(n) if n.in_use => net::wifi_disconnect(s),
        Act::WifiPick(n) => net::wifi_connect(s, n.ssid, String::new()),
        Act::WifiJoin(ssid) => net::wifi_connect(s, ssid, typed),
        Act::Link(n, on) => net::link(s, n, !on),
        Act::BtPower => net::bt_power(s, !m.net.bt_on),
        Act::BtScan => net::bt_scan(s),
        Act::BtDevice(mac, on) => net::bt_connect(s, mac, on),
        _ => {}
    }
}

/// start a program that outlives us, without leaving a zombie
pub fn spawn(v: Vec<String>) {
    std::thread::spawn(move || {
        use std::process::{Command, Stdio};
        let _ = Command::new("setsid").arg("-f").args(v).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dates() {
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1)), (0, 11017));
        for z in [-1000, 0, 59, 11016, 20814, 40000] { let (y, m, d) = date(z); assert_eq!(days(y, m, d), z); }
        // 27 December 2026 is a Sunday
        assert_eq!(weekday(days(2026, 12, 27)), 0);
    }
    #[test]
    fn menus_follow_the_focused_window() {
        let l = |n: &str, w: &Value| -> Vec<String> { menu_from(n, "Kitty", w, &json!([w]), true, "kitty", "files", 1).into_iter().filter(|e| e.act.is_some()).map(|e| e.label).collect() };
        let kitty = json!({"class": "kitty", "address": "0x1", "pid": 5, "floating": false, "fullscreen": 0, "title": "t"});
        assert_eq!(l("edit", &kitty), ["Copy", "Paste", "Clipboard History…", "Emoji & Symbols"]);
        assert_eq!(l("app", &Value::Null), ["New Terminal", "Open Home Folder", "Search…"]);
        let fx = json!({"class": "firefox", "address": "0x2", "pid": 6});
        assert!(l("file", &fx).contains(&"New Private Window".to_string()));
        let Act::Sh(k) = keys("0x2", &["ctrl", "shift"], "p") else { panic!() };
        assert!(k.contains("wtype -M ctrl -M shift -k p -m shift -m ctrl"), "{k}");
        // dangerous entries need two clicks
        let mut li = List { kind: Kind::Menu("apple"), hover: None, armed: None, month: (2026, 12), prompt: None, items: vec![], tray: None, stack: vec![], scroll: 0.0, inside: false };
        let off = menu_from("apple", "", &fx, &Value::Null, true, "", "", 1).into_iter().find(|e| e.label == "Shut Down…").unwrap().act.unwrap();
        assert_eq!(li.click(off.clone()), Act::None);
        assert_eq!(li.click(off), Act::Sh("systemctl poweroff".into()));
        li.click(Act::Month(1));
        assert_eq!(li.month, (2027, 1));
    }
    #[test]
    fn window_and_view_menus_like_macbar_qml() {
        let w = json!({"class": "kitty", "address": "0x1", "floating": false, "fullscreen": 0});
        let labels = |n: usize| -> Vec<String> { menu_from("window", "Kitty", &w, &Value::Null, true, "kitty", "files", n).into_iter().map(|e| e.label).collect() };
        assert!(!labels(1).iter().any(|l| l == "Move to Next Monitor"));
        let two = labels(2);
        let at = two.iter().position(|l| l == "Move to Next Monitor").unwrap();
        assert_eq!((two[at - 1].as_str(), two[at + 1].as_str()), ("Make Narrower", "Move to Next Workspace"));
        let e = menu_from("window", "Kitty", &w, &Value::Null, true, "kitty", "files", 2).into_iter().find(|e| e.label == "Move to Next Monitor").unwrap();
        assert_eq!(e.act, Some(Act::Hypr("hl.dsp.window.move({ monitor = \"+1\" })".into())));
        let dark = |on: bool| menu_from("view", "", &Value::Null, &Value::Null, on, "", "", 1).into_iter().find(|e| e.label == "Dark Mode").unwrap().act;
        assert_eq!((dark(true), dark(false)), (Some(Act::Appearance("light")), Some(Act::Appearance("dark"))));
    }
}
