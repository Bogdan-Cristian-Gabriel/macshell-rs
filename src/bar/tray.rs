//! System tray: StatusNotifierItem host, and the watcher itself when nobody else provides one.

use super::model::TrayItem;
use super::sources::Shared;
use macshelld::bus::{Props, get};
use resvg::{tiny_skia, usvg};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator, Proxy, connection::Builder};
use zbus::message::Type;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";

struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
}
#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(&self, service: &str, #[zbus(header)] h: zbus::message::Header<'_>, #[zbus(signal_emitter)] e: SignalEmitter<'_>) {
        let sender = h.sender().map(|s| s.to_string()).unwrap_or_default();
        // either a bus name or just the object path of the caller
        let id = if service.starts_with('/') { format!("{sender}{service}") } else { format!("{service}/StatusNotifierItem") };
        if let Ok(mut v) = self.items.lock() {
            if !v.contains(&id) {
                v.push(id.clone());
            }
        }
        let _ = Self::status_notifier_item_registered(&e, &id).await;
    }
    fn register_status_notifier_host(&self, _service: &str) {}
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().map(|v| v.clone()).unwrap_or_default()
    }
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
    #[zbus(signal)]
    async fn status_notifier_item_registered(e: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn status_notifier_item_unregistered(e: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;
}

/// "name/path" → (name, path)
fn split(id: &str) -> Option<(&str, &str)> {
    let i = id.find('/')?;
    Some((&id[..i], &id[i..]))
}

pub fn svg(data: &[u8], size: u32) -> Option<tiny_skia::Pixmap> {
    let t = usvg::Tree::from_data(data, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let k = size as f32 / t.size().width().max(t.size().height());
    let mut p = tiny_skia::Pixmap::new((t.size().width() * k).ceil() as u32, (t.size().height() * k).ceil() as u32)?;
    resvg::render(&t, tiny_skia::Transform::from_scale(k, k), &mut p.as_mut());
    Some(p)
}

/// any picture file, fitted into (or, with `fill`, cropped to) a square
pub fn picture(data: Vec<u8>, size: u32, fill: bool) -> Option<tiny_skia::Pixmap> {
    picture_in(data, size, size, fill)
}
/// a picture file fitted into (or covering) w x h pixels
pub fn picture_in(data: Vec<u8>, w: u32, h: u32, fill: bool) -> Option<tiny_skia::Pixmap> {
    use usvg::{ImageHrefResolver, ImageKind};
    let d = Arc::new(data);
    let kind = match &d[..] {
        [0x89, b'P', b'N', b'G', ..] => ImageKind::PNG(d),
        [0xff, 0xd8, ..] => ImageKind::JPEG(d),
        [b'G', b'I', b'F', ..] => ImageKind::GIF(d),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageKind::WEBP(d),
        _ => return svg(&d, w),
    };
    let resolvers = usvg::Resolvers {
        image_href: ImageHrefResolver { resolve_data: ImageHrefResolver::default_data_resolver(), resolve_string: Box::new(move |_, _, _| Some(kind.clone())) },
        ..Default::default()
    };
    let fit = if fill { "slice" } else { "meet" };
    let doc = format!("<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}'><image href='x' width='{w}' height='{h}' preserveAspectRatio='xMidYMid {fit}'/></svg>");
    let t = usvg::Tree::from_data(doc.as_bytes(), &usvg::Options::default(), &resolvers).ok()?;
    let mut p = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&t, tiny_skia::Transform::identity(), &mut p.as_mut());
    // nothing painted: the file is damaged
    p.data().iter().any(|b| *b != 0).then_some(p)
}
/// undo %20 and friends of a file URL
pub fn percent(s: &str) -> String {
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match b.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(c) => (o.push(c), i += 3).1,
            None => (o.push(b[i]), i += 1).1,
        }
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn load(p: &Path) -> Option<tiny_skia::Pixmap> {
    match p.extension().and_then(|e| e.to_str()) {
        Some("svg") => svg(&std::fs::read(p).ok()?, 64),
        Some("png") => tiny_skia::Pixmap::load_png(p).ok(),
        _ => picture(std::fs::read(p).ok()?, 128, false),
    }
}

pub fn themed(name: &str, extra: &str) -> Option<tiny_skia::Pixmap> {
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        return load(Path::new(name));
    }
    files(name, extra).find_map(|p| load(&p))
}
/// file of a theme icon
pub fn icon_file(name: &str) -> Option<PathBuf> {
    files(name, "").next()
}
/// best file of every theme directory that has the icon
fn files(name: &str, extra: &str) -> impl Iterator<Item = PathBuf> {
    let name = name.to_owned();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut roots = vec![];
    if !extra.is_empty() {
        roots.push(PathBuf::from(extra));
    }
    let theme = std::env::var("QS_ICON_THEME").unwrap_or("Adwaita".into());
    for b in [home.join(".local/share/icons"), home.join(".icons"), "/usr/share/icons".into()] {
        roots.push(b.join(&theme));
    }
    roots.extend([home.join(".local/share/icons/hicolor"), "/usr/share/icons/hicolor".into(), "/usr/share/pixmaps".into()]);
    roots.into_iter().filter_map(move |r| {
        if name.is_empty() {
            return None;
        }
        // 22..64 px files are close to what is shown; anything else is a second choice
        let (mut best, mut stack) = (None::<(u32, PathBuf)>, vec![(r, 0)]);
        while let Some((d, depth)) = stack.pop() {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    if depth < 3 {
                        stack.push((p, depth + 1));
                    }
                } else if p.file_stem().is_some_and(|s| s == name.as_str()) && p.extension().is_some_and(|x| x == "png" || x == "svg") {
                    let sz = p.components().filter_map(|c| c.as_os_str().to_str()?.split('x').next()?.parse::<u32>().ok()).next_back();
                    let cost = sz.map_or(5, |s| s.abs_diff(32));
                    if best.as_ref().is_none_or(|b| cost < b.0) {
                        best = Some((cost, p));
                    }
                }
            }
        }
        best.map(|b| b.1)
    })
}

