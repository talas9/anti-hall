//! What one agent did, read from its transcript since the last tick: tokens, tool calls, progress, loops, the declared step, wake paths.
//!
//! The transcript is read incrementally from a byte offset kept in the agent's state, so the cost of a tick follows what happened, not
//! the size of the file. Only complete lines are consumed; a half-written last line waits for the next tick.
use super::{Agent, Pending, ScriptEdits, cap, fmtn, lim, pth, tools, tr, weight};
use crate::checks::agent_scan;
use crate::defaults::{self, V};
use regex::Regex;
use serde_json::Value;
use std::io::{Seek, SeekFrom};

pub(super) fn pat(k: &str) -> Option<Regex> {
    static C: crate::defaults::Cache<Vec<(String, Option<Regex>)>> = crate::defaults::Cache::new();
    let all = C.get_or_init(|| {
        defaults::raw("agent_tracker.patterns")
            .as_table()
            .map(|t| {
                t.iter().map(|(k, v)| ((*k).to_string(), v.as_str().and_then(|s| regex::RegexBuilder::new(s).case_insensitive(true).build().ok()))).collect()
            })
            .unwrap_or_default()
    });
    all.iter().find(|(n, _)| n == k).and_then(|(_, r)| r.clone())
}

/// Whether `path` is a report: under patterns.report_path, or where the burn-breaker check lets a paused agent write one
/// (burn.report_path_res), so the report that lifts the pause there is the one credited here (T-1180).
fn is_report(path: &str) -> bool {
    static C: crate::defaults::Cache<Vec<Regex>> = crate::defaults::Cache::new();
    let places = C.get_or_init(|| defaults::raw("burn.report_path_res").strings().iter().filter_map(|s| Regex::new(s).ok()).collect());
    pat("report_path").is_some_and(|r| r.is_match(path)) || places.iter().any(|r| r.is_match(path))
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The words of a path or command: lower case, split on the configured characters, short and stop words dropped.
pub fn words(s: &str) -> Vec<String> {
    let split: Vec<char> = defaults::raw("agent_tracker.words").str_field("split").chars().collect();
    let stop = defaults::raw("agent_tracker.words").get("stop").map(V::strings).unwrap_or_default();
    let min = lim("drift_min_word_len") as usize;
    s.to_lowercase().split(|c| split.contains(&c)).filter(|w| w.chars().count() >= min && !stop.contains(w)).map(str::to_string).collect()
}

/// The text of a result's content, borrowed when it is the string itself (a large tool result is never copied).
fn result_text(c: &Value) -> std::borrow::Cow<'_, str> {
    match c {
        Value::String(s) => std::borrow::Cow::Borrowed(s.as_str()),
        Value::Array(a) => std::borrow::Cow::Owned(a.iter().filter_map(|b| b.get(tr("text")).and_then(Value::as_str)).collect::<Vec<_>>().join(" ")),
        _ => std::borrow::Cow::Borrowed(""),
    }
}

fn push_ring<T>(v: &mut Vec<T>, x: T, max: u64) {
    v.push(x);
    let max = max as usize;
    if v.len() > max {
        v.drain(..v.len() - max);
    }
}

/// Read what is new in `a`'s transcript.
pub fn ingest(a: &mut Agent, now: u64) {
    a.transcript_complete = false;
    if a.path.is_empty() {
        return;
    }
    let Ok(f) = std::fs::File::open(&a.path) else { return };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    ingest_open(a, now, &f, len);
}

/// False when a read failed or an activity timestamp used this call's clock.
/// Such facts cannot be replayed from a previous guard call.
pub(super) fn ingest_open(a: &mut Agent, now: u64, mut f: &std::fs::File, len: u64) -> bool {
    a.transcript_complete = false;
    let mut reusable = true;
    if a.offset > len {
        // the file was replaced: start over, keeping nothing of the old totals
        *a = Agent {
            id: a.id.clone(),
            kind: a.kind.clone(),
            parent: a.parent.clone(),
            name: a.name.clone(),
            alias: a.alias.clone(),
            path: a.path.clone(),
            source: a.source.clone(),
            first_seen: a.first_seen,
            seen: a.seen,
            script_edits: a.script_edits,
            neighbours: a.neighbours.clone(),
            ..Agent::default()
        };
    }
    if a.offset == 0 {
        a.transcript_from_start = true;
        a.ran_in.get_or_insert_with(Vec::new);
    }
    let mut start = a.offset;
    let mut skip_first = false;
    if start == 0 && len > lim("first_read_bytes") {
        start = len - lim("first_read_bytes");
        a.partial = true;
        skip_first = true;
    }
    if len - start > lim("read_max_bytes") {
        a.partial = true;
        start = len - lim("read_max_bytes");
        skip_first = true;
    }
    if f.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    // one fixed buffer and one line at a time (a line over agent_scan.max_line_bytes is read past, never held): the tick no longer
    // holds up to read_max_bytes of transcript, and no whole-buffer text beside the lines
    let mut rd = std::io::BufReader::with_capacity(defaults::num("agent_scan.reader_buf_bytes") as usize, std::io::Read::take(f, len - start));
    let mut buf: Vec<u8> = Vec::new();
    let mut consumed = start;
    loop {
        let l = match agent_scan::read_line_bounded(&mut rd, &mut buf, defaults::num("agent_scan.max_line_bytes")) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(_) => return false,
        };
        if !l.newline {
            break; // a half-written last line waits for the next tick
        }
        consumed += l.len;
        if skip_first {
            skip_first = false;
            continue;
        }
        if l.oversize {
            crate::load::note_count("transcript_line_skipped_oversize", "reader", "agent_tracker");
            a.partial = true;
            continue;
        }
        // a line that is not valid UTF-8 is a partial read of the transcript, like a line that is not JSON
        let Ok(text) = std::str::from_utf8(&buf) else {
            a.partial = true;
            continue;
        };
        match serde_json::from_str::<Value>(text) {
            Ok(v) => reusable &= line(a, &v, now),
            Err(_) => a.partial = true,
        }
    }
    a.offset = consumed;
    a.transcript_complete = a.transcript_from_start && !a.partial && a.offset == len && std::fs::metadata(&a.path).is_ok_and(|m| m.len() == len);
    reusable
}

