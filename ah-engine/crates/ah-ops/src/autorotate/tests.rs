#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

//! The executor of auto-rotate against a fake `orca` (ORCA_CLI_COMMAND under the temp dir) and a scratch home: exactly one send to the
//! session's own chat when every condition holds, nothing sent when the live re-check fails, and a send no clear followed is recorded
//! as unverified once, never retried. The Stop-side conditions (running agent, stale handover, terminal surface, cap, skip) are
//! exercised end to end in `tests/it/auto_rotate_e2e.rs`.

use super::*;
use std::os::unix::fs::PermissionsExt;

const ID: &str = "chat-aaaa1111";
const NOW: u64 = 10_000_000;

struct Fixture {
    dir: PathBuf,
    home: PathBuf,
}

impl Fixture {
    /// `mode` is the fake chat: `done` (idle), `working`, `terminal` (kind is not chat), `absent` (not listed), `listfail`, `sendfail`, `touch` (idle, but listing it touches the file named in `transcript`: a turn began after the first check).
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
      terminal) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"terminal","state":"done"}}]}}}}';;
      working) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"working"}}]}}}}';;
      touch) touch "$(cat "$d/transcript")"; echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
      moved) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done","updatedAt":'$(cat "$d/updated")'}}]}}}}';;
      *) echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
    esac;;
  'agent send')
    cp "$HOME/.anti-hall/auto-rotate/handled.json" "$d/handled_at_send" 2>/dev/null
    [ "$mode" = senddoubt ] && kill -9 $$
    [ "$mode" = sendgarbled ] && {{ echo 'not json at all'; exit 0; }}
    [ "$mode" = sendfail ] && {{ echo '{{"ok":false,"error":{{"code":"x","message":"send broke"}}}}'; exit 1; }}
    echo '{{"ok":true,"result":{{"status":"accepted","receipt":{{"requestId":"r1"}}}}}}';;
  *) exit 3;;
esac
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fixture { dir, home }
    }

    fn base_env(&self) -> HashMap<String, String> {
        HashMap::from([
            ("PATH".to_string(), std::env::var("PATH").unwrap_or_default()),
            ("HOME".to_string(), self.home.display().to_string()),
            ("ORCA_CLI_COMMAND".to_string(), self.dir.join("orca").display().to_string()),
        ])
    }

    /// A request written by the Stop check (`requested_at` ms) with a real handover file.
    fn request(&self, requested_at: u64) {
        let dir = dir_of(&self.home);
        std::fs::create_dir_all(&dir).unwrap();
        let handover = self.dir.join("HANDOVER.md");
        std::fs::write(&handover, "# handover").unwrap();
        let req =
            json!({"chatId": ID, "sessionId": "s1", "handover": handover, "cwd": self.dir, "pct": 96, "requestedAt": requested_at, "notBefore": requested_at});
        std::fs::write(dir.join(file_name("auto_rotate.request_prefix", ID)), req.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls")).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
    }

    fn sends(&self) -> Vec<String> {
        self.calls().into_iter().filter(|c| c.starts_with("agent send")).collect()
    }

    fn marker(&self) -> Option<Map<String, Value>> {
        read_object(&dir_of(&self.home).join(file_name("auto_rotate.marker_prefix", ID)))
    }

    fn run(&self, now: u64, enabled: bool) -> Vec<Done> {
        self.run_cap(now, enabled, 2)
    }

    fn run_cap(&self, now: u64, enabled: bool, max_per_hour: u64) -> Vec<Done> {
        run(&self.home, now, enabled, true, 60_000, max_per_hour, &self.base_env()).expect("the lock is free")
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
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("sent")], "{out:?}");
    assert_eq!(f.sends(), [format!("agent send orca_session_id:{ID} /clear --json")]);
    let m = f.marker().expect("the marker is written before the send");
    assert_eq!(m["chatId"], ID);
    assert_eq!(m["status"], "sent");
    assert!(m["handoverPath"].as_str().unwrap().ends_with("HANDOVER.md"));
    // handled once: a second run sends nothing more
    assert!(f.run(NOW + 1, true).is_empty());
    assert_eq!(f.sends().len(), 1);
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
    for i in 0..5 {
        seen.extend(f.run_cap(NOW + i * step, true, 9).into_iter().map(|d| d.outcome));
    }
    assert_eq!(seen, [outcome("send_failed"), outcome("send_failed"), outcome("send_failed"), outcome("gave_up")]);
    assert_eq!(f.sends().len(), 3);
    assert!(f.marker().unwrap().contains_key("gaveUpAt"));
    // a chat that works again on the second attempt is cleared
    let g = Fixture::new("retry-works", "sendfail");
    g.request(NOW - 1000);
    g.run_cap(NOW, true, 9);
    std::fs::write(g.dir.join("mode"), "done").unwrap();
    assert_eq!(g.run_cap(NOW + step, true, 9)[0].outcome, outcome("sent"));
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
    let f = Fixture::new("unverified", "done");
    f.request(NOW - 1000);
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("sent"));
    // the marker's sentAt is the real clock; a later "now" past the verify timeout reports it
    let later = crate::health::now_ms() + 120_000;
    let out = f.run(later, true);
    assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome("unverified")], "{out:?}");
    assert!(f.marker().unwrap().contains_key("unverifiedAt"));
    assert_eq!(last_rotation(&f.home).map(|r| r.0), Some(outcome("unverified")));
    // reported once; asked again only after the pause, because the chat is still idle and no turn ran
    assert!(f.run(later + 1, true).is_empty());
    assert_eq!(f.sends().len(), 1);
    assert_eq!(f.run(later + defaults::num("auto_rotate.retry_ms"), true)[0].outcome, outcome("sent"));
    assert_eq!(f.sends().len(), 2);
}

