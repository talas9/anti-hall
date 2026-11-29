//! The task-relevant lines of a transcript window, kept between calls (task cpuB): `ah.transcript.tasks` rebuilds the task list
//! from the last `window` bytes, and a Stop (or a prompt) asks again after every few kilobytes. A line that names no task tool
//! and answers no task call changes nothing in any of the three reconstructions ([`crate::checks::taskstate::parse::reconstruct`]
//! for the guard and state variants, [`crate::checks::taskstate::scanview::scan_lines`] for the scan), so only the lines that can
//! matter are kept, each with the byte offset it starts at. A call then reads only the bytes appended since the last one, drops
//! the lines that left the window at the front and hands the kept lines to the same reconstruction, which gives the answer a read
//! of the whole window gives; a test compares the two across appends, windows, truncations, replacements and unreadable lines.
//!
//! A line is kept when it
//! - is not valid JSON but might be for JavaScript's parser, or is a JSON `null` (both make a reconstruction give up, so they stay
//!   visible to it);
//! - holds a tool use named by `taskstate.task_tools`, or one whose id is not a string, or one that re-uses the id of a task call;
//! - answers a task call (its `tool_use_id` is the id of one seen earlier in the window), or has a tool result the TaskCreate
//!   pattern reads (the scan counts those whatever call they answer).
//!
//! What is kept is bounded: `transcript.tasks_cache_max_paths` windows at most, each at most
//! `transcript.tasks_cache_entry_max_bytes`, all together under the `mem.tasks_cache_*` limits, and an entry unused for
//! `transcript.tasks_cache_idle_ms` goes. Nothing here is the source of truth: the file is. A cache that cannot answer (the feature
//! off, a file that cannot be read) hands the call to the plain reader, so a failure here is slower, never different.
use crate::checks::guardkit::text::{js_trim, lossy_owned};
use crate::checks::taskkit::jsval::R;
use crate::checks::taskkit::jsval::{get, truthy};
use crate::checks::taskstate::parse::{Facts, collect_tool_uses, maybe_valid_for_js, reconstruct};
use crate::checks::taskstate::{Variant, scanview};
use crate::defaults;
use crate::mem::{BoundedCache, Spec};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::OnceLock;

/// One kept line: where it starts and its text (the trailing `\r` already taken off, as `lines_of` does).
#[derive(Clone)]
struct Line {
    start: u64,
    text: String,
}

/// What is kept of one window of one transcript: the relevant lines from `base` to `parsed_to` (every line before `parsed_to`
/// is complete), the ids of the task calls seen, and the file's identity with a digest of both ends so a rewrite is noticed.
#[derive(Clone)]
struct Kept {
    gen_: u64,
    dev: u64,
    ino: u64,
    base: u64,
    parsed_to: u64,
    head: u64,
    back: u64,
    task_calls: HashSet<String>,
    lines: VecDeque<Line>,
    /// The reconstructions of exactly these kept lines (and this unfinished last line), one per variant: dropped the moment a kept
    /// line is added or leaves the window, so an entry is only ever served for the input it was built from.
    memo: Vec<Memo>,
}

/// One reconstruction of the kept lines, before any backfill (which depends on where the window starts and is run afresh).
#[derive(Clone)]
struct Memo {
    variant: Variant,
    pending: Option<String>,
    facts: Facts,
}

fn cache() -> &'static BoundedCache<String, Kept> {
    static CACHE: OnceLock<BoundedCache<String, Kept>> = OnceLock::new();
    CACHE.get_or_init(|| {
        BoundedCache::new(
            crate::mem::global(),
            Spec::new("tasks_cache", "mem.tasks_cache_soft_bytes", "mem.tasks_cache_hard_bytes", "mem.tasks_cache_low_water_pct")
                .with_entries("transcript.tasks_cache_max_paths"),
        )
    })
}

pub use crate::transcript::jsonl::{digest_at, first_line_start};

