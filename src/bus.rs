//! NetworkManager and BlueZ over D-Bus (instead of nmcli / bluetoothctl).

use crate::sys::field;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy, connection::Builder};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

pub type Props = HashMap<String, OwnedValue>;

fn bus() -> Option<&'static Connection> {
    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    BUS.get_or_init(|| Builder::system().ok()?.method_timeout(Duration::from_secs(4)).build().ok()).as_ref()
}

fn all(dest: &str, path: &str, iface: &str) -> Option<Props> {
    let p = Proxy::new(bus()?, dest.to_owned(), path.to_owned(), "org.freedesktop.DBus.Properties").ok()?;
    p.call("GetAll", &(iface,)).ok()
}
pub fn get<T: TryFrom<OwnedValue>>(p: &Props, k: &str) -> Option<T> {
    T::try_from(p.get(k)?.try_clone().ok()?).ok()
}

const NM: &str = "org.freedesktop.NetworkManager";

/// line 1: enabled|disabled, line 2: "*:ssid:signal" or empty, then eth|-, then IP:addr
pub fn wifi() -> Option<String> {
    let nm = all(NM, "/org/freedesktop/NetworkManager", NM)?;
    let on: bool = get(&nm, "WirelessEnabled")?;
    let (mut ap_line, mut ip_line, mut eth, mut first_wifi) = (String::new(), String::new(), false, true);
    for path in get::<Vec<OwnedObjectPath>>(&nm, "Devices")? {
        let Some(d) = all(NM, &path, "org.freedesktop.NetworkManager.Device") else { continue };
        let obj = |k: &str| get::<OwnedObjectPath>(&d, k).filter(|p| p.as_str() != "/");
        match get::<u32>(&d, "DeviceType") {
            Some(1) if get::<u32>(&d, "State") == Some(100) => {
                // nmcli says "connected (externally)" for these, which the original does not count
                let external = obj("ActiveConnection")
                    .and_then(|a| all(NM, &a, "org.freedesktop.NetworkManager.Connection.Active"))
                    .and_then(|a| get::<u32>(&a, "StateFlags"))
                    .is_some_and(|f| f & 0x80 != 0);
                eth |= !external;
            }
            Some(2) => {
                if ap_line.is_empty() {
                    let ap = all(NM, &path, "org.freedesktop.NetworkManager.Device.Wireless")
                        .and_then(|w| get::<OwnedObjectPath>(&w, "ActiveAccessPoint"))
                        .filter(|p| p.as_str() != "/")
                        .and_then(|p| all(NM, &p, "org.freedesktop.NetworkManager.AccessPoint"));
                    if let Some(ap) = ap {
                        let ssid = field(&String::from_utf8_lossy(&get::<Vec<u8>>(&ap, "Ssid").unwrap_or_default()));
                        let ssid = ssid.replace('\\', "\\\\").replace(':', "\\:");
                        ap_line = format!("*:{ssid}:{}", get::<u8>(&ap, "Strength").unwrap_or(0));
                    }
                }
                if std::mem::take(&mut first_wifi) {
                    let addr = obj("Ip4Config")
                        .and_then(|c| all(NM, &c, "org.freedesktop.NetworkManager.IP4Config"))
                        .and_then(|c| get::<Vec<Props>>(&c, "AddressData"))
                        .and_then(|a| Some((get::<String>(a.first()?, "address")?, get::<u32>(a.first()?, "prefix")?)));
                    if let Some((a, p)) = addr {
                        ip_line = format!("IP:{a}/{p}\n");
                    }
                }
            }
            _ => {}
        }
    }
    Some(format!("{}\n{ap_line}\n{}\n{ip_line}", if on { "enabled" } else { "disabled" }, if eth { "eth" } else { "-" }))
}

