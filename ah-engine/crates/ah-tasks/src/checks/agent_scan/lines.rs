//! The agent scan on the transcript store: what each line contributes to the walk, digested once when the store reads the line,
//! and replayed for any window the store covers.
//!
//! [`Walk::line_flagged`] reads a line in two kinds of steps: steps that depend only on the line (its JSON, its timestamp, the
//! texts of its blocks and what the agent-scan patterns find in them) and steps that depend on what the walk has seen before (is
//! the call a result answers inside the window, which teammates were spawned, which agents are launched). [`digest`] does the
//! first kind when the store folds a line in and keeps the outcome as an [`ALine`]; [`AgentState::replay`] does the second kind
//! over the lines of a window, building the very [`Walk`] a fresh scan of that window builds, and [`super::finish`] answers from it.
//!
//! * **Call resolution at read time.** A result is matched to its call when the store reads it (the open calls are kept until
//!   answered, bounded by `transcript.agent_open_calls_max`; answered ones by `transcript.agent_answered_calls_max`). The digest
//!   keeps the call's offset, so the replay knows whether the call lies inside the window.
//! * **No result text is kept.** A result that answers an ordinary call (the bulk of a transcript) leaves only a [`Span`]
//!   (its offset, its call's offset, a hash of the call id). When a window starts between a call and its result, the replay
//!   reads that one line again and digests it as a fresh scan sees it (the call unseen). The text of a result the safety net
//!   may search is read again from its offset when [`super::finish`] asks for it.
//! * **Bounded.** The digests of the last `transcript.agent_horizon_bytes` are kept, within `transcript.agent_budget_bytes`;
//!   whatever is dropped raises the agent coverage mark, and a window starting before it is answered by a fresh scan.
use super::{
    Other, Rec, Stop, TeamInfo, ToolUse, Walk, date_parse, extract_text_refs, in_list, is_queued_result, is_terminal_status, js_to_string, lower_contains,
    parse_inbox_send, parse_json, parse_resume, pats, prefilter, prop, sprop, trim_start, truthy,
};
use crate::checks::guardkit::text::js_trim;
use crate::defaults;
pub use crate::transcript::agent_state::{ALine, AgentState, Att, Block, CallRef, Calls, Class, Got, Idle, Miss, Span, Spawn, TextF, Ts, config_stamp};
use crate::transcript::agent_state::{AttKind, CallEntry, Part, id_hash};
use serde_json::Value;
use std::collections::HashMap;

/// The step's answer as a [`Got`] (an `Unsupported` result becomes the mark).
fn got_of<T>(r: super::Res<T>) -> Got<T> {
    match r {
        Ok(v) => Got::Ok(v),
        Err(_) => Got::Unsupported,
    }
}

/// A [`Got`] as the scan's result again (the mark raises `Unsupported`).
fn got_res<T>(g: Got<T>) -> super::Res<T> {
    match g {
        Got::Ok(v) => Ok(v),
        Got::Unsupported => Err(super::Unsupported),
    }
}

/// The class of a tool name (on no list for a missing name).
fn class_of(name: Option<&str>) -> Class {
    let Some(n) = name else { return Class::default() };
    Class {
        launch: in_list("agent_scan.launch_tools", n),
        resume: in_list("agent_scan.resume_tools", n),
        send: in_list("agent_scan.send_tools", n),
        delivery: in_list("agent_scan.delivery_tools", n),
        stop: n == defaults::text("agent_scan.stop_tool"),
    }
}

/// How the digest of a line finds the call a result answers.
pub trait Resolve {
    /// The call `id`, or `None` when it was not seen.
    fn call(&mut self, id: &str) -> Option<CallRef>;
    /// The call `id` is answered by this line; `dropped` when the answer was read past as not delivery evidence.
    fn answered(&mut self, _id: &str, _dropped: bool) {}
    /// A call registered by this line. Returns the offset of an earlier call this registers again under another name after one of
    /// its answers was dropped.
    fn register(&mut self, _id: &str, _name: Option<&str>) -> Option<u64> {
        None
    }
    /// The call is an ordinary one this digest may leave as a [`Span`].
    fn spannable(&self) -> bool {
        false
    }
}

