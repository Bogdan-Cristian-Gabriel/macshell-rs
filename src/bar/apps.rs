//! Installed applications and their icons.

use super::model::Pic;
use super::sources::Shared;
use super::tray;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, PartialEq, Debug, Default)]
pub struct App {
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: Vec<String>,
    pub cats: Vec<String>,
    pub icon: String,
    pub exec: Vec<String>,
    pub terminal: bool,
    pub dir: String,
    pub class: String,
    /// NoDisplay: known, but not offered
    pub hidden: bool,
}

pub fn data_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or(home.join(".local/share"))];
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or("/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').map(PathBuf::from));
    v
}

/// arguments of an Exec line, without the %f, %u ... placeholders
fn argv(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (vec![], String::new(), false, false);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            '\\' if quoted => cur.extend(it.next()),
            '%' => if it.next() == Some('%') { cur.push('%') },
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() { out.push(std::mem::take(&mut cur)); }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() { out.push(cur); }
    out
}
fn unescape(s: &str) -> String {
    let (mut o, mut it) = (String::new(), s.chars());
    while let Some(c) = it.next() {
        if c != '\\' { o.push(c); continue; }
        match it.next() { Some('s') => o.push(' '), Some('n') => o.push('\n'), Some('t') => o.push('\t'), Some('\\') => o.push('\\'), Some(x) => o.extend(['\\', x]), None => {} }
    }
    o
}
fn parse(id: &str, text: &str, lang: &str) -> Option<App> {
    let mut a = App { id: id.into(), ..Default::default() };
    // a translated value beats the plain one, "ro_RO" beats "ro"
    let mut best: HashMap<&str, u8> = HashMap::new();
    let short = lang.split('_').next().unwrap_or("");
    let list = |v: &str| v.split(';').map(str::trim).filter(|x| !x.is_empty()).map(unescape).collect::<Vec<_>>();
    for l in text.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('[')) {
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let (k, rank) = match k.split_once('[') {
            Some((k, l)) => match l.trim_end_matches(']') { l if l == lang => (k, 2), l if l == short => (k, 1), _ => continue },
            None => (k, 0),
        };
        if best.get(k).is_some_and(|b| *b > rank) { continue; }
        best.insert(k, rank);
        match k {
            "Name" => a.name = unescape(v),
            "GenericName" => a.generic = unescape(v),
            "Comment" => a.comment = unescape(v),
            "Keywords" => a.keywords = list(v),
            "Categories" => a.cats = list(v),
            "Icon" => a.icon = unescape(v),
            "Exec" => a.exec = argv(&unescape(v)),
            "Terminal" => a.terminal = v == "true",
            "Path" => a.dir = unescape(v),
            "StartupWMClass" => a.class = v.into(),
            "NoDisplay" => a.hidden = v == "true",
            "Hidden" if v == "true" => return None,
            "Type" if v != "Application" => return None,
            _ => {}
        }
    }
    (!a.name.is_empty()).then_some(a)
}

/// every application, by name; the first directory that has an entry wins
pub fn read() -> Vec<App> {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    let lang = lang.split(['.', '@']).next().unwrap_or("").to_owned();
    let mut found: HashMap<String, Option<App>> = HashMap::new();
    for d in data_dirs() {
        let root = d.join("applications");
        let mut stack = vec![(root, String::new())];
        while let Some((d, pre)) = stack.pop() {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
                if p.is_dir() {
                    if pre.matches('-').count() < 4 { stack.push((p, format!("{pre}{name}-"))); }
                } else if let Some(id) = name.strip_suffix(".desktop") {
                    let id = format!("{pre}{id}");
                    if !found.contains_key(&id) {
                        let a = std::fs::read(&p).ok().and_then(|t| parse(&id, &String::from_utf8_lossy(&t), &lang));
                        found.insert(id, a);
                    }
                }
            }
        }
    }
    let mut v: Vec<App> = found.into_values().flatten().collect();
    v.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    v
}

