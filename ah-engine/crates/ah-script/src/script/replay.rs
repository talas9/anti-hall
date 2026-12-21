//! Shared entry readers still need the outer type of a row larger than
//! lineMax. Keep the line buffer bounded and leave malformed rows unread.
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
        let chunk = self.reader.fill_buf()?;
        let available = &chunk[..chunk.len().min(out.len())];
        let n = available.iter().position(|&b| b == b'\n').map_or(available.len(), |i| i + 1);
        out[..n].copy_from_slice(&available[..n]);
        self.ended = available[..n].last() == Some(&b'\n');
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
        for &b in &out[..n] {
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