/// Resolution while the store reads the file: the calls it holds, changed as lines are folded in (`commit`), or only read (the
/// unterminated last line).
struct Live<'a> {
    calls: &'a mut Calls,
    off: u64,
    commit: bool,
}

impl Resolve for Live<'_> {
    fn call(&mut self, id: &str) -> Option<CallRef> {
        self.calls.get(super::id_key(id)).map(|e| CallRef { off: e.off, class: e.class })
    }
    fn answered(&mut self, id: &str, dropped: bool) {
        if !self.commit {
            return;
        }
        let k = super::id_key(id);
        if let Some(mut e) = self.calls.take_open(k).or_else(|| self.calls.take_answered(k)) {
            e.dropped |= dropped;
            self.calls.put_answered(k, e);
        }
    }
    fn register(&mut self, id: &str, name: Option<&str>) -> Option<u64> {
        let k = super::id_key(id);
        let h = name.map_or(0, id_hash);
        let conflict = self.calls.get(k).filter(|p| p.name_hash != h && p.dropped).map(|p| p.off);
        if self.commit {
            self.calls.take_answered(k);
            // the walk's `dropped_ids` is per id, not per registration: a drop stays with the id
            let dropped = self.calls.get(k).is_some_and(|p| p.dropped);
            self.calls.put_open(k, CallEntry { off: self.off, class: class_of(name), name_hash: h, dropped });
        }
        conflict
    }
    fn spannable(&self) -> bool {
        true
    }
}

