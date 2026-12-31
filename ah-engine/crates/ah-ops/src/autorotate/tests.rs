#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

//! The executor of auto-rotate against a fake `orca` (ORCA_CLI_COMMAND under the temp dir), a fake Orca runtime (the clear) and a scratch
//! home: exactly one clear of the session's own chat when every condition holds, nothing when the live re-check fails, then one prompt, and
//! `resumed` only after a reply. The Stop-side conditions (running agent, stale handover, terminal surface, cap, skip) are exercised end
//! to end in `tests/it/auto_rotate_e2e.rs`.

use super::*;
use std::os::unix::fs::PermissionsExt;

#[path = "../../../../tests/it/fake_orca_runtime.rs"]
mod fake;

const ID: &str = "chat-aaaa1111";
const NOW: u64 = 10_000_000;

/// The file as it was `ms` ago.
fn age(path: &Path, ms: u64) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_millis(ms)).unwrap();
}

struct Fixture {
    dir: PathBuf,
    home: PathBuf,
    runtime: fake::FakeRuntime,
}

impl Fixture {
    /// `mode` is the fake chat: `done` (idle), `working`, `terminal` (kind is not chat), `absent` (not listed), `listfail`, `sendfail`, `touch` (idle, but listing it touches the file named in `transcript`: a turn line is appended to it: a turn began after the first check).
    fn new(tag: &str, mode: &str) -> Fixture {
        let dir = crate::tmpsweep::scratch("ah-autorotate-", tag);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let bin = dir.join("orca");
        std::fs::write(dir.join("mode"), mode).unwrap();
        std::fs::write(
            &bin,
            format!(
                r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls"
mode=$(cat "$d/mode")
case "$1 $2" in
  'agent list')
    case "$mode" in
      listfail) echo '{{"ok":false,"error":{{"code":"x","message":"list broke"}}}}'; exit 1;;
      absent) echo '{{"ok":true,"result":{{"agents":[]}}}}';;
      cut) echo '{{"ok":true,"result":{{"agents":[],"truncated":true}}}}';;
      terminal) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"terminal","state":"done"}}]}}}}';;
      working) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"working"}}]}}}}';;
      vanish) mv "$d/quiet.jsonl" "$d/moved.jsonl"; echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
      touch) echo '{{"type":"user","timestamp":'$(date +%s)000'}}' >> "$(cat "$d/transcript")"; echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
      replied) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done","lastAssistantMessage":"on it","updatedAt":'$(cat "$d/updated")'}}]}}}}';;
      moved) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done","updatedAt":'$(cat "$d/updated")'}}]}}}}';;
      *) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
    esac;;
  'agent send')
    echo '{{"ok":true,"result":{{"status":"accepted","receipt":{{"requestId":"r1"}}}}}}';;
  *) exit 3;;
esac
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let runtime = fake::FakeRuntime::start(ID, "s1", &dir.join("calls"), &dir.join("mode"));
        Fixture { dir, home, runtime }
    }

    fn base_env(&self) -> HashMap<String, String> {
        HashMap::from([
            ("PATH".to_string(), std::env::var("PATH").unwrap_or_default()),
            ("HOME".to_string(), self.home.display().to_string()),
            ("ORCA_USER_DATA_PATH".to_string(), self.runtime.dir.display().to_string()),
            ("ORCA_CLI_COMMAND".to_string(), self.dir.join("orca").display().to_string()),
        ])
    }

    /// A request written by the Stop check (`requested_at` ms) with a real handover file.
    fn request(&self, requested_at: u64) {
        let dir = dir_of(&self.home);
        std::fs::create_dir_all(&dir).unwrap();
        let handover = self.dir.join("HANDOVER.md");
        // complete by the Stop check's rule and quiet for a minute: the job sends only from such a file
        std::fs::write(&handover, format!("# handover\n{}\n## Next action\ngo on with the next step\n", "what was done and what is open\n".repeat(10)))
            .unwrap();
        age(&handover, 60_000);
        let transcript = self.dir.join("quiet.jsonl");
        std::fs::File::create(&transcript).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(requested_at)).unwrap();
        let req = json!({"chatId": ID, "sessionId": "s1", "handover": handover, "transcript": self.dir.join("quiet.jsonl"), "cwd": self.dir, "pct": 96, "requestedAt": requested_at, "notBefore": requested_at});
        std::fs::write(dir.join(file_name("auto_rotate.request_prefix", ID)), req.to_string()).unwrap();
    }

    /// The request again (a new one, as a later Stop writes it) for the handover at `handover`.
    fn request_for(&self, handover: &Path) {
        let dir = dir_of(&self.home);
        let req = json!({"chatId": ID, "sessionId": "s1", "handover": handover, "transcript": self.dir.join("quiet.jsonl"), "cwd": self.dir, "pct": 96, "requestedAt": NOW - 1000, "notBefore": NOW - 1000});
        std::fs::write(dir.join(file_name("auto_rotate.request_prefix", ID)), req.to_string()).unwrap();
        std::fs::remove_file(dir.join(defaults::text("auto_rotate.handled_file"))).ok();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls")).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
    }

    fn sends(&self) -> Vec<String> {
        self.calls().into_iter().filter(|c| c.starts_with("clear ")).collect()
    }

    /// The prompts sent to the chat.
    fn prompts(&self) -> Vec<String> {
        self.calls().into_iter().filter(|c| c.starts_with("agent send")).collect()
    }

    fn marker(&self) -> Option<Map<String, Value>> {
        read_marker(&dir_of(&self.home), ID)
    }

    fn run(&self, now: u64, enabled: bool) -> Vec<Done> {
        self.run_cap(now, enabled, 2)
    }

    fn run_cap(&self, now: u64, enabled: bool, max_per_hour: u64) -> Vec<Done> {
        run(&self.home, now, enabled, Recheck { on: false, done: true, recap: recap::Cfg::off() }, 60_000, max_per_hour, &self.base_env())
            .expect("the lock is free")
    }

    /// `n` ledger lines of `outcome_key`, written `age` ms before NOW.
    fn ledger(&self, outcome_key: &str, n: usize, age: u64) {
        let dir = dir_of(&self.home);
        std::fs::create_dir_all(&dir).unwrap();
        let row = json!({"ts": NOW - age, "outcome": outcome(outcome_key), "chatId": ID, "requestedAt": 0, "detail": ""}).to_string();
        std::fs::write(dir.join(defaults::text("auto_rotate.ledger_file")), format!("{row}\n").repeat(n)).unwrap();
    }
}

