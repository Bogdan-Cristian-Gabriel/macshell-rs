//! Desktop widgets as MacWidgets.qml stores them: which there are, and their places on the grid.
//! `desktop.rs` shows them, Settings adds and removes them.

use super::control::now_ms;
use serde_json::{Value, json};

pub const SIZES: [&str; 3] = ["small", "medium", "large"];
const EDGE: (i64, i64, i64, i64) = (21, 56, 21, 24); // left, top, right, bottom

pub fn scale(v: &Value) -> f64 { v["widgetScale"].as_f64().filter(|s| s.is_finite()).unwrap_or(1.0).clamp(0.6, 1.5) }
fn px(v: f64, k: f64) -> i64 { (v * k).round() as i64 }
fn dims(size: &str, k: f64) -> (i64, i64) {
    let (w, h) = match size { "large" => (375.0, 385.0), "medium" => (395.0, 185.0), _ => (185.0, 185.0) };
    (px(w, k), px(h, k))
}
fn spans(size: &str) -> (i64, i64) { match size { "large" => (2, 2), "medium" => (2, 1), _ => (1, 1) } }

struct Grid { cols: i64, rows: i64, left: i64, pitch: (i64, i64) }
fn grid((w, h): (i64, i64), k: f64) -> Grid {
    let (cell, gx, gy) = (px(179.0, k), px(28.0, k), px(23.0, k));
    let (aw, ah) = (w - EDGE.0 - EDGE.2, h - EDGE.1 - EDGE.3);
    let (cols, rows) = (((aw + gx) / (cell + gx)).max(1), ((ah + gy) / (cell + gy)).max(1));
    Grid { cols, rows, left: EDGE.0 + (aw - cols * cell - (cols - 1) * gx).max(0) / 2, pitch: (cell + gx, cell + gy) }
}
/// taken places: (x, y, width, height)
type Taken = Vec<(i64, i64, i64, i64)>;
fn slot(size: &str, (col, row): (i64, i64), g: &Grid, screen: (i64, i64), k: f64, taken: &Taken) -> Option<(i64, i64)> {
    let (w, h) = dims(size, k);
    let (x, y) = (g.left + col * g.pitch.0, EDGE.1 + row * g.pitch.1);
    let fits = x >= EDGE.0 && x + w <= screen.0 - EDGE.2 && y + h <= screen.1 - EDGE.3;
    (fits && !taken.iter().any(|t| x < t.0 + t.2 && x + w > t.0 && y < t.1 + t.3 && y + h > t.1)).then_some((x, y))
}
/// from the top right corner to the left, then down
fn first_free(size: &str, screen: (i64, i64), k: f64, taken: &Taken) -> Option<(i64, i64)> {
    let (g, s) = (grid(screen, k), spans(size));
    (0..=g.rows - s.1).flat_map(|r| (0..=g.cols - s.0).rev().map(move |c| (c, r))).find_map(|at| slot(size, at, &g, screen, k, taken))
}
fn nearest((x, y): (i64, i64), size: &str, screen: (i64, i64), k: f64, taken: &Taken) -> Option<(i64, i64)> {
    let (g, s) = (grid(screen, k), spans(size));
    (0..=g.rows - s.1).flat_map(|r| (0..=g.cols - s.0).map(move |c| (c, r))).filter_map(|at| slot(size, at, &g, screen, k, taken)).min_by_key(|p| (p.0 - x).pow(2) + (p.1 - y).pow(2))
}
fn list(v: &Value) -> Vec<Value> { v["widgets"].as_array().cloned().unwrap_or_default() }
fn taken(l: &[Value], k: f64) -> Taken {
    l.iter().map(|w| { let d = dims(w["size"].as_str().unwrap_or(""), k); (at(w).0, at(w).1, d.0, d.1) }).collect()
}
fn at(w: &Value) -> (i64, i64) { (w["x"].as_f64().unwrap_or(0.0) as i64, w["y"].as_f64().unwrap_or(0.0) as i64) }

