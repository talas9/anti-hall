#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

//! Selection, budget and the recap file of the clear recap. All content here is invented.
use super::*;
use std::os::unix::fs::PermissionsExt;

const MAX: usize = 8000;

fn asked(text: &str) -> Value {
    json!({"type": "user", "timestamp": "2030-01-01T00:00:00Z", "promptSource": "sdk", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
}

fn said(id: &str, text: &str, stop: &str) -> Value {
    json!({"type": "assistant", "message": {"id": id, "model": "m", "stop_reason": stop, "content": [{"type": "text", "text": text}]}})
}

fn answer(id: &str, text: &str) -> Value {
    said(id, text, "end_turn")
}

fn queued(mode: &str, text: &str) -> Value {
    json!({"type": "attachment", "attachment": {"type": "queued_command", "commandMode": mode, "prompt": [{"type": "text", "text": text}]}})
}

fn notification() -> Value {
    json!({"type": "user", "origin": {"kind": "task-notification"}, "promptSource": "system", "message": {"content": "<task-notification>done</task-notification>"}})
}

fn hold() -> Value {
    json!({"type": "user", "isMeta": true, "message": {"content": "Stop hook feedback: say it shorter"}})
}

fn pairs(items: &[Item]) -> Vec<(String, Vec<String>)> {
    items.iter().map(|i| (i.q.clone(), i.parts.iter().map(|p| format!("{}{}", if p.0 { "later:" } else { "" }, p.1)).collect())).collect()
}

fn claude(lines: &[Value]) -> Vec<(String, Vec<String>)> {
    pairs(&select(lines, false, 3, MAX))
}

fn one(q: &str, parts: &[&str]) -> (String, Vec<String>) {
    (q.to_string(), parts.iter().map(|p| (*p).to_string()).collect())
}

#[test]
fn a_question_typed_while_busy_counts_and_machine_envelopes_do_not() {
    let got = claude(&[
        asked("first?"),
        answer("a", "one"),
        queued("prompt", "second, while you worked?"),
        answer("b", "two"),
        asked("──── From: a workspace ────"),
        answer("c", "ack to the mail"),
        asked("anti-hall: recap trigger"),
        queued("task-notification", "a lane ended"),
    ]);
    assert_eq!(got, [one("first?", &["one"]), one("second, while you worked?", &["two"])]);
}

#[test]
fn narration_sidechain_compaction_and_synthetic_rows_are_left_out() {
    let mut side = answer("s", "a helper's words");
    side["isSidechain"] = json!(true);
    let mut summary = asked("the summary of everything before");
    summary["isCompactSummary"] = json!(true);
    let mut made_up = answer("y", "No response requested.");
    made_up["message"]["model"] = json!("<synthetic>");
    let got = claude(&[
        summary,
        asked("where is the spoon?"),
        said("n", "let me look", "tool_use"),
        json!({"type": "user", "promptSource": "sdk", "message": {"content": [{"type": "tool_result", "content": "found"}]}}),
        side,
        made_up,
        // one message over two rows
        said("z", "In the drawer.", "end_turn"),
        said("z", "The left one.", "end_turn"),
    ]);
    assert_eq!(got, [one("where is the spoon?", &["In the drawer.\n\nThe left one."])]);
}

#[test]
fn a_stop_hold_keeps_both_replies_and_a_long_later_report_is_labelled() {
    let report = format!("the lanes are done {}", "r".repeat(700));
    let got = select(
        &[
            asked("status?"),
            answer("a", "the full report"),
            hold(),
            answer("b", "short: fine"),
            notification(),
            answer("c", "brief ack"),
            notification(),
            answer("d", &report),
        ],
        false,
        3,
        MAX,
    );
    assert_eq!(pairs(&got), [one("status?", &["the full report", "short: fine", &format!("later:{report}")])]);
    // a later text shorter than the threshold is not a report
    assert_eq!(claude(&[asked("status?"), answer("a", "fine"), notification(), answer("c", "brief ack")]), [one("status?", &["fine"])]);
}

#[test]
fn a_long_later_report_survives_a_short_closing_line_after_it() {
    let report = format!("the lanes are done {}", "r".repeat(3000));
    let got = claude(&[asked("status?"), answer("a", "started"), notification(), answer("b", &report), hold(), answer("c", "Done.")]);
    assert_eq!(got, [one("status?", &["started", &format!("later:{report}")])]);
    // the same with another notification between them, and the newest of two reports wins
    let newer = format!("all merged {}", "m".repeat(700));
    let got = claude(&[
        asked("status?"),
        answer("a", "started"),
        notification(),
        answer("b", &report),
        notification(),
        answer("c", &newer),
        notification(),
        answer("d", "Done."),
    ]);
    assert_eq!(got, [one("status?", &["started", &format!("later:{newer}")])]);
}

#[test]
fn unanswered_messages_join_and_only_the_last_pairs_are_kept() {
    let got = claude(&[
        asked("q1"),
        answer("a", "1"),
        asked("q2"),
        answer("b", "2"),
        asked("q3"),
        answer("c", "3"),
        asked("and the lamp"),
        asked("is it on?"),
        answer("d", "yes"),
        asked("still waiting"),
    ]);
    assert_eq!(got, [one("q2", &["2"]), one("q3", &["3"]), one("and the lamp\n\nis it on?", &["yes"])]);
}

#[test]
fn codex_takes_the_final_answer_not_the_commentary() {
    let user = |t: &str| json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "UserMessage", "content": [{"type": "text", "text": t}]}}});
    let msg = |phase: &str, t: &str| json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "phase": phase, "content": [{"type": "output_text", "text": t}]}});
    let got = select(
        &[
            user("is it raining?"),
            msg("commentary", "checking"),
            json!({"type": "compacted", "payload": {}}),
            msg("final_answer", "No."),
            user("anti-hall: poke"),
        ],
        true,
        3,
        MAX,
    );
    assert_eq!(pairs(&got), [one("is it raining?", &["No."])]);
}

