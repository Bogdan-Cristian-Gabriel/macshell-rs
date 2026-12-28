//! macshelld: answers MacShell's system queries from one long-lived process.
//!
//!   macshelld serve               JSON lines on stdin/stdout, exits on EOF
//!   macshelld once TOPIC [ARG..]  answer one query and exit (debugging)
//!
//! Request  [id, "topic", "arg", ...]   Response  [id, "text"]  or  [id, null] on failure.
//! The text has the same format as the shell pipeline it replaces, so the QML parsers stay unchanged;
//! on null the QML side runs the original command.

use macshelld::{bus, sys, tone};

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn answer(topic: &str, args: &[String]) -> Option<String> {
    match topic {
        "brightness" => sys::brightness(),
        "scheme" => sys::color_scheme(),
        "trash" => sys::trash(args.first()?),
        "desktop" => sys::desktop(args.first()?),
        "wallpaper" => sys::wallpaper(),
        "hypr" => sys::hypr(args.first()?),
        "geo" => Some(format!("{{\"m\":{},\"c\":{}}}", sys::hypr("monitors")?, sys::hypr("clients")?)),
        "wifi" => bus::wifi(),
        "bluetooth" => bus::bluetooth(),
        "tone" => tone::tone(args),
        "tone-file" => tone::tone_of(&std::fs::read(args.first()?).ok()?, &tone::Area::parse(&args[1..])?),
        _ => None,
    }
}

fn emit(v: &Value) {
    let mut out = std::io::stdout().lock();
    // the shell is gone when its pipe is
    if writeln!(out, "{v}").and_then(|_| out.flush()).is_err() {
        std::process::exit(0);
    }
}

fn serve() {
    emit(&json!([0, "ready"]));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(Value::Array(req)) = serde_json::from_str(&line) else { continue };
        let (Some(id), Some(topic)) = (req.first().and_then(Value::as_u64), req.get(1).and_then(Value::as_str)) else { continue };
        let topic = topic.to_owned();
        let args: Vec<String> = req[2..].iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        // one short-lived thread per query, so a slow bus never delays the others
        let spawned = std::thread::Builder::new().spawn(move || {
            let r = std::panic::catch_unwind(|| answer(&topic, &args)).unwrap_or(None);
            emit(&json!([id, r]));
        });
        if spawned.is_err() {
            emit(&json!([id, null]));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => serve(),
        Some("once") if args.len() > 1 => match answer(&args[1], &args[2..]) {
            Some(s) => println!("{s}"),
            None => std::process::exit(1),
        },
        _ => {
            eprintln!("usage: macshelld serve | once TOPIC [ARG...]");
            std::process::exit(2);
        }
    }
}