/// The digest of one line: what the walk takes from it, and the ordinary results it leaves as spans. `None` when the line
/// changes nothing (no prefilter word, not an object, not JSON).
fn digest(raw: &[u8], off: u64, r: &mut dyn Resolve, spans: &mut Vec<Span>) -> Option<ALine> {
    let pre = prefilter();
    let fl = if pre.fast {
        pre.flags_bytes(raw)
    } else {
        let s = String::from_utf8_lossy(raw);
        pre.flags_str(js_trim(&s))
    };
    if !fl.any() {
        return None;
    }
    let s = String::from_utf8_lossy(raw);
    let line = js_trim(&s);
    if line.is_empty() {
        return None;
    }
    let mut a = ALine::new(off);
    let entry = match parse_json(line) {
        Err(_) => {
            a.err = true;
            return Some(a);
        }
        Ok(None) => return None,
        Ok(Some(v)) => v,
    };
    if !entry.is_object() {
        return None;
    }
    a.ts = match sprop(&entry, "timestamp") {
        Some(t) => match date_parse(t) {
            Ok(v) => Ts(v),
            Err(_) => {
                a.err = true;
                return Some(a);
            }
        },
        None => Ts(f64::NAN),
    };
    let entry_ts = a.ts.0;

    // (a0)
    if let Some(att) = prop(&entry, "attachment")
        && sprop(att, "type") == Some("task_status")
        && let Some(task_id) = sprop(att, "taskId")
        && !task_id.is_empty()
    {
        let status = prop(att, "status");
        let kind = if status.and_then(Value::as_str) == Some("running") {
            let t = match sprop(&entry, "timestamp") {
                Some(_) => Got::Ok(a.ts),
                None => match sprop(att, "timestamp") {
                    Some(ts) => got_of(date_parse(ts).map(Ts)),
                    None => Got::Ok(Ts(f64::NAN)),
                },
            };
            AttKind::Running {
                t,
                output_file: sprop(att, "outputFilePath").unwrap_or("").to_string(),
                description: sprop(att, "description").unwrap_or("").to_string(),
                task_type: sprop(att, "taskType").unwrap_or("").to_string(),
                shell_kind: prop(att, "shell").and_then(|sh| sprop(sh, "kind")).unwrap_or("").to_string(),
            }
        } else if is_terminal_status(&status.map_or_else(|| defaults::text("agent_scan.undefined_string").to_string(), js_to_string)) {
            AttKind::Terminal
        } else {
            AttKind::Other
        };
        a.parts.push(Part::Att(Box::new(Att { task_id: task_id.to_string(), kind })));
    }

    let content = prop(&entry, "message").and_then(|m| prop(m, "content"));
    let etype = sprop(&entry, "type");

    if etype == Some("assistant")
        && let Some(Value::Array(blocks)) = content
    {
        if fl.tool_use {
            for b in blocks {
                if sprop(b, "type") == Some("tool_use")
                    && let Some(id) = sprop(b, "id")
                    && let Some(prev) = r.register(id, sprop(b, "name"))
                {
                    a.parts.push(Part::Conflict(prev));
                }
            }
        }
        if fl.taskstop {
            for b in blocks {
                if sprop(b, "type") == Some("tool_use")
                    && sprop(b, "name") == Some(defaults::text("agent_scan.stop_tool"))
                    && let Some(inp) = prop(b, "input")
                    && let Some(tid) = sprop(inp, "task_id")
                    && !tid.is_empty()
                {
                    a.parts.push(Part::Stop(Box::new((tid.to_string(), sprop(b, "id").map(str::to_string)))));
                }
            }
        }
    }
    if fl.notif {
        for text in super::notification_texts(&entry) {
            for bm in pats().block.captures_iter(text) {
                let body = bm.get(1).map_or("", |m| m.as_str());
                let tid = pats().task_id.captures(body).and_then(|c| c.get(1).map(|m| m.as_str().to_string()));
                let st = pats().status.captures(body).and_then(|c| c.get(1).map(|m| m.as_str().to_string()));
                if let (Some(t), Some(s)) = (tid, st)
                    && !t.is_empty()
                    && is_terminal_status(&s)
                {
                    a.parts.push(Part::Notif(t.into_boxed_str()));
                }
            }
        }
    }
    if fl.idle {
        a.parts.extend(idle_candidates(&entry, entry_ts).into_iter().map(|i| Part::Idle(Box::new(i))));
    }
    if etype != Some("user") {
        a.parts.shrink_to_fit();
        return (!a.is_empty()).then_some(a);
    }

    let mut spawn_tuid: Option<String> = None;
    if let Some(tur) = prop(&entry, "toolUseResult")
        && sprop(tur, "status") == Some("teammate_spawned")
        && let Some(name) = sprop(tur, "name")
        && !name.is_empty()
        && let Some(Value::Array(blocks)) = content
        && let Some(tr) = blocks.iter().find(|b| truthy(Some(b)) && sprop(b, "type") == Some("tool_result"))
    {
        let tuid = sprop(tr, "tool_use_id");
        let call = tuid.and_then(|t| r.call(t));
        spawn_tuid = tuid.map(str::to_string);
        a.parts.push(Part::Spawn(Box::new((
            Spawn { name: name.to_string(), agent_id: sprop(tur, "agent_id").unwrap_or("").to_string(), tuid: tuid.map(str::to_string) },
            call,
        ))));
    }
    a.sid = prop(&entry, "toolUseResult").and_then(|t| sprop(t, "agentId")).filter(|s| pats().hex_id.is_match(s)).map(str::to_string);

    let synthetic;
    let blocks: Vec<&Value> = match content {
        Some(Value::Array(arr)) => arr.iter().collect(),
        other => {
            synthetic = match other {
                Some(c) => serde_json::json!({ "content": c }),
                None => Value::Object(Default::default()),
            };
            vec![&synthetic]
        }
    };
    for (idx, block) in blocks.into_iter().enumerate() {
        if !truthy(Some(block)) {
            continue;
        }
        let tuid = sprop(block, "tool_use_id");
        let block_content = prop(block, "content").unwrap_or(block);
        let is_tool_result = sprop(block, "type") == Some("tool_result");
        let mut texts: Vec<&str> = Vec::new();
        extract_text_refs(block_content, &mut texts);
        if !is_tool_result {
            // only the queued-message check reads these texts, and it is reached for each of them
            if texts.iter().any(|t| is_queued_result(t).is_err()) {
                a.err = true;
            }
            continue;
        }
        let call = tuid.and_then(|t| r.call(t));
        let class = |f: fn(&Class) -> bool| call.as_ref().is_none_or(|c| f(&c.class));
        let (launch_c, resume_c, send_c) = (fl.launch && class(|c| c.launch), class(|c| c.resume), class(|c| c.send));
        let delivery = class(|c| c.delivery);
        let stop = class(|c| c.stop);
        let tf: Vec<TextF> = texts
            .iter()
            .map(|t| TextF {
                len: t.len() as u64,
                launch: (launch_c && trim_start(t).starts_with(defaults::text("agent_scan.launch_text"))).then(|| {
                    (
                        pats().agent_id.captures(t).and_then(|c| c.get(1).map(|m| m.as_str().to_string())),
                        pats().output_file.captures(t).and_then(|c| c.get(1).map(|m| m.as_str().to_string())).unwrap_or_default(),
                    )
                }),
                resume: if resume_c { got_of(parse_resume(t)) } else { Got::Ok(None) },
                queued: got_of(is_queued_result(t)),
                inbox: if send_c { got_of(parse_inbox_send(t)) } else { Got::Ok(None) },
            })
            .collect();
        let gone = tuid.is_some() && texts.iter().any(|t| lower_contains(t, defaults::text("agent_scan.stop_gone_text")));
        let is_error = prop(block, "is_error") == Some(&Value::Bool(true));
        // an answer read past as not delivery evidence: the walk's `dropped_ids`
        let dropped = !delivery
            && tf.iter().any(|t| {
                !(matches!(t.resume, Got::Ok(Some(_)) | Got::Unsupported)
                    || t.queued != Got::Ok(false)
                    || matches!(t.inbox, Got::Ok(Some(_)) | Got::Unsupported))
            });
        if let Some(t) = tuid {
            r.answered(t, dropped);
        }
        let ordinary = call.is_some() && !delivery && !stop && tf.iter().all(TextF::trivial) && tuid != spawn_tuid.as_deref();
        if ordinary
            && r.spannable()
            && let (Some(t), Some(c)) = (tuid, call.as_ref())
        {
            spans.push(Span { off, call_off: c.off, id: id_hash(t) });
            continue;
        }
        a.parts.push(Part::Block(Box::new(Block { idx: idx as u32, tuid: tuid.map(str::to_string), is_error, gone, call, texts: tf })));
    }
    a.parts.shrink_to_fit();
    (!a.is_empty()).then_some(a)
}

