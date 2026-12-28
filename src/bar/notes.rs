//! org.freedesktop.Notifications: receives notifications and answers their senders. It never pushes another daemon out.

use super::control::now_ms;
use super::model::{Note, Pic};
use super::sources::Shared;
use super::tray;
use macshelld::bus::{Props, get};
use std::sync::{Arc, OnceLock, mpsc};
use zbus::blocking::{Connection, connection::Builder};
use zbus::object_server::SignalEmitter;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
static BUS: OnceLock<Connection> = OnceLock::new();

/// these make MacShell's notification sound; other apps bring their own
const SYSTEM: [&str; 24] = ["", "macbar", "macshell", "settings", "system", "notify-send", "networkmanager", "network", "power", "upower", "battery", "udiskie", "udisks",
    "disks", "polkit", "systemd", "screenshot", "grim", "hyprland", "bluetooth", "blueman", "updates", "pacman", "macbar-rs"];

struct Server {
    s: Shared,
    last: u32,
}

/// image-data: width, height, stride, alpha, bits, channels, bytes
type Raw = (i32, i32, i32, bool, i32, i32, Vec<u8>);
fn raw_image((w, h, stride, _, bits, ch, d): Raw) -> Option<Pic> {
    let (w, h, stride, ch) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?, usize::try_from(stride).ok()?, usize::try_from(ch).ok()?);
    if bits != 8 || !(3..=4).contains(&ch) || w == 0 || h == 0 || w > 4096 || h > 4096 || stride < w * ch || d.len() < stride * (h - 1) + w * ch {
        return None;
    }
    let mut o = resvg::tiny_skia::Pixmap::new(w as u32, h as u32)?;
    for (y, row) in o.pixels_mut().chunks_exact_mut(w).enumerate() {
        for (px, s) in row.iter_mut().zip(d[y * stride..].chunks_exact(ch)) {
            *px = resvg::tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], if ch == 4 { s[3] } else { 255 }).premultiply();
        }
    }
    Some(Pic(Arc::new(o)))
}
fn named(n: &str) -> Option<Pic> {
    let path = n.strip_prefix("file://").map(tray::percent);
    Some(Pic(Arc::new(tray::themed(path.as_deref().unwrap_or(n), "")?)))
}
/// markup isn't offered, but some programs send it anyway
fn plain(t: &str) -> String {
    let (mut o, mut rest) = (String::new(), t);
    while let Some(i) = rest.find('<') {
        o += &rest[..i];
        let tag = &rest[i + 1..];
        let known = |t: &str| { let t = t.trim_start_matches('/').to_ascii_lowercase(); ["b", "i", "u", "a", "br", "img", "span", "font", "p"].iter().any(|k| t.strip_prefix(k).is_some_and(|r| r.is_empty() || r.starts_with([' ', '/']))) };
        match tag.find('>').filter(|e| known(&tag[..*e])) {
            Some(e) => {
                if tag[..e].to_ascii_lowercase().starts_with("br") { o.push('\n'); }
                rest = &tag[e + 1..];
            }
            None => {
                o.push('<');
                rest = tag;
            }
        }
    }
    o += rest;
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#39;", "'"), ("&amp;", "&")].iter().fold(o, |t, (a, b)| t.replace(a, b)).trim().into()
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    fn notify(&mut self, app_name: String, replaces_id: u32, app_icon: String, summary: String, body: String, actions: Vec<String>, hints: Props, expire_timeout: i32) -> u32 {
        let data = ["image-data", "image_data", "icon_data"];
        let image = data[..2].iter().find_map(|k| raw_image(get::<Raw>(&hints, k)?))
            .or_else(|| ["image-path", "image_path"].iter().find_map(|k| named(&get::<String>(&hints, k)?)))
            .or_else(|| raw_image(get::<Raw>(&hints, data[2])?));
        let sound = SYSTEM.contains(&app_name.to_lowercase().as_str()) && !hints.contains_key("sound-file") && !hints.contains_key("sound-name")
            && !(app_name == "macbar" && summary.starts_with("Screenshot"));
        let old = self.s.get().notes.iter().find(|n| replaces_id != 0 && n.id == replaces_id && !n.closed).cloned();
        let id = old.as_ref().map_or_else(|| { self.last = self.last.max(1) + 1; self.last - 1 }, |o| o.id);
        let note = Arc::new(Note {
            id, app: app_name, summary: plain(&summary), body: plain(&body), icon: image.or_else(|| named(&app_icon)),
            urgency: get::<u8>(&hints, "urgency").unwrap_or(1).min(2), time: old.map_or_else(now_ms, |o| o.time), timeout: expire_timeout.max(0) as u64,
            action: actions.chunks(2).any(|a| a[0] == "default"), resident: get(&hints, "resident").unwrap_or(false), closed: false, sound,
        });
        self.s.update(|m| match m.notes.iter_mut().find(|n| n.id == id) {
            Some(n) => *n = note,
            None => {
                m.notes.insert(0, note);
                m.notes.truncate(60);
            }
        });
        id
    }
    async fn close_notification(&mut self, id: u32, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        self.s.update(|m| close(&mut m.notes, id));
        let _ = Self::notification_closed(&e, id, 3).await;
    }
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body", "icon-static", "actions", "persistence"]
    }
    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("macbar-rs", "macshell-rs", env!("CARGO_PKG_VERSION"), "1.2")
    }
    #[zbus(signal)]
    async fn notification_closed(e: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn action_invoked(e: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;
}
/// withdrawn by its sender: the popup goes, the entry in the centre stays
fn close(notes: &mut [Arc<Note>], id: u32) {
    if let Some(n) = notes.iter_mut().find(|n| n.id == id) {
        Arc::make_mut(n).closed = true;
    }
}

pub fn run(s: &Shared) -> Option<()> {
    let c = Builder::session().ok()?.serve_at(PATH, Server { s: s.clone(), last: 0 }).ok()?.build().ok()?;
    let _ = BUS.set(c.clone());
    let (tx, rx) = mpsc::channel();
    tray::signals(&c, &tx, "org.freedesktop.DBus", Some("NameOwnerChanged"));
    let mut told = false;
    loop {
        use zbus::fdo::{RequestNameFlags, RequestNameReply::*};
        match c.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
            Ok(PrimaryOwner | AlreadyOwner) => return Some(()),
            _ if !told => {
                eprintln!("macbar-rs: another program receives the notifications; waiting for it to stop");
                told = true;
            }
            _ => {}
        }
        rx.recv().ok()?;
    }
}