#[test]
fn a_due_request_for_an_idle_chat_sends_exactly_one_clear_to_its_own_id() {
    let f = Fixture::new("sent", "done");
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("sent"), outcome("resume_sent")], "{out:?}");
    assert!(f.prompts().len() == 1 && f.prompts()[0].contains("Continue from the handover at"), "{:?}", f.prompts());
    assert_eq!(f.sends(), [format!("clear {ID} 4 {}", native::fingerprint(ID))]);
    let m = f.marker().expect("the marker is written before the send");
    assert_eq!(m["chatId"], ID);
    assert_eq!(m["status"], "sent");
    assert!(m["handoverPath"].as_str().unwrap().ends_with("HANDOVER.md"));
    // handled once: a second run sends nothing more
    assert!(f.run(NOW + 1, true).is_empty());
    assert_eq!((f.sends().len(), f.prompts().len()), (1, 1));
    // `resumed` only once the chat replied after the prompt
    assert!(!f.marker().unwrap().contains_key("resumedAt"));
    std::fs::write(f.dir.join("updated"), (NOW + 5_000).to_string()).unwrap();
    std::fs::write(f.dir.join("mode"), "replied").unwrap();
    assert_eq!(f.run(NOW + 6_000, true)[0].outcome, outcome("resumed"));
    assert!(f.marker().unwrap().contains_key("resumedAt"));
    assert!(f.run(NOW + 7_000, true).is_empty());
}

/// The fingerprint is Orca's own (the value its chat box's code gives for this chat id).
#[test]
fn the_fingerprint_is_orcas() {
    assert_eq!(native::fingerprint(ID), "4f04f6463a845e8ae3579cf99cf469d0d71015bbff3ff0feae59dd6607fc6865");
    // of a cancel: computed as the script whose cancels Orca 1.4.317 accepted computes it (T-1174)
    assert_eq!(native::cancel_fingerprint(ID, "turn-1"), "886fe7c6c4c304ef392dc3b6181b5357aa02cd117678d33079251791a1d7d334");
}

/// Orca's access key appears in no outcome, state file or ledger, even when Orca's own error holds it; a chat that runs another session
/// than the one that asked, and a socket in a folder others can write to, get no request at all.
#[test]
fn the_key_never_leaks_and_a_foreign_request_sends_nothing() {
    let f = Fixture::new("keyleak", "rpcfail");
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out[0].outcome, outcome("send_failed"));
    let mut text = format!("{out:?}");
    for e in std::fs::read_dir(dir_of(&f.home)).unwrap().flatten() {
        text += &std::fs::read_to_string(e.path()).unwrap_or_default();
    }
    assert!(!text.contains(fake::KEY) && text.contains(defaults::text("auto_rotate.msg_native_shape")), "{text}");
    let g = Fixture::new("foreign", "done");
    g.request(NOW - 1000);
    let path = dir_of(&g.home).join(file_name("auto_rotate.request_prefix", ID));
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("\"s1\"", "\"another\"")).unwrap();
    let foreign = g.run(NOW, true);
    assert_eq!((&foreign[0].outcome, foreign[0].detail.as_str()), (&outcome("cancelled"), defaults::text("auto_rotate.msg_native_owner")));
    let h = Fixture::new("shared-dir", "done");
    h.request(NOW - 1000);
    std::fs::set_permissions(&h.runtime.dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(h.run(NOW, true)[0].detail, defaults::text("auto_rotate.msg_native_socket"));
    assert!(g.calls().iter().chain(&h.calls()).all(|c| c.starts_with("agent list")), "{:?} {:?}", g.calls(), h.calls());
}

/// Orca's record of the fake chat: its native session and the time of a completed clear, if one ran.
fn record_is(f: &Fixture, native: Option<&str>, cleared_at: Option<u64>) {
    let mut rec = json!({"lease": {"runtimeFence": 4}});
    if let Some(at) = cleared_at {
        rec["conversationCommand"] = json!({"command": "clear", "state": "completed"});
        rec["providerContextBoundary"] = json!({"clearedAt": at});
    }
    let db = rusqlite::Connection::open(f.runtime.dir.join("agent-session-domain.db")).unwrap();
    db.execute("UPDATE agent_session_records SET record_json = ?1, adopted_native_id = ?2", (rec.to_string(), native)).unwrap();
}

/// A chat cleared by hand (or running another session) ends the request at once: one ledger line, nothing sent, never asked again, and the
/// idle recheck's record of that order is ended too.
#[test]
fn a_chat_that_no_longer_runs_the_session_ends_the_request_at_once() {
    for (tag, native) in [("handclear", None), ("othersession", Some("s2"))] {
        let f = Fixture::new(tag, "done");
        f.request(NOW - 1000);
        record_is(&f, native, Some(crate::health::now_ms()));
        let dir = dir_of(&f.home);
        let rec =
            json!({"chatId": ID, "sessionId": "s1", "cwd": f.dir, "transcript": f.dir.join("quiet.jsonl"), "orderedAt": NOW - 5000, "writtenAt": NOW - 1000});
        std::fs::write(dir.join(file_name("auto_rotate.recheck_prefix", ID)), rec.to_string()).unwrap();
        let step = defaults::num("auto_rotate.retry_ms").max(defaults::num("auto_rotate.recheck_interval_ms"));
        let run_on =
            |now| run(&f.home, now, true, Recheck { on: true, done: true, recap: recap::Cfg::off() }, 60_000, 9, &f.base_env()).expect("the lock is free");
        let out = run_on(NOW);
        assert_eq!(out.len(), 1, "{tag}: {out:?}");
        assert_eq!((&out[0].outcome, out[0].detail.as_str()), (&outcome("cancelled"), defaults::text("auto_rotate.msg_native_owner")), "{tag}");
        assert!(run_on(NOW + step).is_empty() && run_on(NOW + 2 * step).is_empty(), "{tag}");
        assert!(f.sends().is_empty() && f.prompts().is_empty(), "{tag}: {:?}", f.calls());
        let ledger = std::fs::read_to_string(dir.join(defaults::text("auto_rotate.ledger_file"))).unwrap();
        assert_eq!(ledger.lines().count(), 1, "{tag}: {ledger}");
        let note = read_object(&dir.join(file_name("auto_rotate.recheck_note_prefix", ID))).expect("the record was looked at");
        assert_eq!(note["endedWhy"], defaults::raw("auto_rotate.recheck_ends").str_field("given_up"), "{tag}");
    }
}

/// No native session and no clear since the handover may be a session not adopted yet: asked again, nothing sent meanwhile.
#[test]
fn a_chat_with_no_native_session_and_no_later_clear_is_retried() {
    for (tag, cleared_at) in [("notadopted", None), ("oldclear", Some(1))] {
        let f = Fixture::new(tag, "done");
        f.request(NOW - 1000);
        record_is(&f, None, cleared_at);
        assert_eq!(f.run_cap(NOW, true, 9)[0].outcome, outcome("send_failed"), "{tag}");
        assert!(f.sends().is_empty(), "{tag}");
        record_is(&f, Some("s1"), cleared_at);
        assert_eq!(f.run_cap(NOW + defaults::num("auto_rotate.retry_ms"), true, 9)[0].outcome, outcome("sent"), "{tag}");
    }
}

