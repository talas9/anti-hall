//! The clear recap: after a clear the owner sees the last few answers again, each with the question it answers.
//!
//! The only place that selects and renders them. The `auto_rotate` job captures from the transcript path the Stop check recorded (in
//! the request, or in the note of a typed `/clear`) and keeps the rendered text beside the rotation markers, mode 0600, one file per chat (per folder
//! for terminals), overwritten by the next capture and removed by the `maintain` job once it is `clear_recap.keep_s` old. The hooks only
//! show that text. Every text, limit, list and file name is in `engine/defaults/clear_recap.toml`. An error here never stops, repeats or
//! loses a clear or its resume prompt: it is logged, counted and ignored.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep: an unreadable transcript or state
// file means no recap, never a failed clear.
use super::*;
use crate::checks::git::util::Settings;
use crate::checks::guardkit::settings;
use std::io::{Read, Seek, SeekFrom};

/// How a chat the engine cleared shows the recap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Not shown.
    Off,
    /// A trigger prompt the chat's own hook blocks.
    Blocked,
    /// Appended to the resume prompt.
    Resume,
}

/// The settings (`clearRecap.*`) as read for one run.
#[derive(Debug, Clone, Copy)]
pub struct Cfg {
    /// The feature is on.
    pub on: bool,
    /// Question and answer pairs shown.
    pub answers: usize,
    /// The most characters shown.
    pub max_chars: usize,
    /// The newest answer comes last.
    pub oldest_first: bool,
    /// Claude chats.
    pub claude: Channel,
    /// Codex chats.
    pub codex: Channel,
    /// Terminal sessions show a SessionStart message.
    pub terminal: bool,
    /// Answers of the sessions before this one fill up what it does not have (a chat; never a terminal).
    pub carry: bool,
}

impl Cfg {
    /// The feature switched off.
    #[must_use]
    pub fn off() -> Cfg {
        Cfg { on: false, answers: 0, max_chars: 0, oldest_first: true, claude: Channel::Off, codex: Channel::Off, terminal: false, carry: false }
    }

    /// The effective settings of `st`.
    #[must_use]
    pub fn load(st: &Settings) -> Cfg {
        // an older plugin has no such table: the feature is off
        if !defaults::has("clear_recap.set_enabled") || !settings::get_bool(st, defaults::raw("clear_recap.set_enabled")) {
            return Cfg::off();
        }
        let num = |k: &str| settings::get_num(st, defaults::raw(k)).max(0.0) as usize;
        let word = |k: &str| settings::get_enum(st, defaults::raw(k));
        let channel = |k: &str| match word(k).as_str() {
            "blocked_prompt" => Channel::Blocked,
            "resume_prompt" => Channel::Resume,
            _ => Channel::Off,
        };
        Cfg {
            on: true,
            answers: num("clear_recap.set_answers"),
            max_chars: num("clear_recap.set_max_chars"),
            oldest_first: word("clear_recap.set_order") != "newest_first",
            claude: channel("clear_recap.set_claude_channel"),
            codex: channel("clear_recap.set_codex_channel"),
            terminal: word("clear_recap.set_terminal_channel") == "system_message",
            carry: true,
        }
    }

    /// The same settings for a terminal session. Its recap file is found by the folder, which several terminals may share, so nothing of
    /// an earlier session is carried over; and the host shows its message joined with the other start messages, so it is shorter.
    fn terminals(&self) -> Cfg {
        Cfg { carry: false, max_chars: self.max_chars.min(defaults::num("clear_recap.terminal_max_chars") as usize), ..*self }
    }

    fn chat(&self, codex: bool) -> Channel {
        if codex { self.codex } else { self.claude }
    }
}

// ---- selection -------------------------------------------------------------------------------------------------------------

enum Row {
    /// A question the owner typed.
    Owner { ts: String, text: String },
    /// Anything else that asks the model to go on (mail, a task notification, a poke): what follows is a later report.
    Split,
    /// Assistant text that closes a turn, and when it was written.
    Closing { ts: String, text: String },
}

/// One question and what answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The question's time, as the transcript wrote it.
    pub ts: String,
    /// The time of the newest answer text shown, written the same way (empty: the transcript names none).
    pub at: String,
    /// The question, shortened to `clear_recap.question_max_chars`.
    pub q: String,
    /// `(written after the first reply, text)`, in the order written.
    pub parts: Vec<(bool, String)>,
}