fn line(a: &mut Agent, v: &Value, now: u64) -> bool {
    let before = a.progress;
    let nw = defaults::raw("agent_tracker.no_work");
    if nw.get("agent_type_fields").map(V::strings).unwrap_or_default().iter().any(|k| str_of(v, k) == nw.str_field("rescue_type")) {
        a.codex_rescue = true;
    }
    let ty = str_of(v, tr("type_key"));
    if a.cwd.is_empty() {
        a.cwd = str_of(v, tr("cwd")).to_string();
    }
    let timestamp = agent_scan::date_parse(str_of(v, tr("ts"))).ok().filter(|t| t.is_finite());
    let ts = timestamp.map_or(now, |t| t as u64);
    let msg = v.get(tr("message"));
    let blocks: &[Value] = msg.and_then(|m| m.get(tr("content"))).and_then(Value::as_array).map_or(&[], Vec::as_slice);
    if ty == tr("assistant") {
        a.last_output_ms = a.last_output_ms.max(ts);
        a.running = true;
        let mut ended = false;
        if let Some(m) = msg {
            let fresh = usage(a, m);
            cache_expiry(a, fresh, ts, now);
            if a.poke_open {
                a.poke_tokens += fresh.map_or(0, |u| u.0);
            }
            if str_of(m, tr("stop_reason")) == tr("end_turn") {
                a.running = false;
                ended = true;
            }
            a.turn_over = ended;
        }
        // Rescue wrappers can return a background Codex task id without making local tool calls.
        let returned = msg.and_then(|m| m.get(tr("content"))).map(result_text).unwrap_or_default();
        if pat("codex_job").is_some_and(|r| r.is_match(&returned)) {
            a.codex_rescue = true;
        }
        for b in blocks {
            if a.watch {
                turn(a, b, ts);
            }
            if str_of(b, tr("type_key")) == tr("text") {
                note_said(a, str_of(b, tr("text")), ts);
            }
            if str_of(b, tr("type_key")) == tr("tool_use") {
                a.running = true;
                a.poke_tools = true;
                tool_use(a, b, ts, str_of(v, tr("cwd")));
            }
        }
        if ended {
            poke_close(a, ts, now);
        }
        a.last_asst_ms = a.last_asst_ms.max(ts);
    } else if ty == tr("user") {
        a.last_output_ms = a.last_output_ms.max(ts);
        a.running = true;
        let content = msg.and_then(|m| m.get(tr("content")));
        // a message to the agent (not a tool result) opens a new turn: for a stopped child, the resume (#972 round 3)
        if !blocks.iter().any(|b| str_of(b, tr("type_key")) == tr("tool_result")) {
            a.inbound_ms = a.inbound_ms.max(ts);
            if opens_turn(v) {
                // a message into a turn still running is no resume: only one after the turn ended or the child was stopped
                if super::is_child(a) && (a.turn_over || (a.stopped_at > 0 && ts > a.stopped_at)) {
                    a.resumed_at = a.resumed_at.max(ts);
                }
                a.turn_over = false;
            }
        }
        if !super::is_child(a) && a.kind != super::kind_name("codex") && owner_turn(v, content) {
            a.owner_ms = a.owner_ms.max(ts);
            a.ask_open = true;
            a.calls_since_ask = 0;
        }
        // a wake opens a turn that counts as a poke unless it calls a tool; any other prompt (not a tool result) closes the open one
        if !blocks.iter().any(|b| str_of(b, tr("type_key")) == tr("tool_result")) {
            if let Some(sender) = wake_sender(v, content) {
                a.poke_open = true;
                a.poke_sender = sender;
            } else {
                a.poke_open = false;
                a.poke_tools = false;
                a.poke_tokens = 0;
            }
        }
        task_results(a, content);
        if !a.bg_ids.is_empty() {
            task_ends(a, content, ts);
        }
        for b in blocks {
            if str_of(b, tr("type_key")) == tr("tool_result") {
                let text = result_text(b.get(tr("content_key")).unwrap_or(&Value::Null));
                let rescue = a.rescue_calls.remove(str_of(b, tr("tool_use_id"))) || pat("codex_job").is_some_and(|r| r.is_match(&text));
                if rescue {
                    let id = v
                        .get(nw.str_field("result_field"))
                        .and_then(|r| r.get(nw.str_field("result_agent_field")))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            Regex::new(defaults::text("agent_scan.re_agent_id"))
                                .ok()
                                .and_then(|r| r.captures(&text).and_then(|c| c.get(1).map(|m| m.as_str().to_string())))
                        });
                    if let Some(id) = id.filter(|id| !id.is_empty()) {
                        a.rescue_children.insert(id);
                    }
                }
                tool_result(a, b, ts);
            }
        }
    }
    if a.progress != before {
        a.outcome_ms = a.outcome_ms.max(ts);
    }
    timestamp.is_some() || (ty != tr("assistant") && ty != tr("user"))
}

/// Keep a reply's text: the whole (cut) as the last reply, its first line as a progress line when it differs from the newest.
pub fn note_said(a: &mut Agent, t: &str, ts: u64) {
    let n = |tab: &str, k: &str| crate::defaults::raw(tab).get(k).and_then(crate::defaults::V::as_integer).unwrap_or(0).max(0) as u64;
    a.last_reply = t.chars().take(n("nudges.parallel_limits", "reply_chars") as usize).collect();
    let line: String = t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(n("nudges.stall_limits", "line_chars") as usize).collect();
    if line.is_empty() || a.said.last() == Some(&line) {
        return;
    }
    push_ring(&mut a.said, line, n("nudges.stall_limits", "lines_kept").max(1));
    a.said_since = ts;
    a.said_progress = a.progress;
}

/// Keep one assistant block of a watched agent (a parent with an open nudge) for the nudge's turn matching: a reply's text, or a tool
/// call as `<tool>\t<value>\t...` with the configured input fields (`agent_nudge.match`). A Bash command is kept only when it holds
/// one of the verbs that stop or message an agent.
pub fn turn(a: &mut Agent, b: &Value, ts: u64) {
    let m = defaults::raw("agent_nudge.match");
    let kind = |k: &str| defaults::text(k);
    let max = lim_n("turns_max");
    if str_of(b, tr("type_key")) == tr("text") {
        let t = str_of(b, tr("text"));
        if !t.is_empty() {
            push_ring(&mut a.turns, (ts, kind("agent_nudge.match_text_kind").to_string(), cap(t, lim_n("turn_text_cap"))), max);
        }
        return;
    }
    if str_of(b, tr("type_key")) != tr("tool_use") {
        return;
    }
    let name = str_of(b, tr("name"));
    let listed = |k: &str| m.get(k).map(V::strings).unwrap_or_default().contains(&name);
    if !(listed("stop_tools") || listed("msg_tools") || listed("spawn_tools") || listed("shell_tools")) {
        return;
    }
    let input = b.get(tr("input")).unwrap_or(&Value::Null);
    let shell = listed("shell_tools");
    let fields = m.get("fields").map(V::strings).unwrap_or_default();
    let mut text = name.to_string();
    for f in fields.iter().filter(|f| (**f == tr("command")) == shell) {
        let v = str_of(input, f);
        if !v.is_empty() {
            text.push('\t');
            text.push_str(&cap(v, lim_n("turn_text_cap")));
        }
    }
    if shell {
        let verbs = [kind("agent_nudge.match_stop_cmd"), kind("agent_nudge.match_send_cmd")];
        if !verbs.iter().any(|v| text.contains(v)) {
            return;
        }
    }
    push_ring(&mut a.turns, (ts, kind("agent_nudge.match_tool_kind").to_string(), text), max);
}

/// Keep the turns of `a` after `since` from the part of its transcript already consumed (the `replay_bytes` before `a.offset`), so a
/// parent that starts being watched late loses nothing it said after the delivery. Lines past `a.offset` are left to `ingest`.
pub fn replay_turns(a: &mut Agent, since: u64) {
    let (end, max) = (a.offset, lim_n("replay_bytes"));
    if a.path.is_empty() || end == 0 {
        return;
    }
    let start = end.saturating_sub(max);
    let Ok(mut f) = std::fs::File::open(&a.path) else { return };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut rd = std::io::BufReader::with_capacity(defaults::num("agent_scan.reader_buf_bytes") as usize, std::io::Read::take(f, end - start));
    let mut buf: Vec<u8> = Vec::new();
    let mut first = start > 0; // it may start mid-line
    while let Ok(Some(l)) = agent_scan::read_line_bounded(&mut rd, &mut buf, defaults::num("agent_scan.max_line_bytes")) {
        if std::mem::take(&mut first) || l.oversize {
            continue;
        }
        let text = String::from_utf8_lossy(&buf);
        let l = text.as_ref();
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        let Some(ts) = agent_scan::date_parse(str_of(&v, tr("ts"))).ok().filter(|t| t.is_finite()).map(|t| t as u64).filter(|t| *t > since) else { continue };
        if str_of(&v, tr("type_key")) != tr("assistant") {
            continue;
        }
        let blocks: &[Value] = v.get(tr("message")).and_then(|m| m.get(tr("content"))).and_then(Value::as_array).map_or(&[], Vec::as_slice);
        for b in blocks {
            turn(a, b, ts);
        }
    }
}

/// A cap of the nudge loop (`agent_nudge.limits`).
pub fn lim_n(k: &str) -> u64 {
    defaults::raw("agent_nudge.limits").get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}

/// Whether a user line that is no tool result was sent by someone: a plain line, or a host (`isMeta`) line of an origin in
/// `agent_tracker.resume_origins`. Other host lines (stop-hook feedback, task notices) are the host's own and resume nobody.
fn opens_turn(v: &Value) -> bool {
    let kind = v.get(tr("origin")).and_then(|o| o.get(tr("origin_kind"))).and_then(Value::as_str).unwrap_or_default();
    v.get(tr("meta")).and_then(Value::as_bool) != Some(true) || defaults::list("agent_tracker.resume_origins").contains(&kind)
}