fn signal(name: &'static str, body: impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType) {
    if let Some(c) = BUS.get() {
        let _ = c.emit_signal(None::<&str>, PATH, NAME, name, &body);
    }
}
/// remove from the centre
pub fn delete(s: &Shared, ids: &[u32]) {
    let open: Vec<u32> = s.get().notes.iter().filter(|n| ids.contains(&n.id) && !n.closed).map(|n| n.id).collect();
    s.update(|m| m.notes.retain(|n| !ids.contains(&n.id)));
    open.into_iter().for_each(|i| signal("NotificationClosed", (i, 2u32)));
}
/// clicked: tell the app
pub fn activate(s: &Shared, id: u32) {
    let Some(n) = s.get().notes.iter().find(|n| n.id == id).cloned() else { return };
    if n.action && !n.closed {
        signal("ActionInvoked", (id, "default"));
        if !n.resident {
            s.update(|m| close(&mut m.notes, id));
            signal("NotificationClosed", (id, 2u32));
        }
    }
}

/// the unread ones for the lock screen: app, icon and time, never the text
pub fn for_lock_screen(notes: &[Arc<Note>], unread: usize) -> serde_json::Value {
    notes.iter().take(unread.min(20)).map(|n| {
        let icon = tray::icon_file(&n.app.to_lowercase()).map(|p| format!("file://{}", p.display())).unwrap_or_default();
        serde_json::json!({"id": n.id, "app": if n.app.is_empty() { "Notification" } else { &n.app }, "icon": icon, "time": n.time})
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markup_is_removed_but_text_is_not() {
        assert_eq!(plain("<b>Hi</b> a&amp;b<br/>2 < 3 <3 <a href=\"x\">link</a>"), "Hi a&b\n2 < 3 <3 link");
        assert_eq!(plain("Vec<u8> &lt;b&gt;"), "Vec<u8> <b>");
    }
    #[test]
    fn broken_pictures_are_refused() {
        assert!(raw_image((2, 2, 8, true, 8, 4, vec![255; 16])).is_some());
        assert!(raw_image((2, 2, 8, true, 8, 4, vec![255; 15])).is_none());
        assert!(raw_image((-1, 2, 8, true, 8, 4, vec![255; 16])).is_none());
        assert!(raw_image((2, 2, 4, true, 8, 4, vec![255; 16])).is_none());
    }
}
