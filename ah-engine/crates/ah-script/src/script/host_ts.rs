//! Transcript primitives of D88 batch 7 (generic, no rules): readings of a transcript that a script cannot do for itself inside
//! its time limit, bounded by a window and exact where JavaScript would be (a line only JavaScript reads, or a relative path,
//! answers `{"unsure":true}` and the script defers). They return facts; the script decides. Installed by [`install`] from
//! [`super::host::install`]; the `ah.transcript.*` shape is built from them by `engine/logic/lib/00-core.js (00-ah)`.
//!
//! | raw function | what it does |
//! |---|---|
//! | `reNumbers(src, flags, text, strip)` | the distinct finite numbers the matches of a regex spell, sorted ascending (`strip`: characters removed from a match before it is read as a number, such as thousands separators): see [`re_numbers`] |
//! | `transcriptEvidence(path, window)` | the text evidence of the last `window` bytes of a transcript, record by record, in order: see [`evidence`] |
//! | `transcriptEvidenceWalk(path, window, payload)` | the claim ledger's walk of that evidence done in the engine (merge of one message's text, payload skip, join): small facts back, the two big texts kept: see [`super::evidence_walk::evidence_walk`] |
//! | `transcriptWalkHas(which, needle)` | is `needle` in the evidence (`"evidence"`) or the evidence with the last reply (`"withLast"`) of this thread's last walk: see [`super::evidence_walk::walk_has`] |
//! | `transcriptWalkNumbers(which, src, flags, strip)` | `reNumbers` over that text: see [`super::evidence_walk::walk_numbers`] |
//! | `toolUseScan(path, window, needles, keys)` | the tasklist guard's tool uses of the lines of the last `window` bytes that hold a needle, cut down to `[name, file_path, command]` per entry, in order: see [`super::tool_use_scan::tool_use_scan`] |
//! | `transcriptTeammates(path, tail)` | the named in-process teammates the last `tail` bytes show finished but never stopped, with when each went idle: see [`teammates`] |
//! | `transcriptCodexAgents(path, tail)` | the Codex `multi_agent_v1` agents a rollout tail shows finished but never closed: see [`codex_agents`] |
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// A failure that must be seen goes through `crate::discard` instead.

use crate::checks::guardkit::text::js_trim;
use crate::checks::replykit::io::truthy;
use crate::checks::replykit::json::stringify_value;
use crate::checks::replykit::transcript::{parse_line, prop};
use crate::defaults;
use rquickjs::{Ctx, Function, Object};
use serde_json::{Value, json};

pub(super) fn unsure() -> String {
    r#"{"unsure":true}"#.into()
}

/// `asText(v)`: strings as they are, nothing for a missing value, the JSON text of anything else.
fn as_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => stringify_value(other),
    }
}