/// A clear that ran but whose answer was lost is settled from Orca's own record, not sent again.
#[test]
fn a_lost_answer_is_settled_from_orcas_record() {
    let f = Fixture::new("lost", "sendlost");
    f.request(NOW - 1000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("in_doubt"));
    let out = f.run(NOW + 5, true);
    assert_eq!((f.sends().len(), f.prompts().len()), (1, 1), "{out:?}");
    assert!(f.marker().unwrap().contains_key("clearedAt"));
}

#[test]
fn every_failed_live_condition_sends_nothing() {
    // (mode, enabled, request age ms, expected outcome key, whether the marker may exist)
    for (mode, enabled, age, key) in [
        ("done", false, 1000, "off"),
        ("working", true, 1000, "busy"),
        ("terminal", true, 1000, "not_chat"),
        ("absent", true, 1000, "gone"),
        ("listfail", true, 1000, "list_failed"),
        ("done", true, 9_000_000, "expired"),
    ] {
        let f = Fixture::new(&format!("none-{mode}-{key}"), mode);
        f.request(NOW - age);
        let out = f.run(NOW, enabled);
        assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome(key)], "{key}: {out:?}");
        assert!(f.sends().is_empty(), "{key}: a send was made: {:?}", f.calls());
        assert!(f.marker().is_none(), "{key}: a marker was written");
    }
}

#[test]
fn a_request_with_no_handover_file_sends_nothing() {
    let f = Fixture::new("nohandover", "done");
    f.request(NOW - 1000);
    std::fs::remove_file(f.dir.join("HANDOVER.md")).unwrap(); // the fixture's own file
    let out = f.run(NOW, true);
    assert_eq!(out[0].outcome, outcome("marker_failed"));
    assert!(f.calls().is_empty());
}

#[test]
fn a_failed_send_is_recorded_and_not_repeated_at_once() {
    let f = Fixture::new("sendfail", "sendfail");
    f.request(NOW - 1000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("send_failed"));
    assert_eq!(f.marker().unwrap()["status"], "failed");
    assert!(f.run(NOW + 5, true).is_empty());
    assert_eq!(f.sends().len(), 1);
}

/// GH #1442: a chat whose clear fails is idle, so no Stop asks again: the job does, then tells its owner.
#[test]
fn a_clear_that_keeps_failing_is_retried_then_given_up_in_sight_of_the_owner() {
    let f = Fixture::new("retry", "sendfail");
    f.request(NOW - 1000);
    let step = defaults::num("auto_rotate.retry_ms");
    let mut seen = vec![];
    let tries = defaults::num("auto_rotate.max_attempts");
    for i in 0..tries + 2 {
        seen.extend(f.run_cap(NOW + i * step, true, 9).into_iter().map(|d| d.outcome));
    }
    let mut want = vec![outcome("send_failed"); tries as usize];
    want.push(outcome("gave_up"));
    assert_eq!(seen, want);
    assert_eq!(f.sends().len() as u64, tries);
    assert!(f.prompts().len() == 1 && f.prompts()[0].contains("Type /clear in this chat's box"), "{:?}", f.prompts());
    assert!(f.marker().unwrap().contains_key("gaveUpAt"));
    // a chat that works again on the second attempt is cleared, and so is one that was busy
    for mode in ["sendfail", "working"] {
        let g = Fixture::new(&format!("retry-works-{mode}"), mode);
        g.request(NOW - 1000);
        g.run_cap(NOW, true, 9);
        std::fs::write(g.dir.join("mode"), "done").unwrap();
        assert_eq!(g.run_cap(NOW + step, true, 9)[0].outcome, outcome("sent"), "{mode}");
    }
    // one that stays busy is given up the same way, and nothing was ever sent to clear it
    let b = Fixture::new("retry-busy", "working");
    b.request(NOW - 1000);
    let seen: Vec<String> = (0..tries + 2).flat_map(|i| b.run_cap(NOW + i * step, true, 9)).map(|d| d.outcome).collect();
    let mut want = vec![outcome("busy"); tries as usize];
    want.push(outcome("gave_up"));
    assert_eq!(seen, want);
    assert!(b.sends().is_empty() && b.prompts().len() == 1 && b.marker().unwrap().contains_key("gaveUpAt"), "{:?}", b.prompts());
}

/// A request over the hourly limit waits and is sent once the hour has room, at no cost in attempts.
#[test]
fn a_request_over_the_hourly_limit_waits_for_room() {
    let f = Fixture::new("cap-waits", "done");
    f.ledger("sent", 2, 60_000);
    f.request(NOW - 1000);
    assert_eq!(f.run_cap(NOW, true, 2)[0].outcome, outcome("skipped_cap"));
    let step = defaults::num("auto_rotate.retry_ms");
    let sent = (1..70).find(|i| f.run_cap(NOW + i * step, true, 2).first().is_some_and(|d| d.outcome == outcome("sent")));
    assert!(sent.is_some_and(|i| i >= 59), "{sent:?}");
}

#[test]
fn a_send_no_clear_followed_is_unverified_once() {
    let f = Fixture::new("unverified", "senddoubt");
    f.request(NOW - 1000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("in_doubt"));
    // the marker's sentAt is the real clock; a later "now" past the verify timeout reports it
    let later = crate::health::now_ms() + 120_000;
    let out = f.run(later, true);
    assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome("unverified")], "{out:?}");
    assert!(f.marker().unwrap().contains_key("unverifiedAt"));
    assert_eq!(last_rotation(&f.home).map(|r| r.0), Some(outcome("unverified")));
    // reported once; asked again only after the pause, because the chat is still idle and no turn ran
    assert!(f.run(later + 1, true).is_empty());
    assert_eq!(f.sends().len(), 1);
    assert_eq!(f.run(later + defaults::num("auto_rotate.retry_ms"), true)[0].outcome, outcome("in_doubt"));
    assert_eq!(f.sends().len(), 2);
}

#[test]
fn a_send_still_inside_the_verify_timeout_is_not_yet_unverified() {
    let f = Fixture::new("waiting", "senddoubt");
    f.request(NOW - 1000);
    f.run(NOW, true);
    let soon = crate::health::now_ms() + 1000;
    assert!(f.run(soon, true).is_empty());
    assert!(!f.marker().unwrap().contains_key("unverifiedAt"));
}

/// A request that names a transcript, as the Stop check writes it.
fn request_with_transcript(f: &Fixture, requested_at: u64, transcript: &Path) {
    f.request(requested_at);
    let path = dir_of(&f.home).join(file_name("auto_rotate.request_prefix", ID));
    let mut req: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    req["transcript"] = json!(transcript);
    std::fs::write(path, req.to_string()).unwrap();
}

#[test]
fn a_missing_transcript_cancels_at_either_check() {
    for mode in ["done", "vanish"] {
        let f = Fixture::new(&format!("missing-{mode}"), mode);
        f.request(NOW - 1000);
        if mode == "done" {
            std::fs::rename(f.dir.join("quiet.jsonl"), f.dir.join("moved.jsonl")).unwrap();
        }
        assert_eq!(f.run(NOW, true)[0].outcome, outcome("cancelled"));
        assert!(f.sends().is_empty());
        assert_eq!(list_calls(&f), usize::from(mode == "vanish"));
    }
}