/// Whether a user line is the owner talking to this session: not a meta line, not a tool result, not a turn the session started on its own
/// (`emit_dedupe.uncounted_origins`), and either an origin kind the owner's messages carry (`agent_tracker.owner_origins`) or, with no
/// origin recorded, text that does not start like a notice (`patterns.owner_skip`). A content array is judged by its text blocks: it is no
/// owner line only when it has some and each starts like a notice (an image alone, or with a typed line, stays the owner's).
fn owner_turn(v: &Value, content: Option<&Value>) -> bool {
    let flag = |k: &str| v.get(tr(k)).and_then(Value::as_bool) == Some(true);
    if flag("meta") || flag("sidechain") || v.get(tr("tool_result_top")).is_some() {
        return false;
    }
    if defaults::raw("emit_dedupe.uncounted_origins").strings().contains(&str_of(v, defaults::text("emit_dedupe.origin_field"))) {
        return false;
    }
    let texts: Vec<&str> = match content {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(bs)) if !bs.is_empty() && !bs.iter().any(|b| str_of(b, tr("type_key")) == tr("tool_result")) => {
            bs.iter().map(|b| str_of(b, tr("text"))).filter(|t| !t.trim().is_empty()).collect()
        }
        _ => return false,
    };
    match v.get(tr("origin")).and_then(|o| o.get(tr("origin_kind"))).and_then(Value::as_str) {
        Some(kind) => defaults::raw("agent_tracker.owner_origins").strings().contains(&kind),
        None => {
            let skip = pat("owner_skip");
            let typed = |t: &&str| !t.trim().is_empty() && !skip.as_ref().is_some_and(|r| r.is_match(t));
            texts.iter().any(typed) || texts.is_empty() && matches!(content, Some(Value::Array(_)))
        }
    }
}

/// Completed task notices in a user line for tasks that are not background shell commands the agent started: a subagent returned its
/// result to this agent. Counted once per task id, as the `agent_result` weight.
fn task_results(a: &mut Agent, content: Option<&Value>) {
    let text = match content {
        Some(c) => result_text(c),
        None => return,
    };
    let (block, id_re, st_re) = (
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_notification_block")),
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_task_id")),
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_status")),
    );
    let ok = defaults::raw("agent_tracker.result_statuses").strings();
    for b in block.captures_iter(&text) {
        let body = b.get(1).map_or("", |m| m.as_str());
        let id = id_re.captures(body).and_then(|c| c.get(1)).map_or("", |m| m.as_str());
        let st = st_re.captures(body).and_then(|c| c.get(1)).map_or("", |m| m.as_str());
        if id.is_empty() || a.bg_ids.contains_key(id) || a.report_ids.iter().any(|r| r == id) || !ok.iter().any(|w| w.eq_ignore_ascii_case(st)) {
            continue;
        }
        push_ring(&mut a.report_ids, id.to_string(), lim("files_max"));
        a.reports += 1;
        a.progress += weight("agent_result");
    }
}

/// Terminal task notices in a user line that name a background shell task the agent started: the task ended.
fn task_ends(a: &mut Agent, content: Option<&Value>, ts: u64) {
    let text = match content {
        Some(c) => result_text(c),
        None => return,
    };
    let (block, id_re, st_re) = (
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_notification_block")),
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_task_id")),
        crate::checks::runner::lit_re(defaults::text("agent_scan.re_status")),
    );
    let terminal = defaults::words("transcript.terminal_statuses");
    for b in block.captures_iter(&text) {
        let body = b.get(1).map_or("", |m| m.as_str());
        let id = id_re.captures(body).and_then(|c| c.get(1)).map_or("", |m| m.as_str());
        let st = st_re.captures(body).and_then(|c| c.get(1)).map_or("", |m| m.as_str());
        if a.bg_ids.contains_key(id) && terminal.iter().any(|w| w.eq_ignore_ascii_case(st)) {
            a.bg_ids.remove(id);
            a.bg_spent.remove(id);
            a.exited.push((id.to_string(), ts));
            // PR #472: a background check or shell write earns its HARD outcome only now, when it ended with success
            let call = a.bg_starts.remove(id);
            if let Some((check, mut writes)) = a.bg_outcomes.remove(id)
                && let Some((start, dir)) = call
                && defaults::raw("agent_tracker.bg_success_statuses").strings().iter().any(|w| w.eq_ignore_ascii_case(st))
            {
                let held = paused(a);
                writes.retain(|w| !(held && is_report(w) && !file_long(w)));
                hard_outcome(a, check, &writes, start, &dir);
            }
        }
    }
    let keep = lim("loop_window") as usize;
    if a.exited.len() > keep {
        a.exited.drain(..a.exited.len() - keep);
    }
}

/// Count one assistant message's usage once by its id. A message seen for the first time answers (weighted tokens, cache-creation
/// tokens, input-side tokens: new input + cache read + cache creation); a repeat of its usage, or a message with none, answers None.
fn usage(a: &mut Agent, m: &Value) -> Option<(u64, u64, u64)> {
    let id = str_of(m, tr("id"));
    if !id.is_empty() {
        if a.ids.iter().any(|x| x == id) {
            return None;
        }
        push_ring(&mut a.ids, id.to_string(), lim("loop_window"));
    }
    let u = m.get(tr("usage"))?;
    let n = |k: &str| u.get(tr(k)).and_then(Value::as_u64).unwrap_or(0);
    let (i, o, cr, cw) = (n("in_tok"), n("out_tok"), n("cr_tok"), n("cw_tok"));
    a.tin += i;
    a.tout += o;
    a.tcr += cr;
    a.tcw += cw;
    Some((i + o + cw + cr * lim("cache_read_pct") / fmtn("pct"), cw, i + cr + cw))
}

/// A waste-category limit: the field `k` of the table setting `key` (GH #884).
fn wlim(key: &str, k: &str) -> u64 {
    defaults::raw(key).get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}

/// Count one waste event of `category` (its `agent_waste.categories` word) with `tokens` spent, on the waste series every other waste
/// counter feeds (`waste_events_total`, `waste_tokens_total`). A line written longer ago than `agent_waste.limits.count_max_age_ms` is a
/// replay of history (a transcript read for the first time), not news: it is not counted.
fn waste_event(category: &str, tokens: u64, ts: u64, now: u64) {
    if now.saturating_sub(ts) > wlim("agent_waste.limits", "count_max_age_ms") {
        return;
    }
    let words = defaults::raw("agent_waste.categories");
    let labels = [("category", words.str_field(category)), ("source", words.str_field("source"))];
    crate::metrics::bump_by("waste_events_total", &labels, 1);
    crate::metrics::bump_by("waste_tokens_total", &labels, tokens);
}

/// Cache expiry (GH #884): an assistant message that rebuilt most of its context (cache-creation tokens at or above
/// `agent_waste.cache_expiry.min_share_pct` of its input side, and at least `min_tokens`) after the cache sat idle longer than the TTL
/// (the gap since the previous assistant line). The tokens counted are the cache-creation tokens: the price of the rebuild.
fn cache_expiry(a: &Agent, fresh: Option<(u64, u64, u64)>, ts: u64, now: u64) {
    let Some((_, cw, input)) = fresh else { return };
    let gap = ts.saturating_sub(a.last_asst_ms);
    if a.last_asst_ms == 0 || gap <= wlim("agent_waste.cache_expiry", "ttl_ms") || cw < wlim("agent_waste.cache_expiry", "min_tokens") || input == 0 {
        return;
    }
    if cw * fmtn("pct") >= input * wlim("agent_waste.cache_expiry", "min_share_pct") {
        waste_event("cache_expiry", cw, ts, now);
    }
}

/// Who sent a wake, `None` when the user line is no wake. A wake is a prompt the host sent on its own (a finished background task, an
/// automatic continuation: `agent_waste.poke.origins`) or the prompt of a native wake (it starts with `agent_tracker.wake_prefix`),
/// instead of the owner or a tool result. The sender (GH #884: a tool-less woken turn is counted against whoever woke it) is the first
/// row of `agent_waste.poke.senders` whose text the prompt contains, else `default_sender` (the host itself).
fn wake_sender(v: &Value, content: Option<&Value>) -> Option<String> {
    let cfg = defaults::raw("agent_waste.poke");
    let text = content.map(result_text).unwrap_or_default();
    let native = text.trim_start().starts_with(defaults::text("agent_tracker.wake_prefix"));
    let kind = v.get(tr("origin")).and_then(|o| o.get(tr("origin_kind"))).and_then(Value::as_str);
    if !native && !kind.is_some_and(|k| cfg.get("origins").map(V::strings).unwrap_or_default().contains(&k)) {
        return None;
    }
    let rows = cfg.get("senders").and_then(V::as_array).unwrap_or_default();
    let hit = rows.iter().find(|r| r.get("contains").and_then(V::as_str).is_some_and(|m| !m.is_empty() && text.contains(m)));
    Some(hit.and_then(|r| r.get("sender").and_then(V::as_str)).unwrap_or(cfg.str_field("default_sender")).to_string())
}

