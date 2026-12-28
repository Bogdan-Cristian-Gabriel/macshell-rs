//! What Spotlight finds: applications, sums, units, windows, files, the clipboard history and emoji.

use super::apps::{self, App};
use super::control::{helper, now_ms, sh};
use super::lang::tr;
use super::list::{app_kind, keys, spawn, strf};
use super::model::{Model, Pic, Settings, config_dir, store};
use super::sources::{Shared, json};
use macshelld::sys;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

/// everything gathered in the background
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Finds {
    pub apps: Arc<Vec<App>>,
    pub windows: Arc<Vec<Win>>,
    /// clipboard history, newest first; None = still loading
    pub clips: Option<Arc<Vec<Clip>>>,
    pub clip_missing: bool,
    /// (what was searched for, paths)
    pub files: Option<(String, Arc<Vec<String>>)>,
    pub recents: Option<Arc<Vec<Recent>>>,
    /// goes up when icons or thumbnails have arrived
    pub rev: u64,
    /// text from the clipboard for the search field, numbered
    pub pasted: (u64, String),
}
/// an open window
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Win {
    pub addr: String,
    pub class: String,
    pub title: String,
    pub ws: i64,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Recent {
    pub time: u64,
    pub dir: bool,
    pub path: String,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ClipKind {
    Text,
    Url,
    Color([f32; 3]),
    Image,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Clip {
    pub id: u64,
    pub text: String,
    pub kind: ClipKind,
    pub title: String,
    pub label: String,
    pub sub: String,
}

/// what a result does when it is chosen
#[derive(Clone, PartialEq, Debug)]
pub enum Run {
    Nothing,
    App(String),
    Sh(&'static str),
    Settings,
    Copy(String),
    Web(String),
    Window(Win),
    Path(String),
    Clip(u64, bool),
    ClipOpen(Clip),
    Emoji(String),
}
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub title: String,
    pub sub: String,
    /// icon name, empty = glyph
    pub icon: String,
    pub glyph: &'static str,
    pub confirm: bool,
    /// a file: its place gets a line of its own
    pub path: bool,
    pub run: Run,
}
fn item(title: impl Into<String>, sub: impl Into<String>, glyph: &'static str, run: Run) -> Item {
    Item { title: title.into(), sub: sub.into(), icon: String::new(), glyph, confirm: false, path: false, run }
}

// ── sums and units ──

/// a number as JavaScript writes it
fn js(v: f64) -> String {
    let a = v.abs();
    if v == 0.0 { "0".into() } else if a >= 1e21 || a < 1e-6 { let s = format!("{v:e}"); if a >= 1.0 { s.replace('e', "e+") } else { s } } else { v.to_string() }
}
fn digits(v: f64, n: usize) -> f64 {
    format!("{v:.*e}", n - 1).parse().unwrap_or(v)
}
fn calc(expr: &str) -> Option<f64> {
    struct P<'a> { t: &'a [u8], i: usize }
    impl P<'_> {
        fn peek(&mut self) -> u8 {
            while self.t.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) { self.i += 1; }
            self.t.get(self.i).copied().unwrap_or(0)
        }
        fn atom(&mut self, deep: u32) -> Option<f64> {
            if deep > 200 { return None; }
            match self.peek() {
                b'+' => { self.i += 1; self.atom(deep + 1) }
                b'-' => { self.i += 1; Some(-self.atom(deep + 1)?) }
                b'(' => {
                    self.i += 1;
                    let v = self.sum(deep + 1)?;
                    (self.peek() == b')').then(|| { self.i += 1; v })
                }
                _ => {
                    let from = self.i;
                    let mut dots = 0;
                    while let Some(c) = self.t.get(self.i).filter(|c| c.is_ascii_digit() || **c == b'.') {
                        dots += (*c == b'.') as u32;
                        if dots > 1 { break; }
                        self.i += 1;
                    }
                    let s = std::str::from_utf8(&self.t[from..self.i]).ok()?;
                    if s == "." { None } else { s.parse().ok() }
                }
            }
        }
        fn term(&mut self, deep: u32) -> Option<f64> {
            let mut v = self.atom(deep)?;
            loop {
                let op = self.peek();
                if !matches!(op, b'*' | b'/' | b'%') { return Some(v); }
                self.i += 1;
                let r = self.atom(deep)?;
                if op != b'*' && r == 0.0 { return None; }
                v = match op { b'*' => v * r, b'/' => v / r, _ => v % r };
            }
        }
        fn sum(&mut self, deep: u32) -> Option<f64> {
            let mut v = self.term(deep)?;
            loop {
                let op = self.peek();
                if !matches!(op, b'+' | b'-') { return Some(v); }
                self.i += 1;
                let r = self.term(deep)?;
                v = if op == b'+' { v + r } else { v - r };
            }
        }
    }
    let t = expr.replace(['x', 'X', '×'], "*").replace('÷', "/");
    if !t.bytes().all(|c| b"0123456789+-*/%.()".contains(&c) || c.is_ascii_whitespace()) || !t.bytes().any(|c| c.is_ascii_digit()) { return None; }
    let mut p = P { t: t.as_bytes(), i: 0 };
    let v = p.sum(0)?;
    (p.peek() == 0 && p.i == t.len() && v.is_finite()).then_some(v)
}
fn conversion(s: &str) -> Option<Item> {
    let n = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*c == '-' && *i == 0))).map_or(s.len(), |c| c.0);
    let v: f64 = s[..n].parse().ok().filter(|_| !s[..n].ends_with('.') && !s[..n].starts_with('.'))?;
    let w: Vec<&str> = s[n..].split_whitespace().collect();
    let [a, "to" | "in", b] = w[..] else { return None };
    let unit = |u: &str| Some(match u {
        "mm" => ('l', 0.001), "cm" => ('l', 0.01), "m" => ('l', 1.0), "km" => ('l', 1000.0), "in" => ('l', 0.0254), "ft" => ('l', 0.3048), "mi" => ('l', 1609.344),
        "g" => ('m', 0.001), "kg" => ('m', 1.0), "lb" => ('m', 0.45359237), "oz" => ('m', 0.0283495), "ml" => ('v', 0.001), "l" => ('v', 1.0), "gal" => ('v', 3.78541),
        "ms" => ('s', 0.001), "s" => ('s', 1.0), "min" => ('s', 60.0), "h" => ('s', 3600.0), "c" | "°c" | "f" | "°f" => ('t', 1.0), _ => return None,
    });
    let (ua, ub) = (unit(a)?, unit(b)?);
    if ua.0 != ub.0 { return None; }
    let r = if ua.0 == 't' {
        let c = if a.ends_with('f') { (v - 32.0) * 5.0 / 9.0 } else { v };
        if b.ends_with('f') { c * 9.0 / 5.0 + 32.0 } else { c }
    } else { v * ua.1 / ub.1 };
    Some(item(format!("{} {b}", js(digits(r, 7))), "Unit conversion", "link", Run::Copy(js(r))))
}
fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

