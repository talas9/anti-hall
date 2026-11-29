//! The UTC clock text `new Date().toISOString()` gives, without a date library.
use std::time::{SystemTime, UNIX_EPOCH};

pub use crate::isotime::iso;

/// The current time as milliseconds since the epoch.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values computed with Node: `new Date(ms).toISOString()`.
    #[test]
    fn iso_matches_node_to_iso_string() {
        let cases = [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (1_791_374_096_789, "2026-10-07T11:54:56.789Z"),
            (-1, "1969-12-31T23:59:59.999Z"),
            (4_102_444_799_999, "2099-12-31T23:59:59.999Z"),
        ];
        for (ms, want) in cases {
            assert_eq!(iso(ms), want, "{ms}");
        }
    }
}
