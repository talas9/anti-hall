//! The pure parts of the dispatch table the defaults loader checks (core layer): the key of one host's event row, what a row's
//! value must look like, the wrapper's fallback-list reader and the host names. `dispatch::table` holds the table itself.
use crate::defaults::{self, V};
use std::collections::HashMap;

/// The table key of one host's event.
pub fn key(host: &str, event: &str) -> String {
    format!("dispatch.hooks_{host}_{event}")
}

/// The hosts the table has (every `dispatch.root_vars` host).
pub fn hosts() -> Vec<&'static str> {
    defaults::raw("dispatch.root_vars").as_table().map(|t| t.iter().map(|(k, _)| *k).collect()).unwrap_or_default()
}

/// The entry tables of a row's value, when it is a list of tables that each name a string `id` (and, when present, a string
/// `command`: the table holds no Node text, the commands file does).
pub fn rows_of(v: &'static V) -> Option<&'static [V]> {
    let a = v.as_array()?;
    a.iter().all(|e| e.as_table().is_some() && e.get("id").and_then(V::as_str).is_some() && e.get("command").is_none_or(|c| c.as_str().is_some())).then_some(a)
}

/// Every event the table lists for `host`, in file order.
pub(crate) fn table_events(host: &str) -> Vec<&'static str> {
    let prefix = key(host, "");
    defaults::with_prefix(&prefix).iter().filter_map(|e| e.key.strip_prefix(prefix.as_str())).collect()
}

/// The events `host` gets a thin trigger for: every event the table has entries for, then the rest of
/// `dispatch.thin_events`, in listed order, without repeats.
pub fn thin_events(host: &str) -> Vec<&'static str> {
    let mut out = table_events(host);
    for e in defaults::raw("dispatch.thin_events").get(host).map(|v| v.strings()).unwrap_or_default() {
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

/// The timeout of `event`'s thin entry: the longest timeout any of its table entries has, else `dispatch.thin_timeout_s`.
/// A missing or malformed row has no entries.
pub fn thin_event_timeout(host: &str, event: &str) -> u64 {
    let rows = defaults::get(&key(host, event)).and_then(|e| rows_of(&e.value)).unwrap_or(&[]);
    rows.iter()
        .map(|e| e.get("timeout").and_then(V::as_integer).unwrap_or(0).max(0) as u64)
        .max()
        .filter(|t| *t > 0)
        .unwrap_or_else(|| defaults::num("dispatch.thin_timeout_s"))
}

/// What the wrapper's fallback list says about one event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Listed {
    /// The event row carries the list's empty word: a thin trigger with no hook of its own.
    pub empty: bool,
    /// The hook rows under the event row.
    pub hooks: usize,
}

/// The events of a fallback list (`dispatch.fallback_lists`), read the way the wrapper reads it: blank and comment lines
/// skipped, an event row starts with the event mark, a hook row is any later line with a tab.
pub fn list_events(text: &str, event_mark: &str, comment_mark: &str, empty_word: &str) -> HashMap<String, Listed> {
    let mut out: HashMap<String, Listed> = HashMap::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        if line.is_empty() || (!comment_mark.is_empty() && line.starts_with(comment_mark)) {
            continue;
        }
        if let Some(header) = line.strip_prefix(event_mark).filter(|_| !event_mark.is_empty()) {
            let ev = header.split('\t').next().unwrap_or("").to_string();
            let l = out.entry(ev.clone()).or_default();
            l.empty |= header.ends_with(&format!("\t{empty_word}"));
            cur = Some(ev);
            continue;
        }
        if let Some(ev) = &cur
            && line.contains('\t')
        {
            out.entry(ev.clone()).or_default().hooks += 1;
        }
    }
    out
}