// ── results ──

pub const LOCK: &str = "sh ~/.config/quickshell/MacLock/lock-via-ipc.sh";
const SLEEP: &str = "sh ~/.config/quickshell/MacLock/lock-via-ipc.sh; sleep 0.5; systemctl suspend";
const LOGOUT: &str = "if command -v uwsm >/dev/null 2>&1 && uwsm check is-active >/dev/null 2>&1; then uwsm stop; else hyprctl dispatch 'hl.dsp.exit()' || hyprctl dispatch exit; fi";
pub fn actions(q: &str) -> Vec<Item> {
    let s = q.trim().to_lowercase();
    [("Lock Screen", "lock", false, Run::Sh(LOCK)), ("Sleep", "moon", false, Run::Sh(SLEEP)), ("System Settings…", "gear", false, Run::Settings), ("Log Out", "logout", true, Run::Sh(LOGOUT)),
     ("Restart", "restart", true, Run::Sh("systemctl reboot")), ("Shut Down", "power", true, Run::Sh("systemctl poweroff"))]
        // matched on the translated title, as actionItems does
        .into_iter().map(|a| (tr(a.0), a.1, a.2, a.3)).filter(|a| a.0.to_lowercase().contains(&s)).map(|a| Item { confirm: a.2, ..item(a.0, tr("Action"), a.1, a.3) }).collect()
}
/// "file abc" → "abc"
pub fn file_query(q: &str) -> Option<&str> {
    let n = q.get(..4).filter(|p| p.eq_ignore_ascii_case("file") || p.eq_ignore_ascii_case("find"))?.len();
    q[n..].starts_with(char::is_whitespace).then(|| q[n..].trim())
}
fn rel_time(t: u64) -> String {
    let d = (now_ms() / 1000).saturating_sub(t);
    let r = |k: u64| (d + k / 2) / k;
    match d {
        0..90 => tr("Just now"),
        90..3600 => format!("{} {}", r(60), tr("min ago")),
        3600..86400 => format!("{} {}", r(3600), tr(if r(3600) == 1 { "hour ago" } else { "hours ago" })),
        86400..172_800 => tr("Yesterday"),
        172_800..2_592_000 => format!("{} {}", r(86400), tr("days ago")),
        _ => local(t, "%-d %b %Y"),
    }
}
fn local(t: u64, f: &str) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&(t as libc::time_t), &mut tm) };
    let (Ok(f), mut b) = (std::ffi::CString::new(f), [0u8; 96]) else { return String::new() };
    let n = unsafe { libc::strftime(b.as_mut_ptr().cast(), b.len(), f.as_ptr(), &tm) };
    String::from_utf8_lossy(&b[..n]).into_owned()
}
fn path_item(p: &str, dir: bool, pre: &str) -> Item {
    let home = std::env::var("HOME").unwrap_or_default();
    let shown = match p.strip_prefix(&home) { Some(r) if r.starts_with('/') && !home.is_empty() => format!("~{r}"), _ => p.into() };
    let name = p.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(p);
    let sub = if pre.is_empty() { shown } else { format!("{pre} · {shown}") };
    Item { path: true, ..item(name, sub, if dir { "folder" } else { "doc" }, Run::Path(p.into())) }
}
/// the plain search field
pub fn home(q: &str, d: &Finds, set: &Settings) -> Vec<Item> {
    let none = |t: &str| vec![item(tr(t), tr("Files"), "folder", Run::Nothing)];
    if let Some(fq) = file_query(q) {
        if fq.is_empty() {
            return match &d.recents {
                None => none("Loading recent files…"),
                Some(r) if r.is_empty() => none("No recent files"),
                Some(r) => r.iter().take(40).map(|r| path_item(&r.path, r.dir, &rel_time(r.time))).collect(),
            };
        }
        return match &d.files {
            Some((w, _)) if *w != fq.to_lowercase() => none("Searching files…"),
            None => none("Searching files…"),
            Some((_, v)) if v.is_empty() => none("No matching files"),
            Some((_, v)) => v.iter().take(60).map(|p| path_item(p, false, "")).collect(),
        };
    }
    let s = q.trim().to_lowercase();
    if s.is_empty() { return vec![]; }
    let mut out: Vec<Item> = apps::search(&d.apps, &set.usage, q).into_iter().take(4).map(|i| {
        let a = &d.apps[i];
        Item { icon: if a.icon.is_empty() { apps::NONE.into() } else { a.icon.clone() }, ..item(&a.name, if a.generic.is_empty() { tr("Application") } else { a.generic.clone() }, "", Run::App(a.id.clone())) }
    }).collect();
    if let Some(c) = conversion(&s) {
        out.insert(0, c);
    } else if s.starts_with('=') || s.contains(['+', '*', '/', '%', 'x', '×', '÷', '(', ')']) {
        if let Some(v) = calc(s.strip_prefix('=').unwrap_or(&s)) {
            out.insert(0, item(js(digits(v, 10)), tr("Calculator · Return to copy"), "search", Run::Copy(js(v))));
        }
    }
    let wins = d.windows.iter().filter_map(|w| {
        let app = apps::lookup(&d.apps, &w.class);
        let name = app.map_or("", |a| &a.name);
        let label = [w.title.as_str(), name, &w.class].into_iter().find(|s| !s.is_empty()).unwrap_or("").to_owned();
        if !format!("{label} {} {name}", w.class).to_lowercase().contains(&s) { return None; }
        Some(Item { icon: app.map_or(String::new(), |a| a.icon.clone()), ..item(label, tr("Open Window"), "layers", Run::Window(w.clone())) })
    }).take(4);
    for w in wins { if out.len() < 6 { out.push(w); } }
    for a in actions(q) { if out.len() < 6 && a.title.to_lowercase().starts_with(&s) { out.push(a); } }
    if out.len() < 7 {
        out.push(item(format!("{}{}”", tr("Search the web for “"), q.trim()), tr("Web Search · Return to open"), "search", Run::Web(format!("https://search.brave.com/search?q={}", encode(q.trim())))));
    }
    out.truncate(8);
    out
}