/// Append `lines` to the transcript at `path`; its modification time is `at` (ms).
fn append(path: &Path, lines: &str, at: u64) {
    use std::io::Write;
    let mut f = std::fs::File::options().append(true).create(true).open(path).unwrap();
    f.write_all(lines.as_bytes()).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(at)).unwrap();
}

/// A transcript line of `kind` timed `at` (ms).
fn line_at(kind: &str, at: u64) -> String {
    format!("{}\n", json!({"type": kind, "timestamp": at}))
}

/// What a running agent makes the host append: lines with no time.
fn untimed() -> String {
    format!("{}\n", json!({"type": "data-flow-records", "v": 1, "records": []})).repeat(3)
}

/// A request held five minutes for agents, its transcript last holding the Stop's own answer.
fn held(f: &Fixture, tag: &str) -> PathBuf {
    let tr = f.dir.join(format!("{tag}.jsonl"));
    let asked = NOW - 300_000;
    append(&tr, &line_at("assistant", asked), asked);
    request_with_transcript(f, asked, &tr);
    tr
}

#[test]
fn untimed_lines_and_late_links_during_a_hold_are_no_turn() {
    for (tag, lines) in [("untimed", untimed()), ("link", format!("{}{}", untimed(), line_at("pr-link", NOW - 60_000)))] {
        let f = Fixture::new(&format!("held-{tag}"), "done");
        append(&held(&f, tag), &lines, NOW - 1_000);
        let out = f.run(NOW, true);
        assert_eq!(out[0].outcome, outcome("sent"), "{tag}: {out:?}");
        assert_eq!(f.sends().len(), 1, "{tag}");
    }
}

#[test]
fn a_prompt_taken_from_the_queue_is_a_turn_before_its_own_line() {
    let queued = |op: &str| format!("{}\n", json!({"type": "queue-operation", "operation": op, "timestamp": NOW - 5_000}));
    for (tag, lines, wanted) in [
        ("dequeue", queued("dequeue"), "cancelled"),
        ("queued", format!("{}{}", queued("enqueue"), queued("remove")), "sent"),
        // a last line still being written may be the start of a turn
        ("partial", String::from("{\"type\":\"us"), "cancelled"),
    ] {
        let f = Fixture::new(&format!("held-{tag}"), "done");
        append(&held(&f, tag), &lines, NOW - 1_000);
        assert_eq!(f.run(NOW, true)[0].outcome, outcome(wanted), "{tag}");
        assert_eq!(f.sends().len(), usize::from(wanted == "sent"), "{tag}");
    }
}

#[test]
fn a_real_turn_during_a_hold_cancels_it() {
    let f = Fixture::new("held-turn", "done");
    append(&held(&f, "tr"), &format!("{}{}", line_at("user", NOW - 60_000), untimed()), NOW - 1_000);
    assert_eq!(f.run(NOW, true)[0].detail, defaults::text("auto_rotate.msg_cancelled_transcript"));
    assert!(f.sends().is_empty());
}

#[test]
fn a_busy_chat_with_a_growing_transcript_is_asked_again_not_dropped() {
    let f = Fixture::new("held-busy", "working");
    let tr = held(&f, "tr");
    append(&tr, &untimed(), NOW - 1_000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("busy"));
    std::fs::write(f.dir.join("mode"), "done").unwrap();
    let later = NOW + defaults::num("auto_rotate.retry_ms");
    append(&tr, &untimed(), later);
    assert_eq!(f.run(later, true)[0].outcome, outcome("sent"));
}

#[test]
fn a_tail_that_cannot_show_there_was_no_turn_counts_as_one() {
    let f = Fixture::new("held-blind", "done");
    let tr = held(&f, "tr");
    // more untimed bytes than the tail holds: the last timed line is out of it
    let many = untimed().repeat(defaults::num("auto_rotate.turn_tail_bytes") as usize / untimed().len() + 1);
    append(&tr, &many, NOW - 1_000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("cancelled"));
    assert!(f.sends().is_empty());
}

#[test]
fn a_recheck_record_survives_untimed_lines_and_a_moved_row_but_not_a_turn() {
    let turn = defaults::raw("auto_rotate.recheck_ends").str_field("turn");
    for (tag, extra, codex, ends) in
        [("claude", untimed(), false, false), ("turn", line_at("user", NOW - 1_000), false, true), ("codex", untimed(), true, true)]
    {
        let f = Fixture::new(&format!("recheck-{tag}"), "moved");
        std::fs::write(f.dir.join("updated"), (NOW - 1_000).to_string()).unwrap();
        let dir = dir_of(&f.home);
        std::fs::create_dir_all(&dir).unwrap();
        let tr = f.dir.join("tr.jsonl");
        let written = NOW - 300_000;
        append(&tr, &format!("{}{extra}", line_at("assistant", written)), NOW - 1_000);
        let rec = json!({"chatId": ID, "sessionId": "s1", "cwd": f.dir, "transcript": tr, "orderedAt": written - 1, "writtenAt": written, "codex": codex});
        std::fs::write(dir.join(file_name("auto_rotate.recheck_prefix", ID)), rec.to_string()).unwrap();
        recheck::recheck(&dir, NOW, &f.base_env(), &Map::new(), true);
        let note = read_object(&dir.join(file_name("auto_rotate.recheck_note_prefix", ID))).expect("looked at");
        let why = note.get("endedWhy").and_then(Value::as_str);
        // a Claude record may go on to ask the script, which can end it for its own reason: never as a turn or a moved row
        if ends {
            assert_eq!(why, Some(turn), "{tag}");
        } else {
            assert!(why.is_none_or(|w| w != turn && w != defaults::raw("auto_rotate.recheck_ends").str_field("moved")), "{tag}: {why:?}");
        }
    }
}

#[test]
fn a_turn_after_the_request_abandons_it_by_transcript_mtime() {
    let f = Fixture::new("turn-mtime", "done");
    let tr = f.dir.join("tr.jsonl");
    std::fs::write(&tr, "{}\n").unwrap();
    request_with_transcript(&f, NOW - 1000, &tr);
    // a turn line a minute after the request
    append(&tr, &line_at("user", NOW + 60_000), NOW + 60_000);
    let out = f.run(NOW + 61_000, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("cancelled")], "{out:?}");
    assert!(f.sends().is_empty() && f.marker().is_none());
}

#[test]
fn a_turn_that_begins_after_the_first_check_abandons_the_request_before_the_send() {
    let f = Fixture::new("turn-late", "touch");
    let tr = f.dir.join("tr.jsonl");
    std::fs::write(&tr, "{}\n").unwrap();
    std::fs::write(f.dir.join("transcript"), tr.display().to_string()).unwrap();
    request_with_transcript(&f, NOW - 1000, &tr);
    // quiet at the first check (inside the slack); the fake `agent list` then touches it to the real clock, far past request + slack
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW - 1000);
    std::fs::File::options().write(true).open(&tr).unwrap().set_modified(when).unwrap();
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("cancelled")], "{out:?}");
    assert!(f.sends().is_empty(), "a clear was sent: {:?}", f.calls());
    assert_eq!(f.marker().unwrap()["status"], status("failed"));
}

