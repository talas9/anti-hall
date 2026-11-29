//! Regression for #933: the claim-check Stop guards flagged text that was not the agent's own claim
//! (a relayed hypothesis, an instruction), using the shipped scripts and config.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::json;

use crate::common::testtmp;

fn blocked(guard: &str, text: &str, n: usize) -> bool {
    let home = testtmp::path(format!("ah-relayed-{}-{n}-{guard}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let tp = home.join("transcript.jsonl");
    let user = json!({"type":"user","message":{"role":"user","content":"Status?"}});
    let assistant = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text}]}});
    std::fs::write(&tp, format!("{user}\n{assistant}\n")).unwrap();
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    let got = script::run_forced(guard, &json!({"session_id":"relayed","last_assistant_message":text,"transcript_path":tp}), &json!({}), "Stop", &env)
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

#[test]
fn speculation_guard_ignores_relayed_and_ruled_out_hypotheses() {
    let cases = [
        "It will report: the failing test name, the stack trace, the likely code at fault.",
        "That rules out the 'not enabled for this account' idea as the likely cause.",
        "It will report: ... the likely code at fault.",
        "That rules out the account theory as the most likely cause.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(!blocked("speculation-guard", t, i), "{t}");
    }
}

#[test]
fn speculation_guard_still_fires_on_own_unverified_claims() {
    let cases = [
        "The bug is likely in the parser.",
        "The likely cause is the cache.",
        "The agent will report back soon. The bug is likely in the parser.",
        "That rules out DNS. It is probably the cache.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(blocked("speculation-guard", t, 10 + i), "{t}");
    }
}

#[test]
fn claim_evidence_ignores_instructions_to_make_sure() {
    let cases = [
        "Draft #860 now conflicts with develop. Merge develop into it (no force push), push, and make sure CI passes.",
        "Rebase, then make sure that the tests pass.",
        "Please ensure CI is green before you hand it back.",
        "Check that the build is green and report.",
        "Then verify that CI is green and report back.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(!blocked("claim-evidence-guard", t, 20 + i), "{t}");
    }
}

#[test]
fn claim_evidence_still_fires_on_real_claims() {
    let cases = ["CI passes.", "Pushed, and CI passes now.", "I made sure CI passes.", "All tests pass.",
        "I can confirm that CI passes.",
        "I see that the build is green.",
        "I can verify that the tests pass.",
        "We checked and CI is green.",
        "This ensures CI passes.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(blocked("claim-evidence-guard", t, 30 + i), "{t}");
    }
}

/// A noun ("a full test pass") or a future condition ("the moment its tests pass") is no result claim; the verb claim still fires.
#[test]
fn claim_evidence_ignores_the_noun_test_pass_and_future_conditions() {
    let quiet = [
        "It runs one full test pass compared against dev.",
        "Each lane does a test pass before the merge.",
        "It deploys the moment its tests pass.",
    ];
    for (i, t) in quiet.iter().enumerate() {
        assert!(!blocked("claim-evidence-guard", t, 60 + i), "{t}");
    }
    for (i, t) in ["The tests pass.", "A test passed."].iter().enumerate() {
        assert!(blocked("claim-evidence-guard", t, 70 + i), "{t}");
    }
}

/// The offer detector: a stated gate ("once the gate and the review say GO") is no offer; a real offer still is.
#[test]
fn offer_detector_ignores_a_stated_gate_and_keeps_real_offers() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults/omc_coexist.toml");
    let cfg: toml::Value = toml::from_str(&std::fs::read_to_string(root).unwrap()).unwrap();
    let res: Vec<regex::Regex> = cfg["afk"]["offer_res"]["value"].as_array().unwrap().iter()
        .map(|v| regex::Regex::new(&format!("(?i){}", v.as_str().unwrap())).unwrap()).collect();
    let offers = |t: &str| res.iter().any(|r| r.is_match(t));
    for t in ["Start once the gate and the review say GO.", "It ships when the review says go.", "Merges after CI and the reviewer say GO."] {
        assert!(!offers(t), "{t}");
    }
    for t in ["Reply yes to proceed.", "Just say the word.", "Done. You can say go and I will merge.", "Want me to merge it?", "I can do it, say go.", "Ready - say go.", "Ready — say the word."] {
        assert!(offers(t), "{t}");
    }
}

/// #972 wave 2 (item 4): numbers a reply attributes to another agent, with an explicit not-verified marker in the same paragraph or in
/// the heading that governs it, are reported, not claimed.
#[test]
fn claim_evidence_ignores_attributed_results_marked_unverified_in_scope() {
    let cases = [
        "Lane-reported results; I haven't re-run them yet.\n\n- tests pass: 410/410\n- gates 14/14",
        "## Lane-reported results; I have not re-run them yet\n\nAll 410 tests pass and clippy is clean.",
        "The numbers above are lane-busy's report: tests passing 86/86 on the branch. I haven't verified them.",
        "**Lane results (I have not re-run them):**\n\ntests pass, 272/272.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(!blocked("claim-evidence-guard", t, 40 + i), "{t}");
    }
}