/// (id, type, style, size) of each
pub fn placed(v: &Value) -> Vec<[String; 4]> {
    list(v).iter().map(|w| ["id", "type", "style", "size"].map(|k| w[k].as_str().unwrap_or("").to_owned())).collect()
}
/// None: no room left
pub fn add(v: &Value, screen: (i64, i64), kind: &str, style: &str, size: &str, src: &str) -> Option<Value> {
    let (k, mut l) = (scale(v), list(v));
    let (x, y) = first_free(size, screen, k, &taken(&l, k))?;
    // unique also when two are added within a millisecond
    let id = format!("w{:x}{:x}", now_ms(), l.len());
    l.push(json!({"id": id, "type": kind, "style": style, "size": size, "mode": "auto", "src": src, "x": x, "y": y}));
    Some(l.into())
}
pub fn without(v: &Value, id: &str) -> Value { list(v).into_iter().filter(|w| w["id"] != id).collect::<Vec<_>>().into() }
/// the last one added of a kind
pub fn without_last(v: &Value, kind: &str) -> Value {
    let mut l = list(v);
    if let Some(i) = l.iter().rposition(|w| w["type"] == kind) { l.remove(i); }
    l.into()
}
/// one of them to the free place next to where it was dropped; None: there is none
pub fn moved(v: &Value, screen: (i64, i64), id: &str, to: (i64, i64)) -> Option<Value> {
    let (k, mut l) = (scale(v), list(v));
    let i = l.iter().position(|w| w["id"] == id)?;
    let rest: Vec<Value> = l.iter().filter(|w| w["id"] != id).cloned().collect();
    let p = nearest(to, l[i]["size"].as_str().unwrap_or(""), screen, k, &taken(&rest, k))?;
    (l[i]["x"], l[i]["y"]) = (p.0.into(), p.1.into());
    Some(l.into())
}
/// free small places, and their size
pub fn free(v: &Value, screen: (i64, i64)) -> (Vec<(i64, i64)>, i64) {
    let k = scale(v);
    let (g, t) = (grid(screen, k), taken(&list(v), k));
    ((0..g.rows).flat_map(|r| (0..g.cols).map(move |c| (c, r))).filter_map(|at| slot("small", at, &g, screen, k, &t)).collect(), px(179.0, k))
}
pub fn with_picture(v: &Value, id: &str, src: &str) -> Value {
    list(v).into_iter().map(|mut w| { if w["id"] == id { w["src"] = src.into(); } w }).collect::<Vec<_>>().into()
}
/// as they are shown: damaged entries left out, everything on the grid
pub fn shown(v: &Value, screen: (i64, i64)) -> Vec<super::cards::Spec> {
    use super::cards::{Kind, Size, Spec, Style};
    let k = scale(v);
    list(&serde_json::json!({"widgets": snapped(v, screen)})).iter().enumerate().filter_map(|(i, w)| {
        let t = |k: &str| w[k].as_str().unwrap_or("");
        let kind = match t("type") { "weather" => Kind::Weather, "calendar" => Kind::Calendar, "clock" => Kind::Clock, "player" => Kind::Player, "image" => Kind::Image, _ => return None };
        let style = match (kind, t("style")) { (Kind::Image, _) => Style::Normal, (Kind::Clock | Kind::Player, "light") => Style::Light, (Kind::Clock | Kind::Player, "dark") => Style::Dark, (Kind::Weather | Kind::Calendar, "normal") => Style::Normal, _ => Style::Liquid };
        let (d, p) = (dims(t("size"), k), at(w));
        Some(Spec {
            id: w["id"].as_str().map_or(format!("w{i}"), String::from), kind, style,
            size: match t("size") { "medium" => Size::Medium, "large" => Size::Large, _ => Size::Small },
            dark: match t("mode") { "light" => Some(false), "dark" => Some(true), _ => None },
            src: t("src").into(), at: [p.0, p.1, d.0, d.1].map(|v| v as i32), scale: k as f32,
        })
    }).collect()
}
/// everything back on the grid after the size changed
pub fn snapped(v: &Value, screen: (i64, i64)) -> Value {
    let k = scale(v);
    let mut done: Taken = vec![];
    list(v).into_iter().map(|mut w| {
        let size = w["size"].as_str().unwrap_or("").to_owned();
        let (from, d) = (at(&w), dims(&size, k));
        let p = nearest(from, &size, screen, k, &done).unwrap_or((from.0.min(screen.0 - EDGE.2 - d.0).max(EDGE.0), from.1.min(screen.1 - EDGE.3 - d.1).max(EDGE.1)));
        done.push((p.0, p.1, d.0, d.1));
        (w["x"], w["y"]) = (p.0.into(), p.1.into());
        w
    }).collect::<Vec<_>>().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn widgets_find_their_places() {
        let screen = (1600, 900);
        // what MacWidgets.qml saved on this screen: nothing has to move
        let v = json!({"widgetScale": 0.75, "widgets": [
            {"id": "a", "type": "weather", "size": "medium", "x": 1275, "y": 56}, {"id": "b", "type": "calendar", "size": "large", "x": 1275, "y": 207},
            {"id": "c", "type": "clock", "size": "medium", "x": 35, "y": 56}, {"id": "d", "type": "player", "size": "large", "x": 35, "y": 207}]});
        assert_eq!(snapped(&v, screen), v["widgets"]);
        let l = add(&v, screen, "clock", "dark", "small", "").unwrap();
        assert_eq!(l.as_array().unwrap().len(), 5);
        assert_eq!((l[4]["x"].as_i64(), l[4]["y"].as_i64()), (Some(1275 - 155), Some(56)));
        assert_eq!(placed(&json!({"widgets": without_last(&json!({"widgets": l}), "clock")})).len(), 4);
        assert_eq!(without(&v, "b").as_array().unwrap().len(), 3);
        // full: no more room
        let mut v = json!({"widgetScale": 1.5, "widgets": []});
        let mut n = 0;
        while let Some(l) = add(&v, screen, "image", "normal", "large", "") { v["widgets"] = l; n += 1; assert!(n < 50); }
        assert!(n > 0 && taken(&list(&v), 1.5).iter().enumerate().all(|(i, a)| taken(&list(&v), 1.5)[..i].iter().all(|b| a.0 >= b.0 + b.2 || a.0 + a.2 <= b.0 || a.1 >= b.1 + b.3 || a.1 + a.3 <= b.1)));
    }
}