/// `teammateIdles` without the spawned-teammate test (the replay applies it): every candidate report with its outcome.
fn idle_candidates(entry: &Value, entry_ts: f64) -> Vec<Idle> {
    let mut out = Vec::new();
    // a report the host stamped with a peer origin (#972 wave 2): its sender is structured, whatever envelope wraps the text
    if let Some(who) = super::peer_report_from(entry) {
        out.push(Idle { id: who.to_string(), ts: got_of(Ok(Some(Ts(entry_ts)))), report: true });
        return out;
    }
    if sprop(entry, "type") != Some("user") {
        return out;
    }
    let Some(c) = prop(entry, "message").and_then(|m| prop(m, "content")).and_then(Value::as_str) else { return out };
    let prefix = defaults::text("agent_scan.teammate_report_prefix");
    if !c.starts_with(prefix) {
        return out;
    }
    for k in defaults::list("agent_scan.not_a_report_keys") {
        let v = prop(entry, k);
        if k == defaults::text("agent_scan.sidechain_key") {
            if v == Some(&Value::Bool(true)) {
                return out;
            }
        } else if v.is_some() {
            return out;
        }
    }
    let skew = defaults::num("agent_scan.report_future_skew_ms") as f64;
    let mut late: Option<f64> = None;
    let mut at = prefix.len();
    at += c[at..].len() - trim_start(&c[at..]).len();
    while let Some(m) = pats().teammate_block.captures(&c[at..]) {
        let (id, body) = (m.get(1).map_or("", |x| x.as_str()), m.get(2).map_or("", |x| x.as_str()));
        at += m.get(0).map_or(0, |x| x.end());
        at += c[at..].len() - trim_start(&c[at..]).len();
        let lead = body.trim_start();
        if !lead.starts_with('{') && !lead.is_empty() {
            out.push(Idle { id: id.to_string(), ts: got_of(Ok(Some(Ts(entry_ts)))), report: true });
            // the block closed at the first closing tag inside it: the report quotes earlier teammate messages, and what follows is quoted
            // text, never another teammate's report
            if body.contains(defaults::text("agent_scan.teammate_open")) {
                // the teammate's own idle notice may follow the quoted text: it dates the report
                if let Ok(Some(t)) = super::late_idle_ts(&c[at..], id, entry_ts)
                    && t < entry_ts
                {
                    late = Some(t);
                }
                break;
            }
            continue;
        }
        if body.contains('\n') || !body.starts_with('{') {
            continue;
        }
        let ts = (|| -> super::Res<Option<Ts>> {
            let Some(o) = parse_json(body)? else { return Ok(None) };
            if sprop(&o, "type") != Some("idle_notification") || sprop(&o, "from") != Some(id) {
                return Ok(None);
            }
            let inner = match sprop(&o, "timestamp") {
                Some(t) => date_parse(t)?,
                None => f64::NAN,
            };
            if inner.is_finite() && entry_ts.is_finite() && inner > entry_ts + skew {
                return Ok(None);
            }
            Ok(Some(Ts(if inner.is_finite() && entry_ts.is_finite() { inner } else { entry_ts })))
        })();
        out.push(Idle { id: id.to_string(), ts: got_of(ts), report: false });
    }
    // a plain report has no time of its own: the idle notice of the same entry (the teammate's turn end, written after the report text)
    // dates it, the entry's receipt time is its latest possible time
    let mut idles: Vec<(String, f64)> = out
        .iter()
        .filter_map(|i| match (&i.ts, i.report) {
            (Got::Ok(Some(Ts(t))), false) if t.is_finite() => Some((i.id.clone(), *t)),
            _ => None,
        })
        .collect();
    if let Some(t) = late {
        let ids: Vec<String> = out.iter().filter(|i| i.report).map(|i| i.id.clone()).collect();
        idles.extend(ids.into_iter().map(|id| (id, t)));
    }
    for i in out.iter_mut().filter(|i| i.report) {
        if let Some((_, t)) = idles.iter().find(|(id, t)| *id == i.id && *t < entry_ts) {
            i.ts = Got::Ok(Some(Ts(*t)));
        }
    }
    out
}