/// Whether a line can change a reconstruction. `record` stores the ids of the task calls the line makes (a line still being
/// written is judged without recording).
fn relevant(text: &str, task_calls: &mut HashSet<String>, record: bool) -> bool {
    let t = js_trim(text);
    if t.is_empty() {
        return false;
    }
    let entry: Value = match serde_json::from_str(t) {
        Ok(v) => v,
        Err(_) => return maybe_valid_for_js(t),
    };
    if entry.is_null() {
        return true;
    }
    let mut keep = false;
    // the results first: they answer calls made on earlier lines
    if get(&entry, "type").and_then(Value::as_str) == Some("user") {
        let content = get(&entry, "message").and_then(|m| get(m, "content")).and_then(Value::as_array);
        for it in content.into_iter().flatten() {
            if get(it, "type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(use_id) = get(it, "tool_use_id").and_then(Value::as_str) else { continue };
            if task_calls.contains(use_id) || scanview::created_re().is_match(&scanview::result_text(it)) {
                keep = true;
            }
        }
    }
    let mut uses = Vec::new();
    collect_tool_uses(&entry, &mut uses);
    let names = defaults::list("taskstate.task_tools");
    let mut added: Vec<String> = Vec::new();
    for tu in uses {
        let name = get(tu, "name").and_then(Value::as_str).unwrap_or("");
        let task = names.contains(&name);
        keep |= task;
        match get(tu, "id").filter(|v| truthy(v)) {
            Some(Value::String(id)) => {
                if task {
                    added.push(id.clone());
                } else if task_calls.contains(id) {
                    keep = true;
                }
            }
            // an id JavaScript would read as something else than a string: the reconstructions give up on it
            Some(_) => keep = true,
            None => {}
        }
    }
    if record {
        task_calls.extend(added);
    }
    keep
}

/// One complete line of bytes as a kept line, or `None` when it cannot matter.
fn make_line(start: u64, bytes: &[u8], task_calls: &mut HashSet<String>, record: bool) -> Option<Line> {
    let text = lossy_owned(bytes.to_vec());
    let line = text.strip_suffix('\r').unwrap_or(&text);
    relevant(line, task_calls, record).then(|| Line { start, text: line.to_string() })
}

fn weight(k: &Kept) -> usize {
    k.lines.iter().map(|l| l.text.len() + std::mem::size_of::<Line>()).sum::<usize>()
        + k.task_calls.iter().map(|i| i.len() + 32).sum::<usize>()
        + k.memo.iter().map(memo_weight).sum::<usize>()
        + std::mem::size_of::<Kept>()
}

fn memo_weight(m: &Memo) -> usize {
    m.pending.as_ref().map_or(0, String::len)
        + m.facts
            .tasks
            .values()
            .map(|t| {
                std::mem::size_of_val(t)
                    + t.id.len()
                    + t.content.len()
                    + t.description.len()
                    + t.owner.len()
                    + t.blocked_by.iter().map(|b| b.len() + 24).sum::<usize>()
                    + 128
            })
            .sum::<usize>()
}

/// Why a kept entry cannot serve a window starting at `fls`, or `None` when it can.
fn miss_reason(k: &Kept, f: &std::fs::File, m: &std::fs::Metadata, fls: u64) -> Option<&'static str> {
    if k.gen_ != defaults::generation() {
        return Some("gen");
    }
    if k.dev != m.dev() || k.ino != m.ino() || m.len() < k.parsed_to {
        return Some("file");
    }
    if k.base > fls || fls > k.parsed_to {
        return Some("window");
    }
    let fp = defaults::num("transcript.evidence_fingerprint_bytes").max(1);
    let n = fp.min(k.parsed_to - k.base);
    if digest_at(f, k.base, n) != Some(k.head) || digest_at(f, k.parsed_to - n, n) != Some(k.back) {
        return Some("digest");
    }
    None
}

/// The relevant lines of the last `w` bytes of `path` (the line still being written last) and whether the file was cut; `None`
/// when the call is left to the plain reader (the cache is off, or the file cannot be read here).
pub fn lines(path: &str, w: u64) -> Option<(Vec<String>, bool)> {
    match kept(path, w, None)? {
        (Answer::Lines(l), truncated) => Some((l, truncated)),
        (Answer::Facts(_), _) => None,
    }
}

/// The reconstruction of `variant` over the relevant lines of the last `w` bytes of `path` (as `reconstruct` gives it over them) and
/// whether the file was cut; `None` when the call is left to the plain reader. A call that finds the kept lines unchanged since the
/// last one for this variant reuses that reconstruction instead of parsing every kept line again (the backfill, which looks before
/// the window, stays the caller's and runs on every call).
pub fn facts(path: &str, w: u64, variant: Variant) -> Option<(R<Facts>, bool)> {
    match kept(path, w, Some(variant))? {
        (Answer::Facts(f), truncated) => Some((f, truncated)),
        (Answer::Lines(_), _) => None,
    }
}