/// "P:Powered: yes|no", then "D:mac\tpaired\tconnected\tbattery\tname" per device
pub fn bluetooth() -> Option<String> {
    let om = Proxy::new(bus()?, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager").ok()?;
    let objs: HashMap<OwnedObjectPath, HashMap<String, Props>> = om.call("GetManagedObjects", &()).ok()?;
    let mut adapters: Vec<_> = objs.iter().filter_map(|(p, i)| Some((p.as_str(), i.get("org.bluez.Adapter1")?))).collect();
    adapters.sort_by_key(|a| a.0);
    // no adapter, or several (bluetoothctl knows which is the default): leave it to the original
    let [(adapter, props)] = adapters[..] else { return None };
    let powered = get::<bool>(props, "Powered")?;
    let mut out = format!("P:Powered: {}\n", if powered { "yes" } else { "no" });
    let mut devs: Vec<_> = objs.iter().filter(|(p, _)| p.as_str().starts_with(&format!("{adapter}/"))).collect();
    devs.sort_by_key(|d| d.0.as_str());
    for (_, ifs) in devs {
        let Some(d) = ifs.get("org.bluez.Device1") else { continue };
        let Some(mac) = get::<String>(d, "Address") else { continue };
        let flag = |k: &str| get::<bool>(d, k).unwrap_or(false);
        let bat = ifs.get("org.bluez.Battery1").and_then(|b| get::<u8>(b, "Percentage")).map(|b| b.to_string()).unwrap_or_default();
        let name = field(&get::<String>(d, "Alias").unwrap_or_default());
        out += &format!("D:{mac}\t{}\t{}\t{bat}\t{name}\n", (flag("Paired") || flag("Bonded")) as u8, flag("Connected") as u8);
    }
    Some(out)
}

/// (percent, charging or full); None without a battery
/// seconds until it is empty
pub fn battery_left() -> Option<i64> {
    get(&all("org.freedesktop.UPower", "/org/freedesktop/UPower/devices/DisplayDevice", "org.freedesktop.UPower.Device")?, "TimeToEmpty")
}
pub fn battery() -> Option<(u32, bool)> {
    let d = all("org.freedesktop.UPower", "/org/freedesktop/UPower/devices/DisplayDevice", "org.freedesktop.UPower.Device")?;
    if !get::<bool>(&d, "IsPresent")? {
        return None;
    }
    let state = get::<u32>(&d, "State").unwrap_or(0);
    Some((get::<f64>(&d, "Percentage")?.round() as u32, state == 1 || state == 4))
}

// ── pairing ──

const AGENT: &str = "/org/macbar/agent";
/// answers BlueZ's questions, but only about the device that is being paired: the user has just asked for that one
struct Agent(OwnedObjectPath);
impl Agent {
    fn ours(&self, d: &OwnedObjectPath) -> zbus::fdo::Result<()> {
        if *d == self.0 { Ok(()) } else { Err(zbus::fdo::Error::AccessDenied("another device".into())) }
    }
}
#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}
    fn cancel(&self) {}
    fn request_confirmation(&self, device: OwnedObjectPath, _passkey: u32) -> zbus::fdo::Result<()> { self.ours(&device) }
    fn request_authorization(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> { self.ours(&device) }
    fn authorize_service(&self, device: OwnedObjectPath, _uuid: String) -> zbus::fdo::Result<()> { self.ours(&device) }
}

/// the error's name, as bluetoothctl shows it
fn name(e: zbus::Error) -> String {
    match e { zbus::Error::MethodError(n, ..) => n.to_string(), e => e.to_string() }
}
/// a mouse or keyboard the kernel knows under this address
fn has_input(mac: &str) -> bool {
    std::fs::read_to_string("/proc/bus/input/devices").is_ok_and(|s| s.to_lowercase().contains(&format!("uniq={}", mac.to_lowercase())))
}
/// Pair, trust and connect. `bluetoothctl --agent … pair` asks for the pairing before its agent is registered: devices that need a
/// confirmation (most mice and keyboards) were refused with AuthenticationFailed. None: no BlueZ or it doesn't know the device
pub fn pair(mac: &str, paired: bool) -> Option<Result<(), String>> {
    pair_on(Builder::system().ok()?, mac, paired, has_input)
}
fn pair_on(b: Builder<'_>, mac: &str, paired: bool, has_input: impl Fn(&str) -> bool) -> Option<Result<(), String>> {
    let bus = b.method_timeout(Duration::from_secs(45)).build().ok()?;
    let om = Proxy::new(&bus, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager").ok()?;
    let objs: HashMap<OwnedObjectPath, HashMap<String, Props>> = om.call("GetManagedObjects", &()).ok()?;
    let (path, props) = objs.iter().find_map(|(p, i)| i.get("org.bluez.Device1").filter(|d| get::<String>(d, "Address").is_some_and(|a| a.eq_ignore_ascii_case(mac))).map(|d| (p.clone(), d)))?;
    let dev = Proxy::new(&bus, "org.bluez", path.clone(), "org.bluez.Device1").ok()?;
    if !paired {
        let adapter = Proxy::new(&bus, "org.bluez", get::<OwnedObjectPath>(props, "Adapter")?, "org.bluez.Adapter1").ok()?;
        let agents = Proxy::new(&bus, "org.bluez", "/org/bluez", "org.bluez.AgentManager1").ok()?;
        let at = OwnedObjectPath::try_from(AGENT).ok()?;
        bus.object_server().at(AGENT, Agent(path)).ok()?;
        agents.call::<_, _, ()>("RegisterAgent", &(&at, "NoInputNoOutput")).ok()?;
        // without it the keys aren't kept, and some devices refuse
        let closed = adapter.get_property::<bool>("Pairable").is_ok_and(|p| !p) && adapter.set_property("Pairable", true).is_ok();
        let r = dev.call::<_, _, ()>("Pair", &());
        if closed { let _ = adapter.set_property("Pairable", false); }
        let _ = agents.call::<_, _, ()>("UnregisterAgent", &(&at,));
        match r.map_err(name) {
            Err(e) if !e.ends_with("AlreadyExists") => return Some(Err(format!("Failed to pair: {e}"))),
            _ => {}
        }
    }
    let _ = dev.set_property("Trusted", true);
    let connect = || dev.call::<_, _, ()>("Connect", &()).map_err(name).or_else(|e| if e.ends_with("AlreadyConnected") { Ok(()) } else { Err(format!("Failed to connect: {e}")) });
    let mut r = connect();
    // right after pairing some mice are connected and yet do nothing until they connect again
    if r.is_ok() && !paired && get::<String>(props, "Icon").is_some_and(|i| i.starts_with("input-")) {
        let there = |n: u32| (0..n).any(|_| has_input(mac) || { std::thread::sleep(Duration::from_millis(250)); false });
        if !there(12) {
            let _ = dev.call::<_, _, ()>("Disconnect", &());
            std::thread::sleep(Duration::from_millis(1500));
            r = connect();
            // it may have come back by itself meanwhile
            if there(16) { r = Ok(()); }
        }
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use zbus::zvariant::Value;
    const MOUSE: &str = "/org/bluez/hci0/dev_AA";
    type Log = Arc<Mutex<Vec<String>>>;
    struct Om;
    #[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
    impl Om {
        fn get_managed_objects(&self) -> HashMap<OwnedObjectPath, HashMap<String, Props>> {
            let v = |v: Value<'_>| v.try_to_owned().unwrap();
            let p = |s: &str| OwnedObjectPath::try_from(s).unwrap();
            let d = Props::from([("Address".into(), v("AA:BB".into())), ("Icon".into(), v("input-mouse".into())), ("Adapter".into(), v(Value::from(p("/org/bluez/hci0"))))]);
            HashMap::from([(p(MOUSE), HashMap::from([("org.bluez.Device1".to_owned(), d)]))])
        }
    }
    struct Adapter(Log, bool);
    #[zbus::interface(name = "org.bluez.Adapter1")]
    impl Adapter {
        #[zbus(property)]
        fn pairable(&self) -> bool { self.1 }
        #[zbus(property)]
        fn set_pairable(&mut self, on: bool) { self.1 = on; self.0.lock().unwrap().push(format!("pairable {on}")); }
    }
    struct Agents(Arc<Mutex<Option<String>>>);
    #[zbus::interface(name = "org.bluez.AgentManager1")]
    impl Agents {
        fn register_agent(&self, _p: OwnedObjectPath, _c: String, #[zbus(header)] h: zbus::message::Header<'_>) { *self.0.lock().unwrap() = h.sender().map(|s| s.to_string()); }
        fn unregister_agent(&self, _p: OwnedObjectPath) { *self.0.lock().unwrap() = None; }
    }
    struct Device(Log, Arc<Mutex<Option<String>>>);
    #[zbus::interface(name = "org.bluez.Device1")]
    impl Device {
        /// asks the agent, as BlueZ does; another device must be refused
        async fn pair(&self, #[zbus(connection)] c: &zbus::Connection) -> zbus::fdo::Result<()> {
            let who = self.1.lock().unwrap().clone().ok_or(zbus::fdo::Error::AuthFailed("no agent".into()))?;
            let ask = |p: &'static str| { let who = who.clone(); async move { c.call_method(Some(who), AGENT, Some("org.bluez.Agent1"), "RequestConfirmation", &(OwnedObjectPath::try_from(p).unwrap(), 1u32)).await.is_ok() } };
            let (ours, other) = (ask(MOUSE).await, ask("/org/bluez/hci0/dev_BB").await);
            self.0.lock().unwrap().push(format!("pair {ours} {other}"));
            if ours { Ok(()) } else { Err(zbus::fdo::Error::AuthFailed("refused".into())) }
        }
        fn connect(&self) { self.0.lock().unwrap().push("connect".into()); }
        fn disconnect(&self) { self.0.lock().unwrap().push("disconnect".into()); }
        #[zbus(property)]
        fn trusted(&self) -> bool { false }
        #[zbus(property)]
        fn set_trusted(&mut self, on: bool) { self.0.lock().unwrap().push(format!("trusted {on}")); }
    }
    /// against a BlueZ of our own on a private bus
    #[test]
    fn a_mouse_is_confirmed_and_connected_again() {
        use std::io::BufRead;
        let Ok(mut d) = std::process::Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(std::process::Stdio::piped()).spawn() else { return };
        let mut at = String::new();
        std::io::BufReader::new(d.stdout.take().unwrap()).read_line(&mut at).unwrap();
        let (log, agent) = (Log::default(), Arc::default());
        let _bluez = Builder::address(at.trim()).unwrap().name("org.bluez").unwrap().serve_at("/", Om).unwrap()
            .serve_at("/org/bluez", Agents(Arc::clone(&agent))).unwrap().serve_at("/org/bluez/hci0", Adapter(log.clone(), false)).unwrap()
            .serve_at(MOUSE, Device(log.clone(), agent)).unwrap().build().unwrap();
        // the kernel sees it only after the second connection
        let l = log.clone();
        let r = pair_on(Builder::address(at.trim()).unwrap(), "aa:bb", false, move |_| l.lock().unwrap().iter().filter(|s| *s == "connect").count() == 2);
        let none = pair_on(Builder::address(at.trim()).unwrap(), "CC:DD", false, |_| true);
        let _ = d.kill();
        let _ = d.wait();
        assert_eq!((r, none), (Some(Ok(())), None));
        assert_eq!(*log.lock().unwrap(), ["pairable true", "pair true false", "pairable false", "trusted true", "connect", "disconnect", "connect"]);
    }
}
