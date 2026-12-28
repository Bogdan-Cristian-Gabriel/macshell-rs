//! Wi-Fi, other connections and Bluetooth for the popovers. Lists are only refreshed while a popover is open; changes go
//! through nmcli and bluetoothctl exactly as in MacShell.

use super::sources::Shared;
use macshelld::bus;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Wifi {
    pub ssid: String,
    pub signal: u32,
    pub secure: bool,
    pub in_use: bool,
    pub saved: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Link {
    pub name: String,
    pub vpn: bool,
    pub active: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Bt {
    pub mac: String,
    pub name: String,
    pub icon: &'static str,
    pub paired: bool,
    pub connected: bool,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Net {
    pub ssid: String,
    pub ip: String,
    pub wifi: Vec<Wifi>,
    pub links: Vec<Link>,
    pub scanning: bool,
    pub busy: String,
    pub wifi_error: String,
    pub bt_on: bool,
    pub bt: Vec<Bt>,
    pub bt_scanning: bool,
    pub bt_busy: String,
    pub bt_error: String,
}

/// (success, stdout, stderr); messages in English because errors are matched
fn cmd(v: &[&str]) -> (bool, String, String) {
    match Command::new(v[0]).args(&v[1..]).env("LC_ALL", "C.UTF-8").stdin(Stdio::null()).output() {
        Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(e) => (false, String::new(), e.to_string()),
    }
}

/// fields of an `nmcli -t` line
fn split(l: &str) -> Vec<String> {
    let (mut out, mut cur, mut it) = (vec![], String::new(), l.chars());
    while let Some(c) = it.next() {
        match c {
            '\\' => cur.extend(it.next()),
            ':' => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn networks(saved: &str, list: &str) -> Vec<Wifi> {
    let saved: Vec<String> = saved.lines().map(split).filter(|f| f.get(1).is_some_and(|t| t == "802-11-wireless")).map(|mut f| f.swap_remove(0)).collect();
    let mut v: Vec<Wifi> = vec![];
    for f in list.lines().map(split).filter(|f| f.len() >= 4 && !f[1].is_empty()) {
        let (signal, in_use) = (f[2].parse().unwrap_or(0), f[0] == "*");
        match v.iter_mut().find(|n| n.ssid == f[1]) {
            Some(n) => (n.signal, n.in_use) = (n.signal.max(signal), n.in_use || in_use),
            None => v.push(Wifi { ssid: f[1].clone(), signal, secure: !f[3].is_empty() && f[3] != "--", in_use, saved: saved.contains(&f[1]) }),
        }
    }
    v.sort_by_key(|n| (!n.in_use, std::cmp::Reverse(n.signal)));
    v
}

pub fn links(s: &Shared) {
    let mut v: Vec<Link> = cmd(&["nmcli", "-t", "-f", "NAME,TYPE,DEVICE", "connection", "show"]).1.lines().map(split).filter(|f| f.len() >= 3 && (f[1] == "vpn" || f[1] == "802-3-ethernet"))
        .map(|f| Link { name: f[0].clone(), vpn: f[1] == "vpn", active: !f[2].is_empty() && f[2] != "--" }).collect();
    v.sort_by_key(|l| !l.active);
    s.update(|m| m.net.links = v);
}

/// blocks for the length of a scan
pub fn wifi_scan(s: &Shared) {
    s.update(|m| m.net.scanning = true);
    cmd(&["nmcli", "dev", "wifi", "rescan"]);
    let saved = cmd(&["nmcli", "-t", "-f", "NAME,TYPE", "connection", "show"]).1;
    let list = cmd(&["nmcli", "-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list", "--rescan", "no"]).1;
    s.update(|m| (m.net.wifi, m.net.scanning) = (networks(&saved, &list), false));
}

/// what the bar shows: also refreshed every few seconds in the background
pub fn wifi_state(s: &Shared) {
    let Some(t) = bus::wifi() else { return };
    let l: Vec<&str> = t.lines().collect();
    let ap = split(l.get(1).copied().unwrap_or(""));
    let (ssid, signal) = if ap.len() >= 3 { (ap[1].clone(), ap[2].parse().unwrap_or(0)) } else { Default::default() };
    let ip = l.iter().find_map(|x| x.strip_prefix("IP:")).and_then(|x| x.split('/').next()).unwrap_or("").to_owned();
    s.update(|m| {
        m.wifi_on = l[0] == "enabled";
        m.ethernet = l.contains(&"eth");
        m.ssid = !ssid.is_empty();
        m.signal = signal;
        (m.net.ssid, m.net.ip) = (ssid, ip);
    });
}

fn icon(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let any = |w: &[&str]| w.iter().any(|w| n.contains(w));
    if any(&["headphone", "headset", "earbud", "airpod", "buds", "wh-", "wf-"]) { "headphones" }
    else if any(&["mouse", "trackpad", "keyboard", "keychron"]) { "" } // no glyph for these in the original either
    else if any(&["speaker", "soundbar", "echo", "homepod"]) { "speaker" }
    else if any(&["controller", "gamepad", "xbox", "dualshock", "dualsense"]) { "gamepad" }
    else if any(&["phone", "galaxy", "pixel"]) { "" }
    else { "bluetooth" }
}

pub fn bt_state(s: &Shared) {
    let t = bus::bluetooth().unwrap_or_default();
    let mut v: Vec<Bt> = t.lines().filter_map(|l| l.strip_prefix("D:")).map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f.len() >= 5).map(|f| {
        let name = if f[4].trim().is_empty() { f[0] } else { f[4].trim() };
        Bt { mac: f[0].into(), name: name.into(), icon: icon(name), paired: f[1] == "1", connected: f[2] == "1" }
    }).collect();
    v.sort_by_key(|d| (!d.connected, !d.paired, d.name.to_lowercase()));
    s.update(|m| {
        m.net.bt_on = t.starts_with("P:Powered: yes");
        m.bt_connected = m.net.bt_on && v.iter().any(|d| d.connected);
        m.net.bt = v;
    });
}

fn later(s: &Shared, f: impl FnOnce(&Shared) + Send + 'static) {
    let s = s.clone();
    thread::spawn(move || f(&s));
}

pub fn wifi_power(s: &Shared, on: bool) {
    s.update(|m| m.wifi_on = on);
    later(s, move |s| {
        cmd(&["nmcli", "radio", "wifi", if on { "on" } else { "off" }]);
        thread::sleep(Duration::from_millis(900));
        wifi_state(s);
        wifi_scan(s);
        links(s);
    });
}

fn wifi_error(e: &str) -> String {
    let l = e.trim().lines().next().unwrap_or("").trim_start_matches("Error:").trim().to_owned();
    let low = l.to_lowercase();
    if ["secrets were required", "no secrets", "password"].iter().any(|w| low.contains(w)) { "Incorrect password.".into() }
    else if low.contains("no network with ssid") || low.contains("not found") { "Network not found.".into() }
    else if l.is_empty() { "Couldn't join the network.".into() }
    else { l }
}

pub fn wifi_connect(s: &Shared, ssid: String, pw: String) {
    if !s.get().net.busy.is_empty() {
        return;
    }
    s.update(|m| (m.net.busy, m.net.wifi_error) = (ssid.clone(), String::new()));
    later(s, move |s| {
        let mut v = vec!["nmcli", "--wait", "25", "dev", "wifi", "connect", &ssid];
        if !pw.is_empty() {
            v.extend(["password", &pw]);
        }
        let (ok, _, e) = cmd(&v);
        s.update(|m| (m.net.busy, m.net.wifi_error) = (String::new(), if ok { String::new() } else { wifi_error(&e) }));
        thread::sleep(Duration::from_millis(1200));
        wifi_state(s);
        wifi_scan(s);
        links(s);
    });
}
pub fn wifi_disconnect(s: &Shared) {
    later(s, |s| {
        let t = cmd(&["nmcli", "-t", "-f", "DEVICE,TYPE", "dev"]).1;
        if let Some(d) = t.lines().map(split).find(|f| f.len() > 1 && f[1] == "wifi") {
            cmd(&["nmcli", "dev", "disconnect", &d[0]]);
        }
        thread::sleep(Duration::from_millis(1200));
        wifi_state(s);
        wifi_scan(s);
    });
}
pub fn link(s: &Shared, name: String, up: bool) {
    later(s, move |s| {
        cmd(&["nmcli", "connection", if up { "up" } else { "down" }, "id", &name]);
        links(s);
        wifi_state(s);
    });
}

pub fn bt_power(s: &Shared, on: bool) {
    s.update(|m| m.net.bt_on = on);
    later(s, move |s| {
        if on {
            // a soft-blocked adapter refuses "power on"
            cmd(&["rfkill", "unblock", "bluetooth"]);
            thread::sleep(Duration::from_millis(300));
        }
        cmd(&["bluetoothctl", "power", if on { "on" } else { "off" }]);
        thread::sleep(Duration::from_millis(1500));
        bt_state(s);
    });
}
pub fn bt_scan(s: &Shared) {
    let m = s.get();
    if !m.net.bt_on || m.net.bt_scanning {
        return;
    }
    s.update(|m| m.net.bt_scanning = true);
    later(s, |s| {
        // BlueZ stops discovery when the client goes away
        cmd(&["bluetoothctl", "--timeout", "10", "scan", "on"]);
        s.update(|m| m.net.bt_scanning = false);
        bt_state(s);
    });
}
pub fn bt_connect(s: &Shared, mac: String, connected: bool) {
    let m = s.get();
    if !m.net.bt_busy.is_empty() {
        return;
    }
    let paired = m.net.bt.iter().any(|d| d.mac == mac && d.paired);
    s.update(|m| (m.net.bt_busy, m.net.bt_error) = (mac.clone(), String::new()));
    later(s, move |s| {
        let step = |v: &[&str], good: &str, fallback: &str| {
            let (_, o, e) = cmd(v);
            let t = o + &e;
            if t.to_lowercase().contains(good) {
                return Ok(());
            }
            let bad = t.lines().rfind(|l| { let l = l.to_lowercase(); ["fail", "error", "not available", "timeout", "rejected", "canceled"].iter().any(|w| l.contains(w)) });
            Err(bad.unwrap_or(fallback).trim().to_owned())
        };
        let r = if connected {
            cmd(&["bluetoothctl", "disconnect", &mac]);
            Ok(())
        } else if let Some(r) = macshelld::bus::pair(&mac, paired) {
            r
        } else {
            let pair = if paired { Ok(()) } else { step(&["timeout", "45", "bluetoothctl", "--agent", "NoInputNoOutput", "pair", &mac], "pairing successful", "Could not pair. Put the device in pairing mode and try again.") };
            pair.and_then(|_| {
                cmd(&["bluetoothctl", "trust", &mac]);
                step(&["timeout", "25", "bluetoothctl", "connect", &mac], "connection successful", "Could not connect to the device.")
            })
        };
        s.update(|m| (m.net.bt_busy, m.net.bt_error) = (String::new(), r.err().unwrap_or_default()));
        thread::sleep(Duration::from_millis(800));
        bt_state(s);
    });
}

/// keep a popover's lists fresh until `open` says no
pub fn watch(s: &Shared, wifi: bool, open: impl Fn() -> bool + Send + 'static) {
    later(s, move |s| {
        s.update(|m| if wifi { m.net.wifi_error.clear() } else { m.net.bt_error.clear() });
        if wifi {
            links(s);
            while open() {
                wifi_scan(s);
                for _ in 0..16 { if open() { thread::sleep(Duration::from_millis(250)); } }
            }
        } else {
            while open() {
                bt_state(s);
                bt_scan(s);
                for _ in 0..10 { if open() { thread::sleep(Duration::from_millis(250)); } }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nmcli_lists() {
        assert_eq!(split(r"a\:b:c\\d:"), ["a:b", r"c\d", ""]);
        let v = networks("Home:802-11-wireless\nLan:802-3-ethernet\n", " :Cafe:80:\n*:Home:40:WPA2\n :Home:70:WPA2\n ::90:WPA2\n");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], Wifi { ssid: "Home".into(), signal: 70, secure: true, in_use: true, saved: true });
        assert!(!v[1].secure && !v[1].saved);
        assert_eq!(wifi_error("Error: Connection activation failed: Secrets were required, but not provided."), "Incorrect password.");
    }
}