/// The text of a message's content: a string, or its text blocks. `None` when it carries a tool result.
fn content_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let kind = |b: &Value| b.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
            if blocks.iter().any(|b| kind(b) == "tool_result") {
                return None;
            }
            Some(blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
        }
        _ => Some(String::new()),
    }
}

fn excluded(text: &str) -> bool {
    let t = text.trim_start();
    t.is_empty() || defaults::list("clear_recap.exclude_prefixes").iter().any(|p| t.starts_with(p))
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key) == Some(&Value::Bool(true))
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The open assistant message of a Claude transcript: one `message.id` is spread over several rows.
#[derive(Default)]
struct Message {
    id: String,
    ts: String,
    texts: Vec<String>,
    closed: bool,
}

impl Message {
    fn flush(&mut self, out: &mut Vec<Row>) {
        let m = std::mem::take(self);
        let text = m.texts.join("\n\n");
        if m.closed && !text.trim().is_empty() {
            out.push(Row::Closing { ts: m.ts, text });
        }
    }
}

fn claude_rows(lines: &[Value]) -> Vec<Row> {
    let mut out = vec![];
    let mut open = Message::default();
    let ends = defaults::list("clear_recap.end_reasons");
    for row in lines {
        if flag(row, "isSidechain") || flag(row, "isCompactSummary") || flag(row, "isVisibleInTranscriptOnly") {
            continue;
        }
        let origin = row.get("origin").map(|o| str_of(o, "kind")).filter(|k| !k.is_empty());
        match str_of(row, "type") {
            "assistant" => {
                let Some(msg) = row.get("message") else { continue };
                if str_of(msg, "model") == defaults::text("clear_recap.synthetic_model") {
                    continue;
                }
                let id = str_of(msg, "id");
                if id.is_empty() || id != open.id {
                    open.flush(&mut out);
                    open.id = id.to_string();
                }
                open.closed |= ends.contains(&str_of(msg, "stop_reason"));
                for b in msg.get("content").and_then(Value::as_array).into_iter().flatten() {
                    if str_of(b, "type") == "text" && !str_of(b, "text").trim().is_empty() {
                        open.texts.push(str_of(b, "text").to_string());
                        open.ts = str_of(row, "timestamp").to_string();
                    }
                }
            }
            "user" => {
                let Some(text) = row.get("message").and_then(|m| content_text(m.get("content")?)) else { continue };
                open.flush(&mut out);
                let meta = flag(row, "isMeta");
                let typed = origin == Some("human") || (origin.is_none() && str_of(row, "promptSource") == "sdk");
                if !meta && typed && !excluded(&text) {
                    out.push(Row::Owner { ts: str_of(row, "timestamp").to_string(), text });
                } else if !meta || origin.is_some() {
                    out.push(Row::Split); // a meta row with no origin (a Stop hold's feedback) keeps the group whole
                }
            }
            "attachment" => {
                let Some(a) = row.get("attachment").filter(|a| str_of(a, "type") == "queued_command") else { continue };
                open.flush(&mut out);
                let origin = a.get("origin").map(|o| str_of(o, "kind")).filter(|k| !k.is_empty());
                let text = a.get("prompt").and_then(content_text).unwrap_or_default();
                if str_of(a, "commandMode") == "prompt" && !flag(a, "isMeta") && origin.is_none_or(|o| o == "human") && !excluded(&text) {
                    out.push(Row::Owner { ts: str_of(row, "timestamp").to_string(), text });
                } else {
                    out.push(Row::Split);
                }
            }
            _ => {}
        }
    }
    open.flush(&mut out);
    out
}

fn codex_rows(lines: &[Value]) -> Vec<Row> {
    let mut out = vec![];
    for row in lines {
        let Some(p) = row.get("payload") else { continue };
        let ts = str_of(row, "timestamp").to_string();
        match (str_of(row, "type"), str_of(p, "type")) {
            ("event_msg", "item_completed") => {
                let Some(item) = p.get("item").filter(|i| str_of(i, "type") == "UserMessage") else { continue };
                let text = item.get("content").and_then(content_text).unwrap_or_default();
                out.push(if excluded(&text) { Row::Split } else { Row::Owner { ts, text } });
            }
            ("response_item", "message") if str_of(p, "role") == "assistant" && str_of(p, "phase") == defaults::text("clear_recap.codex_final_phase") => {
                let text = p.get("content").and_then(content_text).unwrap_or_default();
                if !text.trim().is_empty() {
                    out.push(Row::Closing { ts, text });
                }
            }
            _ => {}
        }
    }
    out
}