fn show(items: &[Item], max: usize, oldest_first: bool, path: &str) -> String {
    render(items, defaults::text("clear_recap.header"), max, oldest_first, path)
}

fn item(q: &str, text: &str) -> Item {
    Item { ts: String::new(), at: String::new(), q: q.to_string(), parts: vec![(false, text.to_string())] }
}

#[test]
fn the_recap_reads_oldest_first_and_fits_exactly() {
    let items = [item("older?", "old answer"), item("newer?", "new answer")];
    let out = show(&items, MAX, true, "/tmp/t.jsonl");
    assert!(out.starts_with(defaults::text("clear_recap.header")), "{out}");
    assert!(out.find("older?").unwrap() < out.find("newer?").unwrap(), "{out}");
    assert!(out.ends_with("new answer"), "{out}");
    let newest_first = show(&items, MAX, false, "/tmp/t.jsonl");
    assert!(newest_first.find("newer?").unwrap() < newest_first.find("older?").unwrap(), "{newest_first}");
    // one item whose whole text is exactly the limit is not cut; one unit less cuts it
    let alone = [item("q", &"x".repeat(1000))];
    let full = width(&show(&alone, MAX, true, "/tmp/t.jsonl"));
    assert_eq!(width(&show(&alone, full, true, "/tmp/t.jsonl")), full);
    assert!(show(&alone, full - 1, true, "/tmp/t.jsonl").contains("cut here"));
}

#[test]
fn a_newest_answer_over_the_limit_is_cut_at_a_line_end_with_the_path_and_older_ones_are_named() {
    let long = "a line of the long answer\n".repeat(400);
    let out = show(&[item("older?", "old answer"), item("newest?", &long)], 2000, true, "/tmp/t.jsonl");
    assert!(width(&out) <= 2000, "{}", width(&out));
    assert!(out.contains("a line of the long answer\n[cut here to fit; the whole text is in /tmp/t.jsonl]"), "{out}");
    assert!(out.contains("older answers did not fit") && !out.contains("old answer\n") && !out.contains("older?"), "{out}");
}

