//! Lowercase hex of a byte string (core: the mesh writers and the Jev triage both hash to hex).

/// Lowercase hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