/// `textBlocks(content)`: a string as it is; the text blocks of an array joined with one space; else nothing.
fn text_blocks(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter(|b| b.is_object() && prop(b, "type").and_then(Value::as_str) == Some(defaults::text("transcript.ev_type_text")))
            .filter_map(|b| prop(b, "text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// `evidence(path, window)`: JSON text. `null` when the transcript cannot be read; `{"unsure":true}` for a relative path, a line
/// JavaScript might read differently, or evidence past `transcript.evidence_max_chars`; else
/// `{"truncated": bool, "items": [[kind, text, id?], ...]}` for the records of the last `window` bytes (capped by
/// `transcript.evidence_max_bytes`; a window that cuts the file drops its first, partial line), in order. `kind` is
/// - `"p"`: a user record that carries no tool result: the text of its content (a string as it is, anything else as JSON);
/// - `"r"`: one tool result of a user record: the text of its content, then (an extra item) the text of the record's
///   `toolUseResult` when it has one;
/// - `"a"`: a hook attachment record: the text of its `attachment`;
/// - `"i"`: one tool call of an assistant record: the text of its `input`;
/// - `"t"`: the assistant text of a record (its text blocks joined with one space), only when not blank, with the message `id`
///   (a string, else `null`) as the third element. A record's `"i"` items come before its `"t"` item.
pub fn evidence(path: &str, window: f64) -> String {
    if !path.starts_with('/') {
        return unsure();
    }
    let w = window_bytes(window);
    // a transcript followed by earlier calls answers by reading only what was appended since (and the same bytes as below)
    if let Some(answer) = super::evidence_cache::cached(path, w) {
        return answer;
    }
    evidence_uncached(path, w)
}

/// One evidence item: `kind` is `p`, `r`, `a`, `i` or `t` (see [`evidence`]); `id` is the message id of a `t` item.
#[derive(Clone)]
pub(super) struct Item {
    pub kind: char,
    pub text: String,
    pub id: Option<String>,
}

impl Item {
    /// The item as the compact JSON array [`evidence`] answers with: `["p","text"]`, `["t","text","id"|null]`.
    pub(super) fn json(&self) -> String {
        let k = self.kind.to_string();
        if self.kind == 't' { json!([k, self.text, self.id]).to_string() } else { json!([k, self.text]).to_string() }
    }

    /// Bytes the item holds in memory (text plus the fixed part), for the caches' weight.
    pub(super) fn weight(&self) -> usize {
        self.text.capacity() + self.id.as_ref().map_or(0, String::capacity) + std::mem::size_of::<Item>()
    }
}

/// What one transcript line adds to the evidence: its items and the characters of text they hold.
pub(super) struct LineEv {
    pub items: Vec<Item>,
    /// The bytes of text the items hold (the sum the `transcript.evidence_max_chars` cap is read against).
    pub chars: usize,
}

/// The items of a line as compact JSON, comma separated with no brackets (the form [`answer`] joins).
pub(super) fn items_json(items: &[Item]) -> String {
    items.iter().map(Item::json).collect::<Vec<_>>().join(",")
}

/// The window `evidence` reads for a requested size: the request (or the cap when it is not a positive number), at most the cap.
pub(super) fn window_bytes(window: f64) -> u64 {
    let cap = defaults::num("transcript.evidence_max_bytes");
    if window.is_finite() && window > 0.0 { (window as u64).min(cap) } else { cap }
}

/// The evidence of one line (no trailing `\r`): `Ok(None)` when it adds nothing, `Err(())` when only JavaScript can read it
/// exactly (the whole call is then unsure).
pub(super) fn line_items(line: &str) -> Result<Option<LineEv>, ()> {
    let e = match parse_line(line) {
        Err(_) => return Err(()),
        Ok(None) => return Ok(None),
        Ok(Some(e)) => e,
    };
    if !e.is_object() && !e.is_array() {
        return Ok(None);
    }
    let mut items: Vec<Item> = Vec::new();
    let mut chars = 0usize;
    // the texts are built by appends (up to half of each buffer is slack) and the evidence cache keeps them: keep only their bytes
    let mut push = |kind: char, mut text: String, mut id: Option<String>| {
        chars += text.len();
        text.shrink_to_fit();
        if let Some(i) = id.as_mut() {
            i.shrink_to_fit();
        }
        items.push(Item { kind, text, id });
    };
    let message = prop(&e, "message").filter(|m| truthy(m));
    let role_v = prop(&e, "type").filter(|t| truthy(t)).or_else(|| message.and_then(|m| prop(m, "role")));
    let role = role_v.and_then(Value::as_str).unwrap_or("");
    let content = if message.is_some() { message.and_then(|m| prop(m, "content")) } else { prop(&e, "content") };
    let blocks: &[Value] = content.and_then(Value::as_array).map_or(&[], Vec::as_slice);
    if role == defaults::text("transcript.ev_role_user") {
        let results: Vec<&Value> =
            blocks.iter().filter(|b| truthy(b) && prop(b, "type").and_then(Value::as_str) == Some(defaults::text("transcript.ev_type_tool_result"))).collect();
        if results.is_empty() {
            push('p', as_text(content), None);
        } else {
            for r in &results {
                push('r', as_text(prop(r, "content")), None);
            }
            if let Some(u) = prop(&e, "toolUseResult") {
                push('r', as_text(Some(u)), None);
            }
        }
    } else if role == defaults::text("transcript.ev_role_attachment") {
        push('a', as_text(prop(&e, "attachment")), None);
    } else if role == defaults::text("transcript.ev_role_assistant") {
        for b in blocks {
            if truthy(b) && prop(b, "type").and_then(Value::as_str) == Some(defaults::text("transcript.ev_type_tool_use")) {
                push('i', as_text(prop(b, "input")), None);
            }
        }
        let text = text_blocks(content);
        if !js_trim(&text).is_empty() {
            let id = message.and_then(|m| prop(m, "id")).and_then(Value::as_str).map(str::to_string);
            push('t', text, id);
        }
    }
    items.shrink_to_fit();
    Ok(Some(LineEv { items, chars }))
}

/// `evidence` read straight from the file: the last `w` bytes, every line, no memory of earlier calls.
pub(super) fn evidence_uncached(path: &str, w: u64) -> String {
    use crate::transcript::scan::Flow;
    let mut items: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut bad = false;
    let Some(truncated) = crate::checks::replykit::io::for_each_line(path, w, |line| {
        match line_items(line) {
            Err(()) => bad = true,
            Ok(None) => return Flow::Next,
            Ok(Some(l)) => {
                chars += l.chars;
                if !l.items.is_empty() {
                    items.push(items_json(&l.items));
                }
            }
        }
        if bad || chars as f64 > defaults::num("transcript.evidence_max_chars") as f64 {
            bad = true;
            return Flow::Stop;
        }
        Flow::Next
    }) else {
        return "null".into();
    };
    if bad {
        return unsure();
    }
    answer(&items, truncated)
}

/// The answer text: `{"items":[...],"truncated":bool}` (the keys in the order a JSON object map prints them).
pub(super) fn answer<S: AsRef<str>>(items: &[S], truncated: bool) -> String {
    let mut out = String::with_capacity(items.iter().map(|i| i.as_ref().len() + 1).sum::<usize>());
    out.push_str("{\"items\":[");
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(it.as_ref());
    }
    out.push_str("],\"truncated\":");
    out.push_str(if truncated { "true" } else { "false" });
    out.push('}');
    out
}

/// `teammates(path, tail)`: JSON text. The named in-process teammates the last `tail` bytes of a Claude transcript show finished
/// but never stopped, in the order the scan lists them: `{"teammates":[{"name","idleSinceMs","stopId"}]}`; `null` when the file is
/// missing, unreadable or empty; `{"unsure":true}` for a relative path or anything JavaScript might read differently.
pub fn teammates(path: &str, tail: f64) -> String {
    if !path.starts_with('/') {
        return unsure();
    }
    let cap = defaults::num("script.tail_max_bytes");
    let n = if tail.is_finite() && tail > 0.0 { (tail as u64).min(cap) } else { cap };
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) == 0 {
        return "null".into();
    }
    // each line is digested once into the facts the scan needs from it and kept between calls by the shared incremental view (#953):
    // a call digests the bytes appended since the last one and replays the kept facts, so its cost tracks the new bytes
    let marks = defaults::list("idle_sweep.prefilter");
    let parts: Vec<&str> = std::iter::once("teammates").chain(marks.iter().copied()).collect();
    let key = crate::transcript::view::key_of(&parts);
    let digest = |line: &str| -> Option<Option<(crate::transcript::view::Item, usize)>> {
        Some(crate::transcript::idle_scan::digest_line(line).map(|f| {
            let weight = f.weight();
            (std::sync::Arc::new(f) as crate::transcript::view::Item, weight)
        }))
    };
    let q = crate::transcript::view::DigestQuery { key: &key, window: n, crlf: false, line_max: defaults::num("agent_scan.max_line_bytes"), digest: &digest };
    let Ok(Some(found)) = crate::transcript::view::digests(path, &q) else { return "null".into() };
    // a line too long to hold may have carried a notice: the answer is then unknown, never "none finished"
    if found.oversize > 0 {
        crate::load::note_count("transcript_line_skipped_oversize", "reader", "teammates");
        return unsure();
    }
    let facts: Vec<&crate::transcript::idle_scan::LineFacts> =
        found.items.iter().filter_map(|i| i.downcast_ref::<crate::transcript::idle_scan::LineFacts>()).collect();
    match crate::transcript::idle_scan::finished_from(facts) {
        Ok(v) => {
            json!({"teammates": v.iter().map(|f| json!({"name": f.name, "idleSinceMs": f.idle_since_ms, "stopId": f.stop_id})).collect::<Vec<_>>()}).to_string()
        }
        Err(_) => unsure(),
    }
}

/// `features(path, window, spec)`: JSON text. The lines of the last `window` bytes of a transcript that hold one of `spec.needles`, each
/// reduced to the few facts a script's reducer reads (so the script folds small objects, not megabytes of text), kept between calls by
/// the shared incremental view: a call digests only the bytes appended since the last one (#953). `spec` is JSON:
/// `{"needles":[..], "marks":[..], "res":[{"src","flags"}], "paths":[..], "parseIf":[mark index..], "quotedIf":[res index..], "quoteMax":n, "lineMax":n}`;
/// each answer item is `{"m":[0|1 per mark], "r":[null | [match, group..] per regex], "p":{path: value}, "q":[..]}` where `p` is read
/// from the line parsed as JSON when one of the `parseIf` marks is in it (a path is dotted keys), and `q` is present when one of the
/// `quotedIf` regexes matched: the distinct pieces of the line between two double quotes (at most `quoteMax` characters each), so that
/// a script can ask whether the line holds `"name"` as `q.indexOf(name) >= 0` without being handed the line. Lines longer than
/// `lineMax` UTF-16 units are left out. `null`: the file is missing or unreadable;
/// `{"unsure":true}`: a relative path or a bad spec.
///
/// # Errors
/// A regex of `spec.res` the engine cannot compile raises the same `RegExp` error as a bad `new RegExp` (counted in
/// `script_regex_invalid`); it never stops the daemon.
pub fn features(path: &str, window: f64, spec: &str) -> rquickjs::Result<String> {
    use serde_json::Value;
    if !path.starts_with('/') {
        return Ok(unsure());
    }
    let Ok(sp) = serde_json::from_str::<Value>(spec) else { return Ok(unsure()) };
    let strs = |k: &str| -> Vec<String> { sp.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
    let idx = |k: &str| -> Vec<usize> { sp.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_u64().map(|n| n as usize)).collect() };
    let (needles, marks, paths) = (strs("needles"), strs("marks"), strs("paths"));
    let (parse_if, quoted_if) = (idx("parseIf"), idx("quotedIf"));
    let quote_max = sp.get("quoteMax").and_then(Value::as_u64).unwrap_or(128) as usize;
    let line_max = sp.get("lineMax").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut res = Vec::new();
    for r in sp.get("res").and_then(Value::as_array).into_iter().flatten() {
        let (Some(src), flags) = (r.get("src").and_then(Value::as_str), r.get("flags").and_then(Value::as_str).unwrap_or("")) else { return Ok(unsure()) };
        res.push(super::recache::get(src, if flags.contains('i') { "i" } else { "" })?);
    }
    let n = if window.is_finite() && window > 0.0 { window as u64 } else { defaults::num("script.tail_max_bytes") };
    let replays = super::host::ReplayRows::new();
    let digest = |line: &str| -> Option<Option<(crate::transcript::view::Item, usize)>> {
        if !needles.iter().any(|x| line.contains(x.as_str())) || (line_max > 0 && line.encode_utf16().count() > line_max) || replays.contains(line) {
            return Some(None);
        }
        let m: Vec<bool> = marks.iter().map(|x| line.contains(x.as_str())).collect();
        let r: Vec<Value> = res
            .iter()
            .map(|re| {
                let spans: Option<Vec<Option<(usize, usize)>>> =
                    re.searched(|r| r.captures(line).map(|c| c.iter().map(|g| g.map(|g| (g.start(), g.end()))).collect()));
                spans.map_or(Value::Null, |v| {
                    Value::Array(v.into_iter().map(|g| g.map_or(Value::Null, |(a, b)| json!(line.get(a..b).unwrap_or_default()))).collect())
                })
            })
            .collect();
        let mut p = serde_json::Map::new();
        if parse_if.iter().any(|i| m.get(*i).copied().unwrap_or(false))
            && let Some(doc) = crate::checks::guardkit::jsval::parse_line(line)
        {
            for path in &paths {
                let mut cur = Some(&doc);
                for key in path.split('.') {
                    cur = cur.and_then(|c| c.get(key));
                }
                if let Some(v) = cur {
                    p.insert(path.clone(), v.clone());
                }
            }
        }
        let mut item = json!({"m": m.iter().map(|b| u8::from(*b)).collect::<Vec<_>>(), "r": r, "p": p});
        if quoted_if.iter().any(|i| r.get(*i).is_some_and(|v| !v.is_null())) {
            let mut pieces: Vec<&str> = line.split('"').filter(|x| x.chars().count() <= quote_max).collect();
            pieces.sort_unstable();
            pieces.dedup();
            item["q"] = json!(pieces);
        }
        let text = item.to_string();
        let weight = text.len();
        Some(Some((std::sync::Arc::new(text) as crate::transcript::view::Item, weight)))
    };
    let key = format!("features\u{1f}{spec}");
    let q = crate::transcript::view::DigestQuery { key: &key, window: n, crlf: false, line_max: 0, digest: &digest };
    let Ok(Some(found)) = crate::transcript::view::digests(path, &q) else { return Ok("null".into()) };
    let mut out = String::from("[");
    for (i, it) in found.items.iter().filter_map(|i| i.downcast_ref::<String>()).enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(it);
    }
    out.push(']');
    Ok(out)
}