/// Whatever the limit, the newest answer is shown to its end or says that it was cut, though older ones want room beside it.
#[test]
fn the_newest_answer_is_whole_or_marked_as_cut_at_every_limit() {
    let path = format!("/tmp/{}/t.jsonl", "p".repeat(190));
    let cut_line = cut_line(&path);
    let q = "w".repeat(300);
    for len in [40, 700, 2500, 6000] {
        let older = item(&q, &"an older line\n".repeat(300));
        let items = [older.clone(), older, item(&q, &format!("{}THE END", "n".repeat(len)))];
        for max in (1200..=9000).step_by(13) {
            let out = show(&items, max, true, &path);
            assert!(width(&out) <= max, "{len} {max}: {}", width(&out));
            assert!(out.ends_with("THE END") || out.ends_with(&cut_line), "{len} {max}: {}", &out[out.len() - 80..]);
        }
    }
}

#[test]
fn a_cut_never_splits_a_character() {
    // each of these is two UTF-16 units: every limit from even to odd lands inside one
    let wide = "\u{1F600}".repeat(600);
    for max in [700, 701, 702, 703] {
        let out = show(&[item("q", &wide)], max, true, "/tmp/t.jsonl");
        assert!(width(&out) <= max && out.contains('\u{1F600}') && out.contains("cut here"), "{max}: {}", width(&out));
    }
    assert_eq!(take("a\u{1F600}b", 2), "a");
}

#[test]
fn the_longest_first_reply_gets_the_room() {
    let i = Item { ts: String::new(), at: String::new(), q: "q".to_string(), parts: vec![(false, "L".repeat(3000)), (false, "short correction".to_string())] };
    let out = show(&[i], 1000, true, "/tmp/t.jsonl");
    assert!(out.contains(&"L".repeat(500)) && !out.contains("short correction") && out.contains("cut here"), "{out}");
}

#[test]
fn a_long_question_is_shortened() {
    let got = select(&[asked(&"w".repeat(900)), answer("a", "yes")], false, 3, MAX);
    assert_eq!(width(&got[0].q), defaults::num("clear_recap.question_max_chars") as usize);
    assert!(got[0].q.ends_with(defaults::text("clear_recap.short_mark")));
}

fn cfg() -> Cfg {
    Cfg { on: true, answers: 3, max_chars: MAX, oldest_first: true, claude: Channel::Blocked, codex: Channel::Resume, terminal: true, carry: true }
}

fn transcript(dir: &Path, name: &str, rows: &[Value]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    p.to_string_lossy().into_owned()
}

fn text_of(p: &Path) -> String {
    read(p).map(|v| str_of(&v, "text").to_string()).unwrap()
}

#[test]
fn the_capture_is_private_and_carries_the_earlier_session_over_without_duplicates() {
    let d = crate::tmpsweep::scratch("ah-recap-", "carry");
    let first = transcript(&d, "one.jsonl", &[asked("kettle colour?"), answer("a", "teal"), asked("how many cups?"), answer("b", "four")]);
    let path = capture(&d, "chat-0001x", &first, "s1", false, &cfg(), 1).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let nonce = str_of(&read(&path).unwrap(), "nonce").to_string();
    assert_eq!(nonce.len(), 16);
    // the same session again replaces its own items and keeps the nonce
    capture(&d, "chat-0001x", &first, "s1", false, &cfg(), 2).unwrap();
    assert_eq!(str_of(&read(&path).unwrap(), "nonce"), nonce);
    assert_eq!(text_of(&path).matches("teal").count(), 1);
    // the next session answered nothing: the answers before it are still shown, after a second clear too
    for (sid, name) in [("s2", "two.jsonl"), ("s3", "three.jsonl")] {
        let quiet = transcript(&d, name, &[asked("anti-hall: resume"), answer("c", "working on it")]);
        capture(&d, "chat-0001x", &quiet, sid, false, &cfg(), 3).unwrap();
        let text = text_of(&path);
        assert!(text.matches("teal").count() == 1 && text.matches("four").count() == 1, "{text}");
    }
    assert_ne!(str_of(&read(&path).unwrap(), "nonce"), nonce, "another session, another nonce");
    // new answers push the oldest carried one out
    let more = transcript(&d, "four.jsonl", &[asked("lamp?"), answer("d", "on"), asked("door?"), answer("e", "shut")]);
    capture(&d, "chat-0001x", &more, "s4", false, &cfg(), 4).unwrap();
    let text = text_of(&path);
    assert!(!text.contains("teal") && text.contains("four") && text.contains("on") && text.contains("shut"), "{text}");
}