/// A question group being read: the owner's messages and the closing texts (time, text) of each segment after them.
struct Group {
    ts: String,
    q: Vec<String>,
    segments: Vec<Vec<(String, String)>>,
}

impl Group {
    fn answered(&self) -> bool {
        self.segments.iter().any(|s| !s.is_empty())
    }

    /// Direct: every closing text of the segment of the first reply. Later: the last one after it that is long enough to be a report (a
    /// short text after the report, as a Stop hold causes, does not hide it).
    fn item(mut self, caps: &Caps) -> Option<Item> {
        self.segments.retain(|s| !s.is_empty());
        let mut segments = self.segments.into_iter();
        let mut at = String::new();
        let mut parts = vec![];
        for (ts, text) in segments.next()? {
            at = ts;
            parts.push((false, text));
        }
        let report = defaults::num("clear_recap.min_report_chars") as usize;
        if let Some((ts, later)) = segments.flatten().rfind(|t| width(&t.1) >= report) {
            at = ts;
            parts.push((true, later));
        }
        for p in &mut parts {
            p.1 = take(p.1.trim(), caps.part).to_string(); // nothing past the whole budget is ever shown
        }
        Some(Item { ts: self.ts, at, q: shorten(&self.q.join("\n\n"), caps.question), parts })
    }
}

#[derive(Clone, Copy)]
struct Caps {
    question: usize,
    part: usize,
}

/// The last `keep` answered questions of a transcript's parsed lines.
pub fn select(lines: &[Value], codex: bool, keep: usize, max_chars: usize) -> Vec<Item> {
    let rows = if codex { codex_rows(lines) } else { claude_rows(lines) };
    let caps = Caps { question: defaults::num("clear_recap.question_max_chars") as usize, part: max_chars + 1 };
    let mut items = vec![];
    let mut group: Option<Group> = None;
    for row in rows {
        match row {
            Row::Owner { ts, text } => match group.as_mut() {
                // messages nothing answered yet are one question
                Some(g) if !g.answered() => {
                    g.q.push(text);
                    g.segments = vec![vec![]];
                }
                _ => {
                    items.extend(group.take().and_then(|g| g.item(&caps)));
                    group = Some(Group { ts, q: vec![text], segments: vec![vec![]] });
                }
            },
            Row::Split => {
                if let Some(g) = group.as_mut().filter(|g| g.segments.last().is_some_and(|s| !s.is_empty())) {
                    g.segments.push(vec![]);
                }
            }
            Row::Closing { ts, text } => {
                if let Some(s) = group.as_mut().and_then(|g| g.segments.last_mut()) {
                    s.push((ts, text));
                }
            }
        }
    }
    items.extend(group.and_then(|g| g.item(&caps)));
    let from = items.len().saturating_sub(keep);
    items.split_off(from)
}

// ---- rendering -------------------------------------------------------------------------------------------------------------

/// The length as the chat counts it (UTF-16 units).
fn width(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The longest start of `s` that is at most `max` units wide; never splits a character.
fn take(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (at, c) in s.char_indices() {
        used += c.len_utf16();
        if used > max {
            return s.get(..at).unwrap_or(s);
        }
    }
    s
}

fn shorten(q: &str, max: usize) -> String {
    let q = q.trim();
    if width(q) <= max {
        return q.to_string();
    }
    let mark = defaults::text("clear_recap.short_mark");
    format!("{}{mark}", take(q, max.saturating_sub(width(mark))))
}

/// The start of `s` that fits, ended at a line end where there is one.
fn cut(s: &str, max: usize) -> &str {
    let head = take(s, max);
    match head.rsplit_once('\n') {
        Some((lines, _)) if !lines.is_empty() => lines,
        _ => head,
    }
}

fn label(part: &(bool, String)) -> &'static str {
    defaults::text(if part.0 { "clear_recap.later_label" } else { "clear_recap.answer_label" })
}

fn asked(q: &str) -> String {
    format!("{}\n{q}", defaults::text("clear_recap.question_label"))
}

fn cut_line(path: &str) -> String {
    defaults::fill_once(defaults::text("clear_recap.cut_line"), &[("path", &path)])
}

