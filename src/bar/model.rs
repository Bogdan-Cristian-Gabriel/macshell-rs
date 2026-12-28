//! What the bar shows, and the settings it reads from MacShell's own files.

use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub widgets: Vec<String>,
    pub bar_height: f64,
    pub scale_auto: bool,
    pub scale_manual: f64,
    pub dark: bool,
    pub use24h: bool,
    pub clock_app: bool,
    pub show_date: bool,
    pub show_seconds: bool,
    pub battery_percent: bool,
    pub tray: bool,
    pub search: bool,
    pub cc: bool,
    pub dnd: bool,
    pub auto_contrast: bool,
    pub bg_opacity: f64,
    pub logo: String,
    /// barStyle: Liquid Glass popovers, else flat translucent ones
    pub liquid: bool,
    /// the bar strip itself is Liquid Glass (with `liquid`)
    pub bar_glass: bool,
    pub glass_opacity: f32,
    pub glass_rim: f32,
    pub glass_grain: f32,
    pub glass_liquid: f32,
    /// Real-time glass: windows are kept ready for panels that aren't open yet
    pub glass_live: bool,
    /// Animated wallpaper in glass
    pub glass_film: bool,
    pub accent: [f32; 3],
    pub terminal: String,
    pub files: String,
    pub glass_blur: f32,
    pub cc_style: String,
    pub cc_controls: Vec<String>,
    pub night: bool,
    pub night_temp: i64,
    pub awake: bool,
    /// Game Mode switched on by hand / allowed to switch itself on
    pub gaming: bool,
    pub gaming_auto: bool,
    pub notifications: bool,
    pub ui_sounds: bool,
    pub spotlight: bool,
    /// command of another launcher, empty = Spotlight
    pub launcher: String,
    pub clip_history: bool,
    /// type Ctrl+V after picking something in the clipboard history
    pub clip_paste: bool,
    pub reduce_motion: bool,
    pub switcher: String,
    pub usage: super::apps::Usage,
    pub emoji_recent: Vec<String>,
    pub wall: Wall,
    /// screenshots: folder, whether to save, copy and tell
    pub shot_dir: String,
    pub shot: [bool; 3],
    /// the menu bar itself; everything that opens from it stays
    pub bar: bool,
    /// light, dark, auto
    pub appearance: String,
    pub monday: bool,
    pub logo_file: String,
    pub font: String,
    pub language: String,
}
/// the wallpaper as it is stored
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Wall {
    /// "" = ~/Pictures/Wallpapers
    pub dir: String,
    pub favs: Vec<String>,
    /// "" = awww and friends, otherwise a command with {} for the path
    pub cmd: String,
    pub path: String,
    /// animated wallpaper playing now
    pub video: String,
    /// put back at start
    pub restore: String,
    /// auto, light, dark, dynamic
    pub mode: String,
    pub pair: (String, String),
}
pub const WIDGETS: [&str; 11] = ["appleMenu", "appMenus", "workspaces", "volume", "keyboard", "notifications", "wifi", "bluetooth", "privacy", "controlCenter", "clock"];
pub const CC_DEFAULT: [&str; 10] = ["wifi", "nowplaying", "bluetooth", "airplane", "focus", "record", "nightshift", "keepawake", "display", "sound"];