/// the best a(iiay) picture: ARGB, big endian, straight alpha
fn pixmap(p: &Props, key: &str) -> Option<tiny_skia::Pixmap> {
    let v: Vec<(i32, i32, Vec<u8>)> = get(p, key)?;
    let (w, h, d) = v.into_iter().filter(|(w, h, d)| *w > 0 && *h > 0 && d.len() == *w as usize * *h as usize * 4).min_by_key(|v| v.0.abs_diff(32))?;
    let mut o = tiny_skia::Pixmap::new(w as u32, h as u32)?;
    for (px, s) in o.pixels_mut().iter_mut().zip(d.chunks_exact(4)) {
        *px = tiny_skia::ColorU8::from_rgba(s[1], s[2], s[3], s[0]).premultiply();
    }
    Some(o)
}

fn item(c: &Connection, id: &str) -> Option<TrayItem> {
    let (dest, path) = split(id)?;
    let p = Proxy::new(c, dest.to_owned(), path.to_owned(), "org.freedesktop.DBus.Properties").ok()?;
    let a: Props = p.call("GetAll", &(ITEM,)).ok()?;
    let s = |k: &str| get::<String>(&a, k).unwrap_or_default();
    let attention = s("Status") == "NeedsAttention";
    let extra = s("IconThemePath");
    let icon = attention
        .then(|| themed(&s("AttentionIconName"), &extra).or_else(|| pixmap(&a, "AttentionIconPixmap")))
        .flatten()
        .or_else(|| themed(&s("IconName"), &extra))
        .or_else(|| pixmap(&a, "IconPixmap"));
    Some(TrayItem { dest: dest.into(), path: path.into(), only_menu: get(&a, "ItemIsMenu").unwrap_or(false), icon: icon.map(Arc::new) })
}

pub fn signals(c: &Connection, tx: &mpsc::Sender<()>, iface: &'static str, member: Option<&'static str>) {
    let (c, tx) = (c.clone(), tx.clone());
    std::thread::spawn(move || {
        let mut r = zbus::MatchRule::builder().msg_type(Type::Signal).interface(iface).ok()?;
        if let Some(m) = member {
            r = r.member(m).ok()?;
        }
        for _ in MessageIterator::for_match_rule(r.build(), &c, None).ok()? {
            tx.send(()).ok()?;
        }
        Some(())
    });
}