#[test]
fn a_transcript_touched_within_the_slack_does_not_abandon_the_request() {
    let f = Fixture::new("turn-slack", "done");
    let tr = f.dir.join("tr.jsonl");
    std::fs::write(&tr, "{}\n").unwrap();
    request_with_transcript(&f, NOW - 1000, &tr);
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW - 1000 + 2_000);
    std::fs::File::options().write(true).open(&tr).unwrap().set_modified(when).unwrap();
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("sent"));
}

#[test]
fn a_moved_row_alone_does_not_abandon_a_claude_request() {
    let f = Fixture::new("turn-updated", "moved");
    std::fs::write(f.dir.join("updated"), (NOW + 60_000).to_string()).unwrap();
    f.request(NOW - 1000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("sent"));
}

#[test]
fn a_moved_row_still_abandons_a_codex_request() {
    let f = Fixture::new("turn-updated-codex", "moved");
    std::fs::write(f.dir.join("updated"), (NOW + 60_000).to_string()).unwrap();
    f.request(NOW - 1000);
    let path = dir_of(&f.home).join(file_name("auto_rotate.request_prefix", ID));
    let mut req: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    (req["codex"], req["rolloutBytes"], req["helperFiles"]) = (json!(true), json!(0), json!([]));
    std::fs::write(path, req.to_string()).unwrap();
    let out = f.run(NOW, true);
    assert_eq!((&out[0].outcome, out[0].detail.as_str()), (&outcome("cancelled"), defaults::text("auto_rotate.msg_cancelled_row")));
    assert!(f.sends().is_empty() && f.marker().is_none());
}

#[test]
fn a_request_a_later_stop_cancelled_is_never_sent() {
    let f = Fixture::new("cancelled", "done");
    f.request(NOW - 1000);
    let path = dir_of(&f.home).join(file_name("auto_rotate.request_prefix", ID));
    let mut req: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    req["cancelledAt"] = json!(NOW - 500);
    std::fs::write(path, req.to_string()).unwrap();
    let out = f.run(NOW, true);
    assert_eq!((&out[0].outcome, out[0].detail.as_str()), (&outcome("cancelled"), defaults::text("auto_rotate.msg_cancelled_stop")));
    assert!(f.sends().is_empty() && f.marker().is_none());
}

#[test]
fn the_request_is_recorded_as_handled_before_the_clear_is_sent() {
    let f = Fixture::new("handled-first", "done");
    f.request(NOW - 1000);
    f.run(NOW, true);
    let at_send = std::fs::read_to_string(f.dir.join("handled_at_send")).expect("the record did not exist when the clear was sent");
    let rec: Value = serde_json::from_str(&at_send).unwrap();
    assert_eq!(rec[ID].as_f64(), Some((NOW - 1000) as f64), "{at_send}");
}

#[test]
fn a_run_killed_after_the_send_never_sends_a_second_clear() {
    // the state a kill leaves: the clear went out (marker sent, unconsumed) and the handled record was never written
    for status in ["sent", "pending"] {
        let f = Fixture::new(&format!("killed-{status}"), "senddoubt");
        f.request(NOW - 1000);
        assert_eq!(f.run(NOW, true)[0].outcome, outcome("in_doubt"));
        let rec = dir_of(&f.home).join(defaults::text("auto_rotate.handled_file"));
        std::fs::remove_file(&rec).unwrap();
        let mut m = f.marker().unwrap();
        m.insert("status".into(), json!(status));
        write_file(&dir_of(&f.home).join(file_name("auto_rotate.marker_prefix", ID)), &Value::Object(m).to_string()).unwrap();
        let out = f.run(NOW + 5, true);
        assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("in_flight")], "{status}: {out:?}");
        assert_eq!(f.sends().len(), 1, "{status}: a second clear was sent");
    }
}

#[test]
fn a_send_that_died_mid_call_is_in_doubt_not_failed_and_is_still_verified() {
    let f = Fixture::new("indoubt", "senddoubt");
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("in_doubt")], "{out:?}");
    // the clear may have gone out: the marker stays usable (not failed) and the unconfirmed-send check covers it
    assert_eq!(f.marker().unwrap()["status"], "sent");
    assert!(f.run(NOW + 5, true).is_empty());
    assert_eq!(f.sends().len(), 1);
    let later = crate::health::now_ms() + 120_000;
    assert_eq!(f.run(later, true)[0].outcome, outcome("unverified"));
}

#[test]
fn the_executor_rechecks_the_per_hour_cap_and_doubtful_attempts_count_toward_it() {
    // (ledger outcome, lines, age ms, expected): sends and in-doubt attempts in the window fill the cap; old ones and refusals do not
    for (key, n, age, expect) in [
        ("sent", 2, 60_000, "skipped_cap"),
        ("send_failed", 2, 60_000, "sent"),
        ("in_doubt", 2, 60_000, "skipped_cap"),
        ("sent", 1, 60_000, "sent"),
        ("sent", 2, 4_000_000, "sent"),
        ("busy", 5, 60_000, "sent"),
        ("verified", 2, 60_000, "sent"),
        ("resume_sent", 2, 60_000, "sent"),
        ("resumed", 2, 60_000, "sent"),
        ("resume_failed", 2, 60_000, "sent"),
    ] {
        let f = Fixture::new(&format!("cap-{key}-{n}-{age}"), "done");
        f.ledger(key, n, age);
        f.request(NOW - 1000);
        let out = f.run_cap(NOW, true, 2);
        assert_eq!(out.first().map(|d| d.outcome.clone()), Some(outcome(expect)), "{key} x{n} {age}: {out:?}");
        assert_eq!(f.sends().len(), usize::from(expect == "sent"), "{key} x{n} {age}: {:?}", f.calls());
    }
}

#[test]
fn the_marker_status_words_and_the_outcome_set_come_from_the_config() {
    for k in ["pending", "sent", "failed", "consumed"] {
        assert!(!status(k).is_empty(), "no status word for {k}");
    }
    // a word the check never emitted is not advertised
    assert!(defaults::raw("auto_rotate.outcomes").str_field("skipped_threshold").is_empty());
    let f = Fixture::new("statuses", "done");
    f.request(NOW - 1000);
    f.run(NOW, true);
    assert_eq!(f.marker().unwrap()["status"], status("sent"));
}

#[test]
fn a_send_that_exited_zero_with_unparseable_output_is_in_doubt_not_failed() {
    let f = Fixture::new("garbled", "sendgarbled");
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("in_doubt")], "{out:?}");
    assert_eq!(f.marker().unwrap()["status"], "sent");
    assert_eq!(f.sends().len(), 1);
}

