//! Helpers of the script host bindings that only need lower layers (#848 step 12-9b): the tail read the transcript scans share and the
//! local calendar fields of an instant. They live here so `script/*` files outside the host layer reach them without a back-edge;
//! `host_b3` re-exports them under their old paths.

/// Reads up to `window` bytes from the end of the file at `path`.
pub fn read_tail(path: &str, window: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let _turn = crate::transcript::scan::permit();
    let mut f = crate::fsgate::open(std::path::Path::new(path)).ok()?;
    let size = f.metadata().ok()?.len();
    crate::load::note_scan(size.min(window));
    let mut buf = Vec::new();
    if size <= window {
        f.read_to_end(&mut buf).ok()?;
        return Some(crate::checks::guardkit::text::lossy_owned(buf));
    }
    f.seek(SeekFrom::Start(size - window)).ok()?;
    f.take(window).read_to_end(&mut buf).ok()?;
    let text = crate::checks::guardkit::text::lossy_owned(buf);
    Some(text.split_once('\n').map_or(String::new(), |(_, rest)| rest.to_string()))
}

/// `localTime(ms)`: the local calendar fields of an instant as JSON `{year, month, day, hour, minute, second, weekday, offsetMinutes}`
/// (`month` 1-12, `weekday` 0 = Sunday, `offsetMinutes` east of UTC), from the system time zone.
pub fn local_time(ms: f64) -> String {
    let secs = (ms / 1000.0).floor() as libc::time_t;
    // SAFETY: `tm` is a plain-old-data struct that `localtime_r` fills; both pointers are valid for the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `secs` and `tm` are live locals; `localtime_r` only reads the first and writes the second.
    let ok = unsafe { !libc::localtime_r(&secs, &mut tm).is_null() };
    if !ok {
        return "null".into();
    }
    serde_json::json!({"year": tm.tm_year + 1900, "month": tm.tm_mon + 1, "day": tm.tm_mday, "hour": tm.tm_hour, "minute": tm.tm_min, "second": tm.tm_sec, "weekday": tm.tm_wday, "offsetMinutes": tm.tm_gmtoff / 60}).to_string()
}

/// `tailLines(path, window, crlf, needles)`: the lines of `readTail(path, window)` (so the window, the dropped partial first line and
/// the lossy decoding are exactly `readTail`'s), as `text.split('\n')` gives them, or as `text.split(/\r?\n/)` gives them when `crlf`
/// (a `\r` before a newline goes with the separator, a lone one stays). With `needles`, only the lines that contain at least one of
/// them (a plain substring, as `indexOf`) come back, in order: a script that skips every other line anyway no longer pulls them
/// into the interpreter. `None` where `readTail` answers `null`.
pub fn tail_lines_matching(path: &str, window: u64, crlf: bool, needles: &[String]) -> Option<Vec<String>> {
    use crate::transcript::scan::{Flow, Window};
    // with needles the lines come from the shared incremental view (#953): only the bytes appended since the last call are read
    if !needles.is_empty() && needles.iter().all(|n| !n.is_empty()) {
        let head = format!("any\u{1f}{crlf}");
        let parts: Vec<&str> = std::iter::once(head.as_str()).chain(needles.iter().map(String::as_str)).collect();
        let key = crate::transcript::view::key_of(&parts);
        let wants = |line: &str| Some(needles.iter().any(|n| line.contains(n.as_str())));
        let q = crate::transcript::view::Query { key: &key, window, crlf, line_max: 0, wants: &wants };
        return crate::transcript::view::matching(path, &q).ok().flatten().map(|f| f.lines);
    }
    let mut w = Window::open(path, window)?;
    let mut out: Vec<String> = Vec::new();
    let mut seen = false;
    w.lines_ex(|piece, last| {
        seen = true;
        // the last piece of the split has no newline after it, so no `\r` goes with a separator
        let piece = if crlf && !last { piece.strip_suffix(b"\r").unwrap_or(piece) } else { piece };
        let line = String::from_utf8_lossy(piece);
        if needles.is_empty() || needles.iter().any(|n| line.contains(n.as_str())) {
            out.push(line.into_owned());
        }
        Flow::Next
    })
    .ok()?;
    if !seen && (needles.is_empty() || needles.iter().any(|n| n.is_empty())) {
        // a cut window with no newline in it: `readTail` answers the empty text, which splits into one empty piece
        out.push(String::new());
    }
    Some(out)
}
