//! The transcript-turn helpers behind the `compact-declaration-guard` script (D88) and the context-budget checks: the tail
//! reader, the current turn's assistant text, the JSON depth test. The decision itself (is this call new work, may the turn
//! hold a declaration) is `engine/logic/compact-declaration-guard.js`; this module keeps only the generic primitives the
//! script host exposes (`ah.transcript.turnText`).
//!
//! Mirrors `hooks/lib/transcript-tail.js` and `hooks/lib/compact-advice.js` (`classify`, `readTurn`).
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// A failure that must be seen goes through `crate::discard` instead.

use std::io::{Read, Seek, SeekFrom};

pub use ah_scan::checks::compact_decl::turn;
pub(crate) use turn::{contains_ci, turn_texts};

/// The last `max` bytes of the file as lines, the possibly partial first line dropped when the file is larger. `None`
/// when the file is missing, empty or unreadable.
///
/// Mirrors `lib/transcript-tail.js` `readTail`.
pub(crate) fn read_tail(path: &str, max: u64) -> Option<Vec<String>> {
    let _turn = crate::transcript::scan::permit();
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    if size == 0 {
        return None;
    }
    let n = size.min(max);
    f.seek(SeekFrom::Start(size - n)).ok()?;
    crate::load::note_scan(n);
    let mut buf = vec![0u8; n as usize];
    let mut got = 0usize;
    while got < buf.len() {
        match buf.get_mut(got..).map_or(Ok(0), |rest| f.read(rest)) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(_) => return None,
        }
    }
    let text = String::from_utf8_lossy(buf.get(..got).unwrap_or_default());
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if size > n {
        lines.remove(0);
    }
    Some(lines)
}