/// The units a cut item needs besides its question and its answer text: the labels and the cut line.
fn frame(item: &Item, path: &str) -> usize {
    width(&asked("")) + item.parts.first().map_or(0, |p| width(label(p)) + 2) + width(&cut_line(path)) + 1
}

/// One question with its answers in at most `room` units, or as many of them as fit (the longest first reply first).
fn block(item: &Item, room: usize, path: &str) -> String {
    let cut_line = cut_line(path);
    let mut question = asked(&item.q);
    let full: usize = width(&question) + item.parts.iter().map(|p| width(label(p)) + width(&p.1) + 2).sum::<usize>();
    let mut shown: Vec<usize> = item.parts.iter().map(|p| width(&p.1)).collect();
    if full > room {
        // the question never takes more than half of what the answer needs too
        question = asked(&shorten(&item.q, room.saturating_sub(frame(item, path)) / 2));
        let mut order: Vec<_> = item.parts.iter().zip(shown.iter_mut()).collect();
        order.sort_by_key(|(part, _)| (part.0, std::cmp::Reverse(width(&part.1))));
        let mut left = room.saturating_sub(width(&question) + width(&cut_line) + 1);
        for (part, units) in order {
            let over = width(label(part)) + 2;
            *units = width(&part.1).min(left.saturating_sub(over));
            left = left.saturating_sub(if *units == 0 { 0 } else { *units + over });
        }
    }
    let mut out = question;
    let mut clipped = false;
    for (part, max) in item.parts.iter().zip(shown) {
        let text = if max < width(&part.1) { cut(&part.1, max) } else { &part.1 };
        clipped |= text.len() < part.1.len();
        if !text.is_empty() {
            out = format!("{out}\n{}\n{text}", label(part));
        }
    }
    if clipped { format!("{out}\n{cut_line}") } else { out }
}

/// `ts` in the local time zone, as `clear_recap.time_format` writes it; `None` for a time the transcript did not write in full.
fn local(ts: &str) -> Option<String> {
    let t: Value = serde_json::from_str(&crate::script::hostlib::local_time(crate::isotime::iso_ms(ts)?)).ok()?;
    let two = |k: &str| t.get(k).and_then(Value::as_i64).map(|n| format!("{n:02}"));
    let (year, month, day, hour, minute) = (two("year")?, two("month")?, two("day")?, two("hour")?, two("minute")?);
    Some(defaults::render("clear_recap.time_format", &[("year", &year), ("month", &month), ("day", &day), ("hour", &hour), ("minute", &minute)]))
}

/// The first line. In a terminal it names the time of the newest answer: terminals of one folder share the note of a clear, so the owner can
/// tell answers of another one.
fn header(items: &[Item], cfg: &Cfg) -> String {
    match items.last().filter(|_| !cfg.carry).and_then(|i| local(&i.at)) {
        Some(time) => defaults::render("clear_recap.terminal_header", &[("time", &time)]),
        None => defaults::text("clear_recap.header").to_string(),
    }
}

/// The notice: `header` and the questions with their answers, the newest ones first to get room.
pub fn render(items: &[Item], header: &str, max_chars: usize, oldest_first: bool, path: &str) -> String {
    if items.is_empty() {
        return String::new();
    }
    let omitted = defaults::fill_once(defaults::text("clear_recap.omitted_line"), &[("path", &path)]);
    let min_older = defaults::num("clear_recap.min_older_chars") as usize;
    let reserve = if items.len() > 1 { width(&omitted) + 2 } else { 0 };
    let mut left = max_chars.saturating_sub(width(header) + reserve);
    let mut blocks: Vec<String> = vec![];
    let mut dropped = false;
    for (n, item) in items.iter().rev().enumerate() {
        let room = left.saturating_sub(2);
        let whole = block(item, usize::MAX, path);
        let text = if width(&whole) <= room {
            whole
        } else if n == 0 || room >= frame(item, path) + width(&item.q) + min_older {
            block(item, room, path)
        } else {
            dropped = true;
            break;
        };
        left = left.saturating_sub(width(&text) + 2);
        blocks.push(text);
    }
    if dropped {
        blocks.push(omitted);
    }
    if oldest_first {
        blocks.reverse();
    }
    // the blocks were cut to fit, each with its line; only a path longer than the whole limit leaves this something to cut, marked too
    shorten(&format!("{header}\n\n{}", blocks.join("\n\n")), max_chars)
}

// ---- the file --------------------------------------------------------------------------------------------------------------