pub fn run(s: &Shared) {
    let items: Arc<Mutex<Vec<String>>> = Default::default();
    let Some(c) = Builder::session().ok().and_then(|b| b.method_timeout(Duration::from_secs(2)).serve_at("/StatusNotifierWatcher", Watcher { items: items.clone() }).ok()?.build().ok()) else { return };
    let (tx, rx) = mpsc::channel();
    signals(&c, &tx, WATCHER, None);
    signals(&c, &tx, ITEM, None);
    signals(&c, &tx, "org.freedesktop.DBus", Some("NameOwnerChanged"));
    let _ = c.call_method(Some(WATCHER), "/StatusNotifierWatcher", Some(WATCHER), "RegisterStatusNotifierHost", &(c.unique_name().map(|n| n.to_string()).unwrap_or_default(),));
    loop {
        // take the watcher role whenever it is free
        let _ = c.request_name_with_flags(WATCHER, zbus::fdo::RequestNameFlags::DoNotQueue.into());
        let ids: Vec<String> = Proxy::new(&c, WATCHER, "/StatusNotifierWatcher", "org.freedesktop.DBus.Properties")
            .ok()
            .and_then(|p| p.call::<_, _, OwnedValue>("Get", &(WATCHER, "RegisteredStatusNotifierItems")).ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        let mut found = Vec::new();
        for id in &ids {
            match item(&c, id) {
                Some(i) => found.push(i),
                None => drop(items.lock().map(|mut v| v.retain(|x| x != id))),
            }
        }
        s.update(|m| m.tray = found);
        if rx.recv().is_err() {
            return;
        }
        // several signals usually come together
        std::thread::sleep(Duration::from_millis(80));
        while rx.try_recv().is_ok() {}
    }
}

/// Activate / SecondaryActivate / ContextMenu, off the UI thread
pub fn call(i: &TrayItem, method: &'static str) {
    let i = i.clone();
    std::thread::spawn(move || {
        let c = Connection::session().ok()?;
        c.call_method(Some(i.dest.as_str()), i.path.as_str(), Some(ITEM), method, &(0i32, 0i32)).ok()?;
        Some(())
    });
}

/// one entry of an application's menu (com.canonical.dbusmenu)
#[derive(Clone, Default)]
pub struct MenuNode {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// 0 none, 1 check mark, 2 radio button
    pub toggle: u8,
    pub on: bool,
    pub submenu: bool,
    pub icon: Option<Arc<tiny_skia::Pixmap>>,
    pub children: Vec<MenuNode>,
}
const MENU: &str = "com.canonical.dbusmenu";
type Raw = (i32, Props, Vec<OwnedValue>);

fn node((id, p, kids): Raw) -> Option<MenuNode> {
    if get::<bool>(&p, "visible") == Some(false) {
        return None;
    }
    let s = |k: &str| get::<String>(&p, k).unwrap_or_default();
    let icon = themed(&s("icon-name"), "").or_else(|| tiny_skia::Pixmap::decode_png(&get::<Vec<u8>>(&p, "icon-data")?).ok());
    let children: Vec<MenuNode> = kids.into_iter().filter_map(|v| node(Raw::try_from(v).ok()?)).collect();
    Some(MenuNode {
        id, label: s("label"), enabled: get(&p, "enabled").unwrap_or(true), separator: s("type") == "separator",
        toggle: match s("toggle-type").as_str() { "checkmark" => 1, "radio" => 2, _ => 0 },
        on: get::<i32>(&p, "toggle-state") == Some(1), submenu: s("children-display") == "submenu" || !children.is_empty(),
        icon: icon.map(Arc::new), children,
    })
}

fn menu_bus(i: &TrayItem) -> Option<(Connection, String)> {
    let c = Builder::session().ok()?.method_timeout(Duration::from_millis(1500)).build().ok()?;
    let p = Proxy::new(&c, i.dest.clone(), i.path.clone(), "org.freedesktop.DBus.Properties").ok()?;
    let v: OwnedValue = p.call("Get", &(ITEM, "Menu")).ok()?;
    let path = zbus::zvariant::OwnedObjectPath::try_from(v).ok()?;
    Some((c, path.to_string())).filter(|m| m.1 != "/" && m.1 != "/NO_DBUSMENU")
}

/// the whole menu of a tray icon
pub fn menu(i: &TrayItem) -> Option<MenuNode> {
    let (c, path) = menu_bus(i)?;
    let m = Proxy::new(&c, i.dest.clone(), path, MENU).ok()?;
    let _: Result<bool, _> = m.call("AboutToShow", &(0i32,));
    let (_, root): (u32, Raw) = m.call("GetLayout", &(0i32, -1i32, Vec::<&str>::new())).ok()?;
    node(root)
}
pub fn menu_click(i: &TrayItem, id: i32) {
    let i = i.clone();
    std::thread::spawn(move || {
        let (c, path) = menu_bus(&i)?;
        c.call_method(Some(i.dest.as_str()), path.as_str(), Some(MENU), "Event", &(id, "clicked", zbus::zvariant::Value::from(0i32), 0u32)).ok()
    });
}