/// Fold one line in (`pending`: the unterminated last line, which is digested but changes nothing kept).
pub fn ingest(st: &mut AgentState, raw: &[u8], off: u64, pending: bool, fixed: usize) {
    let mut spans = Vec::new();
    let line = digest(raw, off, &mut Live { calls: &mut st.calls, off, commit: !pending }, &mut spans);
    let add = line.as_ref().map_or(0, |l| l.bytes(fixed)) + spans.len() * std::mem::size_of::<Span>();
    if pending {
        st.pending = line;
        st.pending_spans = spans;
        st.pending_bytes = add;
    } else {
        if let Some(l) = line {
            st.lines.push_back(l);
        }
        st.spans.extend(spans);
        st.kept_bytes += add;
    }
}

/// The walk a fresh scan of the window that starts at `s` (lines starting after it; every line when `s` is 0) builds, with
/// the calls whose input it reads (`(id, offset of the call's line)`: [`input_at`] gives it). `oversize` is the offsets of the
/// lines the store skipped as over the cap; `reread(off)` reads the line at `off` again.
pub(super) fn replay(st: &AgentState, s: u64, oversize: &[u64], reread: &mut dyn FnMut(u64) -> Option<Vec<u8>>) -> Result<super::Res<(Walk, Vec<Load>)>, Miss> {
    if st.stamp != config_stamp() || defaults::num("agent_scan.max_line_bytes") != defaults::num("transcript.max_line_bytes") {
        return Err(Miss::Config);
    }
    if s < st.covered_from {
        return Err(Miss::Coverage);
    }
    let keeps = |off: u64| s == 0 || off > s;
    if st.pending_oversize || oversize.iter().any(|o| keeps(*o)) {
        crate::load::note_count("agent_scan_degraded", "reader", "store");
        return Ok(Err(super::Unsupported));
    }
    // the lines whose result answers a call made before the window: they are digested again as a fresh scan reads them
    let mut straddled: Vec<u64> = Vec::new();
    let spans = st.spans.iter().chain(st.pending_spans.iter());
    for sp in spans.filter(|sp| keeps(sp.off) && !keeps(sp.call_off)) {
        straddled.push(sp.off);
    }
    let lines: Vec<&ALine> = st.lines.iter().chain(st.pending.iter()).filter(|l| keeps(l.off)).collect();
    for l in &lines {
        let out = l.blocks().filter_map(|b| b.call.as_ref()).chain(l.spawn().and_then(|(_, c)| c.as_ref())).any(|c| !keeps(c.off));
        if out {
            straddled.push(l.off);
        }
    }
    straddled.sort_unstable();
    straddled.dedup();
    let mut redone: HashMap<u64, Option<ALine>> = HashMap::new();
    for off in &straddled {
        let Some(raw) = reread(*off) else { return Err(Miss::Reread) };
        let mut by_id: HashMap<String, CallRef> = HashMap::new();
        if let Some(l) = lines.iter().find(|l| l.off == *off) {
            for b in l.blocks() {
                if let (Some(t), Some(c)) = (&b.tuid, &b.call) {
                    by_id.insert(t.clone(), *c);
                }
            }
            if let Some((sp, Some(c))) = l.spawn()
                && let Some(t) = &sp.tuid
            {
                by_id.insert(t.clone(), *c);
            }
        }
        let line_spans: Vec<Span> = st.spans.iter().chain(st.pending_spans.iter()).filter(|sp| sp.off == *off).copied().collect();
        let mut w = Window { s, by_id, spans: line_spans };
        let mut ignored = Vec::new();
        let d = digest(&raw, *off, &mut w, &mut ignored);
        redone.insert(*off, d);
    }
    // the replay walks the window's lines in file order: the kept digests, with the ones read again in their place
    let mut order: Vec<u64> = lines.iter().map(|l| l.off).collect();
    order.extend(straddled.iter().copied());
    order.sort_unstable();
    order.dedup();
    let by_off: HashMap<u64, &ALine> = lines.iter().map(|l| (l.off, *l)).collect();
    let mut w = Walk::new();
    let mut loads: Vec<Load> = Vec::new();
    for (i, off) in order.iter().enumerate() {
        if i.is_multiple_of(defaults::num("agent_scan.cut_check_lines").max(1) as usize) && crate::deadline::cut_due() {
            return Ok(Err(super::Unsupported));
        }
        let l = match redone.get(off) {
            Some(d) => d.as_ref(),
            None => by_off.get(off).copied(),
        };
        if let Some(l) = l
            && let Err(e) = apply(&mut w, l, &keeps, &mut loads)
        {
            return Ok(Err(e));
        }
    }
    Ok(Ok((w, loads)))
}