// ── carrying it out ──

pub fn run(r: Run, m: &Model, s: &Shared) {
    match r {
        // the Settings window is opened by whoever asked
        Run::Nothing | Run::Settings => {}
        Run::App(id) => {
            let Some(a) = m.find.apps.iter().find(|a| a.id == id) else { return };
            if let Some(c) = apps::command(a, &m.set.terminal) { spawn(c); }
            let mut u = m.set.usage.clone();
            *u.entry(id).or_insert(0) += 1;
            store(&[("appUsage", u.iter().map(|(k, v)| (k.clone(), (*v).into())).collect::<serde_json::Map<_, _>>().into())]);
            s.update(|m| m.set.usage = u);
        }
        Run::Sh(c) => sh(c),
        Run::Copy(t) => spawn(vec!["wl-copy".into(), "--".into(), t]),
        Run::Web(u) => spawn(vec!["xdg-open".into(), u]),
        Run::Window(w) => focus(w),
        Run::Path(p) => spawn(vec!["bash".into(), config_dir().join("quickshell/MacShell/assets/open-path.sh").to_string_lossy().into_owned(), p]),
        Run::Clip(id, paste) => {
            sh(&format!("cliphist decode {id} | wl-copy"));
            if paste { paste_soon(); }
        }
        Run::ClipOpen(c) if c.kind == ClipKind::Url => {
            let www = c.text.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("www."));
            spawn(vec!["xdg-open".into(), if www { format!("https://{}", c.text) } else { c.text }]);
        }
        Run::ClipOpen(c) => {
            let l = c.label.to_lowercase();
            let ext = if c.kind == ClipKind::Image { ["png", "jpeg", "jpg", "webp", "gif", "bmp"].into_iter().find(|e| l.contains(e)).unwrap_or("png") } else { "txt" };
            let script = "d=\"${XDG_RUNTIME_DIR:-/tmp}/macshell-clip\"; mkdir -p \"$d\"; f=\"$d/clip-$1.$2\"; cliphist decode \"$1\" > \"$f\" && exec xdg-open \"$f\"";
            spawn(["sh", "-c", script, "sh", &c.id.to_string(), ext].map(String::from).to_vec());
        }
        Run::Emoji(e) => {
            let mut r = vec![e.clone()];
            r.extend(m.set.emoji_recent.iter().filter(|x| **x != e).take(23).cloned());
            store(&[("emojiRecent", r.clone().into())]);
            s.update(|m| m.set.emoji_recent = r);
            spawn(["sh", "-c", "printf %s \"$1\" | wl-copy", "sh", &e].map(String::from).to_vec());
            if m.set.clip_paste { paste_soon(); }
        }
    }
}
/// Hyprland refuses to focus a window while a layer holds the keyboard, so wait until ours is gone
pub fn focus(w: Win) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        let clean = |s: &str| s.replace(['\\', '"', '\''], "");
        let target = if w.addr.is_empty() { format!("class:^({})$", clean(&w.class)) } else { format!("address:{}", clean(&w.addr)) };
        let ws = if w.ws > 0 { format!("hl.dispatch(hl.dsp.focus({{ workspace = \"{}\" }})); ", w.ws) } else { String::new() };
        sys::run("hyprctl", &["eval", &format!("{ws}hl.dispatch(hl.dsp.focus({{ window = \"{target}\" }})); hl.dispatch(hl.dsp.window.bring_to_top())")]);
    });
}
/// into the application that had the focus before; terminals want Shift as well
fn paste_soon() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(230));
        let w = json("activewindow").unwrap_or_default();
        let term = app_kind(&w["class"].as_str().unwrap_or("").to_lowercase()) == "terminal";
        if let super::list::Act::Sh(c) = keys(w["address"].as_str().unwrap_or(""), if term { &["ctrl", "shift"] } else { &["ctrl"] }, "v") { sh(&c); }
    });
}

