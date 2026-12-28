//! Files, the Hyprland socket and the wallpaper.

use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use std::{env, fs};

fn home() -> PathBuf {
    env::var_os("HOME").unwrap_or_default().into()
}
fn xdg(var: &str, fallback: &str) -> PathBuf {
    env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(fallback))
}

/// stdout of a command, None when it can't start or fails
pub fn run(cmd: &str, args: &[&str]) -> Option<Vec<u8>> {
    let o = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then_some(o.stdout)
}
fn run_text(cmd: &str, args: &[&str]) -> Option<String> {
    Some(String::from_utf8_lossy(&run(cmd, args)?).into_owned())
}

/// `brightnessctl -m | head -n1`: device,class,current,percent%,max
pub fn brightness() -> Option<String> {
    let mut devs: Vec<_> = fs::read_dir("/sys/class/backlight").ok()?.flatten().collect();
    // several backlights: which one brightnessctl lists first is its own business, let it answer
    if devs.len() != 1 {
        return None;
    }
    let d = devs.pop()?;
    let num = |f: &str| fs::read_to_string(d.path().join(f)).ok()?.trim().parse::<u64>().ok();
    let (cur, max) = (num("brightness")?, num("max_brightness")?);
    if max == 0 {
        return None;
    }
    let pct = (cur as f64 * 100.0 / max as f64).round();
    Some(format!("{},backlight,{cur},{pct}%,{max}", d.file_name().to_string_lossy()))
}

/// `gsettings get ... color-scheme`, asked again only after the dconf database changed
pub fn color_scheme() -> Option<String> {
    static CACHE: Mutex<Option<(SystemTime, String)>> = Mutex::new(None);
    let stamp = fs::metadata(xdg("XDG_CONFIG_HOME", ".config").join("dconf/user")).and_then(|m| m.modified()).ok();
    if let (Some(t), Some((ct, s))) = (stamp, CACHE.lock().ok()?.as_ref()) {
        if t == *ct {
            return Some(s.clone());
        }
    }
    let s = run_text("gsettings", &["get", "org.gnome.desktop.interface", "color-scheme"])?.trim().to_owned();
    if let Some(t) = stamp {
        // stamp was read before the value: a write in between only causes one extra query
        *CACHE.lock().ok()? = Some((t, s.clone()));
    }
    Some(s)
}

/// "<1 if not empty> <w if inotifywait exists, else p>"; creates the folder like the original
pub fn trash(dir: &str) -> Option<String> {
    fs::create_dir_all(dir).ok()?;
    let full = fs::read_dir(dir).ok()?.next().is_some();
    let watch = env::split_paths(&env::var_os("PATH")?).any(|p| p.join("inotifywait").is_file());
    Some(format!("{} {}", full as u8, if watch { "w" } else { "p" }))
}

/// "<type>\t<name>" per visible desktop entry: by type, then name ignoring ASCII case, at most 200
pub fn desktop(dir: &str) -> Option<String> {
    fs::create_dir_all(dir).ok()?;
    let mut v: Vec<(u8, Vec<u8>)> = Vec::new();
    for e in fs::read_dir(dir).ok()?.flatten() {
        let name = e.file_name().as_bytes().to_vec();
        if name.starts_with(b".") || name.contains(&b'\n') || name.contains(&b'\t') {
            continue;
        }
        let Ok(t) = e.file_type() else { continue };
        let k = if t.is_dir() { b'd' } else if t.is_symlink() { b'l' } else if t.is_file() { b'f' } else { b'o' };
        v.push((k, name));
    }
    v.sort_by_cached_key(|(k, n)| (*k, n.to_ascii_uppercase(), n.clone()));
    Some(v.iter().take(200).map(|(k, n)| format!("{}\t{}\n", *k as char, String::from_utf8_lossy(n))).collect())
}