#[test]
fn a_failed_handled_write_leaves_a_failed_marker_and_sends_nothing() {
    let f = Fixture::new("handledfail", "done");
    f.request(NOW - 1000);
    let dir = dir_of(&f.home);
    // a directory where the handled file belongs: the write fails after the marker was written
    std::fs::create_dir_all(dir.join("handled.json")).unwrap();
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("marker_failed")], "{out:?}");
    assert_eq!(f.marker().unwrap()["status"], "failed");
    assert!(f.sends().is_empty());
}

/// A fixture whose clear and resume prompt went out at `NOW`.
fn resumed_prompt(tag: &str) -> Fixture {
    let f = Fixture::new(tag, "done");
    f.request(NOW - 1000);
    f.run(NOW, true);
    assert_eq!(f.prompts().len(), 1);
    f
}

const LATE: u64 = NOW + 1_200_000; // past auto_rotate.marker_max_age_ms

#[test]
fn a_first_turn_that_runs_past_the_age_limit_is_resumed_not_failed() {
    let f = resumed_prompt("resume-working");
    std::fs::write(f.dir.join("mode"), "working").unwrap();
    let out = f.run(LATE, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("resumed")], "{out:?}");
    let m = f.marker().unwrap();
    assert!(m.contains_key("resumedAt") && !m.contains_key("gaveUpAt"), "{m:?}");
    // nothing more: no second prompt, no further record
    assert!(f.run(LATE + 1, true).is_empty());
    assert_eq!(f.prompts().len(), 1);
}

#[test]
fn an_idle_chat_updated_after_the_prompt_is_resumed() {
    let f = resumed_prompt("resume-moved");
    std::fs::write(f.dir.join("updated"), (NOW + 5_000).to_string()).unwrap();
    std::fs::write(f.dir.join("mode"), "moved").unwrap();
    assert_eq!(f.run(LATE, true)[0].outcome, outcome("resumed"));
}

#[test]
fn a_list_that_fails_decides_nothing_and_an_idle_untouched_chat_fails_once() {
    let f = resumed_prompt("resume-failed");
    std::fs::write(f.dir.join("mode"), "listfail").unwrap();
    assert!(f.run(LATE, true).is_empty());
    let m = f.marker().unwrap();
    assert!(!m.contains_key("gaveUpAt") && !m.contains_key("resumedAt"), "{m:?}");
    // the chat is listed again: idle, never updated since the prompt, past the age: the one true failure
    std::fs::write(f.dir.join("mode"), "done").unwrap();
    let again = LATE + defaults::num("auto_rotate.reply_list_backoff_ms");
    let out = f.run(again, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("resume_failed")], "{out:?}");
    assert!(f.marker().unwrap().contains_key("gaveUpAt"));
    assert!(f.run(again + 1, true).is_empty());
    assert_eq!(f.prompts().len(), 1, "a failed result never sends a second prompt");
}

#[test]
fn an_idle_chat_still_inside_the_age_limit_is_left_alone() {
    let f = resumed_prompt("resume-young");
    assert!(f.run(NOW + 60_000, true).is_empty());
    assert!(!f.marker().unwrap().contains_key("gaveUpAt"));
}

fn list_calls(f: &Fixture) -> usize {
    f.calls().iter().filter(|c| c.starts_with("agent list")).count()
}

/// A chat list that keeps failing after the resume prompt is looked at once per backoff, then ends as unknown: no notice, no second prompt.
#[test]
fn a_chat_list_that_keeps_failing_backs_off_then_ends_as_unknown() {
    check_reply_backoff("listfail");
}

#[test]
fn a_truncated_reply_list_backs_off_then_ends_as_unknown() {
    check_reply_backoff("cut");
}

fn check_reply_backoff(mode: &str) {
    let f = resumed_prompt(&format!("resume-{mode}-forever"));
    std::fs::write(f.dir.join("mode"), mode).unwrap();
    let before = list_calls(&f);
    let backoff = defaults::num("auto_rotate.reply_list_backoff_ms");
    assert!(f.run(LATE, true).is_empty());
    assert_eq!(list_calls(&f), before + 1);
    // inside the backoff: no child process at all, and the job is not even due
    for i in 1..10 {
        assert!(f.run(LATE + i * 1000, true).is_empty());
    }
    assert_eq!(list_calls(&f), before + 1, "the failing list was asked for again inside its backoff");
    assert!(!has_pending_at(&f, LATE + 5_000), "a backed-off marker still starts the job");
    // one backoff later it looks once more; past the upper limit it ends as unknown
    assert!(f.run(LATE + backoff, true).is_empty());
    assert_eq!(list_calls(&f), before + 2);
    let end = NOW + defaults::num("auto_rotate.reply_unknown_after_ms") + backoff * 2;
    assert!(f.run(end, true).is_empty());
    let m = f.marker().unwrap();
    assert!(m.contains_key("unknownAt") && !m.contains_key("gaveUpAt") && !m.contains_key("resumedAt"), "{m:?}");
    let calls = f.calls().len();
    assert!(f.run(end + backoff * 5, true).is_empty());
    assert_eq!((f.calls().len(), f.prompts().len()), (calls, 1), "an unknown end looked again or prompted again");
    assert!(!has_pending_at(&f, end + backoff * 5));
}

fn has_pending_at(f: &Fixture, now: u64) -> bool {
    let dir = dir_of(&f.home);
    marker_files(&dir).into_iter().any(|(id, _)| reply_due(read_marker(&dir, &id).as_ref(), now))
}

/// A list the host cut short never proves a chat gone.
#[test]
fn a_truncated_chat_list_proves_no_absence() {
    let f = Fixture::new("cut-request", "cut");
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome("list_failed")], "{out:?}");
    assert!(f.sends().is_empty());
    // the same for a new context's reply
    let r = resumed_prompt("cut-reply");
    std::fs::write(r.dir.join("mode"), "cut").unwrap();
    assert!(r.run(LATE, true).is_empty());
    assert!(!r.marker().unwrap().contains_key("goneAt"), "a truncated list ended the reply watch");
}

/// The job writes the handover's request only from a complete, regular, quiet file.
#[test]
fn a_handover_still_being_written_incomplete_or_a_link_is_never_sent_from() {
    let f = Fixture::new("unsettled", "done");
    f.request(NOW - 1000);
    let h = f.dir.join("HANDOVER.md");
    let good = std::fs::read_to_string(&h).unwrap();
    let again = |f: &Fixture, why: &str| {
        let out = f.run(NOW, true);
        assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome("unsettled")], "{why}: {out:?}");
        assert!(f.sends().is_empty() && f.marker().is_none(), "{why}: sent anyway");
    };
    // written a moment ago
    age(&h, 100);
    again(&f, "fresh write");
    // cut short
    std::fs::write(&h, "# handover\n## Next action\nx").unwrap();
    age(&h, 60_000);
    f.request_for(&h);
    again(&f, "incomplete");
    // a link to a complete file
    let real = f.dir.join("other.md");
    std::fs::write(&real, good).unwrap();
    age(&real, 60_000);
    std::fs::remove_file(&h).unwrap();
    std::os::unix::fs::symlink(&real, &h).unwrap();
    f.request_for(&h);
    again(&f, "link");
    // the request stands (no attempt spent): once the file is right it goes out
    std::fs::remove_file(&h).unwrap();
    std::fs::copy(&real, &h).unwrap();
    age(&h, 60_000);
    f.request_for(&h);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("sent"));
}

