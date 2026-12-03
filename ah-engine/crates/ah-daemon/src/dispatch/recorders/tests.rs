//! #857 R7: a listed recorder answers quiet at once and runs after the reply, in order, behind the barrier; nothing else is deferred.
use super::*;
use crate::dispatch::combine::HookResult;
use serde_json::json;

fn meta(event: &str) -> Meta {
    Meta {
        host: "claude".into(),
        event: event.into(),
        tool: None,
        root: None,
        env: Default::default(),
        only: None,
        plan: vec![],
        cfg: String::new(),
        payload_sha1: None,
        deadline_ms: None,
        load_permille: None,
        notice: None,
    }
}

fn entry(id: &str, check: &str) -> Entry {
    Entry { id: id.into(), matcher: String::new(), command: String::new(), timeout_s: 10, check: Some(check.into()), when: None }
}

fn payload() -> Value {
    json!({"session_id": "s-857-r7", "cwd": "/", "tool_name": "Bash", "tool_input": {"command": "ls"}})
}

fn quiet(p: &Pending) -> Answer {
    Answer::Decided(HookResult::quiet(&p.entry.id), Vec::new())
}

fn queued() -> Vec<String> {
    PENDING.with(|p| p.borrow().iter().map(|x| x.entry.id.clone()).collect())
}

#[test]
fn only_a_listed_recorder_behind_a_barrier_is_deferred() {
    let (m, p) = (meta("PostToolUse"), payload());
    begin(false);
    assert!(!defer(&entry("merge-side-pick:post", "merge-side-pick"), "merge-side-pick", &m, &p), "no barrier: it runs before the reply");
    begin(true);
    assert!(!defer(&entry("git-guard:audit", "git-audit"), "git-audit", &m, &p), "git-audit can block on PostToolUse: not listed");
    assert!(!defer(&entry("codex-quota-detect", "codex-quota-detect"), "codex-quota-detect", &m, &p), "it can advise: not listed");
    assert!(
        !defer(&entry("merge-side-pick", "merge-side-pick"), "merge-side-pick", &meta("PreToolUse"), &p),
        "its PreToolUse half advises: only PostToolUse is listed"
    );
    assert!(defer(&entry("merge-side-pick:post", "merge-side-pick"), "merge-side-pick", &m, &p));
    assert_eq!(queued(), vec!["merge-side-pick:post".to_string()]);
    begin(false);
    assert!(queued().is_empty(), "a new request starts with nothing left over");
}

#[test]
fn a_request_holds_at_most_max_pending_runs() {
    let (m, p) = (meta("PostToolUse"), payload());
    begin(true);
    let max = defaults::num("recorders.max_pending") as usize;
    let deferred = (0..max + 3).filter(|_| defer(&entry("dispatch-tier", "dispatch-tier"), "dispatch-tier", &m, &p)).count();
    assert_eq!(deferred, max, "the rest run before the reply");
    begin(false);
}

#[test]
fn the_reply_does_not_wait_for_a_slow_recorder_and_runs_keep_their_order() {
    let (m, p) = (meta("PostToolUse"), payload());
    assert!(listed("PostToolUse", "dispatch-tier")); // the first read loads the defaults: not part of the reply
    begin(true);
    let reply_started = std::time::Instant::now();
    for (id, check) in
        [("merge-side-pick:post", "merge-side-pick"), ("devswarm-parent-reply-tracker", "devswarm-parent-reply-tracker"), ("dispatch-tier", "dispatch-tier")]
    {
        assert!(defer(&entry(id, check), check, &m, &p));
    }
    settle(true);
    let answered = reply_started.elapsed();
    let order = std::sync::Mutex::new(Vec::new());
    let ran = run_pending(&|d| {
        std::thread::sleep(std::time::Duration::from_millis(120));
        order.lock().unwrap().push(d.entry.id.clone());
        quiet(d)
    });
    assert!(answered < std::time::Duration::from_millis(100), "the answer came back before any 120 ms recorder ran: {answered:?}");
    assert_eq!(*order.lock().unwrap(), ["merge-side-pick:post", "devswarm-parent-reply-tracker", "dispatch-tier"], "per-session order is the table order");
    assert!(ran.iter().all(|r| r.micros >= 120_000 && !r.said), "{ran:?}");
    assert!(run_pending(&quiet).is_empty(), "a run is made once");
}

#[test]
fn an_undelivered_reply_drops_the_runs_and_a_recorder_that_speaks_is_dropped() {
    let (m, p) = (meta("PostToolUse"), payload());
    begin(true);
    assert!(defer(&entry("dispatch-tier", "dispatch-tier"), "dispatch-tier", &m, &p));
    settle(false);
    assert!(run_pending(&quiet).is_empty(), "the client fell back to the Node hooks, which record");
    begin(true);
    assert!(defer(&entry("dispatch-tier", "dispatch-tier"), "dispatch-tier", &m, &p));
    settle(true);
    let ran = run_pending(&|d| Answer::Decided(HookResult { id: d.entry.id.clone(), code: Some(2), out: String::new(), err: "no\n".into() }, Vec::new()));
    assert_eq!(ran.len(), 1);
    assert!(ran[0].said, "a block can not reach an answer already sent: it is counted and dropped");
    let boom = |_: &Pending| -> Answer { panic!("recorder crashed") };
    begin(true);
    assert!(defer(&entry("dispatch-tier", "dispatch-tier"), "dispatch-tier", &m, &p));
    settle(true);
    assert_eq!(run_pending(&boom).len(), 1, "a panic in a recorder ends that run only");
}

#[test]
fn evaluate_answers_a_recorder_quiet_without_running_it_and_still_runs_every_other_check() {
    let mut m = meta("PostToolUse");
    m.only = Some(vec!["merge-side-pick:post".into(), "git-guard:audit".into()]);
    let p = payload();
    begin(true);
    let answers = crate::dispatch::native::evaluate(&m, &p, &|_| false, &|_, _, _| {});
    let ids: Vec<&str> = answers.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["merge-side-pick:post", "git-guard:audit"], "both answered");
    assert_eq!(queued(), vec!["merge-side-pick:post".to_string()], "only the recorder was left for after the reply; git-audit ran now");
    assert!(answers.iter().all(|(_, a)| matches!(a, Answer::Decided(r, _) if r.out.is_empty() && r.err.is_empty())));
    begin(false);
}