fn path_of(dir: &Path, key: &str) -> PathBuf {
    dir.join(file_name("clear_recap.file_prefix", key))
}

fn read(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
    if meta.len() > defaults::num("clear_recap.file_max_bytes") {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Write a recap file, readable by its owner alone (it holds conversation text).
fn save(path: &Path, v: &Value) -> std::io::Result<()> {
    crate::atomic::write_styled(path, v.to_string(), crate::atomic::Style { mode: Some(0o600), ..Default::default() })
}

fn to_json(i: &Item, sid: &str) -> Value {
    json!({"sessionId": sid, "ts": i.ts, "at": i.at, "q": i.q, "parts": i.parts.iter().map(|(l, t)| json!({"later": l, "text": t})).collect::<Vec<_>>()})
}

fn from_json(v: &Value) -> Item {
    let parts = v.get("parts").and_then(Value::as_array).into_iter().flatten().map(|p| (flag(p, "later"), str_of(p, "text").to_string())).collect();
    Item { ts: str_of(v, "ts").to_string(), at: str_of(v, "at").to_string(), q: str_of(v, "q").to_string(), parts }
}

/// The complete JSON lines in the last `clear_recap.read_max_bytes` of a transcript.
fn tail(path: &str) -> Option<Vec<Value>> {
    let len = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?.len(); // before the open: a pipe would block it
    let mut f = std::fs::File::open(path).ok()?;
    let start = len.saturating_sub(defaults::num("clear_recap.read_max_bytes"));
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![];
    f.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // a tail that begins inside a line loses that line
    Some(text.lines().skip(usize::from(start > 0)).filter_map(|l| serde_json::from_str(l).ok()).collect())
}

fn count(outcome: &str) {
    crate::metrics::bump(defaults::text("clear_recap.metric"), &[("outcome", outcome)]);
}

fn failed(why: &str) {
    count("failed");
    crate::health::log_event(defaults::text("clear_recap.log_kind"), "failed", why);
}

/// Run `f`; a panic is logged and gives `none`, so it never reaches the clear or the resume prompt.
fn guarded<T>(none: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        failed(defaults::text("clear_recap.log_panic"));
        none
    })
}

/// Remove the recap files (and what a killed write left of one) that were last written `clear_recap.keep_s` ago or earlier.
pub fn sweep(home: &Path) -> usize {
    if !defaults::has("clear_recap.keep_s") {
        return 0;
    }
    let prefixes = [defaults::text("clear_recap.file_prefix"), defaults::text("clear_recap.shown_prefix")];
    crate::tmpsweep::sweep(&dir_of(home), &prefixes, defaults::secs("clear_recap.keep_s"), std::time::SystemTime::now())
}

/// Read the last answers of `transcript` and keep them as the recap of `key`. In a chat, answers of the sessions before this one, kept in
/// the same file, fill up what this one does not have. The path of the recap when there is something to show.
pub fn capture(dir: &Path, key: &str, transcript: &str, sid: &str, codex: bool, cfg: &Cfg, now_ms: u64) -> Option<PathBuf> {
    guarded(None, || capture_inner(dir, key, transcript, sid, codex, cfg, now_ms))
}

fn capture_inner(dir: &Path, key: &str, transcript: &str, sid: &str, codex: bool, cfg: &Cfg, now_ms: u64) -> Option<PathBuf> {
    let mtime = mtime_ms(transcript)?;
    let Some(lines) = tail(transcript) else {
        failed(defaults::text("clear_recap.log_unreadable"));
        return None;
    };
    let path = path_of(dir, key);
    let old = read(&path).unwrap_or(Value::Null);
    let same = str_of(&old, "sessionId") == sid;
    let list = |k: &str| old.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut carried = if cfg.carry { list("carried") } else { vec![] };
    if cfg.carry && !same {
        carried.extend(list("items"));
    }
    carried.drain(..carried.len().saturating_sub(cfg.answers));
    let items = select(&lines, codex, cfg.answers, cfg.max_chars);
    let mut all: Vec<Item> = carried.iter().map(from_json).chain(items.iter().cloned()).collect();
    all.drain(..all.len().saturating_sub(cfg.answers));
    let text = render(&all, &header(&all, cfg), cfg.max_chars, cfg.oldest_first, transcript);
    let nonce = if same && !str_of(&old, "nonce").is_empty() {
        str_of(&old, "nonce").to_string()
    } else {
        let seed = [key, sid, &now_ms.to_string(), &std::process::id().to_string()].join("|");
        let hash = crate::checks::emit_dedupe::sha1_hex(seed.as_bytes());
        hash.chars().take(defaults::num("clear_recap.nonce_chars") as usize).collect()
    };
    let mut file = json!({"key": key, "sessionId": sid, "nonce": nonce, "capturedAt": now_ms, "transcriptMtime": mtime,
        "items": items.iter().map(|i| to_json(i, sid)).collect::<Vec<_>>(), "carried": carried, "text": text});
    if same && let Some(at) = old.get("triggeredAt") {
        set(&mut file, "triggeredAt", at.clone());
    }
    if let Err(e) = save(&path, &file) {
        failed(&e.to_string());
        return None;
    }
    count(if all.is_empty() { "empty" } else { "captured" });
    (!all.is_empty()).then_some(path)
}