enum Answer {
    Lines(Vec<String>),
    Facts(R<Facts>),
}

fn kept(path: &str, w: u64, want: Option<Variant>) -> Option<(Answer, bool)> {
    if defaults::num("transcript.tasks_cache_max_paths") == 0 {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() {
        return None;
    }
    let size = m.len();
    let truncated = size > w;
    let fls = if truncated {
        match first_line_start(&f, size - w, size)? {
            Some(s) => s,
            // the window holds no newline: its one piece is the cut first line, which is dropped
            None => {
                return Some((
                    match want {
                        Some(v) => Answer::Facts(reconstruct(&[], v)),
                        None => Answer::Lines(Vec::new()),
                    },
                    true,
                ));
            }
        }
    } else {
        0
    };
    let key = format!("{path}\0{w}");
    let fresh = || Kept {
        gen_: defaults::generation(),
        dev: m.dev(),
        ino: m.ino(),
        base: fls,
        parsed_to: fls,
        head: 0,
        back: 0,
        task_calls: HashSet::new(),
        lines: VecDeque::new(),
        memo: Vec::new(),
    };
    let mut k = match cache().remove(&key) {
        Some(k) => match miss_reason(&k, &f, &m, fls) {
            None => {
                crate::load::note_count("tasks_cache", "result", if size == k.parsed_to { "hit" } else { "extend" });
                k
            }
            Some(reason) => {
                crate::load::note_count("tasks_cache", "result", "rebuild");
                crate::load::note_count("tasks_cache_rebuild", "reason", reason);
                fresh()
            }
        },
        None => {
            crate::load::note_count("tasks_cache", "result", "rebuild");
            crate::load::note_count("tasks_cache_rebuild", "reason", "none");
            fresh()
        }
    };
    while k.lines.front().is_some_and(|l| l.start < fls) {
        k.lines.pop_front();
        k.memo.clear();
    }
    k.base = fls;
    // read what was appended, a block at a time: the complete lines are judged for good, a last line without its newline now and again next time
    let _turn = crate::transcript::scan::permit();
    let block = crate::transcript::scan::block_bytes();
    let mut buf = vec![0u8; block];
    let mut carry: Vec<u8> = Vec::new();
    let mut pos = k.parsed_to;
    while pos < size {
        let n = ((size - pos) as usize).min(block);
        f.read_exact_at(buf.get_mut(..n).unwrap_or_default(), pos).ok()?;
        crate::load::note_scan(n as u64);
        pos += n as u64;
        let mut rest = buf.get(..n).unwrap_or_default();
        while let Some(i) = rest.iter().position(|b| *b == b'\n') {
            let (head, tail) = rest.split_at(i);
            rest = tail.get(1..).unwrap_or_default();
            let start = k.parsed_to;
            let consumed = (carry.len() + head.len() + 1) as u64;
            let mut calls = std::mem::take(&mut k.task_calls);
            let made = if carry.is_empty() {
                make_line(start, head, &mut calls, true)
            } else {
                carry.extend_from_slice(head);
                let m = make_line(start, &carry, &mut calls, true);
                carry.clear();
                m
            };
            if let Some(line) = made {
                k.lines.push_back(line);
                k.memo.clear();
            }
            k.task_calls = calls;
            k.parsed_to += consumed;
        }
        carry.extend_from_slice(rest);
    }
    let pending = (!carry.is_empty()).then(|| {
        let mut calls = k.task_calls.clone();
        make_line(k.parsed_to, &carry, &mut calls, false)
    });
    let pending: Option<String> = pending.flatten().map(|l| l.text);
    let answer = match want {
        None => Answer::Lines(k.lines.iter().map(|l| l.text.clone()).chain(pending).collect()),
        Some(v) => match k.memo.iter().find(|m| m.variant == v && m.pending == pending) {
            Some(m) => {
                crate::load::note_count("tasks_cache", "facts", "reuse");
                Answer::Facts(Ok(m.facts.clone()))
            }
            None => {
                crate::load::note_count("tasks_cache", "facts", "build");
                let texts: Vec<&str> = k.lines.iter().map(|l| l.text.as_str()).chain(pending.as_deref()).collect();
                let built = reconstruct(&texts, v);
                if let Ok(f) = &built {
                    k.memo.retain(|m| m.variant != v);
                    k.memo.push(Memo { variant: v, pending: pending.clone(), facts: f.clone() });
                }
                Answer::Facts(built)
            }
        },
    };
    // keep it for the next call, with a digest of both ends
    let fp = defaults::num("transcript.evidence_fingerprint_bytes").max(1);
    let n = fp.min(k.parsed_to - k.base);
    let w_bytes = weight(&k);
    if w_bytes as u64 <= defaults::num("transcript.tasks_cache_entry_max_bytes")
        && let (Some(head), Some(back)) = (digest_at(&f, k.base, n), digest_at(&f, k.parsed_to - n, n))
    {
        k.head = head;
        k.back = back;
        let ttl = defaults::num("transcript.tasks_cache_idle_ms");
        let exp = (ttl > 0).then(|| crate::health::now_ms().saturating_add(ttl));
        cache().insert_with_ttl(key, k, w_bytes, exp);
    }
    Some((answer, truncated))
}

// ---- the widened search for task activity ---------------------------------------------------------------------------------------

use crate::checks::taskkit::jsval::Unsure;
use crate::checks::taskstate::scanview::{Decisive, judge_wide_line, wide_finders};

/// What is kept of the widened search of one transcript: the lines from `from` to `to` that decide it (a task tool use, or a line
/// only JavaScript reads), each with its start. The lines between them decide nothing.
#[derive(Clone)]
struct WideKept {
    gen_: u64,
    dev: u64,
    ino: u64,
    from: u64,
    to: u64,
    head: u64,
    back: u64,
    decisive: VecDeque<(u64, Decisive)>,
}

fn wide_cache() -> &'static BoundedCache<String, WideKept> {
    static CACHE: OnceLock<BoundedCache<String, WideKept>> = OnceLock::new();
    CACHE.get_or_init(|| {
        BoundedCache::new(
            crate::mem::global(),
            Spec::new("tasks_wide_cache", "mem.tasks_cache_soft_bytes", "mem.tasks_cache_hard_bytes", "mem.tasks_cache_low_water_pct")
                .with_entries("transcript.tasks_cache_max_paths"),
        )
    })
}

