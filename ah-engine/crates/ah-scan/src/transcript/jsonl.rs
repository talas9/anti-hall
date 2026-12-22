//! The line-level reading helpers the transcript scans share (scan layer, below every caller): JSON parsing as JavaScript reads it,
//! bounded line reads, UTC time text, file mtime, and the byte digests/line starts that verify and seek a transcript file.
//! The old paths (`checks::agent_scan::*`, `script::tasks_cache::*`) re-export from here.
use crate::defaults;
use serde_json::Value;
use std::io::BufRead;

/// Whether a transcript row is part of the conversation a scan may read. Only the row types listed in
/// `taskstate.skipped_row_types` (request replays, which carry copies of tool uses and tool results of tasks the conversation has long
/// settled) are skipped. Any other type (unknown, empty, missing, null, numeric) is read: a wrongly skipped row can drop a real open task
/// and let a Stop through, a wrongly read one at worst keeps a task visible.
pub fn is_conversation_row(entry: &Value) -> bool {
    match entry.get("type").and_then(Value::as_str) {
        Some(t) => !defaults::list("taskstate.skipped_row_types").contains(&t),
        None => true,
    }
}

/// The Node hook must decide: this port cannot reproduce JavaScript's answer exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported;

/// A scan result, or the request to defer to Node.
pub type Res<T> = Result<T, Unsupported>;

fn surrogate() -> std::sync::Arc<regex::Regex> {
    static P: crate::defaults::Cache<regex::Regex> = crate::defaults::Cache::new();
    P.get_or_init(|| crate::checks::runner::lit_re(defaults::text("agent_scan.re_surrogate_escape")))
}

/// `JSON.parse`, with the two outcomes a caller needs: not JSON (JavaScript throws too), or JSON that only JavaScript
/// reads (nesting past serde's limit, a number past f64 range). Text that holds a surrogate escape and that serde rejects is
/// never called garbage: JavaScript may read it. A line whose only difference is a lone surrogate escape is read as JavaScript
/// reads it, the surrogate held as U+FFFD (one UTF-16 unit, as the lone surrogate is; see
/// [`parse_as_js`](crate::checks::guardkit::jsdiff::parse_as_js)), so one such line in a tail is not a scan the engine cannot make.
pub fn parse_json(s: &str) -> Res<Option<Value>> {
    match serde_json::from_str::<Value>(s) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            let m = e.to_string();
            if defaults::list("agent_scan.json_unsupported").iter().any(|k| m.contains(k)) {
                Err(Unsupported)
            } else if surrogate().is_match(s) {
                crate::checks::guardkit::jsdiff::parse_as_js(s).map(Some).ok_or(Unsupported)
            } else {
                Ok(None)
            }
        }
    }
}

/// `new Date(ms).toISOString()` for a finite time in range.
pub fn iso_utc(ms: f64) -> String {
    let t = ms.floor() as i64;
    let (days, rem) = (t.div_euclid(86_400_000), t.rem_euclid(86_400_000));
    let (z, doe_era) = (days + 719_468, (days + 719_468).div_euclid(146_097));
    let doe = z - doe_era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + doe_era * 400 + i64::from(m <= 2);
    let (h, mi, sec, milli) = (rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{sec:02}.{milli:03}Z")
}

/// `toISOString().slice(11, 16) + ' UTC'`.
pub fn hhmm(ms: f64) -> String {
    let iso = iso_utc(ms);
    format!("{}{}", iso.get(11..16).unwrap_or("00:00"), defaults::text("agent_scan.utc_suffix"))
}

/// One line read by [`read_line_bounded`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRead {
    /// Bytes the line took in the file, its newline included: what a reader's offset moves by, whether or not the line was kept.
    pub len: u64,
    /// The line ended with a newline (the last line of a file may not).
    pub newline: bool,
    /// The line was longer than the bound: `buf` is empty and the rest of the line was read past without being held.
    pub oversize: bool,
}

/// The next line of `r` into `buf` (cleared first, newline not kept), holding at most `max` bytes: `None` at the end. A line
/// longer than `max` is read through the reader's own buffer and dropped, so a single huge `tool_result` line never grows `buf`
/// (or anything else) past `max`; `LineRead::oversize` says so. `max` 0 holds any line whole (the unbounded read).
pub fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, max: u64) -> Result<Option<LineRead>, std::io::Error> {
    buf.clear();
    let (mut len, mut oversize, mut newline) = (0u64, false, false);
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            break;
        }
        let (body, used) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => {
                newline = true;
                (&chunk[..i], i + 1)
            }
            None => (chunk, chunk.len()),
        };
        if !oversize {
            if max > 0 && (buf.len() as u64).saturating_add(body.len() as u64) > max {
                oversize = true;
                buf.clear();
                buf.shrink_to(0);
            } else {
                if max > 0 {
                    // grow by doubling but never past the bound: the default doubling would take up to twice `max`
                    let need = buf.len() + body.len();
                    let want = need.max(buf.capacity().saturating_mul(2)).min(max as usize);
                    buf.reserve_exact(want - buf.len());
                }
                buf.extend_from_slice(body);
            }
        }
        len += used as u64;
        r.consume(used);
        if newline {
            break;
        }
    }
    Ok((len > 0).then_some(LineRead { len, newline, oversize }))
}

