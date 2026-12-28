//! `macbar-rs call TARGET FUNCTION [ARGUMENT]`: what key bindings use, in place of `qs -c MacShell ipc call`.

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

pub const CALLS: [(&str, &[&str]); 13] = [
    ("spotlight", &["toggle", "clipboard", "emoji", "apps", "actions"]),
    ("switcher", &["next", "prev", "commit", "cancel"]),
    ("hardware", &["volumeUp", "volumeDown", "mute", "micMute", "brightnessUp", "brightnessDown"]),
    ("controlcenter", &["toggle", "open", "close"]),
    ("screenshot", &["region", "screen", "window"]),
    ("settings", &["open", "toggle", "pane"]),
    ("wallpapers", &["toggle", "set", "appearance", "open", "close"]),
    ("widgets", &["refresh", "edit"]),
    ("clock", &["open", "tab", "stop", "snooze"]),
    ("about", &["open", "close", "toggle"]),
    ("notifications", &["open", "close", "clear", "dismiss"]),
    ("gaming", &["toggle", "on", "off"]),
    ("glass", &["captures"]),
];
/// target, function, argument
pub type Call = (&'static str, &'static str, String);

fn find(target: &str, name: &str) -> Option<(&'static str, &'static str)> {
    let t = CALLS.iter().find(|c| c.0 == target)?;
    Some((t.0, t.1.iter().find(|f| **f == name)?))
}
/// the trial next to MacShell has a socket of its own
fn path(overlay: bool) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(if overlay { "macbar-rs-overlay.sock" } else { "macbar-rs.sock" }))
}
pub fn serve(overlay: bool, tx: Sender<Call>) -> std::io::Result<()> {
    let p = path(overlay).ok_or(std::io::ErrorKind::NotFound)?;
    if UnixStream::connect(&p).is_ok() { return Err(std::io::Error::other("another macbar-rs already answers calls")); }
    let _ = std::fs::remove_file(&p);
    let l = UnixListener::bind(&p)?;
    std::thread::spawn(move || for c in l.incoming().flatten() {
        // nobody may hold up the next key press
        let _ = c.set_read_timeout(Some(Duration::from_millis(300)));
        let (mut b, mut r) = (String::new(), (&c).take(5000));
        let _ = r.read_to_string(&mut b);
        let mut w = b.trim().splitn(3, ' ');
        let call = find(w.next().unwrap_or(""), w.next().unwrap_or("")).map(|(t, f)| (t, f, w.next().unwrap_or("").to_owned()));
        let ok = call.is_some_and(|c| tx.send(c).is_ok());
        let _ = (&c).write_all(if ok { b"ok" } else { b"unknown" });
    });
    Ok(())
}
/// false = nobody there or no such function, so a binding can fall back
pub fn call(target: &str, name: &str, arg: &str) -> bool {
    if find(target, name).is_none() {
        eprintln!("macbar-rs call: no {target} {name}");
        return false;
    }
    if matches!(name, "set" | "appearance" | "pane" | "edit" | "tab" | "dismiss" | "captures") && arg.is_empty() {
        eprintln!("macbar-rs call {target} {name}: what?");
        return false;
    }
    // qs refuses what is not an int or a bool, so does this
    if name == "captures" && !matches!(arg, "true" | "false") || name == "dismiss" && arg.parse::<u32>().is_err() {
        eprintln!("macbar-rs call {target} {name}: {arg}?");
        return false;
    }
    [false, true].into_iter().filter_map(path).any(|p| {
        let Ok(mut s) = UnixStream::connect(p) else { return false };
        let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
        let mut r = String::new();
        s.write_all(format!("{target} {name} {arg}").as_bytes()).is_ok() && s.shutdown(std::net::Shutdown::Write).is_ok() && s.read_to_string(&mut r).is_ok() && r == "ok"
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_known_calls() {
        assert_eq!(super::find("spotlight", "emoji"), Some(("spotlight", "emoji")));
        assert_eq!((super::find("spotlight", "next"), super::find("x", "toggle")), (None, None));
        // the rest of shell.qml's IpcHandlers
        for (t, f) in [("notifications", "dismiss"), ("notifications", "clear"), ("gaming", "off"), ("glass", "captures")] { assert_eq!(super::find(t, f), Some((t, f))); }
        // only the View menu sets the theme from inside
        assert_eq!(super::find("theme", "set"), None);
    }
}