/// A woken turn that ended with no tool call (GH #884): the wake cost a whole turn and no work came of it.
fn poke_close(a: &mut Agent, ts: u64, now: u64) {
    if a.poke_open && !a.poke_tools && a.poke_tokens >= wlim("agent_waste.poke", "min_tokens") {
        waste_event("poke_turn", a.poke_tokens, ts, now);
        if now.saturating_sub(ts) <= wlim("agent_waste.limits", "count_max_age_ms") {
            let sender =
                if a.poke_sender.is_empty() { defaults::raw("agent_waste.poke").str_field("default_sender").to_string() } else { a.poke_sender.clone() };
            crate::metrics::bump_by("poke_turns_by_sender", &[("sender", sender.as_str())], 1);
            crate::metrics::bump_by("poke_tokens_by_sender", &[("sender", sender.as_str())], a.poke_tokens);
        }
    }
    a.poke_open = false;
    a.poke_tools = false;
    a.poke_tokens = 0;
}

/// Count one tool call for the compliance signals (GH #958): a task-list call answers the owner's prompt and restarts the count of work
/// calls; a read of the list (`task_read`) is neither; every other call is work.
fn note_call(a: &mut Agent, name: &str) {
    if ["task_create", "task_update", "todo"].iter().any(|r| tools(r).contains(&name)) {
        a.task_calls += 1;
        a.calls_since_task = 0;
        a.calls_since_ask = 0;
        a.ask_open = false;
    } else if !tools("task_read").contains(&name) {
        a.calls_since_task += 1;
        if a.ask_open {
            a.calls_since_ask += 1;
        }
    }
}

/// Whether a message tool's input names one of `agent_tracker.report_to.names` as its recipient (field `agent_tracker.report_to.field`) and
/// carries at least `min_chars` characters (field `body_field`).
fn report_to(input: &Value) -> bool {
    let r = defaults::raw("agent_tracker.report_to");
    let to = str_of(input, r.str_field("field"));
    // a short ping ("still working") is no report: it would reset the runtime ladder and the waste window every time
    report_long(str_of(input, r.str_field("body_field"))) && lead_name(to)
}

/// Whether `text` is as long as a report is (`agent_tracker.report_to.min_chars`, outer blanks not counted), sent or written.
fn report_long(text: &str) -> bool {
    let min = defaults::raw("agent_tracker.report_to").get("min_chars").and_then(V::as_integer).unwrap_or(0).max(0) as usize;
    text.trim().chars().count() >= min
}

/// The words a redirect of `segment` writes to `path`: what stands before the redirect's last `>`, without the program and the quotes
/// (`bbRedirected` in burn-breaker.js), so the length of the path is never counted.
fn redirected(segment: &str, path: &str) -> String {
    let before = segment.rfind(path).and_then(|at| segment.get(..at)).unwrap_or_default();
    let before = before.rfind('>').and_then(|at| before.get(..at)).unwrap_or_default();
    let before = before.strip_suffix('>').unwrap_or(before).trim_start();
    before.find(char::is_whitespace).and_then(|at| before.get(at..)).unwrap_or_default().chars().filter(|c| !matches!(*c, '\'' | '"')).collect()
}

/// The text an edit tool's input writes (`burn.report_content_fields`; a list of edits holds the same fields).
fn written_text(input: &Value) -> String {
    let fields = defaults::raw("burn.report_content_fields").strings();
    let of = |v: &Value| fields.iter().map(|k| str_of(v, k)).collect::<String>();
    let mut out = of(input);
    for k in &fields {
        out.extend(input.get(*k).and_then(Value::as_array).into_iter().flatten().map(of));
    }
    out
}

/// Whether the agent's calls are paused, or would be but for a hold: the token line's hard flag or the waste sensor's hard mark. Not
/// the report-only mark, which a short report written into the agent's own repository turns off (T-1180).
fn paused(a: &Agent) -> bool {
    a.flags.contains_key("burn_hard") || super::waste::is_hard(a)
}

/// Whether the file a shell command wrote holds enough to be a report (at most `read_max_bytes` of it read, through the file gate).
fn file_long(path: &str) -> bool {
    let Ok(f) = crate::fsgate::open(std::path::Path::new(path)) else { return false };
    let mut head = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(f, lim("read_max_bytes")), &mut head).is_ok() && report_long(&String::from_utf8_lossy(&head))
}

/// Whether `name` is a word for the session itself (`agent_tracker.report_to.names`, any case), not the name of one agent.
pub(super) fn lead_name(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    !name.is_empty() && defaults::raw("agent_tracker.report_to").get("names").map(V::strings).unwrap_or_default().iter().any(|n| n.to_lowercase() == name)
}