/// off next to a running MacShell: the settings file is its own then
pub static SAVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// change some keys of the settings file, keep everything else in it
pub fn store(keys: &[(&str, Value)]) {
    if SAVE.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = store_in(&config_dir().join("macbar/settings.json"), keys);
    }
}
/// the original's Dock keeps the wallpaper in its own file as well, and believes that before anything else
pub fn store_dock_wall(path: &str) {
    if SAVE.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = store_in(&config_dir().join("macdock/settings.json"), &[("wallpaperPath", path.into())]);
    }
}
fn store_in(file: &std::path::Path, keys: &[(&str, Value)]) -> Option<()> {
    let mut v: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let o = v.as_object_mut()?;
    for (k, x) in keys {
        o.insert(k.to_string(), x.clone());
    }
    let tmp = file.with_extension("json.rs-tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v).ok()?).ok()?;
    std::fs::rename(&tmp, file).ok()
}

/// a picture that is only compared by identity
#[derive(Clone, Debug)]
pub struct Pic(pub Arc<resvg::tiny_skia::Pixmap>);
impl PartialEq for Pic {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Player {
    pub dest: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub art: Option<Pic>,
    pub album: String,
    /// larger, for the desktop; its hue and saturation
    pub cover: Option<Pic>,
    pub tint: Option<(f32, f32)>,
    pub track: String,
    /// seconds; 0 = not known
    pub length: f64,
    /// where it was, and when
    pub was: (f64, Option<std::time::Instant>),
    pub rate: f64,
    pub can_seek: bool,
    /// None: it can't
    pub shuffle: Option<bool>,
    /// 0 off, 1 this track, 2 all
    pub repeat: Option<u8>,
}
impl Player {
    pub fn rate(&self) -> f64 { if self.rate > 0.01 { self.rate } else { 1.0 } }
    pub fn position(&self, now: std::time::Instant) -> f64 {
        let run = self.was.1.filter(|_| self.playing).map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64() * self.rate());
        let p = (self.was.0 + run).max(0.0);
        if self.length > 0.0 { p.min(self.length) } else { p }
    }
}
/// apps using the microphone, camera or screen
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Privacy {
    pub mic: Vec<String>,
    pub cam: Vec<String>,
    pub share: Vec<String>,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub summary: String,
    pub body: String,
    pub icon: Option<Pic>,
    pub urgency: u8,
    /// Unix time, ms
    pub time: u64,
    /// ms, 0 = default
    pub timeout: u64,
    /// has a "default" action
    pub action: bool,
    pub resident: bool,
    /// the sender withdrew it
    pub closed: bool,
    /// makes MacShell's own sound
    pub sound: bool,
}

pub fn config_dir() -> PathBuf {
    let h = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| h.join(".config"))
}