/// `hyprctl -j WHAT` over Hyprland's own socket
pub fn hypr(what: &str) -> Option<String> {
    if !matches!(what, "monitors" | "clients" | "devices" | "activewindow" | "workspaces") {
        return None;
    }
    let sock = Path::new(&env::var_os("XDG_RUNTIME_DIR")?).join("hypr").join(env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?).join(".socket.sock");
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    s.write_all(format!("j/{what}").as_bytes()).ok()?;
    let mut b = Vec::new();
    s.read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).trim().to_owned()).filter(|t| !t.is_empty())
}

/// carry out one dispatcher expression ("hl.dsp...."), without starting hyprctl for it
pub fn dispatch(what: &str) -> Option<()> {
    let sock = Path::new(&env::var_os("XDG_RUNTIME_DIR")?).join("hypr").join(env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?).join(".socket.sock");
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    s.write_all(format!("/dispatch {what}").as_bytes()).ok()?;
    let mut b = [0u8; 200];
    let n = s.read(&mut b).ok()?;
    let ok = b[..n].trim_ascii() == b"ok";
    if !ok { eprintln!("hyprland: {}", String::from_utf8_lossy(&b[..n])); }
    ok.then_some(())
}

/// wallpaper paths out of a Noctalia settings file: "section\tpath" lines
pub fn noctalia(toml: &str) -> String {
    let (mut sec, mut out) = (String::new(), String::new());
    for line in toml.lines() {
        let l = line.trim_start_matches([' ', '\t']);
        if l.starts_with("[[") {
            sec.clear();
        } else if l.starts_with('[') {
            sec = line.chars().filter(|c| !"[] \t\"".contains(*c)).collect();
        } else if sec == "wallpaper.default" || sec == "wallpaper.last" || sec.strip_prefix("wallpaper.monitors.").is_some_and(|m| !m.is_empty()) {
            let Some((k, v)) = l.split_once('=') else { continue };
            if k.trim_end_matches([' ', '\t']) != "path" {
                continue;
            }
            let v = v.trim_start_matches([' ', '\t']);
            let v = v.strip_prefix('"').unwrap_or(v);
            out += &format!("{sec}\t{}\n", v.split('"').next().unwrap_or(""));
        }
    }
    out
}

pub fn wallpaper() -> Option<String> {
    let mut files = Vec::new();
    if let Some(n) = env::var_os("NOCTALIA_STATE_HOME") {
        files.push(PathBuf::from(n).join("settings.toml"));
    }
    files.push(xdg("XDG_STATE_HOME", ".local/state").join("noctalia/settings.toml"));
    files.push(home().join(".config/noctalia/settings.toml"));
    files.push(home().join(".config/noctalia/config.toml"));
    let out: String = files.iter().filter_map(|f| fs::read(f).ok()).map(|b| noctalia(&String::from_utf8_lossy(&b))).collect();
    if !out.trim().is_empty() {
        return Some(out);
    }
    for tool in ["swww", "awww"] {
        if let Some(t) = run_text(tool, &["query"]) {
            if let Some(p) = t.lines().find_map(|l| l.rsplit_once("image: ").map(|x| x.1.trim())).filter(|p| !p.is_empty()) {
                return Some(format!("wallpaper.default\t{p}"));
            }
        }
    }
    None // hyprpaper and friends: the original script knows them
}

/// a name as one safe field of a line-based format
pub fn field(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noctalia_sections() {
        let t = "[wallpaper.default]\n path = \"/a b.png\"\n[other]\npath=\"/no\"\n[[wallpaper.last]]\npath=\"/no\"\n[wallpaper.monitors.\"DP-1\"]\npathx=\"/no\"\npath=\"/c.png\" # x\n";
        assert_eq!(noctalia(t), "wallpaper.default\t/a b.png\nwallpaper.monitors.DP-1\t/c.png\n");
    }
    #[test]
    fn rejects_unknown_hypr_requests() {
        assert!(hypr("dispatch exec x").is_none());
    }
    #[test]
    fn fields_stay_on_one_line() {
        assert_eq!(field("a\nD:\tb"), "a D: b");
    }
}

/// processor time used so far by all threads
pub fn cpu_time() -> std::time::Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) };
    std::time::Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