/// the application a window belongs to
pub fn lookup<'a>(l: &'a [App], class: &str) -> Option<&'a App> {
    if class.is_empty() { return None; }
    let c = class.to_lowercase();
    l.iter().find(|a| a.id == class).or_else(|| l.iter().find(|a| a.id.to_lowercase() == c)).or_else(|| l.iter().find(|a| a.class.to_lowercase() == c))
}

const CATS: [(&str, &str); 15] = [
    ("Game", "Games"), ("Office", "Productivity & Finance"), ("Finance", "Productivity & Finance"), ("Network", "Internet & Social"),
    ("WebBrowser", "Internet & Social"), ("Development", "Developer Tools"), ("Graphics", "Graphics & Design"), ("AudioVideo", "Music & Video"),
    ("Audio", "Music & Video"), ("Video", "Music & Video"), ("Education", "Education & Science"), ("Science", "Education & Science"),
    ("Settings", "System"), ("System", "System"), ("Utility", "Utilities"),
];
const ORDER: [&str; 9] = ["Games", "Productivity & Finance", "Internet & Social", "Developer Tools", "Graphics & Design", "Music & Video", "Education & Science", "Utilities", "System"];
pub type Usage = HashMap<String, i64>;

/// Suggestions and the categories, as positions in the list
pub fn sections(l: &[App], u: &Usage) -> Vec<(&'static str, Vec<usize>)> {
    let n = |i: usize| u.get(&l[i].id).copied().unwrap_or(0);
    let shown: Vec<usize> = (0..l.len()).filter(|i| !l[*i].hidden).collect();
    let mut sug: Vec<usize> = shown.iter().copied().filter(|i| n(*i) > 0).collect();
    sug.sort_by_key(|i| -n(*i));
    sug.truncate(10);
    for i in &shown {
        if sug.len() >= 5 { break; }
        if !sug.contains(i) { sug.push(*i); }
    }
    let cat = |a: &App| CATS.iter().find(|c| a.cats.iter().any(|x| x == c.0)).map_or("Utilities", |c| c.1);
    let mut v = vec![("Suggestions", sug)];
    v.extend(ORDER.iter().map(|o| (*o, shown.iter().copied().filter(|i| cat(&l[*i]) == *o).collect::<Vec<_>>())).filter(|s| !s.1.is_empty()));
    v
}
/// best match first
pub fn search(l: &[App], u: &Usage, q: &str) -> Vec<usize> {
    let q = q.trim().to_lowercase();
    if q.is_empty() { return vec![]; }
    let has = |s: &str| s.to_lowercase().contains(&q);
    let mut v: Vec<(i64, usize)> = l.iter().enumerate().filter(|a| !a.1.hidden).filter_map(|(i, a)| {
        let n = a.name.to_lowercase();
        let s = if n == q { 100 } else if n.starts_with(&q) { 80 } else if n.contains(&format!(" {q}")) { 60 } else if n.contains(&q) { 40 }
            else if has(&a.generic) { 25 } else if has(&a.comment) { 10 } else if a.keywords.iter().any(|k| has(k)) { 15 } else { return None };
        Some((s + u.get(&a.id).copied().unwrap_or(0).min(20), i))
    }).collect();
    v.sort_by_key(|h| -h.0);
    v.into_iter().map(|h| h.1).collect()
}

/// command line that starts it; terminal programs run inside the terminal
pub fn command(a: &App, terminal: &str) -> Option<Vec<String>> {
    if a.exec.is_empty() { return None; }
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut v;
    if a.terminal {
        let t = if terminal.trim().is_empty() { "kitty" } else { terminal };
        let script = format!(
            "cd \"$MS_WD\" 2>/dev/null; if command -v {} >/dev/null 2>&1; then exec {t} -e \"$@\"; fi; for tm in kitty alacritty foot wezterm ghostty konsole xterm; do command -v $tm >/dev/null 2>&1 && exec $tm -e \"$@\"; done",
            t.split_whitespace().next().unwrap_or("kitty"));
        v = s(&["env", &format!("MS_WD={}", if a.dir.is_empty() { "." } else { &a.dir }), "sh", "-c", &script, "sh"]);
    } else if Path::new(&a.dir).is_dir() {
        v = s(&["env", "-C", &a.dir]);
    } else {
        v = vec![];
    }
    v.extend(a.exec.iter().cloned());
    Some(v)
}