// ---- after the clear -------------------------------------------------------------------------------------------------------

/// Capture for a request the job is about to clear, and note on its marker where the recap is and how it is shown.
pub(super) fn attach(dir: &Path, id: &str, req: &Map<String, Value>, marker: &mut Value, cfg: &Cfg, now_ms: u64) {
    let codex = req.get("codex") == Some(&Value::Bool(true));
    let channel = cfg.chat(codex);
    let text = |k: &str| req.get(k).and_then(Value::as_str);
    let (Some(transcript), Some(sid)) = (text("transcript"), text("sessionId")) else { return };
    if !cfg.on || channel == Channel::Off {
        return;
    }
    if let Some(path) = capture(dir, id, transcript, sid, codex, cfg, now_ms) {
        set(marker, "recap", json!(path.to_string_lossy()));
        set(marker, "recapVia", json!(if channel == Channel::Blocked { "blocked_prompt" } else { "resume_prompt" }));
    }
}

/// What the resume of a cleared chat does about its recap.
pub(super) enum Step {
    /// The trigger is out and its hook has not reported yet: the next run looks again.
    Wait,
    /// Send the resume prompt, with this appended when the recap travels with it.
    Go(Option<String>),
}

/// Send the trigger to `id` with the nonce of `recap`; false when it surely did not go out.
fn trigger(id: &str, recap: &Value, base_env: &HashMap<String, String>) -> bool {
    let text = defaults::render("clear_recap.trigger", &[("chat", &id), ("nonce", &str_of(recap, "nonce"))]);
    let sent = prompt(id, &text, base_env, &FileSink);
    let out = sent.call.ok || in_doubt(&sent);
    if out {
        count("triggered")
    } else {
        failed(&why(&sent))
    }
    out
}

/// Whether the hook reported this recap shown.
fn shown(dir: &Path, id: &str, recap: &Value) -> bool {
    read(&dir.join(file_name("clear_recap.shown_prefix", id))).is_some_and(|r| str_of(&r, "nonce") == str_of(recap, "nonce"))
}

/// The recap step before the resume prompt of chat `id`; whatever fails here, the resume prompt goes out.
pub(super) fn step(dir: &Path, id: &str, marker: &Map<String, Value>, now_ms: u64, base_env: &HashMap<String, String>) -> Step {
    if !marker.contains_key("recap") {
        return Step::Go(None);
    }
    guarded(Step::Go(None), || step_inner(dir, id, marker, now_ms, base_env))
}

fn step_inner(dir: &Path, id: &str, marker: &Map<String, Value>, now_ms: u64, base_env: &HashMap<String, String>) -> Step {
    let Some(recap) = marker.get("recap").and_then(Value::as_str).and_then(|p| read(Path::new(p))) else { return Step::Go(None) };
    if str_of(&recap, "text").is_empty() {
        return Step::Go(None);
    }
    let appended = || {
        count("appended");
        Step::Go(Some(defaults::fill_once(defaults::text("clear_recap.resume_appendix"), &[("recap", &str_of(&recap, "text"))])))
    };
    if marker.get("recapVia").and_then(Value::as_str) != Some("blocked_prompt") {
        return appended();
    }
    if shown(dir, id, &recap) {
        return Step::Go(None);
    }
    if let Some(at) = marker.get("recapAt").and_then(Value::as_u64) {
        // a clock set back must not hold the prompt
        let waited = now_ms.checked_sub(at).is_none_or(|w| w >= defaults::num("clear_recap.receipt_wait_ms"));
        return if waited { appended() } else { Step::Wait };
    }
    if note_job(dir, id, marker, &[("recapAt", json!(now_ms))]).is_err() || !trigger(id, &recap, base_env) {
        return appended();
    }
    Step::Wait
}