/// Resolution of a line read again for a window: a call before the window is unseen, any other is what the store resolved.
struct Window {
    s: u64,
    by_id: HashMap<String, CallRef>,
    spans: Vec<Span>,
}

impl Resolve for Window {
    fn call(&mut self, id: &str) -> Option<CallRef> {
        let keeps = |off: u64| self.s == 0 || off > self.s;
        if let Some(c) = self.by_id.get(id) {
            return keeps(c.off).then_some(*c);
        }
        let h = id_hash(id);
        // an ordinary call inside the window: the digest leaves its answer as it would (no name reads as no list)
        self.spans.iter().find(|sp| sp.id == h).and_then(|sp| keeps(sp.call_off).then_some(CallRef { off: sp.call_off, class: Class::default() }))
    }
}

/// One digest applied to the walk, as [`Walk::line_flagged`] applies its line (offsets stand for line numbers: only their order is
/// read). A call whose input `finish` reads (a launch's, a retained result's) is added to `loads`.
fn apply(w: &mut Walk, l: &ALine, keeps: &dyn Fn(u64) -> bool, loads: &mut Vec<Load>) -> super::Res<()> {
    fn seen<'a>(c: &'a Option<CallRef>, keeps: &dyn Fn(u64) -> bool) -> Option<&'a CallRef> {
        c.as_ref().filter(|c| keeps(c.off))
    }
    if l.err {
        return Err(super::Unsupported);
    }
    let seq = l.off;
    let entry_ts = l.ts.0;
    for p in &l.parts {
        match p {
            Part::Att(att) => match &att.kind {
                AttKind::Running { t, output_file, description, task_type, shell_kind } => {
                    if !w.launched.has(&att.task_id) {
                        let t = got_res(t.clone())?.0;
                        w.launched.set(
                            &att.task_id,
                            Rec {
                                adopted: true,
                                output_file: output_file.clone(),
                                description: description.clone(),
                                launched_at_ms: t,
                                tool_use_id: None,
                                resumed_at_ms: None,
                                teammate: false,
                                last_seen_ms: f64::NAN,
                                pending_message: false,
                                task_type: task_type.clone(),
                                shell_kind: shell_kind.clone(),
                                spawn_input: None,
                            },
                        );
                    }
                }
                AttKind::Terminal => w.mark_terminal(&att.task_id, seq, entry_ts),
                AttKind::Other => {}
            },
            Part::Conflict(prev) => {
                if keeps(*prev) {
                    return Err(super::Unsupported);
                }
            }
            Part::Stop(st) => w.stops.push(Stop { id: st.0.clone(), seq, tool_use_id: st.1.clone(), ts: entry_ts }),
            Part::Notif(t) => w.mark_terminal(t, seq, entry_ts),
            Part::Idle(i) => {
                if w.team_info.has(&i.id)
                    && let Some(ts) = got_res(i.ts.clone())?
                {
                    w.team_event(&i.id, if i.report { "report" } else { "idle" }, ts.0, seq);
                }
            }
            Part::Spawn(sp) => {
                let (sp, call) = &**sp;
                let call = seen(call, keeps);
                if call.is_none_or(|c| c.class.launch) {
                    // its description, when the call is in the window (read again from the call's line)
                    if let (Some(t), Some(c)) = (sp.tuid.as_deref(), call) {
                        loads.push(Load { id: t.to_string(), off: c.off, tool: false });
                    }
                    w.team_event(&sp.name, "spawn", entry_ts, seq);
                    w.team_info.set(&sp.name, TeamInfo { tool_use_id: sp.tuid.clone(), agent_id: sp.agent_id.clone() });
                }
            }
            Part::Block(b) => apply_block(w, l, b, seen(&b.call, keeps), loads)?,
        }
    }
    Ok(())
}

