//! Shared entry readers still need the outer type of a row larger than
//! lineMax. Keep the line buffer bounded and leave malformed rows unread.
use serde::Deserialize;
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::io::Read;

/// A streaming view of the rest of one oversized row. Never let the JSON
/// reader consume a byte of the next row, including on malformed input.
pub(super) struct RowTail<'a, R> {
    pub(super) reader: &'a mut R,
    pub(super) bytes: usize,
    pub(super) ended: bool,
}

impl<R: std::io::BufRead> std::io::Read for RowTail<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.ended {
            return Ok(0);
        }
        let mut n = 0;
        for (dest, &byte) in out.iter_mut().zip(self.reader.fill_buf()?) {
            *dest = byte;
            n += 1;
            if byte == b'\n' {
                self.ended = true;
                break;
            }
        }
        self.reader.consume(n);
        self.bytes += n;
        Ok(n)
    }
}

/// Observe only short outer keys and string values while serde validates and
/// discards the entire oversized row. Reading a key into a String via a map
/// visitor would allocate the whole key, regardless of the line limit.
struct TypeProbe<'a, R> {
    input: R,
    types: &'a [&'a str],
    token: Vec<u8>,
    limit: usize,
    depth: usize,
    depth_limit: usize,
    quoted: bool,
    escaped: bool,
    key: bool,
    type_key: bool,
    skip: bool,
}

impl<'a, R> TypeProbe<'a, R> {
    fn new(input: R, types: &'a [&'a str], depth_limit: usize) -> Self {
        // Each UTF-16 unit needs at most one JSON Unicode escape, plus the two quotes.
        let units = types.iter().copied().chain(["type"]).map(|s| s.encode_utf16().count()).max().unwrap_or_default();
        let limit = units * r"\u0000".len() + b"\"\"".len();
        Self {
            input,
            types,
            token: Vec::with_capacity(limit),
            limit,
            depth: 0,
            depth_limit,
            quoted: false,
            escaped: false,
            key: false,
            type_key: false,
            skip: false,
        }
    }

    fn observe(&mut self, b: u8) {
        if self.quoted {
            if self.depth == 1 && self.token.len() < self.limit {
                self.token.push(b);
            }
            if self.escaped {
                self.escaped = false;
            } else if b == b'\\' {
                self.escaped = true;
            } else if b == b'"' {
                self.quoted = false;
                if self.depth == 1 && (self.key || self.type_key) {
                    // A truncated token has no closing quote and can never match.
                    let word = serde_json::from_slice::<String>(&self.token).ok();
                    if self.key {
                        self.type_key = word.as_deref() == Some("type");
                        if self.type_key {
                            self.skip = false; // a duplicate type supersedes the earlier one, even when not a string
                        }
                    } else {
                        self.skip = word.is_some_and(|s| self.types.contains(&s.as_str()));
                    }
                }
            }
            return;
        }
        match b {
            b'"' => {
                self.quoted = true;
                self.token.clear();
                self.token.push(b);
            }
            b'{' | b'[' => {
                self.depth += 1;
                if self.depth == 1 {
                    self.key = b == b'{';
                }
            }
            b'}' | b']' => self.depth = self.depth.saturating_sub(1),
            b',' if self.depth == 1 => self.key = true,
            b':' if self.depth == 1 => self.key = false,
            _ => {}
        }
    }
}

impl<R: std::io::Read> std::io::Read for TypeProbe<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.input.read(out)?;
        for &b in out.iter().take(n) {
            self.observe(b);
            // IgnoredAny keeps one stack byte per nested array or object.
            // Stop validation at the line budget and drain the unread tail.
            if self.depth > self.depth_limit {
                return Ok(0);
            }
        }
        Ok(n)
    }
}

pub(super) fn oversized(types: &[&str], prefix: &[u8], tail: &mut impl Read, line_max: usize) -> Option<bool> {
    let mut probe = TypeProbe::new(prefix.chain(&mut *tail), types, line_max);
    let skip = match serde_json::from_reader::<_, serde::de::IgnoredAny>(&mut probe) {
        Ok(_) => probe.depth <= line_max && probe.skip,
        Err(e) if e.is_io() => return None,
        Err(_) => false,
    };
    std::io::copy(tail, &mut std::io::sink()).ok()?;
    Some(skip)
}