// ── gathering ──

pub fn windows() -> Vec<Win> {
    let mut v: Vec<(i64, Win)> = json("clients").and_then(|v| v.as_array().cloned()).into_iter().flatten().filter(|c| c["mapped"] != false).map(|c| {
        let t = |k: &str| c[k].as_str().unwrap_or("").to_owned();
        (c["focusHistoryID"].as_i64().unwrap_or(i64::MAX), Win { addr: t("address"), class: t("class"), title: t("title"), ws: c["workspace"]["id"].as_i64().unwrap_or(0) })
    }).collect();
    v.sort_by_key(|w| w.0);
    v.into_iter().map(|w| w.1).collect()
}
/// Spotlight was opened
pub fn refresh(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        // have them ready before the emoji panel is opened
        std::thread::spawn(|| (super::text::emoji_font(), emoji().len()));
        let w = Arc::new(windows());
        s.update(|m| m.find.windows = w);
        let l = apps::refresh(&s);
        apps::load_icons(l.iter().filter(|a| !a.hidden).map(|a| a.icon.clone()).collect(), &s);
    });
}
pub fn recents(s: &Shared) {
    let s = s.clone();
    s.update(|m| m.find.recents = None);
    std::thread::spawn(move || {
        let script = config_dir().join("quickshell/MacShell/assets/recent-files.sh");
        let out = sys::run("bash", &[&script.to_string_lossy(), "40"]).unwrap_or_default();
        let v = String::from_utf8_lossy(&out).lines().filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            Some(Recent { time: f.next()?.parse().ok()?, dir: f.next()? == "d", path: f.next().filter(|p| !p.is_empty())?.into() })
        }).collect();
        s.update(|m| m.find.recents = Some(Arc::new(v)));
    });
}
/// one search at a time, started once typing has paused
pub fn files(s: &Shared, q: &str) {
    static TX: OnceLock<Mutex<mpsc::Sender<String>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<String>();
        let s = s.clone();
        std::thread::spawn(move || {
            let mut next = None;
            while let Some(mut q) = next.take().or_else(|| rx.recv().ok()) {
                while let Ok(n) = rx.recv_timeout(Duration::from_millis(260)) { q = n; }
                let script = "find \"$HOME\" \\( -type f -o -type d \\) -iname \"*$1*\" -not -path '*/.cache/*' -not -path '*/.local/share/Trash/*' -not -path '*/.git/*' -not -path '*/node_modules/*' 2>/dev/null | head -n 60";
                let out = sys::run("sh", &["-c", script, "sh", &q]).unwrap_or_default();
                next = rx.try_iter().last();
                if next.is_none() {
                    let v = String::from_utf8_lossy(&out).lines().map(String::from).collect();
                    s.update(|m| m.find.files = Some((q, Arc::new(v))));
                }
            }
        });
        Mutex::new(tx)
    });
    if let Ok(t) = tx.lock() { let _ = t.send(q.to_lowercase()); }
}
/// text for the search field
pub fn paste(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        let Some(t) = sys::run("wl-paste", &["-n", "-t", "text"]) else { return };
        let t: String = String::from_utf8_lossy(&t).chars().map(|c| if c.is_control() { ' ' } else { c }).take(2000).collect();
        s.update(|m| m.find.pasted = (m.find.pasted.0 + 1, t));
    });
}

