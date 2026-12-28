//! Interface translations: the tables of MacShell itself (lang/*.js), English texts are the keys.

use std::collections::HashMap;
use std::sync::RwLock;

static TABLE: RwLock<Option<(String, HashMap<String, String>)>> = RwLock::new(None);

/// `"key": "text",` lines of a table
fn parse(js: &str) -> HashMap<String, String> {
    js.lines().filter_map(|l| {
        let l = l.trim();
        if !l.starts_with('"') { return None; }
        let mut it = serde_json::Deserializer::from_str(l).into_iter::<String>();
        let k = it.next()?.ok()?;
        let rest = l[it.byte_offset()..].trim_start().strip_prefix(':')?;
        Some((k, serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()?))
    }).collect()
}
/// "auto" = the language of the system
pub fn choose(code: &str) {
    let code = if code.is_empty() || code == "auto" {
        ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default().split(['_', '.']).next().unwrap_or("en").to_owned()
    } else { code.to_owned() };
    if TABLE.read().is_ok_and(|t| t.as_ref().is_some_and(|t| t.0 == code)) { return; }
    // the code goes into a file name
    let known = code.len() < 6 && code.chars().all(|c| c.is_ascii_alphabetic());
    let js = known.then(|| std::fs::read_to_string(super::model::config_dir().join(format!("quickshell/MacShell/lang/{code}.js"))).ok()).flatten();
    if let Ok(mut t) = TABLE.write() { *t = Some((code, js.map(|j| parse(&j)).unwrap_or_default())); }
}
pub fn tr(s: &str) -> String {
    TABLE.read().ok().and_then(|t| t.as_ref()?.1.get(s).cloned()).unwrap_or_else(|| s.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn tables_are_read() {
        let t = super::parse("var strings = {\n  // note\n  \"A \\\"b\\\"\": \"x: \\\"y\\\"\",\n    \"New \\u2022\":\"n\\nm\"\n};");
        assert_eq!((t.len(), t["A \"b\""].as_str(), t["New •"].as_str()), (2, "x: \"y\"", "n\nm"));
    }
}