/// One result block of a line ([`apply`]); `call` is its call when it lies inside the window.
fn apply_block(w: &mut Walk, l: &ALine, b: &Block, call: Option<&CallRef>, loads: &mut Vec<Load>) -> super::Res<()> {
    let (seq, entry_ts) = (l.off, l.ts.0);
    let tuid = b.tuid.as_deref();
    if let Some(id) = tuid {
        if b.is_error {
            w.errored.insert(id);
        }
        w.answered.insert(id);
        if b.gone {
            w.gone.insert(id);
        }
    }
    let answers = |f: fn(&Class) -> bool| call.is_none_or(|c| f(&c.class));
    let mut pinned = false;
    for (ti, t) in b.texts.iter().enumerate() {
        if answers(|c| c.launch)
            && let Some((idm, of)) = &t.launch
            && let Some(id) = l.sid.clone().or_else(|| idm.clone())
        {
            w.launched.set(
                &id,
                Rec {
                    adopted: false,
                    output_file: of.clone(),
                    description: String::new(),
                    launched_at_ms: entry_ts,
                    tool_use_id: tuid.map(str::to_string),
                    resumed_at_ms: None,
                    teammate: false,
                    last_seen_ms: f64::NAN,
                    pending_message: false,
                    task_type: String::new(),
                    shell_kind: String::new(),
                    spawn_input: None,
                },
            );
            pinned = true;
        }
        let resume = if answers(|c| c.resume) { got_res(t.resume.clone())? } else { None };
        if let Some((rid, full)) = resume {
            if full {
                w.resume_full.insert(rid.clone());
            }
            w.resume_seq.set(&rid, seq);
            if entry_ts.is_finite() {
                w.resume_ts.insert(rid, entry_ts);
            } else {
                w.resume_ts.remove(&rid);
            }
            continue;
        }
        if got_res(t.queued.clone())? {
            continue;
        }
        let inbox = if answers(|c| c.send) { got_res(t.inbox.clone())? } else { None };
        if let Some(name) = inbox {
            w.team_event(&name, "send", entry_ts, seq);
            continue;
        }
        if let Some(c) = call
            && !c.class.delivery
        {
            if let Some(id) = tuid {
                w.dropped_ids.insert(id);
            }
            continue;
        }
        w.other_bytes += t.len;
        if w.other_bytes > defaults::num("agent_scan.retain_bytes") {
            return Err(super::Unsupported);
        }
        w.others.push(Other { tool_use_id: tuid.map(str::to_string), text: String::new(), seq, ts: entry_ts, off: l.off, at: Some((b.idx, ti as u32, t.len)) });
        pinned = true;
    }
    // the inputs `finish` reads: a launch's (spawnInput) and a retained result's call (namesAgent), read again from the call's line
    if pinned
        && let (Some(t), Some(c)) = (tuid, call)
        && w.tool_uses.insert(t, ToolUse { name: None, input: None, off: c.off, used: std::cell::Cell::new(0) }).is_none()
    {
        loads.push(Load { id: t.to_string(), off: c.off, tool: true });
    }
    Ok(())
}