#[test]
fn a_missing_transcript_or_nothing_answered_gives_no_recap() {
    let d = crate::tmpsweep::scratch("ah-recap-", "none");
    assert!(capture(&d, "chat-0001x", "/nonexistent/t.jsonl", "s1", false, &cfg(), 1).is_none());
    let silent = transcript(&d, "t.jsonl", &[asked("anyone?")]);
    assert!(capture(&d, "chat-0001x", &silent, "s1", false, &cfg(), 1).is_none());
}

#[test]
fn a_note_of_a_typed_clear_is_captured_once_per_change_of_its_transcript() {
    let d = crate::tmpsweep::scratch("ah-recap-", "note");
    let t = transcript(&d, "t.jsonl", &[asked("kettle colour?"), answer("a", "teal")]);
    let now = crate::health::now_ms() + 3_600_000;
    let note = d.join(file_name("auto_rotate.owner_prefix", "0123456789abcdef"));
    std::fs::write(&note, json!({"sessionId": "s1", "transcript": t, "chat": Value::Null, "writtenAt": now - 1000}).to_string()).unwrap();
    assert!(typed_due(&d, &cfg(), now));
    typed(&d, &cfg(), now, true, &HashMap::new());
    assert!(text_of(&path_of(&d, "0123456789abcdef")).contains("teal"));
    assert!(!typed_due(&d, &cfg(), now), "nothing changed, nothing is read again");
    assert!(!typed_due(&d, &Cfg::off(), now));
}

/// Note of a clear typed in a terminal of the folder `key`.
fn typed_note(d: &Path, key: &str, sid: &str, transcript: &str, now: u64) {
    let note = d.join(file_name("auto_rotate.owner_prefix", key));
    std::fs::write(note, json!({"sessionId": sid, "transcript": transcript, "chat": Value::Null, "writtenAt": now - 1000}).to_string()).unwrap();
}

#[test]
fn terminals_of_one_folder_never_show_each_others_answers() {
    let d = crate::tmpsweep::scratch("ah-recap-", "folder");
    let now = crate::health::now_ms() + 3_600_000;
    let key = "0123456789abcdef";
    for (sid, colour) in [("s1", "teal"), ("s2", "amber")] {
        let t = transcript(&d, &format!("{sid}.jsonl"), &[asked("kettle colour?"), answer("a", colour)]);
        typed_note(&d, key, sid, &t, now);
        typed(&d, &cfg(), now, true, &HashMap::new());
        assert!(text_of(&path_of(&d, key)).contains(colour));
    }
    assert!(!text_of(&path_of(&d, key)).contains("teal"), "{}", text_of(&path_of(&d, key)));
}

#[test]
fn a_terminals_recap_leaves_room_for_the_other_start_messages() {
    let d = crate::tmpsweep::scratch("ah-recap-", "cap");
    let now = crate::health::now_ms() + 3_600_000;
    let t = transcript(&d, "t.jsonl", &[asked("tell me all"), answer("a", &"a line of the answer\n".repeat(600))]);
    typed_note(&d, "0123456789abcdef", "s1", &t, now);
    typed(&d, &Cfg { max_chars: 9000, ..cfg() }, now, true, &HashMap::new());
    let (w, cap) = (width(&text_of(&path_of(&d, "0123456789abcdef"))), defaults::num("clear_recap.terminal_max_chars") as usize);
    assert!(w <= cap && w > cap - 200, "{w}");
}

