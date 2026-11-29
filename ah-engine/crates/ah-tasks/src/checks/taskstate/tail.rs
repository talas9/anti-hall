//! Bounded tail reads of a transcript, as the Node hooks do them (`readTranscriptTail` in task-guard.js and
//! tasklist-guard.js; the two differ only in the window).
use std::io::{Read, Seek, SeekFrom};

/// The last `window` bytes of the file as text, and whether the file was cut. Everything is read when the file fits.
/// `None` on any read error (Node's `catch` returns null).
pub fn read_tail(path: &str, window: u64) -> Option<(String, bool)> {
    let _turn = crate::transcript::scan::permit();
    let size = std::fs::metadata(path).ok()?.len();
    crate::load::note_scan(size.min(window));
    if size <= window {
        let bytes = std::fs::read(path).ok()?;
        return Some((crate::checks::guardkit::text::lossy_owned(bytes), false));
    }
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(size - window)).ok()?;
    let mut buf = vec![0u8; window as usize];
    let mut got = 0usize;
    while got < buf.len() {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => return None,
        }
    }
    buf.truncate(got);
    Some((crate::checks::guardkit::text::lossy_owned(buf), true))
}

/// The lines of a tail the way `data.split(/\r?\n/)` gives them, the possibly partial first line dropped when the file was cut.
pub fn lines_of(data: &str, truncated: bool) -> Vec<&str> {
    let mut lines: Vec<&str> = data.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if truncated && !lines.is_empty() {
        lines.remove(0);
    }
    lines
}

pub use crate::transcript::jsonl::parse_iso_ms;