/// `fs.statSync(p).mtimeMs`: Node computes `sec * 1000 + nsec / 1e6` in doubles, and so does this (the rounding is part
/// of the value other state, such as a nudge snapshot, is keyed by).
pub fn mtime_ms(p: &std::path::Path) -> Option<f64> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    Some(m.mtime() as f64 * 1000.0 + m.mtime_nsec() as f64 / 1e6)
}

#[cfg(test)]
thread_local! {
    /// Bytes this thread's [`digest_at`] read since [`take_digest_read`] (tests measure the verification reads with it).
    static DIGEST_READ: std::cell::Cell<u64> = std::cell::Cell::default();
}

/// The bytes [`digest_at`] read on this thread since the last call, and reset.
#[cfg(test)]
pub fn take_digest_read() -> u64 {
    DIGEST_READ.with(std::cell::Cell::take)
}

/// A cheap digest of `len` bytes of the file at `at` (None when they cannot be read).
pub fn digest_at(f: &std::fs::File, at: u64, len: u64) -> Option<u64> {
    use std::hash::Hasher;
    let mut b = vec![0u8; len as usize];
    let fetched = super::shared::read_at(f, at, &mut b).ok()?;
    // Validation I/O is separate from content scanning. Count a fingerprint
    // fetched before another check reuses its bytes, but never charge a hit.
    if fetched > 0 {
        crate::web::io::transcript_read(fetched);
    }
    #[cfg(test)]
    DIGEST_READ.with(|c| c.set(c.get() + fetched));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(&b);
    Some(h.finish())
}

/// Where the first line of a window starts: the byte after the first newline at or after `from` (`Ok(None)`: no newline follows,
/// so the window holds no whole line).
pub fn first_line_start(f: &std::fs::File, from: u64, size: u64) -> Option<Option<u64>> {
    // a line is usually short: look in small steps first, then in larger ones up to the configured chunk
    let chunk = defaults::num("transcript.evidence_read_chunk_bytes").max(1);
    let mut step = chunk.min(defaults::num("transcript.tasks_cache_probe_bytes").max(1));
    let mut at = from;
    let mut buf: Vec<u8> = Vec::new();
    while at < size {
        let n = step.min(size - at) as usize;
        buf.resize(n, 0);
        let fetched = super::shared::read_at(f, at, &mut buf).ok()?;
        if fetched > 0 {
            crate::load::note_scan(fetched);
        }
        if let Some(i) = buf.iter().position(|b| *b == b'\n') {
            return Some(Some(at + i as u64 + 1));
        }
        at += n as u64;
        step = (step * 2).min(chunk);
    }
    Some(None)
}

/// `Date.parse(s)` for the timestamps Claude Code writes (`YYYY-MM-DDTHH:MM:SS.mmmZ`, the fraction optional): milliseconds
/// since the epoch. `Ok(None)` is `NaN` (a string no date parser reads); a format only JavaScript's parser could judge is
/// `Err`.
pub fn parse_iso_ms(s: &str) -> crate::checks::taskkit::jsval::R<Option<f64>> {
    use crate::checks::taskkit::jsval::Unsure;
    let b = s.as_bytes();
    let digits = |from: usize, n: usize| -> Option<i64> {
        let part = b.get(from..from + n)?;
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0i64, |a, d| a * 10 + i64::from(d - b'0')))
    };
    let shape = b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && *b.last().unwrap_or(&0) == b'Z'
        && (b.len() == 20 || (b.len() == 24 && b[19] == b'.'));
    if !shape {
        // Without any digit no date parser can read it; anything else might be a legacy format.
        return if s.bytes().any(|c| c.is_ascii_digit()) { Err(Unsure) } else { Ok(None) };
    }
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (digits(0, 4), digits(5, 2), digits(8, 2), digits(11, 2), digits(14, 2), digits(17, 2))
    else {
        return Err(Unsure);
    };
    let ms = if b.len() == 24 { digits(20, 3).ok_or(Unsure)? } else { 0 };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return Err(Unsure);
    }
    // days from civil (Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // a day past the end of its month is not valid ISO; JavaScript would say NaN
    let dim = [31, if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(mo - 1) as usize];
    if d > dim {
        return Err(Unsure);
    }
    Ok(Some(((days * 86_400 + h * 3600 + mi * 60 + se) * 1000 + ms) as f64))
}