/// The idle recheck notes stay small and an old done file only counts while the done signal is on.
#[test]
fn recheck_records_need_both_times_and_the_notes_stay_bounded() {
    let f = Fixture::new("recheck-bounds", "done");
    let dir = dir_of(&f.home);
    std::fs::create_dir_all(&dir).unwrap();
    let rec = |id: &str, fields: Value| std::fs::write(dir.join(file_name("auto_rotate.recheck_prefix", id)), fields.to_string()).unwrap();
    // no order time: never due, however often it is looked at
    rec("chat-noorder", json!({"chatId": "chat-noorder", "writtenAt": NOW - 1000}));
    assert!(!recheck::due(&dir, NOW));
    rec("chat-both", json!({"chatId": "chat-both", "writtenAt": NOW - 1000, "orderedAt": NOW - 5000}));
    assert!(recheck::due(&dir, NOW));
    // a record past its age is not due either
    let old = defaults::num("auto_rotate.recheck_max_age_ms");
    assert!(!recheck::due(&dir, NOW + old + 2000));
    // notes of chats with no record (many of them) are dropped by the next pass
    let mut state = Map::new();
    for i in 0..4000 {
        state.insert(format!("chat-gone{i}"), json!({"checkedAt": 1, "endedFor": 1, "endedWhy": "gone"}));
    }
    let path = dir.join(defaults::text("auto_rotate.recheck_state_file"));
    std::fs::write(&path, Value::Object(state).to_string()).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > defaults::num("auto_rotate.read_max_bytes"), "the fixture must be over the read limit");
    let _ = recheck::recheck(&dir, NOW, &f.base_env(), &Map::new(), true);
    let kept = read_object(&path).expect("the notes file must stay readable");
    assert!(kept.keys().all(|k| !k.starts_with("chat-gone")), "{:?}", kept.keys().take(3).collect::<Vec<_>>());
}

#[test]
fn many_live_ended_records_stay_ended() {
    let f = Fixture::new("many-ended", "done");
    let dir = dir_of(&f.home);
    std::fs::create_dir_all(&dir).unwrap();
    let tr = f.dir.join("changed.jsonl");
    append(&tr, &line_at("user", NOW + 60_000), NOW + 60_000);
    let rec = json!({"writtenAt": NOW, "orderedAt": NOW - 1000, "transcript": tr}).to_string();
    for i in 0..1000 {
        std::fs::write(dir.join(file_name("auto_rotate.recheck_prefix", &format!("chat-ended-{i}"))), &rec).unwrap();
    }
    assert!(recheck::due(&dir, NOW));
    recheck::recheck(&dir, NOW, &f.base_env(), &Map::new(), true);
    assert!(!recheck::due(&dir, NOW + defaults::num("auto_rotate.recheck_interval_ms")));
}

#[test]
fn an_incomplete_handover_stops_blocking_recheck() {
    let f = Fixture::new("incomplete-timeout", "done");
    f.request(NOW);
    let h = f.dir.join("HANDOVER.md");
    std::fs::write(&h, "# unfinished").unwrap();
    age(&h, 60_000);
    let step = defaults::num("auto_rotate.retry_ms");
    let limit = defaults::num("auto_rotate.request_ttl_ms");
    for i in 0..limit.div_ceil(step) {
        assert_eq!(f.run(NOW + i * step, true)[0].outcome, outcome("unsettled"));
    }
    let end = NOW + limit.div_ceil(step) * step;
    assert_eq!(f.run(end, true)[0].outcome, outcome("expired"));
    assert!(f.run(end + step, true).is_empty());
    assert!(f.sends().is_empty() && f.marker().is_none());
    let dir = dir_of(&f.home);
    let handled = read_object(&dir.join(defaults::text("auto_rotate.handled_file"))).unwrap();
    assert_eq!(handled[ID], json!(NOW as f64));
}

// ---- the clear recap after a clear (invented content) ----------------------------------------------------------------------

fn recap_cfg(claude: recap::Channel) -> recap::Cfg {
    recap::Cfg { on: true, answers: 3, max_chars: 8000, oldest_first: true, claude, codex: recap::Channel::Resume, terminal: true, carry: true }
}

/// A due request whose transcript holds one answered question.
fn with_answers(tag: &str, mode: &str) -> Fixture {
    with_answer(tag, mode, "It is teal.")
}

fn with_answer(tag: &str, mode: &str, answer: &str) -> Fixture {
    let f = Fixture::new(tag, mode);
    f.request(NOW - 1000);
    let t = f.dir.join("quiet.jsonl");
    let rows = [
        json!({"type": "user", "promptSource": "sdk", "message": {"content": "what colour is the kettle?"}}),
        json!({"type": "assistant", "message": {"id": "a", "stop_reason": "end_turn", "content": [{"type": "text", "text": answer}]}}),
    ];
    std::fs::write(&t, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    std::fs::File::options().write(true).open(&t).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW - 1000)).unwrap();
    f
}

fn run_recap(f: &Fixture, now: u64, claude: recap::Channel) -> Vec<Done> {
    run(&f.home, now, true, Recheck { on: false, done: true, recap: recap_cfg(claude) }, 60_000, 2, &f.base_env()).expect("the lock is free")
}

fn recap_of(f: &Fixture) -> Value {
    let m = f.marker().unwrap();
    serde_json::from_str(&std::fs::read_to_string(m["recap"].as_str().unwrap()).unwrap()).unwrap()
}

fn sent_text(f: &Fixture) -> String {
    f.calls().join("\n")
}

#[test]
fn a_cleared_chat_gets_one_trigger_and_then_the_plain_resume_prompt_once_shown() {
    let f = with_answers("recap-shown", "done");
    run_recap(&f, NOW, recap::Channel::Blocked);
    assert_eq!(f.sends().len(), 1, "the clear");
    assert_eq!(f.prompts().len(), 1, "the trigger alone");
    let nonce = recap_of(&f)["nonce"].as_str().unwrap().to_string();
    assert!(f.prompts()[0].contains(&format!("anti-hall: recap {ID} {nonce}")), "{:?}", f.prompts());
    let m = f.marker().unwrap();
    assert!(m.contains_key("recapAt") && !m.contains_key("pokedAt"), "{m:?}");
    // no report yet: the next run waits and repeats nothing
    run_recap(&f, NOW + 1000, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 1);
    std::fs::write(dir_of(&f.home).join(file_name("clear_recap.shown_prefix", ID)), json!({"nonce": nonce}).to_string()).unwrap();
    run_recap(&f, NOW + 2000, recap::Channel::Blocked);
    run_recap(&f, NOW + 3000, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 2, "the resume prompt, once");
    assert!(!sent_text(&f).contains("It is teal."), "shown, so it does not travel with the prompt: {}", sent_text(&f));
}