fn tool_use(a: &mut Agent, b: &Value, ts: u64, cwd: &str) {
    let name = str_of(b, tr("name"));
    let input = b.get(tr("input")).cloned().unwrap_or(Value::Null);
    let id = str_of(b, "id").to_string();
    let nw = defaults::raw("agent_tracker.no_work");
    if nw.get("agent_type_fields").map(V::strings).unwrap_or_default().iter().any(|k| str_of(&input, k) == nw.str_field("rescue_type")) {
        a.rescue_calls.insert(id.clone());
    }
    a.tools += 1;
    note_call(a, name);
    let arg = [tr("command"), tr("file_path"), tr("pattern"), tr("path")].iter().map(|k| str_of(&input, k)).find(|s| !s.is_empty()).unwrap_or("");
    let label = if tools("task_create").contains(&name) { cap(str_of(&input, tr("subject")), lim("text_cap")) } else { cap(arg, lim("text_cap")) };
    let is_edit = tools("edit").contains(&name);
    push_ring(&mut a.recent, (format!("{name}:{:x}", crate::health::fnv(&input.to_string())), format!("{name} {label}"), is_edit, ts), lim("loop_window"));
    let mut class = String::new();
    let mut writes = Vec::new();
    let mut push = false;
    let mut amp = false;
    let mut call_dir = if cwd.is_empty() { a.cwd.clone() } else { cwd.to_string() };
    let mut commit_dir = String::new();
    let mut script_dir = String::new();
    let mut test_script = false;
    let mut blocker_task = String::new();
    let mut short_append = false;
    if is_edit {
        a.edits += 1;
        let path = str_of(&input, tr("file_path"));
        if !path.is_empty() && !a.files.iter().any(|f| f == path) {
            // T-1180: a new report file shorter than a report is no outcome of a paused agent: it would end the pause
            if !(paused(a) && is_report(path) && !report_long(&written_text(&input))) {
                a.progress += if pat("report_path").is_some_and(|r| r.is_match(path)) { weight("report_file").max(weight("file")) } else { weight("file") };
            }
            push_ring(&mut a.files, path.to_string(), lim("files_max"));
        }
        // T-1180: the report a paused report-only agent was asked for counts at its result, a rewritten one too
        if a.report_only && is_report(path) && report_long(&written_text(&input)) {
            class = "report_file".into();
        }
        a.step_events += 1;
        for w in words(path) {
            push_ring(&mut a.work, w, lim("work_words_max"));
        }
    } else if super::is_child(a) && tools("report").contains(&name) && report_to(&input) {
        // a child's message to its lead is a delivered report (#972 class 3: a reviewer's findings sent by SendMessage read "0 outcomes");
        // the same text sent again is no new outcome (#972 round 2: a repeated status reset the runtime and waste clocks)
        let r = defaults::raw("agent_tracker.report_to");
        let body: String = str_of(&input, r.str_field("body_field")).split_whitespace().collect::<Vec<_>>().join(" ");
        let key = format!("{:x}", crate::health::fnv(&body));
        // T-1180: a paused report-only agent may answer the order with the report it sent before; it ends the pause once per line crossing
        if a.report_keys.contains(&key) && !a.report_only {
            crate::metrics::bump("agent_report_repeat", &[]);
        } else {
            push_ring(&mut a.report_keys, key, r.get("dedupe_max").and_then(V::as_integer).unwrap_or(0).max(1) as u64);
            class = "report".into();
        }
    } else if tools("read").contains(&name) {
        // reading is work on the step too: its targets are the words the drift check compares with the step
        a.step_events += 1;
        for w in words(arg) {
            push_ring(&mut a.work, w, lim("work_words_max"));
        }
    } else if tools("shell").contains(&name) {
        a.step_events += 1;
        for w in words(arg) {
            push_ring(&mut a.work, w, lim("work_words_max"));
        }
        // PR #472: the command is read by the engine shell splitter (host_shell::split_detailed, the scanner the `command` check and the
        // burn breaker's commit exemption use): its top-level segments hold no comment and no heredoc body, and its delimiters say
        // which segment runs in the background (agent_tracker.bg_delims). The class, the push and the written files come from them.
        let raw_cmd = arg;
        let (segs, delims) = crate::script::host_shell::split_detailed(arg);
        let bgd = defaults::raw("agent_tracker.bg_delims").strings();
        amp = delims.iter().any(|d| bgd.iter().any(|b| b == d));
        let code = segs.join("\n");
        let arg = code.as_str();
        // PR #472 round 4: commit, push, check and probe are matched per top-level segment with its quoted strings blanked, anchored at
        // the program the segment runs: quoted argument text (`rg 'git commit' src`, `echo "git push"`) is never the command.
        let unq: Vec<String> = segs.iter().map(|s| unquoted(s)).collect();
        let seg_hit = |k: &str| pat(k).is_some_and(|r| unq.iter().any(|s| r.is_match(s)));
        // a shipping segment earns credit only when the call's success proves it ran and succeeded: every delimiter before it runs it
        // (agent_tracker.ran_delims.before: never `||`) and every one after it needs it to succeed (ran_delims.after: `&&`), #972 round 2
        let rd = defaults::raw("agent_tracker.ran_delims");
        let (before, after) = (rd.get("before").map(V::strings).unwrap_or_default(), rd.get("after").map(V::strings).unwrap_or_default());
        let ran =
            |i: usize| delims.iter().take(i).all(|d| before.contains(d)) && delims.iter().take(segs.len().saturating_sub(1)).skip(i).all(|d| after.contains(d));
        let ran_hit = |k: &str| pat(k).is_some_and(|r| unq.iter().enumerate().any(|(i, s)| r.is_match(s) && ran(i)));
        push = seg_hit("push");
        // the commands the call runs, each behind its keywords, assignments and wrappers (script::shell_runs, PR #1533): the one reading of
        // the commit and the test class and of the directory a commit runs in
        let base = if cwd.is_empty() { a.cwd.as_str() } else { cwd };
        let home = crate::bootstrap::owner_home();
        let runs = crate::script::shell_runs::runs(raw_cmd, base, home.as_deref());
        let lines: Vec<String> = runs.iter().map(crate::script::shell_runs::Run::line).collect();
        let run_hit = |k: &str| pat(k).is_some_and(|r| lines.iter().any(|s| r.is_match(s)));
        if run_hit("commit") {
            class = "commit".into();
            // where the commit runs (its `cd`s and `git -C` followed): its HEAD tree decides the credit at the result (PR #1533)
            commit_dir = crate::script::host_git::commit_dir(base, raw_cmd, home.as_deref()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        } else if ran_hit("merge") {
            // per segment, like commit and push: the merge and deploy patterns are anchored at the program a segment runs, so matched
            // against the joined segments they saw only the first one (`cd repo && gh pr merge 840` was no merge, #972 class 3)
            class = "merge".into();
        } else if ran_hit("deploy") {
            class = "deploy".into();
        } else if run_hit("test") {
            // at the program a command runs (PR #1533): `long_job && echo jest` runs no test
            class = "test".into();
        } else if pat("build").is_some_and(|r| r.is_match(arg)) {
            class = "build".into();
        } else if seg_hit("check") {
            class = "check".into();
        } else if seg_hit("probe") {
            class = "probe".into();
        }
        let wrapper = pat("test_script");
        let is_wrapper = |l: &str| wrapper.as_ref().is_some_and(|w| w.is_match(l));
        test_script = class.is_empty() && lines.iter().any(|l| is_wrapper(l));
        // T-1208: a script names no file it edits, so its result is judged by what changed in the repository it ran in
        if class.is_empty()
            && !amp
            && let Some(r) = pat("script_edit").and_then(|re| runs.iter().zip(&lines).find(|(_, l)| re.is_match(l) && !is_wrapper(l)).map(|(r, _)| r))
        {
            script_dir = crate::script::host_git::run_dir(r, home.as_deref()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        }
        // the directory each segment runs in: a `cd`/`pushd` to one literal directory, chained by a delimiter that runs the next segment
        // only after it (agent_tracker.cd_follow), is followed; any other directory change makes the later relative writes unresolvable
        // (at most SOFT). Each write is resolved here to an absolute path; one left relative names no file (PR #472 round 4).
        let cf = defaults::raw("agent_tracker.cd_follow");
        let (cds, lost, dls) = (
            cf.get("commands").map(V::strings).unwrap_or_default(),
            cf.get("unfollowed").map(V::strings).unwrap_or_default(),
            cf.get("delims").map(V::strings).unwrap_or_default(),
        );
        let deny = cf.str_field("non_literal");
        let homes = cf.get("home").map(V::strings).unwrap_or_default();
        let mut dir = (!base.is_empty()).then(|| std::path::PathBuf::from(base));
        // whether the words one redirect puts into a report file are as long as a report
        let mut appended_long = false;
        for (i, s) in segs.iter().enumerate() {
            let toks = crate::script::host_shell::tokenize(s);
            let head = toks.first().map_or("", String::as_str);
            if cds.contains(&head) {
                let d = delims.get(i).copied().unwrap_or("");
                dir = if dls.contains(&d) { follow_cd(&toks, dir, deny, &homes, home.as_deref()) } else { None };
                continue;
            }
            if lost.contains(&head) {
                dir = None;
            }
            for w in shell_writes(s) {
                let p = std::path::Path::new(&w);
                let named = w.clone();
                let w = if p.is_absolute() { w.clone() } else { dir.as_ref().map_or(w.clone(), |d| d.join(p).to_string_lossy().into_owned()) };
                appended_long |= is_report(&w) && report_long(&redirected(s, &named));
                if !writes.contains(&w) {
                    writes.push(w);
                }
            }
        }
        // where each command ran and what it wrote, whatever the call's result: a failed or background one changes files too
        if let Some(ran) = a.ran_in.as_mut() {
            let dirs = runs
                .iter()
                .map(|r| crate::script::host_git::run_dir(r, home.as_deref()).map_or_else(|| base.to_string(), |d| d.to_string_lossy().into_owned()));
            for p in dirs.chain(writes.iter().cloned()) {
                if !ran.contains(&p) {
                    push_ring(ran, p, lim("files_max"));
                }
            }
        }
        // T-1180: the same report written by the shell (its file is checked at the result)
        // an append adds what its command says, whatever the file held before: the words it redirects must be that long
        short_append = raw_cmd.contains(">>") && !appended_long;
        if class.is_empty() && !amp && a.report_only && writes.iter().any(|w| is_report(w)) && !short_append {
            class = "report_file".into();
        }
        // the directory the call ran in once its `cd`s are followed (else the transcript's): its repository's state decides HARD credit
        call_dir = dir.as_ref().map_or_else(|| base.to_string(), |d| d.to_string_lossy().into_owned());
        // a build launch is one event of the burn episode: an endless chain of builds with no outcome spends the episode's cap (PR #472)
        if defaults::raw("burn.doubt").get("classes").map(V::strings).unwrap_or_default().iter().any(|c| *c == class) {
            episode_event(a, ts);
        }
        if input.get(tr("background")).and_then(Value::as_bool) == Some(true) {
            push_ring(&mut a.bg_bash, ts, lim("loop_window"));
        }
    } else if tools("todo").contains(&name) {
        todos(a, &input);
    } else if tools("task_update").contains(&name) {
        let task = str_of(&input, tr("task_id")).to_string();
        // a write of the task's blocker (its blockedOn, owner or status, nudges.idle_wake field names): the answer a hold reminder asks
        // for; a write of anything else (a subject fix) is not (#972 round 2, Codex #838 P2.4)
        let iw = defaults::raw("nudges.idle_wake");
        let blocker = input.get(iw.str_field("f_metadata")).is_some_and(|m| m.get(iw.str_field("f_blocked_on")).is_some())
            || input.get(iw.str_field("f_owner")).is_some()
            || input.get(iw.str_field("f_status")).is_some();
        // recorded on the call's successful result only (#972 round 3, Codex #839 P1.2: an errored update wrote nothing)
        if blocker && !task.is_empty() {
            blocker_task.clone_from(&task);
        }
        let text = [tr("active_form"), tr("subject")].iter().map(|k| str_of(&input, k)).find(|s| !s.is_empty()).unwrap_or("");
        let subject = str_of(&input, tr("subject"));
        if !task.is_empty() && !subject.is_empty() {
            remember_task(a, &task, subject);
        }
        match str_of(&input, tr("task_status")) {
            s if s == tr("completed") => {
                a.steps_done += 1;
                a.progress += weight("step");
                a.open = false;
                // the finished task was the declared step: nothing is being done now until another starts
                end_step(a, &task);
            }
            // any other closed status (nudges.idle_wake.closed_statuses, the list the task-list readers use) ends the declared step the
            // same way (GH #964: a deleted step stayed the step, still open, and idle_open_task kept naming a task gone from the list);
            // it is no progress, and closing another task leaves the step alone. Completion above never depends on this list.
            s if closed_statuses().contains(&s) => {
                if end_step(a, &task) {
                    a.open = false;
                }
            }
            s if s == tr("in_progress") => {
                // a start that names nothing is the task the id was created or last renamed with
                let named = if text.is_empty() { a.task_names.get(&task).cloned().unwrap_or_default() } else { text.to_string() };
                set_step(a, &named);
                if !named.is_empty() {
                    a.step_task = task;
                }
            }
            _ => {}
        }
    }
    wake(a, name, &input, ts);
    if !id.is_empty() {
        let bg = tools("shell").contains(&name) && input.get(tr("background")).and_then(Value::as_bool) == Some(true);
        let ack = tools("agent").contains(&name) && input.get(tr("background")).and_then(Value::as_bool) == Some(true);
        a.pending.insert(
            id,
            Pending {
                name: name.to_string(),
                ts,
                label,
                class,
                bg,
                push,
                ack,
                writes,
                amp,
                cwd: call_dir,
                commit_dir,
                script_dir,
                test_script,
                blocker_task,
                short_append,
            },
        );
        while a.pending.len() > lim("loop_window") as usize {
            let Some(k) = a.pending.iter().min_by_key(|(_, p)| p.ts).map(|(k, _)| k.clone()) else { break };
            a.pending.remove(&k);
        }
    }
}

/// The task statuses that close a task (`nudges.idle_wake.closed_statuses`).
fn closed_statuses() -> Vec<&'static str> {
    defaults::raw("nudges.idle_wake").get("closed_statuses").map(V::strings).unwrap_or_default()
}

/// The task `task` ended: when it was the declared step, nothing is being done now until another starts. Whether it was.
fn end_step(a: &mut Agent, task: &str) -> bool {
    if task.is_empty() || a.step_task != task {
        return false;
    }
    a.step.clear();
    a.step_task.clear();
    a.step_events = 0;
    a.work.clear();
    true
}

fn remember_task(a: &mut Agent, id: &str, subject: &str) {
    a.task_names.insert(id.to_string(), cap(subject, lim("text_cap")));
    while a.task_names.len() > lim("task_names_max") as usize {
        let Some(k) = a.task_names.keys().next().cloned() else { break };
        a.task_names.remove(&k);
    }
}

/// Sets the agent's current step text.
pub fn set_step(a: &mut Agent, text: &str) {
    let t = cap(text, lim("text_cap"));
    if !t.is_empty() {
        a.open = true;
    }
    if !t.is_empty() && t != a.step {
        a.step = t;
        a.step_events = 0;
        a.work.clear();
    }
}

fn todos(a: &mut Agent, input: &Value) {
    let list = input.get(tr("todos")).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let done = list.iter().filter(|t| str_of(t, tr("task_status")) == tr("completed")).count() as u64;
    if done > a.todo_done {
        a.progress += (done - a.todo_done) * weight("step");
        a.steps_done += done - a.todo_done;
    }
    a.todo_done = done;
    a.open = (list.len() as u64) > done;
    if let Some(t) = list.iter().find(|t| str_of(t, tr("task_status")) == tr("in_progress")) {
        let s = [tr("active_form"), tr("content_key")].iter().map(|k| str_of(t, k)).find(|s| !s.is_empty()).unwrap_or("");
        set_step(a, s);
        a.step_task.clear();
    } else if !a.step.is_empty() && list.iter().any(|t| [tr("active_form"), tr("content_key")].iter().any(|k| cap(str_of(t, k), lim("text_cap")) == a.step)) {
        // the list no longer has the declared step in progress (it was completed or put back): nothing is being done now
        a.step.clear();
        a.step_events = 0;
        a.work.clear();
    }
}

fn wake(a: &mut Agent, name: &str, input: &Value, ts: u64) {
    let w = defaults::raw("agent_tracker.wake");
    let n = |k: &str| w.get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64;
    let until = if tools("monitor").contains(&name) {
        ts + if input.get(tr("persistent")).and_then(Value::as_bool) == Some(true) { n("persistent") } else { n("monitor") }
    } else if tools("cron").contains(&name) {
        ts + n("cron")
    } else if tools("wakeup").contains(&name) {
        ts + input.get(tr("delay")).and_then(Value::as_u64).unwrap_or(0) * fmtn("ms_per_s") + n("wakeup_slack")
    } else {
        return;
    };
    a.armed_until = a.armed_until.max(until);
    a.armed_at = a.armed_at.max(ts);
}

fn tool_result(a: &mut Agent, b: &Value, ts: u64) {
    let text = result_text(b.get(tr("content_key")).unwrap_or(&Value::Null));
    if pat("codex_job").is_some_and(|r| r.is_match(&text)) {
        a.codex_rescue = true;
    }
    let Some(mut p) = a.pending.remove(str_of(b, tr("tool_use_id"))) else { return };
    let failed = b.get(tr("is_error")).and_then(Value::as_bool) == Some(true);
    let id_in = |k: &str| pat(k).and_then(|r| r.captures(&text).and_then(|c| c.get(1).map(|m| m.as_str().to_string())));
    // T-1208: a foreground shell command the host moved to the background (its time limit, or the user) is a background job from here on,
    // started when it was called; what it printed so far is no result
    let moved = if !failed && !p.bg && tools("shell").contains(&p.name.as_str()) { id_in("bg_moved") } else { None };
    let mut started = ts;
    if moved.is_some() {
        p.bg = true;
        started = p.ts;
        push_ring(&mut a.bg_bash, p.ts, lim("loop_window"));
    }
    if !failed
        && tools("task_create").contains(&p.name.as_str())
        && let Some(id) = pat("task_created").and_then(|r| r.captures(&text).and_then(|c| c.get(1).map(|m| m.as_str().to_string())))
    {
        remember_task(a, &id, &p.label);
    }
    if pat("guard_fire").is_some_and(|r| r.is_match(&text)) {
        a.guard_fires += 1;
    }
    if !failed && !p.blocker_task.is_empty() {
        a.blocker_writes.insert(p.blocker_task.clone(), ts);
        while a.blocker_writes.len() > lim("task_names_max") as usize {
            let Some(k) = a.blocker_writes.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) else { break };
            a.blocker_writes.remove(&k);
        }
    }
    // an edit's text was measured at the call; a file the shell wrote is measured now
    let wrote = |w: &String| is_report(w) && written_since(w, p.ts).is_some_and(|f| file_long(&f));
    let filed = p.class == "report_file" && !p.bg && (p.writes.is_empty() || p.writes.iter().any(wrote));
    if !failed && (p.class == "report" || filed) {
        a.reports += 1;
        a.progress += weight(&p.class);
        // T-1180: the report is all a report-only agent was paused for, so it starts the waste window afresh as a push does. Any other
        // agent's message to its lead leaves the window alone: its uncommitted work still counts.
        if filed || a.report_only {
            a.waste.reset_at = ts;
        }
    }
    // a subagent launched in the foreground returned its result to this agent
    if !failed && !p.ack && tools("agent").contains(&p.name.as_str()) {
        a.reports += 1;
        a.progress += weight("agent_result");
    }
    // T-1180: a paused agent's shell write of a report file is an outcome only when it is as long as a report: the shell's new-file
    // credit would end the pause for one of any length (a background launch's file is measured when it ends, task_ends)
    let held = paused(a);
    let short = |w: &String| p.short_append || (!p.bg && !written_since(w, p.ts).is_some_and(|f| file_long(&f)));
    // T-1208: what a script changed while it ran. Without a change it wrote nothing, so a read-only one is no outcome of any kind
    let edited = if failed || p.bg || a.script_edits == ScriptEdits::Skip { Vec::new() } else { super::repo::touched(&p.script_dir, p.ts, ts) };
    // the repository says that a file changed, not who changed it: with another running agent in it the edit is at most SOFT
    let shared = !edited.is_empty() && super::repo::shared(&p.script_dir, a.neighbours.iter().filter(|(id, _)| *id != a.id).flat_map(|(_, dirs)| dirs));
    let writes: Vec<String> = p.writes.iter().chain(edited.iter().filter(|_| !shared)).filter(|w| !(held && is_report(w) && short(w))).cloned().collect();
    if p.bg
        && !failed
        && let Some(id) = moved.or_else(|| id_in("bg_started"))
    {
        if defaults::raw("burn.doubt").get("classes").map(V::strings).unwrap_or_default().iter().any(|c| *c == p.class) {
            push_ring(&mut a.bg_builds, id.clone(), lim("loop_window"));
        }
        // a background command that checks or watches CI: a CI wait that stays outstanding until its end notice (the stall exemption)
        if pat("ci_wait").is_some_and(|r| r.is_match(&p.label)) {
            push_ring(&mut a.bg_ci, id.clone(), lim("loop_window"));
        }
        // a task backgrounded inside the task as well (a top-level `&`) ends when its launching shell does: no outcome waits for it
        if !p.amp && (p.class == "check" || !p.writes.is_empty()) {
            a.bg_outcomes.insert(id.clone(), (p.class == "check", writes.clone()));
            a.bg_starts.insert(id.clone(), (p.ts, p.cwd.clone()));
        }
        // a background command that is no build, test, check, probe or write is counted on its own: a chain of them spends the cap of
        // the background hold, never the cap a build or test is held under (the other kinds are counted where their class or their
        // soft outcome is)
        let counted = defaults::raw("burn.doubt").get("classes").map(V::strings).unwrap_or_default().iter().any(|c| *c == p.class);
        if !counted && p.class != "check" && p.class != "probe" && p.writes.is_empty() {
            episode_sync(a, ts);
            a.bg_launches += 1;
        }
        a.bg_spent.insert(id.clone(), super::signals::total_spent(a));
        a.bg_ids.insert(id, started);
        while a.bg_ids.len() > lim("loop_window") as usize {
            let Some(k) = a.bg_ids.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) else { break };
            a.bg_ids.remove(&k);
        }
        let live = &a.bg_ids;
        a.bg_spent.retain(|k, _| live.contains_key(k));
        a.bg_outcomes.retain(|k, _| live.contains_key(k));
        a.bg_starts.retain(|k, _| live.contains_key(k));
    }
    if failed {
        a.errors += 1;
        let head: String = text.chars().filter(|c| !c.is_ascii_digit()).take(lim("text_cap") as usize).collect();
        push_ring(&mut a.errs, (crate::health::fnv(&head), cap(&text, lim("text_cap")), ts), lim("error_window"));
        return;
    }
    // PR #472 HARD outcomes: a file the shell created or appended for the first time and a passing check add progress (and so restart the
    // burn count), like an edited file or a passing test. SOFT: a completed live probe or a shell write to a file already written; each
    // is one event of the burn episode, which may only hold off the pause within the episode's cap (burn.soft_hold).
    // A BACKGROUND launch's result is only its acknowledgment: the check has not run, so the launch is at most SOFT and the HARD outcome
    // waits for its completion notice (task_ends). A command backgrounded with a top-level `&` (p.amp) has no completion notice at all:
    // it is never more than SOFT.
    // a successful edit is a real change: a check after it may earn HARD again (PR #472 round 4)
    if tools("edit").contains(&p.name.as_str()) {
        a.changes += 1;
    }
    let om = defaults::raw("agent_tracker.outcome_metric");
    let hard = !p.bg && !p.amp && hard_outcome(a, p.class == "check", &writes, p.ts, if edited.is_empty() { &p.cwd } else { &p.script_dir });
    if !hard && (p.class == "probe" || p.class == "check" || !p.writes.is_empty() || shared) {
        push_ring(&mut a.soft_ts, ts, lim("loop_window"));
        episode_event(a, ts);
        count_outcome(if p.class == "probe" || p.class == "check" { p.class.as_str() } else { om.str_field("shell_file") });
    }
    // a command backgrounded with a top-level `&` has not done its work when the launching shell exits: no commit, push, merge, deploy,
    // build or test credit either (PR #472)
    if p.amp {
        return;
    }
    // a commit call is judged by HEAD's tree over the call's own window (PR #1533, script::host_git): Some(true) a commit it made changed
    // the tree in a real work tree outside the temp directories, Some(false) it made none that did (nothing staged, an empty commit, a
    // no-op amend), None it cannot be judged (no repository, a scratch one). A background launch's result is only its acknowledgment,
    // so its window has no end.
    let landed = (p.class == "commit" && !p.commit_dir.is_empty())
        .then(|| crate::script::host_git::commit_changed(std::path::Path::new(&p.commit_dir), p.ts, if p.bg { u64::MAX } else { ts }))
        .flatten();
    let commit = p.class == "commit" && landed != Some(false);
    if p.push || commit || p.class == "merge" || p.class == "deploy" {
        a.last_ship_ms = ts;
    }
    if p.push {
        a.pushes += 1;
        a.progress += weight("push");
        a.waste.reset_at = ts;
    }
    if p.class == "merge" || p.class == "deploy" {
        a.shipped += 1;
        a.progress += weight(&p.class);
    }
    if commit {
        // one that cannot be judged is counted, never credited; agent_waste's HEAD watch has the same judge, so a move of HEAD that is
        // no commit here is none there either
        a.commits += 1;
        if landed.is_none() {
            a.waste.unjudged += 1; // the HEAD watch may still find it in the agent's own work tree
        }
        if landed == Some(true) {
            a.changes += 1;
            a.progress += weight("commit");
            a.waste.reset_at = ts; // a commit in any repo the command ran git in starts the waste window afresh
            a.commit_at = ts;
        }
    } else if p.bg {
        // the output of a job still running (the first lines of one the host moved to the background) proves no build or test
    } else if p.class == "build" {
        if pat("build_pass").is_some_and(|r| r.is_match(&text)) && !pat("build_fail").is_some_and(|r| r.is_match(&text)) {
            a.builds_ok += 1;
            // PR #472 round 5: a passing build is full credit only when the repo state changed since the last HARD credit
            if repo_changed(a, super::repo::state(&p.cwd)) {
                a.progress += weight("build");
                a.waste.reset_at = ts;
            }
        }
    } else if p.class == "test" || p.test_script {
        let passed = if p.test_script { "script_pass" } else { "test_pass" };
        let ok = pat(passed).is_some_and(|r| r.is_match(&text)) && !pat("test_fail").is_some_and(|r| r.is_match(&text));
        if ok {
            a.tests_pass += 1;
            if repo_changed(a, super::repo::state(&p.cwd)) {
                a.progress += weight("test");
            }
        }
    }
}

