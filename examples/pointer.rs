//! A mouse for tests in a compositor of their own. Commands: "move X Y", "down", "up", "wheel DY", "wait MS".
//!   MACBAR_TEST_DISPLAY=wayland-2 pointer WIDTH HEIGHT "move 10 10" down up
//! X and Y are pixels of an area of WIDTH x HEIGHT that spans all displays. It never falls back to WAYLAND_DISPLAY: that would be the user's own mouse.
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle, globals::{GlobalListContents, registry_queue_init}, protocol::{wl_pointer::{Axis, AxisSource, ButtonState}, wl_registry}};
use smithay_client_toolkit::reexports::protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1};
struct S;
macro_rules! silent { ($t:ty, $d:ty) => { impl Dispatch<$t, $d> for S { fn event(_: &mut S, _: &$t, _: <$t as Proxy>::Event, _: &$d, _: &Connection, _: &QueueHandle<S>) {} } } }
silent!(wl_registry::WlRegistry, GlobalListContents);
silent!(ZwlrVirtualPointerManagerV1, ());
silent!(ZwlrVirtualPointerV1, ());
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::var("XDG_RUNTIME_DIR")?;
    let name = std::env::var("MACBAR_TEST_DISPLAY")?;
    let c = Connection::from_socket(std::os::unix::net::UnixStream::connect(format!("{dir}/{name}"))?)?;
    let (g, mut q) = registry_queue_init::<S>(&c)?;
    let m: ZwlrVirtualPointerManagerV1 = g.bind(&q.handle(), 1..=1, ())?;
    let p = m.create_virtual_pointer(None, &q.handle(), ());
    let t0 = std::time::Instant::now();
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (w, h) = (a[0].parse()?, a[1].parse()?);
    for s in &a[2..] {
        let t = t0.elapsed().as_millis() as u32;
        let v: Vec<&str> = s.split(' ').collect();
        match v[0] {
            "move" => p.motion_absolute(t, v[1].parse()?, v[2].parse()?, w, h),
            "down" => p.button(t, 0x110, ButtonState::Pressed),
            "up" => p.button(t, 0x110, ButtonState::Released),
            "wheel" => { p.axis_source(AxisSource::Wheel); p.axis_discrete(t, Axis::VerticalScroll, 15.0 * v[1].parse::<f64>()?, v[1].parse()?); }
            "wait" => { std::thread::sleep(std::time::Duration::from_millis(v[1].parse()?)); continue; }
            _ => return Err(format!("unknown command {s}").into()),
        }
        p.frame();
        q.roundtrip(&mut S)?;
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    Ok(())
}
