//! `ah.transcript.features`: the patterns a script hands it.
use crate::script::host_ts::features;

fn file(tag: &str, text: &str) -> String {
    let p = crate::tmpsweep::scratch("ah-feat-", tag).join("t.jsonl");
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().to_string()
}

/// A configured pattern in JavaScript-only syntax (a lookahead) is an error to the script, counted, and never an abort of the daemon.
#[test]
fn a_pattern_the_engine_cannot_compile_is_an_error_to_the_script_not_an_abort() {
    let p = file("lookahead", "x12 foo bar\n");
    let spec = r#"{"needles":["x"],"res":[{"src":"foo(?=bar)","flags":""}]}"#;
    let before = crate::metrics::bumped_on_this_thread("script_regex_invalid", &[]);
    let e = features(&p, 1e6, spec).expect_err("a lookahead is not compilable here");
    assert!(format!("{e}").contains("foo(?=bar)"), "{e}");
    assert_eq!(crate::metrics::bumped_on_this_thread("script_regex_invalid", &[]), before + 1);
}

#[test]
fn a_valid_pattern_reports_its_captures() {
    let p = file("captures", "x12 and y\nnothing\n");
    let spec = r#"{"needles":["x"],"res":[{"src":"x(\\d+)","flags":""},{"src":"nomatch","flags":""}]}"#;
    assert_eq!(features(&p, 1e6, spec).unwrap(), r#"[{"m":[],"p":{},"r":[["x12","12"],null]}]"#);
}

/// A nested type, a missing or non-string type, and a literal mention in a real row all remain visible.
const REAL: &str = r#"{"type":null,"id":1,"message":{"type":"api-request-blob","content":[{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#;
const REPLAY: &str = r#"{"id":2,"message":{"content":[{"type":"tool_use","name":"Edit"}]},"type":"api-request-\u0062lob"}"#;

#[test]
fn replay_rows_do_not_contribute_tool_uses() {
    let p = file("replay-tools", &format!("{REAL}\n{REPLAY}\n"));
    let uses = crate::script::tool_use_scan::tool_use_scan(&p, 1e6, &["tool_use".into()], &["message".into(), "content".into()]);
    assert_eq!(uses, r#"[[null,[["Bash",null,"ls"]]]]"#);
}

#[test]
fn replay_rows_do_not_match_grep() {
    let p = file("replay-grep", &format!("{REAL}\n{REPLAY}\n"));
    let lines = crate::script::host_transcript::grep(&p, 1e6, r#"["tool_use"]"#, "", "").unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&lines).unwrap()["lines"], serde_json::json!([REAL]));
}

#[test]
fn replay_rows_do_not_produce_features_even_without_parse_if() {
    let p = file("replay-features", &format!("{REAL}\n{REPLAY}\n"));
    let spec = r#"{"needles":["tool_use"],"marks":["Bash","Edit"]}"#;
    assert_eq!(features(&p, 1e6, spec).unwrap(), r#"[{"m":[1,0],"p":{},"r":[]}]"#);
}

#[test]
fn replay_rows_never_enter_the_tail_ring_or_dropped_count() {
    let p = file("replay-tail", &format!("{REPLAY}\n{REAL}\n{REPLAY}\n"));
    let text = crate::script::host::tail_entries(&p, 1e6, 0.0, r#"[["id"]]"#, 1.0).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["lines"], serde_json::json!([[REPLAY.len() + 1, {"id":1}]]));
    assert_eq!(v["dropped"], 0);
    assert_eq!(v["droppedUnread"], 0);
}

#[test]
fn replay_rows_advance_the_range_cursor_without_taking_a_slot() {
    let first = format!("{REPLAY}\n{REAL}\n");
    let p = file("replay-range", &format!("{first}{REPLAY}\n{{\"id\":3}}\n{REPLAY}\n{{"));
    let read = |from| {
        let text = crate::script::host::range_entries(&p, from, 1e6, 0.0, r#"[["id"]]"#, 1.0).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let page = read(0.0);
    assert_eq!(page["lines"], serde_json::json!([[REPLAY.len() + 1, {"id":1}]]));
    assert_eq!(page["next"], first.len());
    assert_eq!(page["read"], REAL.len() + 1);
    let page = read(page["next"].as_f64().unwrap());
    assert_eq!(page["lines"], serde_json::json!([[first.len() + REPLAY.len() + 1, {"id":3}]]));
    let page = read(page["next"].as_f64().unwrap());
    assert_eq!(page["lines"], serde_json::json!([]));
    assert_eq!(page["read"], 0);
    assert_eq!(page["next"], page["size"].as_u64().unwrap() - 1, "leave the partial row for the next read");
}

#[test]
fn a_one_row_range_charges_only_the_buffer_it_fetched() {
    let block = crate::defaults::num("script.tail_buf_bytes") as usize;
    let p = file("range-probe", &format!("{}\n{}", REAL, "x".repeat(2 * block)));
    crate::load::take_scan();
    let result = crate::script::host::range_entries(&p, 0.0, 0.0, 0.0, r#"[["id"]]"#, 1.0).unwrap();
    let page: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(page["read"], REAL.len() + 1);
    assert_eq!(crate::load::take_scan(), block as u64);
}

#[test]
fn oversized_replay_rows_stream_past_line_max_without_losing_the_next_row() {
    use serde_json::{Value, json};
    let big = "z".repeat(crate::defaults::num("script.tail_buf_bytes") as usize * 2);
    let replay = format!("{{\"message\":\"{big}\",\"type\":\"api-request-blob\"}}\n");
    let real = "{\"id\":3}\n";
    let malformed = format!("{{broken{big}\n");
    let prefix = format!("{malformed}{replay}{real}{replay}");
    let p = file("replay-over", &format!("{prefix}{}", replay.trim_end()));
    let keep = r#"[["id"]]"#;
    let range: Value = serde_json::from_str(&crate::script::host::range_entries(&p, 0.0, 0.0, 16.0, keep, 3.0).unwrap()).unwrap();
    assert_eq!(range["lines"], json!([[0,null],[malformed.len() + replay.len(),{"id":3}]]));
    assert_eq!(range["read"], malformed.len() + real.len());
    assert_eq!(range["next"], prefix.len(), "the oversized unfinished row is still pending");
    let unfinished = format!(r#"{{"type":"assistant","text":"{big}"}}"#);
    let partial = file("real-partial", &format!("{real}{unfinished}"));
    let read = |offset| -> Value { serde_json::from_str(&crate::script::host::range_entries(&partial, offset, 0.0, 16.0, keep, 3.0).unwrap()).unwrap() };
    let page = read(0.0);
    assert_eq!(page["lines"], json!([[0,{"id":3}]]));
    assert_eq!(page["next"], real.len());
    std::fs::write(&partial, format!("{real}{unfinished}\n")).unwrap();
    let next = read(real.len() as f64);
    assert_eq!(next["lines"], json!([[real.len(), null]]));
    assert_eq!(next["next"], next["size"]);
    assert!(range["peak"].as_u64().unwrap() < big.len() as u64);
    let tail: Value = serde_json::from_str(&crate::script::host::tail_entries(&p, 0.0, 16.0, keep, 1.0).unwrap()).unwrap();
    assert_eq!(tail["lines"], json!([[malformed.len() + replay.len(),{"id":3}]]));
    assert_eq!(tail["dropped"], 1);
    assert_eq!(tail["droppedUnread"], 1);
    let raw: Value = serde_json::from_str(&crate::script::host::tail_lines(&p, 0.0, 16.0).unwrap()).unwrap();
    assert_eq!(raw["lines"].as_array().unwrap().len(), 5, "raw file lines remain physical");
}