/// The `cd`/`pushd` follower the commit judge shares (moved to [`crate::script::host_git::follow_cd`], PR #1533).
pub use crate::script::host_git::follow_cd;

/// One event of the current burn episode (a soft outcome or a build launch, PR #472): a hard outcome since the episode began (progress
/// moved) starts a new one at `ts`. burn.soft_hold caps the events and the length of an episode.
pub fn episode_event(a: &mut Agent, ts: u64) {
    episode_sync(a, ts);
    a.soft_episode.2 += 1;
}

/// Start a new burn episode at `ts` when a hard outcome came since the current one began (or none began yet): the episode clock starts
/// at the last hard outcome (PR #472), and an agent with none yet starts its first episode when it is first seen.
pub fn episode_sync(a: &mut Agent, ts: u64) {
    if a.soft_episode.0 != a.progress || a.soft_episode.1 == 0 {
        a.soft_episode = (a.progress, ts, 0);
        (a.bg_launches, a.bg_anchor) = (0, None);
    }
}

/// A HARD outcome of a shell command that began at `start` in `dir` and ended with success (PR #472 round 5): full credit comes from a
/// change in repo state, never from the command text. A verified write (`written_since`: the file is there, modified at or after
/// `start`) or a passing check (`check`) earns HARD only when the state of the call's repository (agent::repo::state) changed since the
/// last HARD credit of any kind there; a write must also be inside that repository and not ignored by git (a temp file or a gitignored
/// one never changes the state). Outside a repository, or with git missing, failing or timing out, the verified-write rule applies: a
/// write of a file not written before and not a temp-dir scratch file (wherever the call ran), or a check after a real change (`changes`: an
/// edit, a fresh shell write, a commit) since the last HARD credit. False when it earned neither.
fn hard_outcome(a: &mut Agent, check: bool, writes: &[String], start: u64, dir: &str) -> bool {
    let verified: Vec<String> = writes.iter().filter_map(|w| written_since(w, start)).collect();
    if verified.is_empty() && !check {
        return false;
    }
    let st = super::repo::state(dir);
    let fresh: Vec<String> = match &st {
        Some((top, _)) => {
            let inside: Vec<String> = verified.into_iter().filter(|w| std::path::Path::new(w).starts_with(top)).collect();
            let ign = super::repo::ignored(top, &inside);
            inside.into_iter().filter(|w| !ign.contains(w)).collect()
        }
        None => verified.into_iter().filter(|w| !a.files.contains(w) && !super::repo::scratch(w)).collect(),
    };
    if fresh.is_empty() && !check {
        return false;
    }
    // outside a repository a fresh verified write is itself the change; a check needs one since the last HARD credit
    let fallback_write = st.is_none() && !fresh.is_empty();
    if !fallback_write && !repo_changed(a, st) {
        return false;
    }
    if fresh.is_empty() {
        a.progress += weight("check");
        count_outcome("check");
        return true;
    }
    for w in fresh {
        if !a.files.contains(&w) {
            push_ring(&mut a.files, w, lim("files_max"));
        }
    }
    a.changes += 1;
    a.hard_changes = Some(a.changes);
    a.progress += weight("shell_file");
    count_outcome(defaults::raw("agent_tracker.outcome_metric").str_field("shell_file"));
    true
}