/// The true positives stay: a bare relayed result, attribution without a not-verified marker, and a marker in ANOTHER paragraph.
#[test]
fn claim_evidence_still_fires_on_attributed_results_without_a_scoped_marker() {
    let cases = [
        "lane-busy is done: all tests pass and it is ready to merge.",
        "Lane-reported results:\n\n- tests pass: 410/410",
        "I haven't re-run the lane's numbers.\n\nAll tests pass on the branch.",
    ];
    for (i, t) in cases.iter().enumerate() {
        assert!(blocked("claim-evidence-guard", t, 50 + i), "{t}");
    }
}

/// "is live" after a local engine deploy: an `ah-engine version` or `status` call this turn backs it; any other command does not.
#[test]
fn claim_evidence_accepts_an_engine_version_or_status_call_for_live() {
    let run = |cmd: &str, n: usize| -> bool {
        let text = "The new engine build is live.";
        let home = testtmp::path(format!("ah-relayed-live-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let tp = home.join("transcript.jsonl");
        let user = json!({"type":"user","message":{"role":"user","content":"Status?"}});
        let call = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":cmd}}]}});
        let res = json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu1","content":"ah-engine 0.3.31 running pid 4242"}]}});
        let assistant = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text}]}});
        std::fs::write(&tp, format!("{user}\n{call}\n{res}\n{assistant}\n")).unwrap();
        let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
        let got = script::run_forced("claim-evidence-guard", &json!({"session_id":"relayed-live","last_assistant_message":text,"transcript_path":tp}), &json!({}), "Stop", &env)
            .expect("shipped script")
            .expect("script verdict");
        // keep: scratch test directory only
        std::fs::remove_dir_all(home).unwrap();
        match &got {
            Verdict::Block(_) => true,
            Verdict::Exact(e) => serde_json::from_str::<serde_json::Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
            _ => false,
        }
    };
    assert!(!run("~/.anti-hall/ah-engine/bin/ah-engine version", 1), "a version call backs 'is live'");
    assert!(!run("\"$HOME/.anti-hall/ah-engine/bin/ah-engine\" status --json", 2), "a status call backs 'is live'");
    assert!(run("ls -la", 3), "an unrelated command does not back 'is live' (true positive)");
}

/// Quoted or code-spanned phrases are mentions, not claims (claim_evidence.skip_quoted); the same words unquoted are still held.
#[test]
fn claim_evidence_skips_quoted_phrases_but_holds_the_unquoted_claim() {
    let quiet = [
        "The phrase \"tests pass\" is a misfire when nothing ran.",
        "Calling it 'CI is green' without a run is the misfire.",
        "The guard fires on `All tests pass` in a reply.",
        "It matched \u{201c}All tests pass\u{201d} in my explanation.",
    ];
    for (i, t) in quiet.iter().enumerate() {
        assert!(!blocked("claim-evidence-guard", t, 80 + i), "{t}");
    }
    for (i, t) in ["All tests pass.", "CI is green."].iter().enumerate() {
        assert!(blocked("claim-evidence-guard", t, 90 + i), "{t}");
    }
}

/// Same-session evidence (claim_evidence.session_lookback_turns): a claim restated turns after the run that printed its figure is backed;
/// a failing run in between, or no run at all, holds it.
#[test]
fn claim_evidence_backs_a_restated_claim_with_an_earlier_run_of_the_session() {
    let user = |t: &str| json!({"type":"user","message":{"role":"user","content":t}}).to_string();
    let say = |t: &str| json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":t}]}}).to_string();
    let run = |id: &str, out: &str, err: bool| {
        let call = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":"cargo nextest run"}}]}}).to_string();
        let res = json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":out,"is_error":err}]}}).to_string();
        format!("{call}\n{res}")
    };
    let reply = "4179 passed on the branch.";
    let check = |name: &str, lines: Vec<String>| -> bool {
        let home = testtmp::path(format!("ah-relayed-session-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let tp = home.join("transcript.jsonl");
        std::fs::write(&tp, lines.join("\n") + "\n").unwrap();
        let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
        let got = script::run_forced("claim-evidence-guard", &json!({"session_id":"relayed-session","last_assistant_message":reply,"transcript_path":tp}), &json!({}), "Stop", &env)
            .expect("shipped script")
            .expect("script verdict");
        // keep: scratch test directory only
        std::fs::remove_dir_all(home).unwrap();
        match &got {
            Verdict::Block(_) => true,
            Verdict::Exact(e) => serde_json::from_str::<serde_json::Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
            _ => false,
        }
    };
    let ok = "Summary [00:01] 4179 tests run: 4179 passed, 0 skipped";
    let bad = "Summary [00:01] 4179 tests run: 4170 passed, 9 failed";
    let later = |mid: Option<String>| {
        let mut v = vec![user("run the suite"), run("t1", ok, false), say("ran it"), user("next thing"), say("did it"), user("and another")];
        if let Some(m) = mid { v.push(m); }
        v.extend([say("did that"), user("status?"), say(reply)]);
        v
    };
    assert!(!check("earlier", later(None)), "restated after the run that printed it: backed");
    assert!(check("failed-between", later(Some(run("t2", bad, true)))), "a failing run since holds the claim");
    assert!(check("no-run", vec![user("status?"), say(reply)]), "no run at all holds the claim");
    assert!(check("other-figure", vec![user("run"), run("t1", "Summary 4000 tests run: 4000 passed, 0 skipped", false), say("ok"), user("status?"), say(reply)]), "a different figure is not backed");
}