#[test]
fn an_unreported_recap_travels_with_the_resume_prompt_after_the_wait() {
    let f = with_answers("recap-lost", "done");
    run_recap(&f, NOW, recap::Channel::Blocked);
    run_recap(&f, NOW + defaults::num("clear_recap.receipt_wait_ms") + 1, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 2);
    assert!(sent_text(&f).contains("It is teal.") && f.marker().unwrap().contains_key("pokedAt"), "{}", sent_text(&f));
    // the resume prompt goes out exactly once, and the recap with it: a late report or later ticks add nothing
    let nonce = recap_of(&f)["nonce"].clone();
    std::fs::write(dir_of(&f.home).join(file_name("clear_recap.shown_prefix", ID)), json!({"nonce": nonce}).to_string()).unwrap();
    for i in 2..6 {
        run_recap(&f, NOW + i * defaults::num("clear_recap.receipt_wait_ms"), recap::Channel::Blocked);
    }
    let text = sent_text(&f);
    assert_eq!((f.prompts().len(), text.matches("It is teal.").count(), text.matches("Continue from the handover at").count()), (2, 1, 1), "{text}");
}

/// The new context's SessionStart rewrites the marker from the copy it read before the job sent the prompt: the job still knows it sent.
#[test]
fn a_marker_written_back_by_the_new_context_sends_no_second_prompt() {
    let f = with_answers("recap-writeback", "done");
    let path = dir_of(&f.home).join(file_name("auto_rotate.marker_prefix", ID));
    run_recap(&f, NOW, recap::Channel::Blocked);
    let mut copy = read_object(&path).unwrap(); // the slow SessionStart reads here
    let sent = NOW + defaults::num("clear_recap.receipt_wait_ms") + 1;
    run_recap(&f, sent, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 2, "the trigger and the resume prompt");
    copy.insert("consumedAt".to_string(), json!(sent + 1));
    std::fs::write(&path, Value::Object(copy).to_string()).unwrap();
    for i in 1..4 {
        run_recap(&f, sent + i * 5000, recap::Channel::Blocked);
    }
    assert_eq!(f.prompts().len(), 2, "{:?}", f.prompts());
    assert!(f.marker().unwrap().contains_key("pokedAt"));
}

/// What the job noted for one clear says nothing about the next clear of the same chat.
#[test]
fn a_second_clear_of_the_same_chat_gets_its_own_resume_prompt() {
    let f = Fixture::new("second-clear", "done");
    f.request(NOW - 1000);
    f.run(NOW, true);
    assert_eq!((f.sends().len(), f.prompts().len()), (1, 1));
    f.request(NOW + 600_000);
    f.run(NOW + 601_000, true);
    assert_eq!((f.sends().len(), f.prompts().len()), (2, 2), "{:?}", f.calls());
}

/// Every file below `dir` that holds `word`.
fn files_holding(dir: &Path, word: &str, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files_holding(&p, word, out);
        } else if std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(word)) {
            out.push(p);
        }
    }
}

/// A program that refuses the prompt may repeat any part of it, the recap too: nothing of that reaches the outcome, the ledger or a log.
#[test]
fn a_refused_resume_prompt_leaves_the_recap_text_in_the_recap_file_alone() {
    // of this run alone: the test state directory outlives a run
    let word = format!("zirconium{}x{}", std::process::id(), crate::health::now_ms());
    let f = with_answer("recap-refused-log", "done", &word);
    let bin = f.dir.join("orca");
    let script =
        std::fs::read_to_string(&bin).unwrap().replace("  'agent send')\n", "  'agent send')\n    echo \"$*\" | tail -n 1 >&2; exit 1;;\n  'never')\n");
    std::fs::write(&bin, script).unwrap();
    let mut out = vec![];
    for i in 0..defaults::num("auto_rotate.max_attempts") {
        out.extend(run_recap(&f, NOW + i * 60_000, recap::Channel::Resume));
    }
    assert!(sent_text(&f).contains(&word), "the prompt carried the recap");
    assert_eq!(out.last().unwrap().outcome, outcome("gave_up"), "{out:?}");
    assert!(!format!("{out:?}").contains(&word), "{out:?}");
    let mut held = vec![];
    files_holding(&f.home, &word, &mut held);
    files_holding(&crate::paths::dir(), &word, &mut held);
    let recap = dir_of(&f.home).join(file_name("clear_recap.file_prefix", ID));
    assert_eq!(held, [recap]);
}

/// A clock set back between the trigger and the wait does not hold the prompt.
#[test]
fn a_clock_set_back_does_not_hold_the_resume_prompt() {
    let f = with_answers("recap-clock", "done");
    run_recap(&f, NOW, recap::Channel::Blocked);
    run_recap(&f, NOW - 5000, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 2);
}

#[test]
fn a_refused_trigger_sends_the_resume_prompt_with_the_recap_at_once() {
    let f = with_answers("recap-refused", "done");
    // the first send is refused, every later one accepted
    let bin = f.dir.join("orca");
    let script = std::fs::read_to_string(&bin).unwrap().replace(
        "  'agent send')\n",
        "  'agent send')\n    if [ ! -e \"$d/refused\" ]; then touch \"$d/refused\"; echo '{\"ok\":false,\"error\":{\"code\":\"x\",\"message\":\"no\"}}'; exit 1; fi\n",
    );
    std::fs::write(&bin, script).unwrap();
    run_recap(&f, NOW, recap::Channel::Blocked);
    assert_eq!(f.prompts().len(), 2);
    assert!(sent_text(&f).contains("It is teal.") && f.marker().unwrap().contains_key("pokedAt"));
}

#[test]
fn the_resume_prompt_channel_sends_one_prompt_with_the_recap() {
    let f = with_answers("recap-resume", "done");
    run_recap(&f, NOW, recap::Channel::Resume);
    assert_eq!(f.prompts().len(), 1);
    assert!(sent_text(&f).contains("It is teal."));
}

#[test]
fn a_recap_that_cannot_be_written_never_stops_the_clear_or_the_resume() {
    let f = with_answers("recap-unwritable", "done");
    let dir = dir_of(&f.home);
    std::fs::create_dir_all(dir.join(file_name("clear_recap.file_prefix", ID))).unwrap();
    run_recap(&f, NOW, recap::Channel::Blocked);
    assert_eq!((f.sends().len(), f.prompts().len()), (1, 1), "cleared and resumed");
    assert!(!f.marker().unwrap().contains_key("recap"));
}

#[test]
fn with_the_channel_off_nothing_is_captured() {
    let f = with_answers("recap-off", "done");
    run_recap(&f, NOW, recap::Channel::Off);
    assert_eq!(f.prompts().len(), 1);
    assert!(!dir_of(&f.home).join(file_name("clear_recap.file_prefix", ID)).exists());
}