/// Whether the repo state `st` (agent::repo::state of the call's directory) changed since the last HARD credit there, recording it
/// as the new baseline when it did (PR #472 round 5). `st` None (no repository, git missing, failed or timed out): whether a real
/// change (`changes`) came since the last HARD credit. Called only for a call that would otherwise earn HARD.
fn repo_changed(a: &mut Agent, st: Option<(String, String)>) -> bool {
    match st {
        Some((top, state)) => {
            if a.repo_states.get(&top) == Some(&state) {
                return false;
            }
            a.repo_states.insert(top, state);
            while a.repo_states.len() > lim("loop_window") as usize {
                let Some(k) = a.repo_states.keys().next().cloned() else { break };
                a.repo_states.remove(&k);
            }
        }
        None if a.hard_changes == Some(a.changes) => return false,
        None => {}
    }
    a.hard_changes = Some(a.changes);
    true
}

/// The real path of a file the shell claims to have written, when it is a regular file (never a device, a pipe or a directory) that
/// exists now and was modified at or after `start` (milliseconds since the epoch). A relative path (one the call's directory could not
/// resolve) is None, as is anything else and a resolved path patterns.shell_write_skip names.
fn written_since(path: &str, start: u64) -> Option<String> {
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return None;
    }
    let real = std::fs::canonicalize(p).ok()?;
    let s = real.to_string_lossy().into_owned();
    if pat("shell_write_skip").is_some_and(|r| r.is_match(&s)) {
        return None;
    }
    let md = std::fs::metadata(&real).ok().filter(std::fs::Metadata::is_file)?;
    let ms = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    (ms >= start).then_some(s)
}

