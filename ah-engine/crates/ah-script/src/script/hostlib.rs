//! Two helpers of the script host bindings that only need lower layers (#848 step 12-9b): the tail read the transcript scans share and the
//! local calendar fields of an instant. They live here so `script/*` files outside the host layer reach them without a back-edge;
//! `host_b3` re-exports both under their old paths.

/// Reads up to `window` bytes from the end of the file at `path`.
pub fn read_tail(path: &str, window: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let _turn = crate::transcript::scan::permit();
    let mut f = std::fs::File::open(path).ok()?;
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
