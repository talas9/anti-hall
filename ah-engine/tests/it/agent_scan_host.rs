//! Agent-scan diagnostics that need the host layer above ah-tasks (#848): run in the facade, which links every layer.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml

#[test]
#[ignore = "diagnostic: AH_WALK_SRC=<transcript> prints a digest of what the scan answers over several windows"]
fn zz_scan_digest() {
    use std::hash::{Hash, Hasher};
    let Ok(p) = std::env::var("AH_WALK_SRC") else { return };
    for tail in [1_500_000.0, 12_000_000.0, 64_000_000.0, 700_000_000.0] {
        let out = ah_engine::script::host_d::agent_scan(&p, tail, false) + &ah_engine::script::host_d::agent_scan(&p, tail, true);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        out.hash(&mut h);
        eprintln!("DIGEST {p} tail {tail}: {} bytes {:016x}", out.len(), h.finish());
    }
}