/// The files a shell command segment creates or appends: every capture of patterns.shell_write (the first group that matched), minus the
/// paths patterns.shell_write_skip names (a device such as /dev/null). Quoted strings (burn.quoted_re) are masked while matching, so
/// a `>` inside quotes is no redirect, and put back in a captured path (PR #472: `> "out/a.txt"` and `> "out/b.txt"` are two files);
/// agent_tracker.write_mask is the sentinel around a masked string's index (empty: quoted strings are blanked, as before).
fn shell_writes(cmd: &str) -> Vec<String> {
    let (Some(re), skip) = (pat("shell_write"), pat("shell_write_skip")) else { return Vec::new() };
    let mask = defaults::text("agent_tracker.write_mask");
    let mut quoted: Vec<String> = Vec::new();
    let masked = match Regex::new(defaults::text("burn.quoted_re")).ok().filter(|_| !mask.is_empty()) {
        Some(q) => q
            .replace_all(cmd, |c: &regex::Captures| {
                let m = c.get(0).map_or("", |m| m.as_str());
                quoted.push(m.get(1..m.len().saturating_sub(1)).unwrap_or("").to_string());
                format!("{mask}{}{mask}", quoted.len() - 1)
            })
            .into_owned(),
        None => unquoted(cmd),
    };
    let mut out: Vec<String> = Vec::new();
    for c in re.captures_iter(&masked) {
        let Some(m) = c.iter().skip(1).flatten().next() else { continue };
        let path: String = m
            .as_str()
            .split(mask)
            .enumerate()
            .map(|(i, s)| if i % 2 == 1 { s.parse::<usize>().ok().and_then(|n| quoted.get(n)).map_or(s, String::as_str) } else { s })
            .collect();
        if !path.is_empty() && !skip.as_ref().is_some_and(|s| s.is_match(&path)) && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// The command with each quoted string blanked (burn.quoted_re): text in an argument (`printf 'git diff --check'`, `echo "a > b"`) never
/// names the program run or a file written.
fn unquoted(cmd: &str) -> String {
    match Regex::new(defaults::text("burn.quoted_re")).ok() {
        Some(q) => q.replace_all(cmd, "q").into_owned(),
        None => cmd.to_string(),
    }
}

/// Count one outcome of a kind GH #458 added (shell_file, probe, check) in the registered counter agent_tracker.outcome_metric.
fn count_outcome(kind: &str) {
    let m = defaults::raw("agent_tracker.outcome_metric");
    crate::metrics::bump(m.str_field("name"), &[(m.str_field("label"), kind)]);
}

/// The path of a subagent's metadata file next to its transcript.
pub fn meta_path(transcript: &str) -> String {
    transcript.trim_end_matches(pth("transcript_ext")).to_string() + pth("meta_ext")
}

#[cfg(test)]
mod owner_skip_tests {
    use serde_json::json;

    #[test]
    fn agent_mail_in_a_content_array_or_a_scheduled_turn_is_not_the_owner_and_a_typed_line_or_an_image_is() {
        crate::defaults::init().unwrap();
        let owner = |v: serde_json::Value| super::owner_turn(&v, v.get("message").and_then(|m| m.get("content")));
        let line = |c: serde_json::Value| json!({"type": "user", "message": {"role": "user", "content": c}});
        let text = |t: &str| json!({"type": "text", "text": t});
        let image = json!({"type": "image"});
        for mail in [
            "──── From: A (a) (status) ────",
            "[Orca: 2 messages]",
            "[wake-watch] new mesh mail for child x",
            "Goal check-in: go on",
            "<teammate-message teammate_id=\"a\">done</teammate-message>",
            "<agent-message from=\"a\">done</agent-message>",
            "Another Claude session sent a message",
        ] {
            assert!(!owner(line(json!([text(mail)]))), "{mail}");
            assert!(!owner(line(json!(mail))), "{mail}");
        }
        assert!(owner(line(json!([text("fix the build")]))));
        assert!(owner(line(json!([image.clone()]))));
        assert!(owner(line(json!([image.clone(), text("what is this")]))));
        assert!(owner(line(json!([text("<system-reminder>x</system-reminder>"), text("fix the build")]))));
        let mut scheduled = line(json!("check the queue"));
        scheduled["turnOrigin"] = json!("scheduled");
        assert!(!owner(scheduled));
    }

    /// #1259: Orca mail in a chat is not the owner talking; a typed line that merely starts with "From:" is.
    #[test]
    fn agent_owner_skip_matches_orca_mail_and_not_a_typed_line() {
        crate::defaults::init().unwrap();
        let r = super::pat("owner_skip").expect("owner_skip compiles");
        assert!(r.is_match("──── From: ORCA_SESSION_ID:A (orca_session_id:a) (status) ────\nSubject: x"));
        assert!(r.is_match("──── From: STRUCTWORKER_A (structworker_a) (status) ────\nSubject: x"));
        assert!(r.is_match("<task-notification>\n<task-id>b1</task-id>"));
        assert!(!r.is_match("From: me, please merge it"));
        assert!(!r.is_match("fix the build"));
    }
}