impl Settings {
    pub fn load() -> Settings {
        Settings::read(&std::fs::read(config_dir().join("macbar/settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null))
    }
    pub fn read(v: &Value) -> Settings {
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        let f = |k: &str, d: f64| v[k].as_f64().unwrap_or(d);
        let t = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        Settings {
            widgets: v["barWidgets"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_else(|| WIDGETS.map(String::from).to_vec()),
            bar_height: f("barHeight", 28.0),
            scale_auto: b("uiScaleAuto", true),
            scale_manual: f("uiScaleManual", 1.0),
            dark: b("darkMode", true),
            use24h: b("use24h", true),
            clock_app: b("clockAppEnabled", true),
            show_date: b("showDate", true),
            show_seconds: b("showSeconds", false),
            battery_percent: b("showBatteryPercent", true),
            tray: b("showTray", true),
            search: b("showSearch", true),
            cc: b("ccEnabled", true),
            dnd: b("notifDnd", false),
            auto_contrast: b("autoContrast", true),
            bg_opacity: f("barBgOpacity", 0.0),
            logo: v["barLogoMode"].as_str().unwrap_or("arch").into(),
            liquid: v["barStyle"].as_str().unwrap_or("liquid") == "liquid",
            bar_glass: b("barGlass", true),
            glass_opacity: f("glassOpacity", 0.42) as f32,
            glass_rim: f("glassRim", 0.45) as f32,
            glass_grain: f("glassGrain", 0.015) as f32,
            glass_liquid: f("glassLiquid", 1.0) as f32,
            glass_live: v["glassRealtime"] == true,
            glass_film: v["liveWallGlass"] == true,
            accent: v["accent"].as_str().and_then(rgb).unwrap_or([0.039, 0.518, 1.0]),
            terminal: v["terminal"].as_str().filter(|s| !s.is_empty()).unwrap_or("kitty").into(),
            files: v["filesCmd"].as_str().filter(|s| !s.is_empty()).unwrap_or("xdg-open \"$HOME\"").into(),
            glass_blur: f("glassBlur", 5.0) as f32,
            cc_style: v["ccStyle"].as_str().unwrap_or("dock").into(),
            cc_controls: v["ccControls"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_else(|| CC_DEFAULT.map(String::from).to_vec()),
            night: b("nightOn", false),
            night_temp: f("nightTemp", 4000.0) as i64,
            awake: b("keepAwake", false),
            gaming: b("gamingMode", false),
            gaming_auto: b("gamingAuto", true),
            notifications: b("notificationsEnabled", true),
            ui_sounds: b("uiSounds", true),
            spotlight: b("spotlightEnabled", true),
            launcher: v["launcher"].as_str().unwrap_or("").into(),
            clip_history: b("clipHistory", true),
            clip_paste: b("clipAutoPaste", true),
            reduce_motion: b("reduceMotion", false),
            switcher: v["switcherStyle"].as_str().unwrap_or("glass").into(),
            usage: v["appUsage"].as_object().into_iter().flatten().filter_map(|(k, n)| Some((k.clone(), n.as_f64()? as i64))).collect(),
            wall: Wall {
                dir: t("wallpaperDir"), cmd: t("wallpaperCmd"), path: t("wallpaperPath"), video: t("wallpaperVideo"), restore: t("wpRestorePath"), pair: (t("wpPairLight"), t("wpPairDark")),
                mode: Some(t("wallpaperAppearance")).filter(|m| !m.is_empty()).unwrap_or("auto".into()),
                favs: v["wallpaperFavs"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect(),
            },
            shot_dir: t("screenshotDir"),
            shot: [b("screenshotSave", true), b("screenshotClipboard", true), b("screenshotNotify", true)],
            bar: b("barEnabled", true),
            appearance: t("appearanceMode"),
            monday: b("weekStartsMonday", false),
            logo_file: t("barCustomLogoPath"),
            font: Some(t("fontFamily")).filter(|f| !f.is_empty() && !f.starts_with("Inter")).unwrap_or("Open Runde".into()),
            language: t("language"),
            emoji_recent: v["emojiRecent"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect(),
        }
    }
    /// UI scale for the smallest screen (logical size)
    pub fn ui(&self, w: f64, h: f64) -> f64 {
        let auto = if self.scale_auto { (w / 1920.0).min(h / 1080.0).clamp(0.7, 1.0) } else { 1.0 };
        (auto * self.scale_manual).clamp(0.5, 1.25)
    }
    /// scale of the popovers for the smallest screen (logical size)
    pub fn popup_scale(&self, w: f64, h: f64) -> f32 {
        let ui = self.ui(w, h);
        ((1.0 + (self.bar_height - 28.0) / 60.0) * ui).clamp(0.5, 1.25) as f32
    }
    pub fn has(&self, id: &str) -> bool {
        self.widgets.iter().any(|w| w == id)
    }
    /// (bar height, widget scale) for the smallest screen (logical size)
    pub fn metrics(&self, w: f64, h: f64) -> (u32, f32) {
        let ui = self.ui(w, h);
        ((self.bar_height * ui).round().max(14.0) as u32, (self.bar_height / 28.0 * ui).clamp(0.45, 1.55) as f32)
    }
}

/// "#rrggbb"
pub fn rgb(s: &str) -> Option<[f32; 3]> {
    let v = u32::from_str_radix(s.strip_prefix('#')?.get(..6)?, 16).ok()?;
    Some([16, 8, 0].map(|b| (v >> b & 255) as f32 / 255.0))
}

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub name: String,
    pub desc: String,
    pub kind: &'static str,
}
/// all playback streams of one application
#[derive(Clone, PartialEq, Debug)]
pub struct AppAudio {
    pub key: String,
    pub name: String,
    pub volume: f32,
    pub streams: Vec<u32>,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Sound {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub sink: String,
    pub source: String,
    pub apps: Vec<AppAudio>,
    /// microphone: 0..1, muted
    pub mic: (f32, bool),
}

#[derive(Clone, Debug)]
pub struct TrayItem {
    pub dest: String,
    pub path: String,
    pub only_menu: bool,
    pub icon: Option<Arc<resvg::tiny_skia::Pixmap>>,
}
impl PartialEq for TrayItem {
    fn eq(&self, o: &Self) -> bool {
        let same = match (&self.icon, &o.icon) {
            (Some(a), Some(b)) => a.data() == b.data(),
            (None, None) => true,
            _ => false,
        };
        self.dest == o.dest && self.path == o.path && self.only_menu == o.only_menu && same
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Workspace {
    pub id: i64,
    pub windows: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Model {
    pub set: Settings,
    pub app: String,
    pub workspaces: Vec<Workspace>,
    /// monitor name → active workspace
    pub active: Vec<(String, i64)>,
    pub layout: String,
    pub layouts: usize,
    pub layout_index: usize,
    /// (code, name) of every keyboard layout
    pub layout_list: Vec<(String, String)>,
    pub net: super::net::Net,
    /// 0..1, muted
    pub volume: (f32, bool),
    pub mic_used: bool,
    pub sound: Sound,
    pub wifi_on: bool,
    pub ssid: bool,
    pub signal: u32,
    pub ethernet: bool,
    pub bt_connected: bool,
    pub battery: Option<(u32, bool)>,
    /// 1 bright backdrop, -1 dark, 0 not measured
    pub tone: i8,
    pub tray: Vec<TrayItem>,
    pub bright: f32,
    pub player: Option<Player>,
    pub weather: super::weather::Weather,
    pub words: super::lyrics::State,
    /// minutes east of UTC of the clock's cities
    pub zones: std::collections::HashMap<String, i32>,
    pub facts: Option<Arc<super::about::Facts>>,
    /// monitors whose desktop can't be seen
    pub covered: Vec<String>,
    /// how often the widgets' file has changed
    pub desk_file: u32,
    pub privacy: Privacy,
    /// since when the screen is being recorded (Unix time, s)
    pub recording: Option<u64>,
    /// changes every second while it is, to keep the clock running
    pub rec_tick: u64,
    /// a fullscreen game has the focus
    pub game: bool,
    /// notifications, newest first
    pub notes: Vec<Arc<Note>>,
    pub unread: usize,
    pub find: super::find::Finds,
    pub walls: super::wall::Walls,
    /// what the Settings window asked for
    pub prefs: super::panes::Info,
}
impl Model {
    pub fn gaming(&self) -> bool {
        self.set.gaming || (self.game && self.set.gaming_auto)
    }
    pub fn new() -> Model {
        Model {
            zones: Default::default(),
            facts: None,
            set: Settings::load(), app: "Desktop".into(), workspaces: vec![], active: vec![], layout: String::new(), layouts: 0, layout_index: 0, layout_list: vec![], net: Default::default(),
            volume: (0.0, false), mic_used: false, sound: Sound::default(), wifi_on: true, ssid: false, signal: 0, ethernet: false, bt_connected: false,
            battery: None, tone: 0, tray: vec![], bright: 0.5, weather: Default::default(), words: Default::default(), covered: vec![], desk_file: 0, player: None, privacy: Default::default(), recording: None, rec_tick: 0, game: false, notes: vec![], unread: 0, find: Default::default(), walls: Default::default(), prefs: Default::default(),
        }
    }
    pub fn dark_text(&self) -> bool {
        match self.tone { 1 => true, -1 => false, _ => !self.set.dark }
    }
    pub fn vol_level(&self) -> f32 {
        let (v, m) = self.volume;
        if m || v <= 0.001 { 0.0 } else if v < 0.34 { 1.0 } else if v < 0.67 { 2.0 } else { 3.0 }
    }
}

/// text in the system locale, as Qt formats "ddd d MMM" + the time
pub fn clock_text(s: &Settings) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let fmt = |f: &std::ffi::CStr, tm: &libc::tm| {
        let mut b = [0u8; 64];
        let n = unsafe { libc::strftime(b.as_mut_ptr().cast(), b.len(), f.as_ptr(), tm) };
        String::from_utf8_lossy(&b[..n]).into_owned()
    };
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        libc::localtime_r(&t, &mut tm);
    }
    let sec = if s.show_seconds { format!(":{:02}", tm.tm_sec) } else { String::new() };
    let time = if s.use24h {
        format!("{:02}:{:02}{sec}", tm.tm_hour, tm.tm_min)
    } else {
        format!("{}:{:02}{sec} {}", (tm.tm_hour + 11) % 12 + 1, tm.tm_min, if tm.tm_hour < 12 { "AM" } else { "PM" })
    };
    if s.show_date { format!("{} {} {}  {time}", fmt(c"%a", &tm), tm.tm_mday, fmt(c"%b", &tm)) } else { time }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn storing_keeps_the_other_settings() {
        let f = std::env::temp_dir().join(format!("macbar-rs-test-{}.json", std::process::id()));
        std::fs::write(&f, r#"{"z": 1, "nightOn": false, "a": [2, 0.42]}"#).unwrap();
        store_in(&f, &[("nightOn", true.into()), ("new", "x".into())]).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        std::fs::remove_file(&f).unwrap();
        assert_eq!(v, serde_json::json!({"z": 1, "nightOn": true, "a": [2, 0.42], "new": "x"}));
        // a file that isn't there or isn't JSON is left alone
        assert!(store_in(&f, &[("a", 1.into())]).is_none() && !f.exists());
    }
}
