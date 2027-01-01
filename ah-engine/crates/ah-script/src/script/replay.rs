//! Shared entry readers still need the outer type of a row larger than
//! lineMax. Keep the line buffer bounded and leave malformed rows unread.
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};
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

impl<'de> DeserializeSeed<'de> for RolloutFields {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<Value, D::Error> {
        de.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RolloutFields {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Codex rollout object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut fields: M) -> Result<Value, M::Error> {
        let mut out = Map::new();
        while let Some(key) = fields.next_key::<String>()? {
            let value = match (self, key.as_str()) {
                (Self::Row, "payload") => fields.next_value_seed(Self::Payload)?,
                (Self::Payload, "item") => fields.next_value_seed(Self::Item)?,
                (Self::Item, "changes") => fields.next_value_seed(Self::Changes)?,
                (Self::Changes, _) => fields.next_value_seed(Self::Change)?,
                (Self::Payload, "content") => {
                    let items: Vec<RolloutContent> = fields.next_value()?;
                    Value::Array(items.into_iter().map(|item| Value::Object(item.0)).collect())
                }
                (Self::Payload, "output") => {
                    let output: Value = fields.next_value()?;
                    // Match JSON.parse's last-key behavior. An undecodable reply
                    // cannot prove that a pending spawn failed.
                    let task = match output.as_str() {
                        Some(s) => serde_json::from_str::<Value>(s)
                            .map_or(true, |reply| reply.get("task_name").is_some_and(truthy)),
                        None => output.is_array(),
                    };
                    Value::String(if task { r#"{"task_name":true}"# } else { "{}" }.into())
                }
                (Self::Payload, "message") => {
                    let message: String = fields.next_value()?;
                    Value::String(first_line(&message))
                }
                (Self::Row, "type" | "timestamp")
                | (Self::Payload, "type" | "turn_id" | "role" | "call_id" | "name" | "arguments" | "action" | "input"
                    | "internal_chat_message_metadata_passthrough")
                | (Self::Item, "type" | "agent_thread_id" | "kind" | "agent_path" | "readOnlyHint" | "command" | "cwd" | "tool")
                | (Self::Change, "move_path") => fields.next_value()?,
                _ => {
                    fields.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if out.insert(key, value).is_some() {
                return Err(M::Error::custom("duplicate field in Codex rollout projection"));
            }
        }
        if matches!(self, Self::Payload) && out.get("type").and_then(Value::as_str) != Some("function_call_output") {
            out.remove("output");
        }
        Ok(Value::Object(out))
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        _ => true,
    }
}

// Freshness needs only the legacy mail banner, which is a single line.
fn first_line(text: &str) -> String {
    let header = text.trim_start().lines().next().unwrap_or_default();
    if header.starts_with("[Orca: mail from your workers, whole in orca_mail.") { header.to_owned() } else { String::new() }
}

struct RolloutContent(Map<String, Value>);

impl<'de> serde::Deserialize<'de> for RolloutContent {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct TextPart {
            text: Option<String>,
        }
        let part = TextPart::deserialize(de)?;
        let mut out = Map::new();
        if let Some(text) = part.text {
            out.insert("text".into(), Value::String(first_line(&text)));
        }
        Ok(Self(out))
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
    let input = std::io::BufReader::new(input);
    let mut de = serde_json::Deserializer::from_reader(input);
    let row = RolloutFields::Row.deserialize(&mut de).and_then(|row| de.end().map(|()| row));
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