// ── icons ──

/// size they are kept in; nothing shows them larger
const SIZE: u32 = 96;
const WANT: u32 = 128;
type Cache = Mutex<HashMap<String, Option<Pic>>>;
fn cache() -> &'static Cache {
    static C: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}
/// the choice macshell-start makes: the user's, else GTK's, else a well-known one that is installed
fn theme(roots: &[PathBuf]) -> String {
    if let Some(t) = std::env::var("QS_ICON_THEME").ok().filter(|t| !t.is_empty()) { return t; }
    let there = |t: &String| roots.iter().any(|r| r.join(t).join("index.theme").is_file());
    let gtk = ["gtk-3.0", "gtk-4.0"].iter().find_map(|d| {
        let s = std::fs::read_to_string(super::model::config_dir().join(d).join("settings.ini")).ok()?;
        s.lines().find_map(|l| Some(l.strip_prefix("gtk-icon-theme-name")?.trim_start().strip_prefix('=')?.trim().to_owned()))
    });
    gtk.into_iter().chain(["Papirus-Dark", "Papirus", "WhiteSur-dark", "WhiteSur", "Tela", "Adwaita", "breeze", "Numix"].map(String::from)).find(there).unwrap_or("Adwaita".into())
}
/// theme directories in the order they are searched: (theme rank, cost of the size, directory)
fn icon_dirs() -> &'static Vec<Vec<(u32, PathBuf)>> {
    static D: std::sync::OnceLock<Vec<Vec<(u32, PathBuf)>>> = std::sync::OnceLock::new();
    D.get_or_init(|| {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let mut roots = vec![home.join(".icons")];
        roots.extend(data_dirs().into_iter().map(|d| d.join("icons")));
        roots.push("/usr/share/icons".into());
        let (mut todo, mut names) = (vec![theme(&roots)], vec![]);
        while let Some(n) = todo.pop() {
            if names.contains(&n) || n == "hicolor" { continue; }
            let inherits = roots.iter().find_map(|r| std::fs::read_to_string(r.join(&n).join("index.theme")).ok()).and_then(|t| t.lines().find_map(|l| l.strip_prefix("Inherits=").map(String::from)));
            todo.extend(inherits.iter().flat_map(|i| i.split(',').rev()).map(|s| s.trim().to_owned()));
            names.push(n);
        }
        names.push("hicolor".into());
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<_> = names.iter().map(|n| {
            let mut v = vec![];
            for t in roots.iter().map(|r| r.join(n)).filter(|t| seen.insert(t.clone())) {
                // <size>/<context> or <context>/<size>
                for a in std::fs::read_dir(t).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
                    for b in std::fs::read_dir(a.path()).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
                        let size = |s: std::ffi::OsString| { let s = s.to_string_lossy().into_owned(); if s.starts_with("scalable") { Some(0) } else { s.split(['x', '@']).next()?.parse::<u32>().ok() } };
                        let cost = match size(a.file_name()).or(size(b.file_name())) {
                            Some(WANT) => 0,
                            Some(0) => 1,
                            Some(s) if s > WANT => 2 + s - WANT,
                            Some(s) => 1000 + WANT - s,
                            None => 3000,
                        };
                        v.push((cost, b.path()));
                    }
                }
            }
            v.sort();
            v
        }).collect();
        out.push(data_dirs().into_iter().map(|d| (0, d.join("pixmaps"))).chain([(0, "/usr/share/pixmaps".into())]).collect());
        out
    })
}
fn file(name: &str) -> Option<PathBuf> {
    let mut n = name;
    loop {
        for theme in icon_dirs() {
            for (_, d) in theme {
                for x in ["svg", "png"] {
                    let p = d.join(format!("{n}.{x}"));
                    if p.is_file() { return Some(p); }
                }
            }
        }
        // "org-foo-bar" → "org-foo", as Qt does
        n = &n[..n.rfind('-')?];
    }
}
fn load(name: &str) -> Option<Pic> {
    picture(name, SIZE).map(|p| Pic(Arc::new(p)))
}
/// an icon by name or path, `size` pixels large; not kept
pub fn picture(name: &str, size: u32) -> Option<resvg::tiny_skia::Pixmap> {
    let name = name.strip_prefix("file://").unwrap_or(name);
    let p = if name.starts_with('/') { PathBuf::from(name) } else { file(name)? };
    let d = std::fs::read(&p).ok()?;
    if p.extension().is_some_and(|e| e == "svg") { return tray::svg(&d, size); }
    let q = tray::picture(d, 256.max(size), false)?;
    super::glyph::resize(&q, size, size)
}
pub const NONE: &str = "application-x-executable";
/// an icon that is already there
pub fn icon(name: &str) -> Option<Pic> {
    let c = cache().lock().ok()?;
    let get = |n: &str| c.get(n).cloned().flatten();
    if !name.is_empty() && !c.contains_key(name) { return None; }
    get(name).or_else(|| get(NONE))
}
/// load the ones that are missing; ends with a redraw
pub fn load_icons(names: Vec<String>, s: &Shared) {
    let mut todo: Vec<String> = names;
    todo.push(NONE.into());
    todo.sort();
    todo.dedup();
    if let Ok(c) = cache().lock() { todo.retain(|n| !n.is_empty() && !c.contains_key(n)); }
    if todo.is_empty() { return; }
    std::thread::scope(|sc| for part in todo.chunks(todo.len().div_ceil(4)) {
        sc.spawn(move || for n in part {
            let p = load(n);
            if let Ok(mut c) = cache().lock() { c.insert(n.clone(), p); }
        });
    });
    s.update(|m| m.find.rev += 1);
}