fn wide_miss(k: &WideKept, f: &std::fs::File, m: &std::fs::Metadata, n1: u64) -> Option<&'static str> {
    if k.gen_ != defaults::generation() {
        return Some("gen");
    }
    if k.dev != m.dev() || k.ino != m.ino() || m.len() < k.to {
        return Some("file");
    }
    // the window starts before what was kept, or past all of it: the kept lines cannot stand for it
    if k.from > n1 || n1 > k.to {
        return Some("window");
    }
    let fp = defaults::num("transcript.evidence_fingerprint_bytes").max(1);
    let n = fp.min(k.to - k.from);
    if digest_at(f, k.from, n) != Some(k.head) || digest_at(f, k.to - n, n) != Some(k.back) {
        return Some("digest");
    }
    None
}

/// The bytes of the line that holds offset `at` from `at` to its newline (the newline excluded) and where the next line starts
/// (`None` at the end of the file).
fn rest_of_line(f: &std::fs::File, at: u64, size: u64) -> Option<(Vec<u8>, Option<u64>)> {
    let chunk = defaults::num("transcript.evidence_read_chunk_bytes").max(1);
    let (mut pos, mut out) = (at, Vec::new());
    let mut buf: Vec<u8> = Vec::new();
    while pos < size {
        let n = chunk.min(size - pos) as usize;
        buf.resize(n, 0);
        f.read_exact_at(&mut buf, pos).ok()?;
        crate::load::note_scan(n as u64);
        if let Some(i) = buf.iter().position(|b| *b == b'\n') {
            out.extend_from_slice(buf.get(..i)?);
            return Some((out, Some(pos + i as u64 + 1)));
        }
        out.extend_from_slice(&buf);
        pos += n as u64;
    }
    Some((out, None))
}

