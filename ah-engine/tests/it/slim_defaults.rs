//! Owner-approved slim guard defaults (2026-12-18): self-labelled guesses and attributed relays are not flagged; bare ones are.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::json;

use crate::common::testtmp;

fn blocked(guard: &str, text: &str, n: usize) -> bool {
    let home = testtmp::path(format!("ah-slim-{}-{n}-{guard}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let tp = home.join("transcript.jsonl");
    let user = json!({"type":"user","message":{"role":"user","content":"Status?"}});
    let assistant = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text}]}});
    std::fs::write(&tp, format!("{user}\n{assistant}\n")).unwrap();
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    crate::common::block_reply_checks();
    let got = script::run_forced(guard, &json!({"session_id":"slim","last_assistant_message":text,"transcript_path":tp}), &json!({}), "Stop", &env)
        .expect("shipped script")
        .expect("script verdict");
    // keep: scratch test directory only
    std::fs::remove_dir_all(home).unwrap();
    match &got {
        Verdict::Block(_) => true,
        Verdict::Exact(e) => serde_json::from_str::<serde_json::Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
        _ => false,
    }
}

/// Defect 240806afbe31: a hedge that is itself labelled as a guess / not checked is the honest label, not an unverified claim.
#[test]
fn speculation_guard_allows_a_self_labelled_guess() {
    let allowed = [
        "\"probably predates the T-690 fix\" is my guess, not a checked fact.",
        "\u{201c}probably predates the T-690 fix\u{201d} is my guess, not a checked fact.",
        "Unverified: whether the error predates the fix.",
        "\"probably DNS\" is my guess, not checked.",
    ];
    for (i, t) in allowed.iter().enumerate() {
        assert!(!blocked("speculation-guard", t, i), "allowed: {t}");
    }
}

#[test]
fn speculation_guard_still_flags_bare_and_second_hedges() {
    let held = [
        "My guess is DNS.",
        "It is my guess that the cache is stale.",
        "\"probably predates the T-690 fix\" is my guess, not a checked fact. Probably the cache.",
        "My guess is DNS, but the ticket is open.",
    ];
    for (i, t) in held.iter().enumerate() {
        assert!(blocked("speculation-guard", t, 20 + i), "held: {t}");
    }
}

/// Owner item 2: an already attributed relay is not the replier's claim; an unattributed one still is.
#[test]
fn claim_evidence_allows_attributed_relays() {
    let allowed = [
        "Codex reports: test passed.",
        "Per Codex, unverified here: the test passed.",
        "Per Codex, unverified here.\n\n- The engine-start test passed.",
        "## Codex reports\n\nThe engine-start test passed.",
    ];
    for (i, t) in allowed.iter().enumerate() {
        assert!(!blocked("claim-evidence-guard", t, 40 + i), "allowed: {t}");
    }
}

#[test]
fn claim_evidence_still_flags_unattributed_and_personal_results() {
    let held = [
        "The test passed.",
        "The engine-start test passed only its narrow check.",
        "Codex reports success, but I verified the test passed.",
        "Per Codex, I confirmed the tests pass.",
    ];
    for (i, t) in held.iter().enumerate() {
        assert!(blocked("claim-evidence-guard", t, 60 + i), "held: {t}");
    }
}