/// The fields the clear proof consumes. In particular file diffs, command
/// output, and image data are skipped by the streaming JSON parser.
#[derive(Clone, Copy)]
enum RolloutFields {
    Row,
    Payload,
    Item,
    Changes,
    Change,
}

#[derive(Clone, Copy)]
enum ReadBudget {
    Skip,
    Key(usize),
    Capture(usize),
    Overflow,
}

struct Projection {
    limit: usize,
    remaining: Cell<usize>,
    read: Cell<ReadBudget>,
    captured: RefCell<Vec<u8>>,
}

impl Projection {
    fn spend(&self, bytes: usize) -> bool {
        let Some(left) = self.remaining.get().checked_sub(bytes) else { return false };
        self.remaining.set(left);
        true
    }
}

struct ProjectionRead<'a, R> {
    input: R,
    projection: &'a Projection,
}

impl<R: Read> Read for ProjectionRead<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.input.read(out)?;
        let p = self.projection;
        match p.read.get() {
            ReadBudget::Key(left) => {
                let left = left.checked_sub(n).ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "rollout key exceeds projection budget")
                })?;
                p.read.set(ReadBudget::Key(left));
            }
            ReadBudget::Capture(left) if n <= left => {
                p.captured.borrow_mut().extend_from_slice(&out[..n]);
                p.read.set(ReadBudget::Capture(left - n));
            }
            ReadBudget::Capture(_) => p.read.set(ReadBudget::Overflow),
            _ => {}
        }
        Ok(n)
    }
}

struct Capture<'a>(&'a Projection);

impl<'de> DeserializeSeed<'de> for Capture<'_> {
    type Value = Option<Value>;

    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<Self::Value, D::Error> {
        let p = self.0;
        p.captured.borrow_mut().clear();
        p.read.set(ReadBudget::Capture(p.remaining.get()));
        let valid = IgnoredAny::deserialize(de);
        let read = p.read.replace(ReadBudget::Skip);
        valid?;
        if matches!(read, ReadBudget::Overflow) {
            return Ok(None);
        }
        let bytes = p.captured.borrow();
        p.spend(bytes.len());
        // The streaming validator may peek at one delimiter after a number.
        // Deserialize one value from the bounded capture, leaving that delimiter alone.
        serde_json::Deserializer::from_slice(&bytes).into_iter().next().transpose().map_err(D::Error::custom)
    }
}

struct ContentCount<'a>(&'a Projection);

impl<'de> DeserializeSeed<'de> for ContentCount<'_> {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<Value, D::Error> {
        de.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for ContentCount<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Codex content array")
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<Value, S::Error> {
        let mut count = 0;
        let mut fits = true;
        while items.next_element::<IgnoredAny>()?.is_some() {
            fits = fits && self.0.spend(b"null,".len());
            count += usize::from(fits);
        }
        Ok(if fits { Value::Array(vec![Value::Null; count]) } else { Value::Null })
    }
}

struct Project<'a>(RolloutFields, &'a Projection);