/// [`crate::checks::taskstate::scanview`]'s widened search (is there a task tool use in the last `wide` bytes) answered from the
/// kept deciding lines plus what was appended; `None` when the call is left to the plain reader (the cache is off, or the file
/// cannot be read here). The search starts at the window's first byte, which may cut a line: that piece is judged as it stands,
/// the lines after it from the kept ones.
pub fn wide_activity(path: &str, wide: u64) -> Option<R<bool>> {
    if defaults::num("transcript.tasks_cache_max_paths") == 0 {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() {
        return None;
    }
    let size = m.len();
    let s1 = size.saturating_sub(wide);
    let names = defaults::list("tasklist_guard.task_tool_names");
    let finders = wide_finders(&names);
    let verdict = |d: Option<Decisive>| -> Option<R<bool>> {
        match d {
            Some(Decisive::Hit) => Some(Ok(true)),
            Some(Decisive::Unsure) => Some(Err(Unsure)),
            None => None,
        }
    };
    // the first line of the window: whole when the window starts at a line start, else the piece the cut leaves
    let n1 = if s1 == 0 {
        Some(0)
    } else {
        let mut b = [0u8; 1];
        f.read_exact_at(&mut b, s1 - 1).ok()?;
        if b == *b"\n" {
            Some(s1)
        } else {
            let (piece, next) = rest_of_line(&f, s1, size)?;
            if let Some(a) = verdict(judge_wide_line(&piece, &names, &finders)) {
                return Some(a);
            }
            next
        }
    };
    let Some(n1) = n1 else { return Some(Ok(false)) };
    let key = format!("{path}\0{wide}");
    let fresh = || WideKept { gen_: defaults::generation(), dev: m.dev(), ino: m.ino(), from: n1, to: n1, head: 0, back: 0, decisive: VecDeque::new() };
    let mut k = match wide_cache().remove(&key) {
        Some(k) => match wide_miss(&k, &f, &m, n1) {
            None => {
                crate::load::note_count("tasks_cache", "result", if size == k.to { "hit" } else { "extend" });
                k
            }
            Some(reason) => {
                crate::load::note_count("tasks_cache", "result", "rebuild");
                crate::load::note_count("tasks_cache_rebuild", "reason", reason);
                fresh()
            }
        },
        None => {
            crate::load::note_count("tasks_cache", "result", "rebuild");
            crate::load::note_count("tasks_cache_rebuild", "reason", "none");
            fresh()
        }
    };
    while k.decisive.front().is_some_and(|d| d.0 < n1) {
        k.decisive.pop_front();
    }
    k.from = n1;
    // judge what was appended, a chunk at a time: the complete lines for good, a last line without its newline now only
    let chunk = defaults::num("transcript.evidence_read_chunk_bytes").max(1);
    let mut carry: Vec<u8> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut pos = k.to;
    while pos < size {
        let n = chunk.min(size - pos) as usize;
        buf.resize(n, 0);
        f.read_exact_at(&mut buf, pos).ok()?;
        crate::load::note_scan(n as u64);
        let mut at = 0usize;
        while let Some(i) = buf.get(at..).and_then(|r| r.iter().position(|b| *b == b'\n')) {
            let seg = buf.get(at..at + i)?;
            let line = if carry.is_empty() { seg.to_vec() } else { [carry.as_slice(), seg].concat() };
            if let Some(d) = judge_wide_line(&line, &names, &finders) {
                k.decisive.push_back((k.to, d));
            }
            k.to += line.len() as u64 + 1;
            carry.clear();
            at += i + 1;
        }
        carry.extend_from_slice(buf.get(at..)?);
        pos += n as u64;
    }
    let pending = if carry.is_empty() { None } else { judge_wide_line(&carry, &names, &finders) };
    let answer = k.decisive.front().map(|d| d.1).or(pending);
    let fp = defaults::num("transcript.evidence_fingerprint_bytes").max(1);
    let n = fp.min(k.to - k.from);
    let w_bytes = std::mem::size_of::<WideKept>() + k.decisive.len() * std::mem::size_of::<(u64, Decisive)>();
    if w_bytes as u64 <= defaults::num("transcript.tasks_cache_entry_max_bytes")
        && let (Some(head), Some(back)) = (digest_at(&f, k.from, n), digest_at(&f, k.to - n, n))
    {
        k.head = head;
        k.back = back;
        let ttl = defaults::num("transcript.tasks_cache_idle_ms");
        let exp = (ttl > 0).then(|| crate::health::now_ms().saturating_add(ttl));
        wide_cache().insert_with_ttl(key, k, w_bytes, exp);
    }
    Some(verdict(answer).unwrap_or(Ok(false)))
}

/// (entries kept, their estimated bytes) for the memory snapshot.
pub fn usage() -> (usize, u64) {
    let (c, w) = (cache(), wide_cache());
    (c.len() + w.len(), (c.bytes() + w.bytes()) as u64)
}