// ── clipboard history ──

fn when(t: u64, h24: bool) -> String {
    let tm = if h24 { local(t, "%H:%M") } else { format!("{}{}", local(t, "%-I:%M "), local(t, "%H").parse::<u8>().map_or("", |h| if h < 12 { "am" } else { "pm" })) };
    let day = |t: u64| local(t, "%F");
    let today = strf("%F", None);
    // noon of today, a day back
    let y = local((now_ms() / 1000).saturating_sub(local(now_ms() / 1000, "%H").parse::<u64>().unwrap_or(0) * 3600 + 3600 * 12), "%F");
    if day(t) == today { format!("Copied {tm}") } else if day(t) == y { format!("Copied Yesterday, {tm}") } else { format!("{}{}, {tm}", tr("Copied "), local(t, "%-d %b")) }
}
fn clip(id: u64, text: &str, time: Option<u64>, h24: bool) -> Clip {
    let low = text.to_lowercase();
    let bare = !text.contains(char::is_whitespace);
    let image = text.strip_prefix("[[ binary data ").and_then(|t| t.strip_suffix(" ]]")).and_then(|t| {
        let w: Vec<&str> = t.split(' ').collect();
        let [n, unit, kind, size] = w[..] else { return None };
        size.split_once('x').filter(|s| s.0.parse::<u32>().is_ok() && s.1.parse::<u32>().is_ok())?;
        Some((format!("Image {}", size.replace('x', "×")), format!("Image • {} • {n} {unit}", kind.to_uppercase())))
    });
    let hex = text.strip_prefix('#').filter(|h| matches!(h.len(), 3 | 6 | 8) && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let url = bare && ((["http://", "https://", "ftp://"].iter().any(|p| low.starts_with(p) && low.len() > p.len())) || (low.starts_with("www.") && low[4..].contains('.')));
    let (kind, title, label) = if let Some((t, l)) = image {
        (ClipKind::Image, t, l)
    } else if url {
        let host = text.split_once("://").map_or(text, |u| u.1).split(['/', '?', '#']).next().unwrap_or("");
        (ClipKind::Url, text.into(), format!("URL • {host}"))
    } else if let Some(h) = hex {
        // Qt reads eight digits as #aarrggbb
        let six = match h.len() { 3 => h.chars().flat_map(|c| [c, c]).collect(), 8 => h[2..].to_owned(), _ => h.to_owned() };
        (ClipKind::Color(super::model::rgb(&format!("#{six}")).unwrap_or_default()), text.into(), "Color".into())
    } else {
        (ClipKind::Text, text.into(), tr("Text"))
    };
    let sub = time.map_or(label.clone(), |t| format!("{label} • {}", when(t, h24)));
    Clip { id, text: text.into(), kind, title, label, sub }
}
/// entries for pictures and tests
pub fn samples() -> Vec<Clip> {
    ["Some copied text", "https://archlinux.org/packages/", "#8e8e93", "a longer line that does not fit into the row because it simply goes on and on and on, with no end in sight", "[[ binary data 12 KiB png 640x480 ]]"]
        .iter().enumerate().map(|(i, t)| clip(i as u64 + 1, t, None, true)).collect()
}
fn times_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/macbar/clip-times")
}
pub fn thumb(id: u64) -> Option<Pic> {
    thumbs().lock().ok()?.get(&id).cloned().flatten()
}
fn thumbs() -> &'static Mutex<std::collections::HashMap<u64, Option<Pic>>> {
    static T: OnceLock<Mutex<std::collections::HashMap<u64, Option<Pic>>>> = OnceLock::new();
    T.get_or_init(Default::default)
}
pub fn clips(s: &Shared) {
    let s = s.clone();
    std::thread::spawn(move || {
        let Some(out) = sys::run("cliphist", &["list"]) else {
            let missing = !["/usr/bin", "/usr/local/bin"].iter().any(|d| std::path::Path::new(d).join("cliphist").exists()) && sys::run("sh", &["-c", "command -v cliphist"]).is_none();
            return s.update(|m| (m.find.clip_missing, m.find.clips) = (missing, Some(Default::default())));
        };
        let seen = std::fs::read_to_string(times_file()).unwrap_or_default();
        let times: std::collections::HashMap<&str, u64> = seen.lines().filter_map(|l| { let (a, b) = l.split_once('\t')?; Some((a, b.parse().ok()?)) }).collect();
        let h24 = s.get().set.use24h;
        let now = now_ms() / 1000;
        let v: Vec<Clip> = String::from_utf8_lossy(&out).lines().take(300).filter_map(|l| {
            let (id, t) = l.split_once('\t')?;
            Some(clip(id.parse().ok()?, t, Some(times.get(id).copied().unwrap_or(now)), h24))
        }).collect();
        let pics: Vec<u64> = v.iter().filter(|c| c.kind == ClipKind::Image).take(30).map(|c| c.id).filter(|i| thumbs().lock().is_ok_and(|t| !t.contains_key(i))).collect();
        s.update(|m| (m.find.clip_missing, m.find.clips) = (false, Some(Arc::new(v))));
        for id in pics {
            let p = sys::run("cliphist", &["decode", &id.to_string()]).and_then(|d| super::tray::picture(d, 150, true)).map(|p| Pic(Arc::new(p)));
            if let Ok(mut t) = thumbs().lock() { t.insert(id, p); }
            s.update(|m| m.find.rev += 1);
        }
    });
}
pub fn filter(c: &[Clip], q: &str) -> Vec<Clip> {
    let q = q.trim().to_lowercase();
    c.iter().filter(|c| q.is_empty() || c.text.to_lowercase().contains(&q) || c.label.to_lowercase().contains(&q)).take(150).cloned().collect()
}
pub fn clip_delete(s: &Shared, id: u64) {
    s.update(|m| if let Some(c) = &mut m.find.clips { Arc::make_mut(c).retain(|c| c.id != id) });
    sh(&format!("printf '%s\\t\\n' {id} | cliphist delete; rm -f \"$HOME/.cache/macbar/clip/{id}.img\""));
}
pub fn clip_clear(s: &Shared) {
    s.update(|m| m.find.clips = Some(Default::default()));
    sh("cliphist wipe; rm -f \"$HOME/.cache/macbar/clip-times\" \"$HOME/.cache/macbar/clip/\"*");
}
/// record what is copied, unless somebody else already does
pub fn watch_clipboard() -> Vec<std::process::Child> {
    let taken = std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|p| {
        std::fs::read(p.path().join("cmdline")).is_ok_and(|c| { let c = String::from_utf8_lossy(&c).into_owned(); c.split('\0').next().is_some_and(|a| a.rsplit('/').next() == Some("wl-paste")) && c.contains("cliphist") })
    });
    if taken { return vec![]; }
    if let Some(d) = times_file().parent() { let _ = std::fs::create_dir_all(d); }
    let store = "cliphist store; id=$(cliphist list | head -n1 | cut -f1); t=\"$HOME/.cache/macbar/clip-times\"; [ -n \"$id\" ] && [ \"$id\" != \"$(tail -n1 \"$t\" 2>/dev/null | cut -f1)\" ] && printf '%s\\t%s\\n' \"$id\" \"$(date +%s)\" >> \"$t\"";
    ["text", "image"].iter().filter_map(|t| helper(&["wl-paste", "--type", t, "--watch", "sh", "-c", store, "sh"])).collect()
}