#[test]
fn old_recap_files_are_removed_and_young_ones_and_markers_stay() {
    let home = crate::tmpsweep::scratch("ah-recap-", "sweep");
    let d = dir_of(&home);
    std::fs::create_dir_all(&d).unwrap();
    let keep = defaults::secs("clear_recap.keep_s");
    let hour = std::time::Duration::from_secs(3600);
    let recap = file_name("clear_recap.file_prefix", "chat-0001x");
    let put = |name: &str, age| {
        std::fs::write(d.join(name), "{}").unwrap();
        std::fs::File::options().write(true).open(d.join(name)).unwrap().set_modified(std::time::SystemTime::now() - age).unwrap();
    };
    let old = [recap.clone(), "recap-chat-0001x.1.2.tmp.json".to_string(), file_name("clear_recap.shown_prefix", "chat-0001x")];
    let stay = [file_name("clear_recap.file_prefix", "chat-0002x"), file_name("auto_rotate.marker_prefix", "chat-0001x")];
    old.iter().for_each(|n| put(n, keep + hour));
    put(&stay[0], keep - hour);
    put(&stay[1], keep + hour);
    assert_eq!(sweep(&home), old.len());
    assert!(old.iter().all(|n| !d.join(n).exists()) && stay.iter().all(|n| d.join(n).exists()));
}

/// The trigger the job sends for a captured recap is the prompt the hook answers.
#[test]
fn a_captured_nonce_makes_a_trigger_the_hook_accepts() {
    let d = crate::tmpsweep::scratch("ah-recap-", "nonce");
    let t = transcript(&d, "t.jsonl", &[asked("kettle colour?"), answer("a", "teal")]);
    let path = capture(&d, "chat-0001x", &t, "s1", false, &cfg(), 1).unwrap();
    let recap = read(&path).unwrap();
    let text = defaults::render("clear_recap.trigger", &[("chat", &"chat-0001x"), ("nonce", &str_of(&recap, "nonce"))]);
    let got = Regex::new(defaults::text("clear_recap.trigger_re")).unwrap();
    let got = got.captures(&text).unwrap();
    assert_eq!((&got[1], &got[2]), ("chat-0001x", str_of(&recap, "nonce")));
}

#[test]
fn a_panic_or_a_pipe_in_place_of_the_transcript_gives_no_recap() {
    assert_eq!(guarded(7, || panic!("invented")), 7);
    let d = crate::tmpsweep::scratch("ah-recap-", "pipe");
    let p = d.join("t.jsonl");
    assert!(std::process::Command::new("mkfifo").arg(&p).status().unwrap().success());
    assert!(capture(&d, "chat-0001x", &p.to_string_lossy(), "s1", false, &cfg(), 1).is_none());
}

/// Terminals of one folder can show each other's answers, so a terminal's first line says when the newest was written; a chat's does not.
#[test]
fn a_terminals_header_names_the_time_of_the_newest_answer() {
    let d = crate::tmpsweep::scratch("ah-recap-", "time");
    let at = |ts: &str, mut row: Value| {
        row["timestamp"] = json!(ts);
        row
    };
    let (early, late) = ("2030-03-04T05:06:07.000Z", "2030-03-04T08:09:10.000Z");
    let report = format!("the lanes are done {}", "r".repeat(700));
    let rows = [asked("status?"), at(early, answer("a", "started")), notification(), at(late, answer("b", &report))];
    let t = transcript(&d, "t.jsonl", &rows);
    let first_line = |cfg: &Cfg, key| text_of(&capture(&d, key, &t, "s1", false, cfg, 1).unwrap()).lines().next().unwrap().to_string();
    let head = first_line(&cfg().terminals(), "0123456789abcdef");
    let time = local(late).unwrap();
    assert!(time.starts_with("2030-03-0") && time.len() == 16, "{time}");
    assert_eq!(head, defaults::render("clear_recap.terminal_header", &[("time", &time)]));
    assert_ne!(local(early), local(late));
    assert_eq!(first_line(&cfg(), "chat-0001x"), defaults::text("clear_recap.header"));
    // a transcript without times: the plain header
    let bare = transcript(&d, "bare.jsonl", &[asked("status?"), answer("a", "started")]);
    let text = text_of(&capture(&d, "0123456789abcdef", &bare, "s2", false, &cfg().terminals(), 1).unwrap());
    assert!(text.starts_with(defaults::text("clear_recap.header")), "{text}");
}
