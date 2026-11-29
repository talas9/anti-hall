//! The build fingerprint (scripts/fingerprint.sh, D68) covers the workspace member crates: touching `crates/<x>/src/lib.rs`
//! must change it, or a release built from a changed member would be skipped as "unchanged" (#848 step 13).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
use std::path::Path;
use std::process::Command;

fn fingerprint(root: &Path) -> String {
    let out = Command::new("bash").arg(root.join("scripts/fingerprint.sh")).output().expect("bash runs fingerprint.sh");
    assert!(out.status.success(), "fingerprint.sh failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn touching_a_workspace_member_changes_the_fingerprint() {
    // A miniature engine tree: the real script, so the check is on its input list, not on a copy of it.
    let tmp = crate::common::testtmp::path(format!("ah-fp-{}", std::process::id()));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&tmp)); // a leftover of a crashed run of this test; the path is private to it
    let root = tmp.join("ah-engine");
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("crates/ah-core/src")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/fingerprint.sh"), root.join("scripts/fingerprint.sh")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "// root\n").unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(root.join("crates/ah-core/src/lib.rs"), "// v1\n").unwrap();
    let before = fingerprint(&root);
    assert_eq!(before, fingerprint(&root), "the fingerprint is deterministic");
    std::fs::write(root.join("crates/ah-core/src/lib.rs"), "// v2\n").unwrap();
    let after = fingerprint(&root);
    std::fs::remove_dir_all(&tmp).unwrap();
    assert_ne!(before, after, "crates/ must be a fingerprint input (scripts/fingerprint.sh)");
}