/// `codex_agents(path, tail)`: JSON text. The agents a Codex rollout tail shows finished but never closed, in the order the
/// rollout first spawned them: `{"agents":[{"id","label","idleSinceMs"}]}`; `null` and `{"unsure":true}` as [`teammates`].
pub fn codex_agents(path: &str, tail: f64) -> String {
    use crate::checks::guardkit::tail::tail_lines_bounded;
    if !path.starts_with('/') {
        return unsure();
    }
    let cap = defaults::num("script.tail_max_bytes");
    let n = if tail.is_finite() && tail > 0.0 { (tail as u64).min(cap) } else { cap };
    let Some((mut lines, _)) = tail_lines_bounded(path, n, defaults::num("agent_scan.max_line_bytes")) else { return "null".into() };
    let found = crate::transcript::idle_codex::finished(lines.by_ref());
    if lines.skipped() > 0 {
        crate::load::note_count("transcript_line_skipped_oversize", "reader", "codex_agents");
        return unsure();
    }
    match found {
        Ok(v) => json!({"agents": v.iter().map(|a| json!({"id": a.id, "label": a.label, "idleSinceMs": a.idle_since_ms})).collect::<Vec<_>>()}).to_string(),
        Err(_) => unsure(),
    }
}

/// `re_numbers(src, flags, text, strip)`: JSON text, an array of the distinct finite numbers that the matches of `src` (with `flags`,
/// as `reTest`) in `text` spell once the characters of `strip` are removed from each match, sorted ascending. A match that does not
/// read as a finite number is left out. A script that must test many claims against the numbers of megabytes of text gets them
/// once, as a sorted list it can bisect, instead of walking the text itself.
pub fn re_numbers(src: &str, flags: &str, text: &str, strip: &str) -> rquickjs::Result<String> {
    let mut nums = super::host::with_re(src, flags, |re| {
        re.find_iter(text)
            .filter_map(|m| {
                let s: String = m.as_str().chars().filter(|c| !strip.contains(*c)).collect();
                s.parse::<f64>().ok().filter(|n| n.is_finite())
            })
            .collect::<Vec<f64>>()
    })?;
    nums.sort_by(f64::total_cmp);
    nums.dedup();
    Ok(serde_json::to_string(&nums).unwrap_or_else(|_| "[]".into()))
}