// ── emoji ──

pub struct Emoji {
    pub ch: String,
    pub name: String,
    extra: String,
    pub cat: usize,
    text: String,
}
pub fn emoji() -> &'static [Emoji] {
    static L: OnceLock<Vec<Emoji>> = OnceLock::new();
    L.get_or_init(|| system_emoji().unwrap_or_else(|| {
        let f = std::fs::read_to_string(config_dir().join("quickshell/MacShell/EmojiData.js")).unwrap_or_default();
        bundled(&f).unwrap_or_default()
    }))
}
fn make(ch: &str, name: &str, extra: &str, cat: usize) -> Emoji {
    Emoji { ch: ch.into(), name: name.into(), extra: extra.into(), cat, text: format!("{name} {extra}").to_lowercase() }
}
fn bundled(js: &str) -> Option<Vec<Emoji>> {
    let s = &js[js.find("var list = ")? + 11..];
    let mut d = serde_json::Deserializer::from_str(s).into_iter::<serde_json::Value>();
    let v = d.next()?.ok()?;
    Some(v.as_array()?.iter().filter_map(|e| Some(make(e[0].as_str()?, e[1].as_str()?, e[2].as_str()?, e[3].as_u64()? as usize))).collect())
}
/// the complete list of the system's Unicode files, if they are installed
fn system_emoji() -> Option<Vec<Emoji>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let test = ["/usr/share/unicode/emoji/emoji-test.txt", "/usr/share/unicode/ucd/emoji/emoji-test.txt", "/usr/share/unicode-emoji/emoji-test.txt", "/usr/local/share/unicode/emoji/emoji-test.txt", &format!("{home}/.local/share/unicode/emoji-test.txt")]
        .iter().find_map(|f| std::fs::read_to_string(f).ok())?;
    let cldr: String = ["annotations", "annotationsDerived"].iter().filter_map(|d| {
        ["/usr/share/unicode/cldr/common", "/usr/share/unicode-cldr/common", "/usr/share/cldr/common", "/usr/share/unicode/cldr"].iter().find_map(|b| std::fs::read_to_string(format!("{b}/{d}/en.xml")).ok())
    }).collect();
    Some(from_unicode(&test, &cldr)).filter(|l| l.len() >= 800)
}
fn from_unicode(test: &str, cldr: &str) -> Vec<Emoji> {
    let mut words: std::collections::HashMap<String, String> = Default::default();
    for l in cldr.split("<annotation cp=\"").skip(1) {
        let Some((cp, r)) = l.split_once('"') else { continue };
        let Some((attr, r)) = r.split_once('>') else { continue };
        if attr.contains("type=") { continue; }
        let t = r.split('<').next().unwrap_or("").replace(" | ", " ").replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
        let w = words.entry(cp.replace('\u{fe0f}', "")).or_default();
        if !w.is_empty() { w.push(' '); }
        w.push_str(&t);
    }
    let groups = ["Smileys & Emotion", "People & Body", "Animals & Nature", "Food & Drink", "Travel & Places", "Activities", "Objects", "Symbols", "Flags"];
    let (mut cat, mut out) = (None, vec![]);
    for l in test.lines() {
        if let Some(g) = l.strip_prefix("# group: ") { cat = groups.iter().position(|x| *x == g.trim()); }
        let (Some(c), false, Some((a, b))) = (cat, l.starts_with('#'), l.split_once('#')) else { continue };
        if a.split(';').nth(1).map(str::trim) != Some("fully-qualified") { continue; }
        // "😀 E1.0 grinning face"
        let mut w = b.trim().splitn(3, ' ');
        let (Some(ch), Some(_), Some(name)) = (w.next(), w.next(), w.next()) else { continue };
        if name.contains("skin tone") { continue; }
        out.push(make(ch, name.trim(), words.get(&ch.replace('\u{fe0f}', "")).map_or("", |s| s), c));
    }
    out
}
/// matches, else one category (0 = recently used)
pub fn emoji_items(l: &[Emoji], recent: &[String], q: &str, cat: usize) -> Vec<usize> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return if cat == 0 { recent.iter().filter_map(|r| l.iter().position(|e| e.ch == *r)).collect() } else { (0..l.len()).filter(|i| l[*i].cat == cat - 1).collect() };
    }
    let mut v: Vec<(u8, usize)> = l.iter().enumerate().filter_map(|(i, e)| {
        let p = e.text.find(&q)?;
        let n = e.name.to_lowercase();
        // the exact name, its beginning, an exact keyword, a word of the name, anything else
        Some((if n == q { 0 } else if n.starts_with(&q) { 1 } else if format!(" {} ", e.extra).contains(&format!(" {q} ")) { 2 } else if n.contains(&format!(" {q}")) { 3 } else if p == 0 { 4 } else { 5 }, i))
    }).collect();
    v.sort();
    v.into_iter().take(240).map(|h| h.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sums() {
        let c = |s: &str| calc(s).map(|v| js(digits(v, 10)));
        for (q, r) in [("2+3*4", "14"), ("(2+3)*4", "20"), ("10/4", "2.5"), ("0.1+0.2", "0.3"), ("7%4", "3"), ("-3x-2", "6"), ("2 × 3 ÷ 4", "1.5"), (".5+1.", "1.5"), ("10/3", "3.333333333"), ("99999999999*99999999999*10", "1e+23")] {
            assert_eq!(c(q).as_deref(), Some(r), "{q}");
        }
        for q in ["1/0", "2+", "(1", "1..2+1", "abc", "()", "1 2", "+"] { assert_eq!(c(q), None, "{q}"); }
        assert_eq!(calc(&"(".repeat(100_000)), None);
        let v = |s: &str| conversion(s).map(|i| i.title);
        assert_eq!(v("10 km to mi").as_deref(), Some("6.213712 mi"));
        assert_eq!(v("100 f in c").as_deref(), Some("37.77778 c"));
        assert_eq!(v("5kg to lb").as_deref(), Some("11.02311 lb"));
        assert_eq!((v("5 kg to km"), v("kg to lb"), v("5 kg")), (None, None, None));
    }
    #[test]
    fn home_mixes_everything() {
        let set = Settings { usage: Default::default(), ..Settings::load() };
        let app = |n: &str| App { id: n.to_lowercase(), name: n.into(), icon: "i".into(), exec: vec!["x".into()], ..Default::default() };
        let mut d = Finds { apps: Arc::new(vec![app("Sleeper"), app("Slack")]), windows: Arc::new(vec![Win { title: "sleep notes".into(), class: "slack".into(), ..Default::default() }]), ..Default::default() };
        let t = |q: &str, d: &Finds| home(q, d, &set).into_iter().map(|i| format!("{}|{}", i.title, i.sub)).collect::<Vec<_>>();
        assert_eq!(t("Sleep", &d), ["Sleeper|Application", "sleep notes|Open Window", "Sleep|Action", "Search the web for “Sleep”|Web Search · Return to open"]);
        assert_eq!(t("3*3", &d)[0], "9|Calculator · Return to copy");
        assert!(t("  ", &d).is_empty());
        assert_eq!(t("file ", &d), ["Loading recent files…|Files"]);
        assert_eq!(t("find Abc", &d), ["Searching files…|Files"]);
        d.files = Some(("abc".into(), Arc::new(vec!["/x/abc.txt".into()])));
        assert_eq!(t("find Abc", &d), ["abc.txt|/x/abc.txt"]);
        // "filet" is a word, not a file search
        assert_eq!(file_query("filet x"), None);
        let Run::Web(u) = home("ă b&c", &d, &set).pop().unwrap().run else { panic!() };
        assert!(u.ends_with("?q=%C4%83%20b%26c"));
    }
    #[test]
    fn clipboard_entries_are_told_apart() {
        let k = |t: &str| { let c = clip(1, t, None, true); (c.kind, c.title, c.sub) };
        assert_eq!(k("[[ binary data 12 KiB png 640x480 ]]"), (ClipKind::Image, "Image 640×480".into(), "Image • PNG • 12 KiB".into()));
        assert_eq!(k("https://a.b/c?d"), (ClipKind::Url, "https://a.b/c?d".into(), "URL • a.b".into()));
        assert_eq!(k("#f00").0, ClipKind::Color([1.0, 0.0, 0.0]));
        assert_eq!((k("#ff").0, k("see https://a.b").0, k("https://").0), (ClipKind::Text, ClipKind::Text, ClipKind::Text));
        let now = now_ms() / 1000;
        assert!(when(now, true).starts_with("Copied ") && !when(now, true).contains(','));
        assert!(when(now - 86400, true).starts_with("Copied Yesterday, "));
        assert!(when(now - 5 * 86400, false).ends_with('m'));
    }
    #[test]
    fn emoji_are_found() {
        let l = bundled(&std::fs::read_to_string(config_dir().join("quickshell/MacShell/EmojiData.js")).unwrap_or_default());
        if let Some(l) = l {
            assert!(l.len() > 1500);
            assert_eq!(l[emoji_items(&l, &[], "grinning face", 0)[0]].ch, "😀");
            assert_eq!(emoji_items(&l, &["😀".into(), "?".into()], "", 0).len(), 1);
            assert!(emoji_items(&l, &[], "", 9).iter().all(|i| l[*i].cat == 8));
        }
        let t = "# group: Component\n1F3FB ; component # x E1.0 light\n# group: Flags\n1F3C1 ; fully-qualified # 🏁 E0.6 chequered flag\n1F3C1 ; unqualified # 🏁 E0.6 no\n";
        let l = from_unicode(t, "<annotation cp=\"🏁\">race | finish</annotation><annotation cp=\"🏁\" type=\"tts\">x</annotation>");
        assert_eq!((l.len(), l[0].cat, l[0].text.as_str()), (1, 8, "chequered flag race finish"));
    }
}
