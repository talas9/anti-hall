//! An older installed plugin lacks the keys the standing-yes reasons added (`primary_proof.reply_reason_sep`,
//! `roles.msg_standing_not_lifted`, `roles.standing_reason_*`, `roles.standing_log_*`). The role gate judges the INSTALLED plugin, so a
//! new engine always meets that older plugin first: reading a missing key there aborts the process and no engine could ever deploy.
//! One test in its own process: it swaps this process's defaults snapshot.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::{defaults, primproof, roles};
use std::path::Path;

fn copy_without(from: &Path, to: &Path, drop: &[&str]) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_without(&p, &q, drop);
        } else if p.extension().is_some_and(|x| x == "toml") {
            let mut keep = true;
            let text: String = std::fs::read_to_string(&p)
                .unwrap()
                .lines()
                .filter(|l| {
                    if l.starts_with('[') {
                        keep = !drop.iter().any(|k| l.trim() == format!("[{k}]"));
                    }
                    keep
                })
                .map(|l| format!("{l}\n"))
                .collect();
            std::fs::write(&q, text).unwrap();
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

fn plugin_without(tag: &str, drop: &[&str]) -> std::path::PathBuf {
    let root = crate::common::testtmp::path(format!("ah-older-{tag}-{}", std::process::id()));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&root));
    copy_without(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults"), &root.join("engine/defaults"), drop);
    root
}

#[test]
fn a_plugin_without_the_reason_keys_gives_no_reason_and_never_aborts() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    // only the separator (and the message) missing: a refusing reply carries no label, which reads as the no-label text
    let some = plugin_without("sep", &["primary_proof.reply_reason_sep", "roles.msg_standing_not_lifted"]);
    let seen = defaults::with_root_older(&some, None, || {
        assert!(defaults::text_if_shipped("primary_proof.reply_reason_sep").is_none());
        (primproof::refusal_label("refused:root_unknown"), primproof::refusal_label("refused"))
    })
    .unwrap();
    assert_eq!(seen.0, defaults::text("roles.standing_reason_no_label"), "no separator: no reason is readable");
    assert_eq!(seen.1, "unspecified");
    // every key the reasons added missing (the plugin the live engine meets first): nothing is read, nothing is said
    let all = [
        "primary_proof.reply_reason_sep",
        "roles.msg_standing_not_lifted",
        "roles.standing_log_code",
        "roles.standing_log_kind",
        "roles.standing_log_msg",
        "roles.standing_reason_child",
        "roles.standing_reason_declared_role",
        "roles.standing_reason_no_daemon",
        "roles.standing_reason_no_label",
        "roles.standing_reason_proof_refused",
        "roles.standing_reason_unresolved",
        "roles.standing_reason_worker",
    ];
    let old = plugin_without("all", &all);
    let reply = defaults::with_root_older(&old, None, || {
        assert_eq!(primproof::refusal_label("refused:root_unknown"), "", "no invented text");
        let e = ah_engine::reqenv::RequestEnv::from_pairs([("HOME", "/nonexistent-standing-home")]);
        let mut h = ah_engine::harness::detect::RequestHarness::default();
        h.name = Some("orca".to_string());
        h.owner_agent_lock = true;
        h.proof_active = true;
        let deploy: Vec<String> = ["--from-local", "/w/clone", "--check"].iter().map(|s| s.to_string()).collect();
        // a worker is the first failing check: its reason text is not shipped, so there is nothing to say (and no abort)
        assert_eq!(roles::standing_check("update", &deploy, &e, &h, true, true, &|| false), Err(None));
        primproof::ctl_answer("{}", None)
    })
    .unwrap();
    assert_eq!(reply, defaults::text("primary_proof.reply_no"), "the refusing reply carries no separator and no label");
    for r in [&some, &old] {
        ah_engine::discard::harmless(std::fs::remove_dir_all(r));
    }
}