#[test]
fn a_send_still_inside_the_verify_timeout_is_not_yet_unverified() {
    let f = Fixture::new("waiting", "done");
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
fn a_turn_after_the_request_abandons_it_by_transcript_mtime() {
    let f = Fixture::new("turn-mtime", "done");
    let tr = f.dir.join("tr.jsonl");
    std::fs::write(&tr, "{}\n").unwrap();
    request_with_transcript(&f, NOW - 1000, &tr);
    // the transcript was written a minute after the request: a turn ran since
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_millis(NOW + 60_000);
    std::fs::File::options().write(true).open(&tr).unwrap().set_modified(when).unwrap();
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
fn a_turn_after_the_request_abandons_it_by_the_chat_rows_updated_at() {
    let f = Fixture::new("turn-updated", "moved");
    std::fs::write(f.dir.join("updated"), (NOW + 60_000).to_string()).unwrap();
    f.request(NOW - 1000);
    let out = f.run(NOW, true);
    assert_eq!(out.iter().map(|d| d.outcome.as_str()).collect::<Vec<_>>(), [outcome("cancelled")], "{out:?}");
    assert!(f.sends().is_empty() && f.marker().is_none());
    // an update inside the slack (the chat row flipping to done after the Stop) is not a turn
    let g = Fixture::new("turn-updated-slack", "moved");
    std::fs::write(g.dir.join("updated"), (NOW - 1000 + 3_000).to_string()).unwrap();
    g.request(NOW - 1000);
    assert_eq!(g.run(NOW, true)[0].outcome, outcome("sent"));
}

#[test]
fn a_request_a_later_stop_cancelled_is_never_sent() {
    let f = Fixture::new("cancelled", "done");
    f.request(NOW - 1000);
    let path = dir_of(&f.home).join(file_name("auto_rotate.request_prefix", ID));
    let mut req: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    req["cancelledAt"] = json!(NOW - 500);
    std::fs::write(path, req.to_string()).unwrap();
    assert_eq!(f.run(NOW, true)[0].outcome, outcome("cancelled"));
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
        let f = Fixture::new(&format!("killed-{status}"), "done");
        f.request(NOW - 1000);
        assert_eq!(f.run(NOW, true)[0].outcome, outcome("sent"));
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
fn the_executor_rechecks_the_per_hour_cap_and_failed_attempts_count_toward_it() {
    // (ledger outcome, lines, age ms, expected): sends and failed or in-doubt attempts in the window fill the cap; old ones and refusals do not
    for (key, n, age, expect) in [
        ("sent", 2, 60_000, "skipped_cap"),
        ("send_failed", 2, 60_000, "skipped_cap"),
        ("in_doubt", 2, 60_000, "skipped_cap"),
        ("sent", 1, 60_000, "sent"),
        ("sent", 2, 4_000_000, "sent"),
        ("busy", 5, 60_000, "sent"),
    ] {
        let f = Fixture::new(&format!("cap-{key}-{n}-{age}"), "done");
        f.ledger(key, n, age);
        f.request(NOW - 1000);
        let out = f.run_cap(NOW, true, 2);
        assert_eq!(out.iter().map(|d| d.outcome.clone()).collect::<Vec<_>>(), [outcome(expect)], "{key} x{n} {age}: {out:?}");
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