/// A call whose name, input or description the answer is made of: read again from its line by [`call_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// The call id.
    pub id: String,
    /// Offset of the call's line.
    pub off: u64,
    /// The walk holds the call (its name and input are read); otherwise only its description is.
    pub tool: bool,
}

/// What the line of a call says about it, as the walk reads it there: its name, its input, and its description when the line
/// holds the Agent word and the call is an Agent call with a description.
pub struct CallText {
    /// The tool's name.
    pub name: Option<String>,
    /// The call's input.
    pub input: Option<Value>,
    /// The description the walk keys by the call id.
    pub desc: Option<String>,
}

/// The call `id` as its line (read again) holds it: the last `tool_use` block of that id (a later block of the same id replaces an
/// earlier one in the walk). `None` when the line holds no such block (it is not the line the digest was made from).
pub fn call_at(raw: &[u8], id: &str) -> Option<CallText> {
    let s = String::from_utf8_lossy(raw);
    let line = js_trim(&s);
    let agent_word = if prefilter().fast { prefilter().flags_bytes(raw).agent_tu } else { prefilter().flags_str(line).agent_tu };
    let entry = parse_json(line).ok()??;
    if sprop(&entry, "type") != Some("assistant") {
        return None;
    }
    let Some(Value::Array(blocks)) = prop(&entry, "message").and_then(|m| prop(m, "content")) else { return None };
    let b = blocks.iter().rev().find(|b| sprop(b, "type") == Some("tool_use") && sprop(b, "id") == Some(id))?;
    let name = sprop(b, "name");
    let desc = (agent_word && name == Some(defaults::text("agent_scan.agent_tool")))
        .then(|| prop(b, "input").and_then(|i| sprop(i, "description")).unwrap_or(""))
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    Some(CallText { name: name.map(str::to_string), input: prop(b, "input").cloned(), desc })
}

/// The text a retained result held: its line read again at `o.off`, block `at.0`, text `at.1`, which must be `at.2` bytes long.
pub fn text_at(raw: &[u8], at: (u32, u32, u64)) -> Option<String> {
    let s = String::from_utf8_lossy(raw);
    let entry = parse_json(js_trim(&s)).ok()??;
    let content = prop(&entry, "message").and_then(|m| prop(m, "content"));
    let synthetic;
    let block: &Value = match content {
        Some(Value::Array(arr)) => arr.get(at.0 as usize)?,
        other => {
            synthetic = match other {
                Some(c) => serde_json::json!({ "content": c }),
                None => Value::Object(Default::default()),
            };
            &synthetic
        }
    };
    let mut texts: Vec<&str> = Vec::new();
    extract_text_refs(prop(block, "content").unwrap_or(block), &mut texts);
    let t = texts.get(at.1 as usize)?;
    (t.len() as u64 == at.2).then(|| t.to_string())
}
