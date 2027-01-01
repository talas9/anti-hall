//! Regression for hedge substrings (#722), using the shipped scripts and real regex host.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common::testtmp;

use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::json;

fn merge(text: &str, codex: bool) -> bool {
    let record = if codex {
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}})
    } else {
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text}]}})
    };
    merge_records(&[record])
}

fn merge_records(records: &[serde_json::Value]) -> bool {
    let home = testtmp::path(format!("ah-hedge-records-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&home).unwrap();
    let tp = home.join("transcript.jsonl");
    let transcript = records.iter().map(|record| format!("{record}\n")).collect::<String>();
    std::fs::write(&tp, transcript).unwrap();
    let env = RequestEnv::from_pairs([("HOME".to_string(), home.to_string_lossy().into_owned()), ("ANTIHALL_MERGE_GATE".to_string(), "1".to_string())]);
    let got = script::run_forced("merge-gate", &json!({"tool_input":{"command":"gh pr merge"},"transcript_path":tp}), &json!({}), "PreToolUse", &env)
        .expect("shipped script")
        .expect("script verdict");
    // keep: scratch test directory only
    std::fs::remove_dir_all(home).unwrap();
    match got {
        Verdict::Allow => false,
        Verdict::Exact(e) if e.code == 2 => true,
        other => {
            assert!(matches!(other, Verdict::Allow), "unexpected verdict: {other:?}");
            false
        }
    }
}

macro_rules! merge_case {
    ($name:ident, $text:expr, $blocked:expr) => {
        #[test]
        fn $name() {
            assert_eq!(merge($text, false), $blocked, "Claude: {}", $text);
            assert_eq!(merge($text, true), $blocked, "Codex: {}", $text);
        }
    };
}
merge_case!(first_password, "Set the first password.", false);
merge_case!(first_passwords, "Store first passwords securely.", false);
merge_case!(first_passenger, "Board the first-passenger carriage.", false);
merge_case!(unicode_prefix, "éfirst pass", false);
merge_case!(unicode_suffix, "first pass界", false);
merge_case!(combining_suffix, "first pass\u{301}", false);
merge_case!(numeric_suffix, "first pass٢", false);
merge_case!(underscore_suffix, "first pass_key", true);
merge_case!(first_pass, "This is a first pass.", true);
merge_case!(hyphen_first_pass, "This is a first-pass.", true);
merge_case!(needs_review, "This needs review.", true);

#[test]
fn speculation_unicode_boundaries() {
    for text in ["éprobably", "probably界", "probably\u{301}", "probably٢"] {
        assert_eq!(script::call_fn("speculation-guard", "sgHit", &json!(text)), Some(serde_json::Value::Null), "{text}");
    }
    assert!(script::call_fn("speculation-guard", "sgHit", &json!("This probably works.")).unwrap().is_object());
}

#[test]
fn must_be_fixed_before_is_a_priority_statement() {
    for text in
        ["It must be fixed before 5.1.2.", "It must be fixed first.", "Kept flights must be included.", "These are the six sentences that must be blocked."]
    {
        assert_eq!(script::call_fn("speculation-guard", "sgHit", &json!(text)), Some(serde_json::Value::Null), "{text}");
    }
    assert!(script::call_fn("speculation-guard", "sgHit", &json!("The bug must be in the cache.")).unwrap().is_object());
}

/// sgHit finds a hedge in the text.
fn hedged(text: &str) -> bool {
    script::call_fn("speculation-guard", "sgHit", &json!(text)).unwrap().is_object()
}

#[test]
fn a_must_be_with_a_deadline_or_a_needed_ability_is_a_duty() {
    for text in [
        "Two points must be settled before building.",
        "Must be ready by 19:40, or they come after the release.",
        "The machine must be quiet before the run.",
        "The change must be live before any customer gets codes.",
        "The correction must be possible to undo. The gap is known because we measured it.",
        "Users must be able to add one there too.",
    ] {
        assert!(!hedged(text), "a duty: {text}");
    }
    for text in [
        "It must be cached before the hook runs.",
        "It must be done by now.",
        "It must be closed by the watchdog.",
        "It must be ready.",
        "It must be live by accident.",
        "The phone must be able to reach the server, because the log shows its answer.",
        "The bug must be possible to hit, since two users saw it.",
        "It must be the index. The app must be able to read it.",
        "It should be able to connect now.",
    ] {
        assert!(hedged(text), "a guess: {text}");
    }
}

/// A guess whose own sentence says it is not proven is honest; the same words about another subject cover nothing (T-1185).
#[test]
fn a_guess_that_its_own_sentence_calls_unproven_is_labelled() {
    for text in [
        "The other eight tests passing alone fits my guess that the busy disk caused those failures, but doesn't prove it.",
        "That fits my guess that the disk was busy, but it is not proven.",
        "My guess, not checked: it is the same cause as the first run.",
        "My guess, not yet proven: a full store throws items out.",
    ] {
        assert!(!hedged(text), "labelled: {text}");
    }
    for text in [
        "That fits my guess that the busy disk caused those failures.",
        "My guess is the disk, but the ticket is not confirmed.",
        "That fits my guess that the disk was busy, but the second log does not prove it.",
        "That fits my guess that the disk was busy, but doesn't prove it was the only cause.",
        "That fits my guess that the disk was busy. The cause is not proven.",
        "My guess, checked: it is the disk.",
    ] {
        assert!(hedged(text), "a guess: {text}");
    }
}

/// A time estimate says when something is expected. It needs a clock time or a duration, and a future word or a state something reaches.
#[test]
fn a_time_estimate_is_a_forecast_and_a_guess_beside_it_is_not() {
    for text in [
        "The code should be ready at about 23:15.",
        "The build should be ready for the phones at about 19:50.",
        "The build should be on TestFlight a little after 04:00.",
        "All three should be done about 21:07.",
        "It should be ready to merge at about **20:37** (the lane's estimate).",
        "The run should be finished in 20 minutes.",
        "The checks will probably finish later than 22:30 (my estimate).",
        "The build will probably take 20 minutes.",
        "I'll send the figures as soon as the run ends, probably around 02:35 to 02:40.",
    ] {
        assert!(!hedged(text), "a forecast: {text}");
    }
    for text in [
        "The code should be ready.",
        "It should be done by now.",
        "The bug should be fixed in 0.3.67.",
        "The bug should be fixed at 20:15.",
        "The server should be live since 23:15.",
        "The cache should be warm at 20:15.",
        "It crashed, probably around 18:47.",
        "It crashed as soon as the run started, probably around 18:47.",
        "It will not come back: it died, probably around 18:47.",
        "I'll explain why it died, probably around 18:47.",
        "I'll say it plainly, the lock failed, probably at 20:15.",
        "It will probably fail after 30 minutes.",
        "The final size will probably be close to 65 mm.",
        "The code should be ready at about 23:15; the cache is probably stale.",
    ] {
        assert!(hedged(text), "a guess: {text}");
    }
}

/// guards.speculationForecast off: a time estimate is held like any hedge.
#[test]
fn a_time_estimate_is_held_with_the_forecast_switch_off() {
    let text = "The code should be ready at about 23:15.";
    for (value, held) in [("0", true), ("1", false)] {
        let home = testtmp::path(format!("ah-forecast-{}-{value}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let tp = home.join("transcript.jsonl");
        let user = json!({"type":"user","message":{"role":"user","content":"When?"}});
        let assistant = json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":text}]}});
        std::fs::write(&tp, format!("{user}\n{assistant}\n")).unwrap();
        let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap()), ("ANTIHALL_SPECULATION_FORECAST", value)]);
        let payload = json!({"session_id":"forecast","last_assistant_message":text,"transcript_path":tp});
        crate::common::block_reply_checks();
        let got = script::run_forced("speculation-guard", &payload, &json!({}), "Stop", &env).expect("shipped script").expect("script verdict");
        // keep: scratch test directory only
        std::fs::remove_dir_all(home).unwrap();
        let blocked = matches!(&got, Verdict::Block(_)) || matches!(&got, Verdict::Exact(e) if e.out.contains("\"block\""));
        assert_eq!(blocked, held, "switch {value}: {got:?}");
    }
}

#[test]
fn a_should_be_fixed_now_is_an_unchecked_result_and_a_must_be_fixed_now_a_duty() {
    assert!(hedged("It should be fixed now."));
    assert!(!hedged("It must be fixed now."));
    assert!(!hedged("It should be fixed before the release."));
}

/// GH #1491: the hedge words inside a question the reader has to answer are no claim; the same words in an assertion are.
#[test]
fn a_must_be_inside_an_embedded_question_is_no_claim() {
    assert!(!hedged("Tell the reviewer what must be fixed before release."));
    assert!(!hedged("The reviewer answers what must be fixed before release."));
    assert!(!hedged("Find out which tests must be rerun."));
    assert!(hedged("Tell the reviewer that it must be the cache."));
    assert!(hedged("What must be fixed? It must be the cache."));
}

#[test]
fn literal_phrase_boundaries_and_offsets() {
    for text in ["épending review", "pending review界", "pending reviews", "needs reviews"] {
        assert!(!merge(text, false), "{text}");
    }
    // Unicode lowercasing can change length; match offsets must remain offsets of the original text.
    assert!(merge("İ pending review.", false));
    assert_eq!(script::call_fn("merge-gate", "lastHedgePhrase", &json!("pending review; first password")), Some(json!("pending review")));
    assert_eq!(script::call_fn("merge-gate", "lastHedgePhrase", &json!("pending review; first-pass")), Some(json!("first-pass")));
}

#[test]
fn claim_evidence_labels_are_whole_words() {
    for (text, blocked) in [("éunverified: tests passed.", true), ("unverified界: tests passed.", true), ("unverified: tests passed.", false)] {
        let home = testtmp::path(format!("ah-claim-boundary-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let tp = home.join("transcript.jsonl");
        let user = json!({"type":"user","message":{"role":"user","content":"Check the change."}});
        let assistant = json!({"type":"assistant","message":{"role":"assistant","content":text}});
        std::fs::write(&tp, format!("{user}\n{assistant}\n")).unwrap();
        let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
        crate::common::block_reply_checks();
        let got = script::run_forced("claim-evidence-guard", &json!({"last_assistant_message":text,"transcript_path":tp}), &json!({}), "Stop", &env)
            .expect("shipped script")
            .expect("script verdict");
        // keep: scratch test directory only
        std::fs::remove_dir_all(home).unwrap();
        let is_block = match &got {
            Verdict::Block(_) => true,
            Verdict::Exact(e) => serde_json::from_str::<serde_json::Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
            _ => false,
        };
        assert_eq!(is_block, blocked, "{text}: {got:?}");
    }
}

merge_case!(markdown_italic_underscore, "_first pass_", true);
merge_case!(markdown_bold_underscore, "__first pass__", true);
merge_case!(markdown_italic_star, "*first pass*", true);
merge_case!(markdown_bold_star, "**first pass**", true);
merge_case!(markdown_code, "`first pass`", true);
merge_case!(markdown_strike, "~~first pass~~", true);
merge_case!(markdown_link, "[first pass](x)", true);
merge_case!(newline_phrase, "first\npass", true);
merge_case!(double_space_phrase, "first  pass", true);
merge_case!(astral_letter_prefix, "𐐀first pass", false);
merge_case!(astral_letter_suffix, "first pass𐐀", false);
merge_case!(astral_symbol_boundary, "😀first pass😀", true);

// Count the text that crosses the regex-test bridge, independent of machine timing.
// The shipped helper runs unchanged in QuickJS; only its host calls are instrumented.
#[test]
fn boundary_marshaling_is_linear() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();
    let merged = include_str!("../../../plugins/anti-hall/engine/logic/lib/60-guards.js");
    // the merged lib file keeps each old module under a `// ==== <name> ====` marker; take the reply module alone
    let start = merged.find("// ==== 68-reply ====\n").unwrap() + "// ==== 68-reply ====\n".len();
    let source = &merged[start..start + merged[start..].find("\n// ==== ").unwrap()];
    ctx.with(|ctx| {
        ctx.eval::<(), _>(
            r#"
            var marshaled = 0;
            var ah = {cfg: function () { return ''; }, re: {
                test: function (src, flags, text) { marshaled += text.length; return false; },
                findAll: function (src, flags, text) {
                    var re = new RegExp(src, 'g' + flags), hit, out = [];
                    while ((hit = re.exec(text)) !== null) out.push([hit.index, hit.index + hit[0].length]);
                    return out;
                }
            }};
        "#,
        )
        .unwrap();
        ctx.eval::<(), _>(source).unwrap();
        let mut measurements = Vec::new();
        for len in [12_000, 24_000, 48_000] {
            let text = " first passx".repeat(len / 12);
            ctx.globals().set("input", text).unwrap();
            let chars: usize = ctx.eval("marshaled = 0; rp.wordHits('first pass', 'i', input); marshaled;").unwrap();
            println!("{len} input chars: {chars} boundary chars marshaled");
            measurements.push((len, chars));
        }
        assert!(measurements.iter().all(|(len, chars)| chars <= len), "boundary work must stay linear: {measurements:?}");
    });
}

#[test]
fn codex_event_only_reply_and_duplicate() {
    let event = json!({"type":"event_msg","payload":{"type":"agent_message","message":"first pass"}});
    let response = json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"first pass"}]}});
    assert!(merge_records(std::slice::from_ref(&event)));
    let transcript = format!("{event}\n{response}\n");
    assert_eq!(script::call_fn("merge-gate", "readRecords", &json!(transcript)), Some(json!([{"k":"a","t":"first pass"}])));
    assert!(merge_records(&[event.clone(), response]));
    let resolved = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"owner approved"}]}});
    assert!(!merge_records(&[event, resolved]));
}

#[test]
fn codex_event_only_stop_reply() {
    let home = testtmp::path(format!("ah-hedge-stop-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let tp = home.join("transcript.jsonl");
    let event = json!({"type":"event_msg","payload":{"type":"agent_message","message":"This probably works."}});
    std::fs::write(&tp, format!("{event}\n")).unwrap();
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    crate::common::block_reply_checks();
    let verdict = script::run_forced("speculation-guard", &json!({"session_id":"event-only","transcript_path":tp}), &json!({}), "Stop", &env)
        .expect("shipped script")
        .expect("script verdict");
    let blocked = match &verdict {
        Verdict::Block(_) => true,
        Verdict::Exact(e) => serde_json::from_str::<serde_json::Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
        _ => false,
    };
    assert!(blocked, "{verdict:?}");
    // keep: scratch test directory only
    std::fs::remove_dir_all(home).unwrap();
}