/// (re)read the applications
pub fn refresh(s: &Shared) -> Arc<Vec<App>> {
    let l = Arc::new(read());
    s.update(|m| if *m.find.apps != *l { m.find.apps = l.clone() });
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(id: &str, name: &str) -> App { App { id: id.into(), name: name.into(), ..Default::default() } }
    #[test]
    fn entries_are_parsed() {
        let t = "[Desktop Entry]\nType=Application\nName=Files\nName[ro]=Fișiere\nExec=env A=1 \"/opt/my app/x\" --new %U 100%%\nIcon=files\nCategories=System;FileManager;\nTerminal=true\n[Desktop Action new]\nName=Other\n";
        let a = parse("x", t, "ro_RO").unwrap();
        assert_eq!((a.name.as_str(), a.terminal), ("Fișiere", true));
        assert_eq!(a.exec, ["env", "A=1", "/opt/my app/x", "--new", "100%"]);
        assert_eq!(parse("x", t, "en_US").unwrap().name, "Files");
        assert!(parse("x", "[Desktop Entry]\nName=a\nHidden=true\n", "").is_none());
        let c = command(&a, "foot -a x").unwrap();
        assert!(c.iter().any(|s| s.contains("exec foot -a x -e")) && c.ends_with(&["--new".into(), "100%".into()]));
    }
    #[test]
    fn best_match_comes_first() {
        let mut l = vec![app("a", "Disk Files"), app("b", "Files"), app("c", "Filesystem Tool"), app("d", "Editor"), app("e", "Secret files")];
        l[3].generic = "Text files".into();
        l[4].hidden = true;
        let u: Usage = [("c".to_owned(), 91), ("d".to_owned(), 2)].into();
        assert_eq!(search(&l, &u, " files "), [1, 2, 0, 3]);
        let s = sections(&l, &u);
        // used ones first, topped up to five; hidden ones never
        assert_eq!(s[0], ("Suggestions", vec![2, 3, 0, 1]));
        assert_eq!(s[1], ("Utilities", vec![0, 1, 2, 3]));
        assert_eq!(lookup(&l, "B").unwrap().name, "Files");
    }
}