impl<'de> DeserializeSeed<'de> for Project<'_> {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<Value, D::Error> {
        de.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Project<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Codex rollout object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut fields: M) -> Result<Value, M::Error> {
        use RolloutFields::*;
        let Self(scope, p) = self;
        let mut out = Map::new();
        loop {
            p.read.set(ReadBudget::Key(p.limit));
            let key = fields.next_key::<String>();
            p.read.set(ReadBudget::Skip);
            let Some(key) = key? else { break };
            let field = (scope, key.as_str());
            let value = match field {
                (Row, "payload") => fields.next_value_seed(Project(Payload, p))?,
                (Payload, "item") => fields.next_value_seed(Project(Item, p))?,
                (Item, "changes") => fields.next_value_seed(Project(Changes, p))?,
                (Changes, _) => {
                    if !p.spend(key.len() + b"\"\":".len()) {
                        return Err(M::Error::custom("rollout changes exceed projection budget"));
                    }
                    fields.next_value_seed(Project(Change, p))?
                }
                (Payload, "content") => fields.next_value_seed(ContentCount(p))?,
                (Payload, "output" | "internal_chat_message_metadata_passthrough") => {
                    fields.next_value_seed(Capture(p))?.unwrap_or(Value::Null)
                }
                (Payload, "arguments" | "action" | "input") => match fields.next_value_seed(Capture(p))? {
                    Some(value) => value,
                    None => {
                        out.insert("work_not_judged".into(), Value::Bool(true));
                        Value::Null
                    }
                },
                (Row, "type" | "timestamp")
                | (Payload, "type" | "turn_id" | "role" | "call_id" | "name")
                | (Item, "type" | "agent_thread_id" | "kind" | "agent_path" | "readOnlyHint" | "command" | "cwd" | "tool")
                | (Change, "move_path") => fields.next_value_seed(Capture(p))?.ok_or_else(|| M::Error::custom("rollout field exceeds projection budget"))?,
                _ => {
                    fields.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if out.insert(key, value).is_some() {
                return Err(M::Error::custom("duplicate field in Codex rollout projection"));
            }
        }
        if matches!(scope, Payload) && out.get("type").and_then(Value::as_str) != Some("function_call_output") {
            out.remove("output");
        }
        if matches!(scope, Payload) && out.contains_key("work_not_judged") {
            for field in ["arguments", "action", "input"] {
                out.remove(field);
            }
        }
        Ok(Value::Object(out))
    }
}

fn known_rollout_row(row: &Value) -> bool {
    let payload = &row["payload"];
    match (row["type"].as_str(), payload["type"].as_str()) {
        (Some("event_msg"), Some("item_completed")) => matches!(payload["item"]["type"].as_str(),
            Some("FileChange" | "CommandExecution" | "SubAgentActivity" | "Reasoning" | "CollabAgentToolCall" |
                "AgentMessage" | "UserMessage" | "ContextCompaction" | "ImageView" | "Extension" | "HookPrompt" |
                "WebSearch" | "Plan" | "McpToolCall" | "DynamicToolCall" | "ImageGeneration")),
        (Some("event_msg"), Some("token_count" | "task_started" | "task_complete" | "turn_aborted" | "user_message" |
            "thread_settings_applied")) => true,
        (Some("response_item"), Some("message")) => matches!(payload["role"].as_str(), Some("user" | "developer" | "assistant")),
        (Some("response_item"), Some("function_call" | "custom_tool_call" | "local_shell_call" | "function_call_output" |
            "custom_tool_call_output" | "reasoning" | "additional_tools" | "configuration_update")) => true,
        (Some("session_meta" | "turn_context" | "world_state" | "token_usage_record"), _) => payload.is_object(),
        _ => false,
    }
}

pub(super) fn oversized_rollout(prefix: &[u8], tail: &mut impl Read, line_max: usize) -> Option<Option<String>> {
    // Serde's IgnoredAny validates JSON syntax but can skip invalid UTF-8 in a discarded string.
    let input = RolloutUtf8 { input: prefix.chain(&mut *tail), pending: [0; 4], len: 0 };
    let limit = (crate::defaults::num("auto_rotate.rollout_projection_bytes") as usize).min(line_max);
    let projection = Projection { limit, remaining: Cell::new(limit), read: Cell::new(ReadBudget::Skip), captured: RefCell::default() };
    let input = std::io::BufReader::new(TypeProbe::new(input, &[], limit));
    let mut de = serde_json::Deserializer::from_reader(ProjectionRead { input, projection: &projection });
    let row = Project(RolloutFields::Row, &projection).deserialize(&mut de).and_then(|row| de.end().map(|()| row));
    let row = match row {
        Ok(row) if known_rollout_row(&row) => serde_json::to_string(&row).ok().filter(|line| line.len() <= line_max),
        Err(e) if e.io_error_kind().is_some_and(|kind| kind != std::io::ErrorKind::InvalidData) => return None,
        _ => None,
    };
    std::io::copy(tail, &mut std::io::sink()).ok()?;
    Some(row)
}

struct RolloutUtf8<R> {
    input: R,
    pending: [u8; 4],
    len: usize,
}

impl<R: Read> Read for RolloutUtf8<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid rollout UTF-8");
        let n = self.input.read(out)?;
        if n == 0 && self.len != 0 {
            return Err(invalid());
        }
        for &b in &out[..n] {
            if self.len == 0 && b.is_ascii() {
                continue;
            }
            self.pending[self.len] = b;
            self.len += 1;
            let width = self.pending[0].leading_ones() as usize;
            if !(2..=4).contains(&width) {
                return Err(invalid());
            }
            if self.len == width {
                std::str::from_utf8(&self.pending[..width]).map_err(|_| invalid())?;
                self.len = 0;
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static ALLOCATOR: crate::memstat::Counting = crate::memstat::Counting;

    #[test]
    fn oversized_rollout_skips_actual_output_and_message_with_bounded_allocations() {
        let limit = crate::defaults::num("script.read_max_bytes") as usize;
        let body = "x".repeat(limit * 2);
        let output = format!(r#"{{"type":"response_item","payload":{{"output":"{{\"task_name\":null,\"data\":\"{body}\"}}","type":"function_call_output","call_id":"spawn"}}}}"#);
        let message = format!(r#"{{"type":"response_item","payload":{{"content":[{{"type":"input_text","text":"{body}"}}],"role":"user","type":"message"}}}}"#);
        crate::memstat::configure_measure(true, 1);
        let verdicts = [(&output, "function_call_output"), (&message, "message")].map(|(row, kind)| {
            let (row, delta) = crate::mem::measure(|| oversized_rollout(&[], &mut row.as_bytes(), limit));
            let peak = delta.unwrap().peak;
            let projected: Value = serde_json::from_str(&row.unwrap().unwrap()).unwrap();
            assert_eq!(projected["payload"]["type"], kind);
            eprintln!("{kind} peak allocation: {peak} bytes");
            peak
        });
        assert!(verdicts.into_iter().all(|peak| peak < limit as u64), "peak allocations: {verdicts:?}, budget: {limit}");
    }

    #[test]
    fn oversized_replay_rows_with_excessive_nesting_stay_unread_and_drain_only_one_line() {
        let deep = format!("{}0{}", "[".repeat(100_000), "]".repeat(100_000));
        let text = format!("{{\"type\":\"api-request-blob\",\"data\":{deep}}}\nnext\n");
        let mut input = text.as_bytes();
        let mut tail = RowTail { reader: &mut input, bytes: 0, ended: false };
        assert_eq!(oversized(&["api-request-blob"], &[], &mut tail, 16), Some(false));
        assert_eq!(input, b"next\n");
    }

    #[test]
    fn oversized_replay_rows_bound_storage_for_long_keys_and_types() {
        let huge = "x".repeat(1_000_000);
        for (text, skip) in [
            (format!(r#"{{"type":"{huge}"}}"#), false),
            (format!(r#"{{"{huge}":0,"type":"api-request-blob"}}"#), true),
            (format!(r#"{{"type":"api-request-blob","type":"{huge}"}}"#), false),
            (format!(r#"{{"type":"api-request-blob","{huge}":0,"type":null}}"#), false),
            (format!(r#"{{"type":"{huge}","nested":{{"type":"api-request-blob"}}}}"#), false),
        ] {
            let mut probe = TypeProbe::new(text.as_bytes(), &["api-request-blob"], 16);
            let capacity = probe.token.capacity();
            serde_json::from_reader::<_, serde::de::IgnoredAny>(&mut probe).unwrap();
            assert_eq!(probe.skip, skip);
            assert_eq!(probe.token.capacity(), capacity);
            assert!(capacity < huge.len());
        }
    }
}