/// Add the transcript functions to `ahHost`.
pub fn install<'a>(c: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    h.set("reNumbers", Function::new(c.clone(), |src: String, flags: String, text: String, strip: String| re_numbers(&src, &flags, &text, &strip))?)?;
    h.set("transcriptEvidence", Function::new(c.clone(), |p: String, w: f64| evidence(&p, w))?)?;
    super::evidence_walk::install(c, h)?;
    super::tool_use_scan::install(c, h)?;
    h.set("transcriptTeammates", Function::new(c.clone(), |p: String, t: f64| teammates(&p, t))?)?;
    h.set("transcriptFeatures", Function::new(c.clone(), |p: String, w: f64, spec: String| features(&p, w, &spec))?)?;
    h.set("transcriptCodexAgents", Function::new(c.clone(), |p: String, t: f64| codex_agents(&p, t))?)?;
    Ok(())
}

/// The reader as it was before the per-line split and the kept lines, verbatim, so the tests can show that today's answer is
/// byte-for-byte the one it gave.
#[cfg(test)]
pub(in crate::script) mod reference {
    use super::*;
    use crate::checks::replykit::io::read_window;
    use crate::checks::replykit::transcript::tail_lines;

    pub(in crate::script) fn evidence_v0(path: &str, window: f64) -> String {
        if !path.starts_with('/') {
            return unsure();
        }
        let cap = defaults::num("transcript.evidence_max_bytes");
        let w = if window.is_finite() && window > 0.0 { (window as u64).min(cap) } else { cap };
        let Some(tail) = read_window(path, w) else { return "null".into() };
        let mut items: Vec<Value> = Vec::new();
        let chars = std::cell::Cell::new(0usize);
        let push = |items: &mut Vec<Value>, v: Value, text: &str| {
            chars.set(chars.get() + text.len());
            items.push(v);
        };
        for line in tail_lines(&tail) {
            let e = match parse_line(line) {
                Err(_) => return unsure(),
                Ok(None) => continue,
                Ok(Some(e)) => e,
            };
            if !e.is_object() && !e.is_array() {
                continue;
            }
            let message = prop(&e, "message").filter(|m| truthy(m));
            let role_v = prop(&e, "type").filter(|t| truthy(t)).or_else(|| message.and_then(|m| prop(m, "role")));
            let role = role_v.and_then(Value::as_str).unwrap_or("");
            let content = if message.is_some() { message.and_then(|m| prop(m, "content")) } else { prop(&e, "content") };
            let blocks: &[Value] = content.and_then(Value::as_array).map_or(&[], Vec::as_slice);
            if role == defaults::text("transcript.ev_role_user") {
                let results: Vec<&Value> = blocks
                    .iter()
                    .filter(|b| truthy(b) && prop(b, "type").and_then(Value::as_str) == Some(defaults::text("transcript.ev_type_tool_result")))
                    .collect();
                if results.is_empty() {
                    let t = as_text(content);
                    push(&mut items, json!(["p", t]), &t);
                } else {
                    for r in &results {
                        let t = as_text(prop(r, "content"));
                        push(&mut items, json!(["r", t]), &t);
                    }
                    if let Some(u) = prop(&e, "toolUseResult") {
                        let t = as_text(Some(u));
                        push(&mut items, json!(["r", t]), &t);
                    }
                }
            } else if role == defaults::text("transcript.ev_role_attachment") {
                let t = as_text(prop(&e, "attachment"));
                push(&mut items, json!(["a", t]), &t);
            } else if role == defaults::text("transcript.ev_role_assistant") {
                for b in blocks {
                    if truthy(b) && prop(b, "type").and_then(Value::as_str) == Some(defaults::text("transcript.ev_type_tool_use")) {
                        let t = as_text(prop(b, "input"));
                        push(&mut items, json!(["i", t]), &t);
                    }
                }
                let text = text_blocks(content);
                if !js_trim(&text).is_empty() {
                    let id = message.and_then(|m| prop(m, "id")).and_then(Value::as_str).map(str::to_string);
                    push(&mut items, json!(["t", text, id]), &text);
                }
            }
            if chars.get() as f64 > defaults::num("transcript.evidence_max_chars") as f64 {
                return unsure();
            }
        }
        json!({"truncated": tail.truncated, "items": items}).to_string()
    }
}