// ---- a /clear the owner typed ----------------------------------------------------------------------------------------------

/// One note of a clear the owner types, and what is due for it.
struct Note {
    key: String,
    transcript: String,
    sid: String,
    codex: bool,
    /// Typed in a terminal.
    terminal: bool,
    /// The chat to trigger: the new context has read the note and the chat cannot show a SessionStart message.
    trigger: bool,
    /// The recap is missing or older than the transcript.
    capture: bool,
}

fn notes(dir: &Path, cfg: &Cfg, now_ms: u64) -> Vec<Note> {
    let mut out = vec![];
    if !cfg.on {
        return out;
    }
    for (hash, path) in files_with(dir, "auto_rotate.owner_prefix") {
        let Some(n) = read_object(&path) else { continue };
        let text = |k: &str| n.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let ms = |k: &str| n.get(k).and_then(Value::as_u64);
        let (transcript, sid, chat) = (text("transcript"), text("sessionId"), text("chat"));
        let codex = n.get("codex") == Some(&Value::Bool(true));
        let blocked = !chat.is_empty() && cfg.chat(codex) == Channel::Blocked;
        if transcript.is_empty() || !(cfg.terminal || blocked) {
            continue;
        }
        let terminal = chat.is_empty();
        let key = if terminal { hash } else { chat };
        // read last: this runs on the scheduler's tick, over every note kept
        let recap = || read(&path_of(dir, &key)).filter(|r| str_of(r, "sessionId") == sid);
        if let Some(consumed) = ms("consumedAt") {
            // typed in a chat: its hook marked the note `typed`, and only the trigger can show the recap there
            let due = blocked
                && n.get("typed") == Some(&Value::Bool(true))
                && now_ms.saturating_sub(consumed) < defaults::num("auto_rotate.marker_max_age_ms")
                && recap().is_some_and(|r| r.get("triggeredAt").is_none() && !str_of(&r, "text").is_empty() && !shown(dir, &key, &r));
            if due {
                out.push(Note { key, transcript, sid, codex, terminal, trigger: true, capture: false });
            }
            continue;
        }
        if ms("writtenAt").is_none_or(|w| now_ms.saturating_sub(w) >= defaults::num("auto_rotate.owner_max_age_ms")) {
            continue;
        }
        let Some(mtime) = mtime_ms(&transcript) else { continue };
        let quiet = (now_ms as f64) - mtime >= defaults::num("clear_recap.note_quiet_ms") as f64;
        if quiet && recap().is_none_or(|r| r.get("transcriptMtime").and_then(Value::as_f64).is_none_or(|m| m < mtime)) {
            out.push(Note { key, transcript, sid, codex, terminal, trigger: false, capture: true });
        }
    }
    out
}

/// Keep the recap of every noted session current, and trigger the one whose `/clear` was typed in a chat (`send`: sends are allowed).
pub(super) fn typed(dir: &Path, cfg: &Cfg, now_ms: u64, send: bool, base_env: &HashMap<String, String>) {
    guarded((), || typed_inner(dir, cfg, now_ms, send, base_env));
}

fn typed_inner(dir: &Path, cfg: &Cfg, now_ms: u64, send: bool, base_env: &HashMap<String, String>) {
    for n in notes(dir, cfg, now_ms) {
        if n.capture {
            let cfg = if n.terminal { cfg.terminals() } else { *cfg };
            capture(dir, &n.key, &n.transcript, &n.sid, n.codex, &cfg, now_ms);
        }
        if n.trigger && send {
            let path = path_of(dir, &n.key);
            let Some(mut recap) = read(&path) else { continue };
            set(&mut recap, "triggeredAt", json!(now_ms));
            if save(&path, &recap).is_ok() {
                trigger(&n.key, &recap, base_env); // once: a refused trigger is logged, never repeated
            }
        }
    }
}

/// Whether [`typed`] has something to do.
pub(super) fn typed_due(dir: &Path, cfg: &Cfg, now_ms: u64) -> bool {
    cfg.on && guarded(false, || !notes(dir, cfg, now_ms).is_empty())
}

#[cfg(test)]
mod tests;
