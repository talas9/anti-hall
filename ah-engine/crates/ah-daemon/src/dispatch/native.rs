//! The built-in checks of one dispatch: run inside the daemon (the `D` request, the default) or inside the hook
//! client (`dispatch.in_process`), each under its own panic isolation (D12). An entry a check does not answer, and
//! every deferral, becomes that entry's Node hook in the client.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// A failure that must be seen goes through `crate::discard` instead.

use crate::checks::{self, Verdict};
use crate::rules::Subject;
use serde_json::{Value, json};

use super::combine::HookResult;
use super::table::{self, Entry};

/// What the client tells the daemon besides the payload: which table to use, the plugin root for the checks and the
/// environment to evaluate them with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Meta {
    /// The host whose table applies.
    pub host: String,
    /// The event (the `--event` argument).
    pub event: String,
    /// The `--tool` argument, if given.
    pub tool: Option<String>,
    /// The plugin root, handed to checks as their `plugin_root` option.
    pub root: Option<String>,
    /// The client's environment (D76): every check is evaluated with it, never with the daemon's own.
    #[serde(default = "crate::reqenv::RequestEnv::incomplete")]
    pub env: crate::reqenv::RequestEnv,
    /// The ids of the entries whose built-in check the client asks for (`None` = every matching entry with a check): the
    /// client has already applied the hook configuration and the entries' predicates (D87).
    #[serde(default)]
    pub only: Option<Vec<String>>,
    /// What the client's plan did to each entry, as `(entry id, outcome word)`; the daemon counts them.
    #[serde(default)]
    pub plan: Vec<(String, String)>,
    /// The hash of the non-default hook configuration the plan was made under (empty = the defaults).
    #[serde(default)]
    pub cfg: String,
    /// SHA-1 of the exact payload bytes the host sent (hex), for a check whose Node hook derives something from the raw
    /// stdin (verify-first picks its rotating line from it).
    #[serde(default)]
    pub payload_sha1: Option<String>,
    /// How long the client waits for the reply, in milliseconds (`client.deadline_ms` on its side): the daemon clamps the
    /// budgets that could outlast it ([`crate::deadline`]). Absent from an older client: the daemon's own default applies.
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    /// #969: the load factor (permille) the outermost process fitted for this call: the daemon scales the event's hard ceiling by it
    /// and never samples the load itself. Absent = 1000 (no load, an older client, or no room).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_permille: Option<u64>,
    /// The notice turn the client's plan found (`context.injectGateNoticeTurns`): the daemon counts it, because the plan is made in the
    /// hook client, whose own counters are never read. Absent for a prompt typed by the owner and from an older client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<super::notice::Seen>,
}

/// One built-in check's answer for one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The check decided; this is what the Node hook would have produced.
    Decided(HookResult, Vec<checks::RouteMeta>),
    /// The check gave no answer (it deferred, panicked, does not apply, or was dropped under load): the call goes on without it.
    Defer,
}

/// Run `entry`'s built-in check on the payload. The Node guard blocks with exit 2 and the reason plus a newline on
/// stderr, and prints an advisory as one JSON line; the verdict is turned into exactly those bytes.
pub fn run_entry(entry: &Entry, meta: &Meta, p: &Value) -> Answer {
    match entry.check.as_deref() {
        Some(name) => run_check(name, &entry.id, meta, p),
        None => Answer::Defer,
    }
}

/// Run the built-in check `name` for the answer of `id` (an entry of the table, or an internal step of the dispatcher).
pub(crate) fn run_check(name: &str, id: &str, meta: &Meta, p: &Value) -> Answer {
    let Some(check) = checks::get(name) else { return Answer::Defer };
    let null = Value::Null;
    let subject = Subject {
        event: &meta.event,
        tool: meta.tool.as_deref().or_else(|| p.get("tool_name").and_then(Value::as_str)),
        cwd: p.get("cwd").and_then(Value::as_str),
        tool_input: p.get("tool_input").unwrap_or(&null),
        prompt: p.get("prompt").and_then(Value::as_str),
    };
    let opts = json!({ "plugin_root": meta.root, "payload_sha1": meta.payload_sha1, "host": meta.host });
    let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _boundary = crate::crash::enter("check", "D", &meta.event, id, "");
        checks::run_env_guarded(check, &subject, p, &opts, &meta.env)
    }));
    match verdict {
        Ok(v) => answer_of(id, v),
        Err(_) => Answer::Defer,
    }
}

/// The bytes the Node hook `id` would have produced for a check's verdict.
pub fn answer_of(id: &str, verdict: Option<Verdict>) -> Answer {
    match verdict {
        Some(Verdict::Routed(inner, routes)) => match answer_of(id, Some(*inner)) {
            Answer::Decided(r, _) => Answer::Decided(r, routes),
            Answer::Defer => Answer::Defer,
        },
        Some(Verdict::Allow) => Answer::Decided(HookResult::quiet(id), Vec::new()),
        Some(Verdict::Block(m)) => Answer::Decided(HookResult { id: id.into(), code: Some(2), out: String::new(), err: format!("{m}\n") }, Vec::new()),
        Some(Verdict::Advisory(j)) => Answer::Decided(HookResult { id: id.into(), code: Some(0), out: format!("{j}\n"), err: String::new() }, Vec::new()),
        Some(Verdict::Exact(x)) => Answer::Decided(HookResult { id: id.into(), code: Some(x.code), out: x.out, err: x.err }, Vec::new()),
        Some(Verdict::Defer) | None => Answer::Defer,
    }
}

/// Whether `check` is skipped (shed) under load: `diagnostics.shed_checks` is on, the daemon is past its HARD CPU limit
/// (`shedding`), the event cannot block (`guard_event` false) and the check is not listed in `diagnostics.shed_never`.
/// Only a check of tier `diagnostics.shed_tier_optional` is shed (`diagnostics.shed_tier_by_check`, else `diagnostics.shed_tier_default`):
/// a rule reminder the agent needs is never dropped to save CPU it barely uses (#464: the five reminders shed most cost 1 us to 8 ms).
pub(crate) fn sheds(check: &str, guard_event: bool, shedding: bool) -> bool {
    shedding
        && !guard_event
        && crate::defaults::num("diagnostics.shed_checks") == 1
        && crate::defaults::raw("diagnostics.shed_never").get(check).is_none()
        && shed_tier(check) == crate::defaults::text("diagnostics.shed_tier_optional")
}

/// Whether a block of `check` is the whole answer of its event (`dispatch.exclusive_checks`; an older plugin names none).
fn exclusive(check: &str) -> bool {
    crate::defaults::raw_if_shipped("dispatch.exclusive_checks").is_some_and(|v| v.strings().contains(&check))
}

/// The shed tier of `check`: its row in `diagnostics.shed_tier_by_check`, else `diagnostics.shed_tier_default`.
pub(crate) fn shed_tier(check: &str) -> &'static str {
    crate::defaults::raw("diagnostics.shed_tier_by_check")
        .get(check)
        .and_then(crate::defaults::V::as_str)
        .unwrap_or_else(|| crate::defaults::text("diagnostics.shed_tier_default"))
}

/// Every matching entry with a built-in check, answered; entries without one are not listed.
///
/// `over_cpu` is asked, after a check ran, whether the thread CPU that ONE check used (microseconds) crossed the hard budget: only that
/// check's answer is dropped (a runaway), the checks after it still run and answer. A cumulative request budget made one slow check
/// sink every later check's answer (live 2026-10-23); the request as a whole is bounded by the hard deadline instead.
pub fn evaluate(meta: &Meta, p: &Value, over_cpu: &dyn Fn(u64) -> bool, observe: &dyn Fn(&Entry, &Answer, u64)) -> Vec<(String, Answer)> {
    // #857 R5/R6: an unchanged repeated Stop whose last answer was quiet is answered from the memo (`super::stopmemo`)
    if !super::stopmemo::applies(meta, p) {
        return evaluate_checks(meta, p, over_cpu, observe);
    }
    let k = {
        let _step = crate::deadline::waiting(crate::defaults::text("daemon.step_stopmemo"), "");
        super::stopmemo::key(meta, p)
    };
    let Some(k) = k else { return evaluate_checks(meta, p, over_cpu, observe) };
    if let Some(hit) = super::stopmemo::recall(meta, p, k) {
        return hit;
    }
    let out = evaluate_checks(meta, p, over_cpu, observe);
    super::stopmemo::store(meta, p, k, &out);
    out
}

fn evaluate_checks(meta: &Meta, p: &Value, over_cpu: &dyn Fn(u64) -> bool, observe: &dyn Fn(&Entry, &Answer, u64)) -> Vec<(String, Answer)> {
    // one dispatch of the prompt event is one turn of the session, which is what the injection gate counts keepalives in
    if meta.event == crate::defaults::text("inject_gate.ups_event")
        && let Some(sid) = p.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty())
        // The ACK may have crossed a client timeout. Do not charge the
        // abandoned copy before the per-entry disconnect checks below.
        && !crate::deadline::watched_peer_gone()
    {
        crate::gate::global().turn(sid);
    }
    crate::script::set_call_env(&meta.env);
    let _tails = crate::script::host_d::request_tail_scope();
    crate::script::set_call(p); // a closed guard that cannot answer tells a read-only call from a risky one
    let guard_event = crate::defaults::list("dispatch.guard_events").contains(&meta.event.as_str());
    let mut out = Vec::new();
    let entries: Vec<Entry> = table::select(&meta.host, &meta.event, p, meta.tool.as_deref())
        .into_iter()
        .filter(|e| e.check.is_some() && meta.only.as_ref().is_none_or(|ids| ids.contains(&e.id)))
        .collect();
    // #763: the check that was running when the request passed its hard deadline (name, ms it ran), and whether the cut was logged
    let mut over: Option<(String, u128)> = None;
    let mut cut_logged = false;
    let upfront = crate::defaults::text("upfront.check");
    let mut notice = None;
    for (i, e) in entries.iter().enumerate() {
        let started = std::time::Instant::now();
        crate::deadline::beat();
        let check = e.check.as_deref().unwrap_or("");
        if check == upfront {
            // A previous Defer (or an in-process no-op observer) can leave a
            // reason on this worker. Only this slot's own drop cancels it.
            drop(crate::budget::take_drop_reason());
        }
        // Include entry setup and prefilters. Only registered static names may be published.
        let _entry = checks::get(check).map(|registered| crate::deadline::checking(registered.name()));
        crate::jev::assist::set_asking_check(check);
        if crate::deadline::note_soft_overrun() {
            // the client's fail-fast wait was over before any check of this request started (it waited in the queue): this and the later
            // checks still run (up to the hard deadline), the Node hook is not needed
            let elapsed = crate::deadline::elapsed_ms().unwrap_or(0);
            crate::health::log_event(
                "deadline_soft",
                check,
                &crate::defaults::render(
                    "msg.log_deadline_soft_queued",
                    &[("check", &check), ("event", &meta.event), ("elapsed_ms", &elapsed), ("request_id", &crate::deadline::request_id())],
                ),
            );
        }
        // a check that gets no answer takes its failure policy in the dispatcher (the entries answered in time still count), so a slow
        // machine costs single checks, never the event; every dropped answer is recorded with its reason (`budget::note_dropped`)
        let cpu_before = crate::limits::thread_cpu_us();
        let cuttable = crate::script::cut_at_deadline(check, &meta.event);
        let cap = cuttable.then(|| budget(&entries[i + 1..], check, &meta.event)).flatten();
        let a = if cap == Some(std::time::Duration::ZERO) && advisory_cap(check, &meta.event).is_some() {
            // No spare time. Do not start a script or count a lost guard answer.
            crate::metrics::bump("advisory_no_surplus", &[("event", &meta.event), ("check", check)]);
            Answer::Decided(HookResult::quiet(&e.id), Vec::new())
        } else if sheds(check, guard_event, crate::budget::shedding()) {
            // past the HARD CPU limit (diagnostics.budget_cpu_hard_pct), when `diagnostics.shed_checks` is on, the pure-advice checks of events that cannot block wait (`diagnostics.shed_never` lists the ones that never do)
            crate::budget::note_shed_skipped();
            crate::budget::note_shed_session(p.get("session_id").and_then(Value::as_str).unwrap_or_default(), check);
            crate::budget::note_dropped(guard_event, check, &meta.event, "shed");
            Answer::Defer
        } else if crate::overload::sheds_check(check) {
            // #969 shed mode (sustained overload, or a request that waited past its class bound): advice is skipped, as a check with
            // nothing to say (no guard-down notice, no Node hook); fail-closed checks, recorders and kept checks run below
            crate::budget::note_shed_session(p.get("session_id").and_then(Value::as_str).unwrap_or_default(), check);
            crate::budget::note_dropped(guard_event, check, &meta.event, crate::defaults::text("overload.drop_reason"));
            Answer::Decided(HookResult::quiet(&e.id), Vec::new())
        } else if crate::deadline::client_gone() {
            // the client closed its connection: nobody reads this reply, so the check is not worth running.
            // live19: 478 replies in 1000 s hit a closed pipe after their work was done.
            crate::budget::note_dropped(guard_event, check, &meta.event, "client_gone");
            Answer::Defer
        } else if !crate::deadline::in_time() && cuttable && crate::deadline::past_hard_ms() > crate::script::deadline_grace_ms(check) {
            // #463: the check answers by its own failure policy here; there is no Node hook to defer to
            // the check never started, so the session of its guard-down notice is named here (not a previous request's)
            crate::script::set_session(p.get("session_id").and_then(Value::as_str).unwrap_or_default());
            if !std::mem::replace(&mut cut_logged, true) {
                crate::deadline::note_hard_drop();
                // the first check the deadline cut: say which check was running when it passed and which checks it took with it
                let (running, ran) = over.clone().unwrap_or_else(|| (crate::defaults::text("msg.log_deadline_cut_queued").to_string(), 0));
                let skipped = entries[i..].iter().filter_map(|x| x.check.as_deref()).collect::<Vec<_>>().join(", ");
                log_cut(
                    "deadline_hard",
                    check,
                    &crate::defaults::render(
                        "msg.log_deadline_hard",
                        &[
                            ("event", &meta.event),
                            ("running", &running),
                            ("ran_ms", &ran),
                            ("skipped", &skipped),
                            ("request_id", &crate::deadline::request_id()),
                        ],
                    ),
                );
            }
            let v = crate::script::cut(check, &meta.event);
            crate::budget::note_dropped(guard_event, check, &meta.event, "hard_deadline");
            answer_of(&e.id, Some(v))
        } else {
            let mark = crate::deadline::staged_mark();
            let window = cap.map(|ms| (ms, crate::deadline::cap_check(ms)));
            let a = if check == upfront {
                // It has a real table row (and honors --only); emit after all blocking guards are known.
                Answer::Decided(HookResult::quiet(&e.id), Vec::new())
            } else if super::recorders::defer(e, check, meta, p) {
                // #857 R7: a recorder never answers; its run is made after the reply, behind the session barrier
                Answer::Decided(HookResult::quiet(&e.id), Vec::new())
            } else {
                prefiltered(e, check, meta, p)
            };
            if let Some((cap, armed)) = &window
                && armed.cut()
            {
                // cut at its cap: its answer is a drop (counted with its own reason), and the checks after it keep their time
                let ran = started.elapsed().as_millis();
                log_cut(
                    "check_cut",
                    check,
                    &crate::defaults::render(
                        "msg.log_check_cut",
                        &[
                            ("check", &check),
                            ("event", &meta.event),
                            ("ran_ms", &ran),
                            ("cap_ms", &cap.as_millis()),
                            ("load_permille", &crate::deadline::load_factor(&meta.event)),
                            ("cpu_us", &crate::limits::thread_cpu_us().saturating_sub(cpu_before)),
                            ("queue_ms", &crate::deadline::queue_wait_ms()),
                            ("elapsed_ms", &crate::deadline::elapsed_ms().unwrap_or(0)),
                            ("request_id", &crate::deadline::request_id()),
                            ("command_class", &crate::capcore::command_class(p, &meta.env)),
                        ],
                    ),
                );
                crate::budget::note_dropped(guard_event, check, &meta.event, crate::defaults::text("diagnostics.drop_reason_check_cut"));
            }
            drop(window);
            let used = crate::limits::thread_cpu_us().saturating_sub(cpu_before);
            if matches!(a, Answer::Defer) {
                crate::deadline::discard_staged_since(mark);
                crate::budget::note_dropped(guard_event, check, &meta.event, "check_deferred");
                Answer::Defer
            } else if over_cpu(used) {
                // this check ran and crossed the budget alone: what it staged must not land for a decision nobody received
                crate::health::log_event(
                    "budget",
                    check,
                    &crate::defaults::render("msg.log_budget_crossed", &[("check", &check), ("cpu_us", &used), ("wall_us", &started.elapsed().as_micros())]),
                );
                crate::deadline::discard_staged_since(mark);
                crate::budget::note_dropped(guard_event, check, &meta.event, "cpu_budget");
                Answer::Defer
            } else {
                // #684: an answer given past the former wall deadline, inside the ceiling: the wall clock would have dropped it
                if crate::deadline::elapsed_ms().is_some_and(|ms| ms > crate::defaults::num("daemon.request_wall_warn_ms")) {
                    crate::metrics::bump("verdicts_saved_by_cpu_budget", &[("event", &meta.event)]);
                }
                // a block that keeps coming back from the same guard tells what is allowed and asks for a different approach
                annotate_repeat(meta, p, check, a)
            }
        };
        crate::deadline::beat();
        if over.is_none() && !crate::deadline::in_time() {
            over = Some((check.to_string(), started.elapsed().as_millis()));
        }
        if crate::deadline::note_soft_overrun() {
            // the client's fail-fast wait ended while THIS check was running: it is the one the line names, with how long it ran
            // (the line used to name the next check to start: ship-it-guard, 0.7 ms mean over 49,811 live calls, was blamed for time earlier checks spent)
            let (elapsed, ran) = (crate::deadline::elapsed_ms().unwrap_or(0), started.elapsed().as_millis());
            crate::health::log_event(
                "deadline_soft",
                check,
                &crate::defaults::render(
                    "msg.log_deadline_soft",
                    &[("check", &check), ("event", &meta.event), ("elapsed_ms", &elapsed), ("ran_ms", &ran), ("request_id", &crate::deadline::request_id())],
                ),
            );
        }
        if check == upfront {
            // A cut may itself produce a quiet allow. Keep its failure-policy
            // answer and never run or charge the advisory a second time.
            if let Some(reason) = crate::budget::take_drop_reason() {
                crate::metrics::bump("upfront_skipped", &[("event", &meta.event), ("reason", &reason)]);
            } else {
                notice = Some(e);
            }
        } else {
            crate::load::note_check_cpu(crate::limits::thread_cpu_us().saturating_sub(cpu_before));
            observe(e, &a, started.elapsed().as_micros() as u64);
        }
        // a block of an exclusive check is the whole answer: the later checks answer quietly without running
        let alone = matches!(&a, Answer::Decided(r, _) if is_block(r)) && exclusive(check);
        out.push((e.id.clone(), a));
        if alone {
            out.extend(entries.iter().skip(i + 1).map(|x| (x.id.clone(), Answer::Decided(HookResult::quiet(&x.id), Vec::new()))));
            notice = None;
            break;
        }
    }
    if let Some(entry) = notice {
        upfront_notice(meta, p, &mut out, entry, observe);
    }
    out
}

/// Is this answer a block (exit 2, or exit 0 with a blocking JSON decision)?
fn is_block(r: &HookResult) -> bool {
    r.code == Some(2) || (r.code == Some(0) && super::combine::json_blocks(&r.out))
}

/// A block that keeps coming back from the same guard gets the learner's lines (the learner works on the raw fields).
fn annotate_repeat(meta: &Meta, p: &Value, check: &str, a: Answer) -> Answer {
    match a {
        Answer::Decided(mut r, routes) => {
            let blocked = is_block(&r);
            let code = r.code;
            crate::learn::annotate(&meta.env, p, check, blocked, code, &mut r.out, &mut r.err);
            Answer::Decided(r, routes)
        }
        Answer::Defer => Answer::Defer,
    }
}

/// Put the up-front switch line on the first answer that says nothing. A block among the answers hides stdout from the host, so the
/// check does not run then (it would mark the line as told).
fn upfront_notice(meta: &Meta, p: &Value, out: &mut [(String, Answer)], entry: &Entry, observe: &dyn Fn(&Entry, &Answer, u64)) {
    let skipped = |reason: &str| crate::metrics::bump("upfront_skipped", &[("event", &meta.event), ("reason", reason)]);
    if out.iter().any(|(_, a)| matches!(a, Answer::Decided(r, _) if is_block(r))) {
        return skipped("blocked");
    }
    let name = crate::defaults::text("upfront.check");
    let Some(slot) =
        out.iter().position(|(id, a)| id == name && matches!(a, Answer::Decided(r, _) if r.code == Some(0) && r.out.is_empty() && r.err.is_empty()))
    else {
        return skipped("no_slot");
    };
    if !crate::learn::upfront_due(&meta.env, &meta.event, p) {
        return skipped("not_due");
    }
    let _entry = checks::get(name).map(|registered| crate::deadline::checking(registered.name()));
    crate::jev::assist::set_asking_check(name);
    let started = std::time::Instant::now();
    let cpu = crate::limits::thread_cpu_us();
    let answer = run_check(name, name, meta, p);
    let wall_us = started.elapsed().as_micros() as u64;
    crate::load::note_check_cpu(crate::limits::thread_cpu_us().saturating_sub(cpu));
    observe(entry, &answer, wall_us);
    if let Answer::Decided(r, _) = answer
        && r.code == Some(0)
        && !r.out.is_empty()
    {
        let routes = match &out[slot].1 {
            Answer::Decided(_, routes) => routes.clone(),
            Answer::Defer => Vec::new(),
        };
        out[slot].1 = Answer::Decided(HookResult { id: out[slot].0.clone(), ..r }, routes);
    }
}

/// #969 R1: `entry`'s check, or its allow when the prefilter vouches the call is read-only for it (`super::prefilter`); a shadowed
/// call runs the check, gives its answer and compares it with the allow the prefilter would have given.
fn prefiltered(e: &Entry, check: &str, meta: &Meta, p: &Value) -> Answer {
    use super::prefilter::{self, Pre};
    match prefilter::decide(check, &meta.event, p, &meta.env) {
        Pre::Run => {
            if prefilter::applies(check, &meta.event) {
                prefilter::count(check, "prefilter.outcome_run");
            }
            run_entry(e, meta, p)
        }
        Pre::Skip => {
            prefilter::count(check, "prefilter.outcome_skip");
            Answer::Decided(HookResult::quiet(&e.id), Vec::new())
        }
        Pre::Shadow => {
            let a = run_entry(e, meta, p);
            let said = matches!(&a, Answer::Decided(r, _) if r.code != Some(0) || !r.out.is_empty() || !r.err.is_empty());
            let field = crate::defaults::text("prefilter.field");
            let command = p.get("tool_input").and_then(|i| i.get(field)).and_then(Value::as_str).unwrap_or_default();
            prefilter::shadow_result(check, said, command);
            a
        }
    }
}

// Open failure policy alone does not identify advice. An older plugin with
// no advisory table keeps the ordinary reserve for every cuttable check.
fn advisory_cap(check: &str, event: &str) -> Option<u64> {
    // Enforce the same capability boundary for overlays as for the plugin file.
    if !crate::hookcfg::optional_advice(event, check) {
        return None;
    }
    let table = crate::defaults::raw_if_shipped("daemon.advisory_cap_ms")?;
    u64::try_from(table.get(event)?.get(check)?.as_integer()?).ok()
}

/// #763: keep later guards' reserves intact when they fit. When the request
/// arrived late, divide what remains by weight. A guard cannot take its full
/// minimum at the expense of the guards after it.
fn guard_share(left: std::time::Duration, own: u64, later: u64) -> Option<std::time::Duration> {
    // No request time remains to divide once a check is on its own
    // post-deadline grace. A zero cap there would cancel the grace.
    if later == 0 || left.is_zero() {
        return None;
    }
    let total = u128::from(own) + u128::from(later);
    Some(if left.as_millis() >= total {
        left - std::time::Duration::from_millis(later)
    } else {
        // Round down only after division. Preserve fractional milliseconds
        // even when many guards share the last few milliseconds.
        let micros = left.as_micros().saturating_mul(u128::from(own)) / total;
        std::time::Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX))
    })
}

fn budget(after: &[Entry], check: &str, event: &str) -> Option<std::time::Duration> {
    budget_with_clock(after, check, event, crate::deadline::remaining)
}

fn budget_with_clock(after: &[Entry], check: &str, event: &str, remaining: impl FnOnce() -> Option<std::time::Duration>) -> Option<std::time::Duration> {
    let ms = std::time::Duration::from_millis;
    // upfront_notice runs after this loop. Its table placeholder spends no guard time.
    let upfront = crate::defaults::text("upfront.check");
    let grace = crate::script::deadline_grace_ms(check);
    let past = crate::deadline::past_hard_ms();
    let (reserved, later_grace, shortest) = after
        .iter()
        .filter_map(|e| e.check.as_deref())
        .filter(|c| *c != upfront && advisory_cap(c, event).is_none() && crate::script::cut_at_deadline(c, event))
        .fold((0u64, 0u32, grace), |(reserved, others, end), c| {
            let later = if grace > 0 { crate::script::deadline_grace_ms(c) } else { 0 };
            let reserved = reserved.saturating_add(reserve_ms(c, event));
            if later > past { (reserved, others + 1, end.min(later)) } else { (reserved, others, end) }
        });
    // Risk classification above can itself take time. Sample the clock last.
    let left = remaining()?;
    if let Some(cap) = advisory_cap(check, event) {
        let spare = left.saturating_sub(ms(reserved)).min(ms(cap));
        if spare < ms(crate::defaults::num("daemon.advisory_min_ms")) {
            return Some(std::time::Duration::ZERO);
        }
        return (spare < left).then_some(spare);
    }
    let share = guard_share(left, reserve_ms(check, event), reserved);
    if grace == 0 || reserved == 0 {
        return share;
    }
    // Divide the *remaining* grace, not a fresh grace period per check. The
    // original absolute hard+grace cut still applies. The last grace check
    // running past hard has no later eligible check to reserve time for.
    if left.is_zero() && later_grace == 0 {
        return None;
    }
    let floor = ms(shortest.saturating_sub(crate::deadline::past_hard_ms())) / (1 + later_grace);
    Some(share.unwrap_or_default().max(floor.min(ms(crate::defaults::num("daemon.check_reserve_ms")))))
}

/// The time kept for `check` on `event` while the checks before it run: its `daemon.check_reserve_by_check_ms` row, else the
/// event's `daemon.check_reserve_event_ms` row, else `daemon.check_reserve_ms`.
fn reserve_ms(check: &str, event: &str) -> u64 {
    let row = |key: &str, name: &str| crate::defaults::raw(key).get(name).and_then(crate::defaults::V::as_integer).map(|v| v.max(0) as u64);
    row("daemon.check_reserve_by_check_ms", check)
        .or_else(|| row("daemon.check_reserve_event_ms", event))
        .unwrap_or_else(|| crate::defaults::num("daemon.check_reserve_ms"))
}

/// Log a deadline or check cut (and, in a test, keep the line for the assertion).
fn log_cut(kind: &str, check: &str, detail: &str) {
    #[cfg(test)]
    tests::CUT_LINES.with(|l| l.borrow_mut().push(format!("{kind}|{check}|{detail}")));
    crate::health::log_event(kind, check, detail);
}

/// The daemon's reply body: `[[id, "defer"], [id, code, stdout, stderr], ...]`.
pub fn encode(answers: &[(String, Answer)]) -> String {
    let rows: Vec<Value> = answers
        .iter()
        .map(|(id, a)| match a {
            Answer::Defer => json!([id, "defer"]),
            Answer::Decided(r, _) => json!([id, r.code, r.out, r.err]),
        })
        .collect();
    Value::Array(rows).to_string()
}

/// Read a reply body written by [`encode`]; `None` when it is not one (the client then defers every check to Node).
pub fn decode(body: &str) -> Option<Vec<(String, Answer)>> {
    let rows: Vec<Value> = serde_json::from_str(body).ok()?;
    rows.into_iter()
        .map(|r| {
            let id = r.get(0)?.as_str()?.to_string();
            if r.as_array()?.len() == 2 {
                return Some((id.clone(), Answer::Defer));
            }
            let code = r.get(1)?.as_i64().map(|c| c as i32);
            let s = |i: usize| r.get(i).and_then(Value::as_str).map(str::to_string);
            Some((id.clone(), Answer::Decided(HookResult { id, code, out: s(2)?, err: s(3)? }, Vec::new())))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Test only: the cut lines `log_cut` wrote.
        pub(super) static CUT_LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn meta() -> Meta {
        Meta {
            host: "claude".into(),
            event: "PreToolUse".into(),
            tool: None,
            root: Some("/nonexistent-plugin".into()),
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

    #[test]
    fn codex_usage_reads_the_rollout_once_across_conservation_and_the_late_notice() {
        let home = crate::testkit::TempDir::new("codex-usage-dispatch");
        let path = home.0.join("rollout-usage.jsonl");
        // No active bucket. Both checks must look for one, without emitting a directive.
        let text = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":null}}\n";
        std::fs::write(&path, text).unwrap();
        let m = Meta {
            host: "codex".into(),
            event: "UserPromptSubmit".into(),
            root: None,
            env: crate::reqenv::RequestEnv::from_pairs([("HOME", home.0.to_str().unwrap()), ("ANTIHALL_TEST_ISOLATION", "1")]),
            only: Some(vec!["limit-conserve-inject".into(), "switch-notice".into()]),
            ..meta()
        };
        let p = json!({"session_id":"usage-scan-cost", "turn_id":"turn", "hook_event_name":m.event, "cwd":home.0, "transcript_path":path, "prompt":"hello"});
        let scans = std::cell::RefCell::new(Vec::new());
        crate::load::take_check_scan();
        evaluate_checks(&m, &p, &|_| false, &|e, _, _| scans.borrow_mut().push((e.id.clone(), crate::load::take_check_scan())));
        assert_eq!(scans.into_inner(), [("limit-conserve-inject".to_string(), text.len() as u64), ("switch-notice".to_string(), 0)]);
    }

    #[test]
    fn upfront_observes_the_real_run_once_and_counts_skips_separately() {
        let name = crate::defaults::text("upfront.check");
        let m = Meta { only: Some(vec![name.into()]), root: None, ..meta() };
        let payload = json!({"session_id":"notice-cost", "cwd":"/", "hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"pwd"}});
        let runs = std::cell::RefCell::new(Vec::new());
        let observe = |e: &Entry, _: &Answer, wall| runs.borrow_mut().push((e.id.clone(), wall, crate::load::take_check_cpu()));
        let skips = |reason: &str| crate::metrics::bumped_on_this_thread("upfront_skipped", &[("event", &m.event), ("reason", reason)]);
        let before = skips("not_due");
        let held = std::time::Duration::from_millis(20);
        crate::script::hold::set(&[(name, held, Some(r#""allow""#))]);
        let first = evaluate_checks(&m, &payload, &|_| false, &observe);
        crate::script::hold::set(&[]);
        assert_eq!(first.len(), 1);
        let mut child = payload.clone();
        child["agent_id"] = json!("child");
        let skipped = evaluate_checks(&m, &child, &|_| false, &observe);
        assert_eq!(skipped, first);
        assert_eq!(skips("not_due"), before + 1);
        let runs = runs.into_inner();
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].0, name);
        assert!(runs[0].1 >= held.as_micros() as u64 && runs[0].2 > 0, "{runs:?}");
    }

    #[test]
    fn blocked_request_skips_the_notice_without_charging_a_check_run() {
        let name = crate::defaults::text("upfront.check");
        let m = Meta { only: Some(vec![name.into(), "git-guard".into()]), ..meta() };
        let payload = json!({"session_id":"notice-blocked", "cwd":"/", "hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push --force origin main"}});
        let skips = || crate::metrics::bumped_on_this_thread("upfront_skipped", &[("event", &m.event), ("reason", "blocked")]);
        let before = skips();
        let got = evaluate_checks(&m, &payload, &|_| false, &|e, _, _| assert_ne!(e.id, name));
        assert!(blocks(&got, "git-guard"));
        assert_eq!(skips(), before + 1);
    }

    #[test]
    fn enforcement_rows_of_non_guard_events_are_never_shed_under_load() {
        // The non-guard halves of these checks carry enforcement: afk-mode handles the owner's typed `afk`/`back`, records owner
        // presence and injects the AFK rule; advisor-guard arms/disarms the retry rule its PreToolUse half blocks on. Shedding them
        // under load silently disables the rule (or leaves a stale arm), so a simulated load must still run them.
        let guards = crate::defaults::list("dispatch.guard_events");
        let mut seen = 0;
        for host in ["claude", "codex"] {
            for event in ["UserPromptSubmit", "SessionStart", "SubagentStart", "PostToolUse", "PostToolUseFailure"] {
                assert!(!guards.contains(&event), "{event} is not a guard event");
                let key = format!("dispatch.hooks_{host}_{event}");
                if !crate::defaults::has(&key) {
                    continue; // the host has no hooks on this event
                }
                let rows = crate::defaults::raw(&key);
                for r in rows.as_array().unwrap_or_default() {
                    let Some(check) = r.get("check").and_then(|v| v.as_str()) else { continue };
                    if ["afk-mode", "advisor-guard"].contains(&check) {
                        seen += 1;
                        assert!(!sheds(check, false, true), "{host} {event} row {:?} ({check}) is shed under load", r.get("id"));
                    }
                }
            }
        }
        assert!(seen >= 6, "the enforcement rows were found in the dispatch table ({seen})");
        // the simulation is real: a pure-advice check of the same events IS shed under load, and nothing is shed without load
        assert!(sheds("codex-availability", false, true));
        assert!(!sheds("codex-availability", false, false));
        assert!(!sheds("codex-availability", true, true));
    }

    /// #464: under CPU pressure only the optional tier is shed; the rule reminders the agent needs (shed ~189 prompts in two days
    /// while costing 1 us to 8 ms each) keep answering.
    #[test]
    fn shedding_under_cpu_pressure_keeps_the_rule_reminders() {
        for check in [
            "switch-notice",
            "idle-agent-sweep",
            "limit-conserve-inject",
            "gh-rt-advisory",
            "procwatch-advisory",
            "engine-role-note",
            "failure-root-cause-nudge",
        ] {
            assert!(!sheds(check, false, true), "{check} is a rule reminder: never shed");
        }
        for check in ["claude-cli-version", "devswarm-version", "jev-weekly-scorecard"] {
            assert!(sheds(check, false, true), "{check} is optional: shed under load");
        }
        // every optional row names a real check of the dispatch table, so a typo cannot hide a reminder from the tiers
        let tiers = crate::defaults::raw("diagnostics.shed_tier_by_check");
        let mut all: Vec<&str> = Vec::new();
        for key in ["dispatch.hooks_claude_SessionStart", "dispatch.hooks_claude_UserPromptSubmit", "dispatch.hooks_codex_SessionStart"] {
            if crate::defaults::has(key) {
                all.extend(crate::defaults::raw(key).as_array().into_iter().flatten().filter_map(|r| r.get("check").and_then(|v| v.as_str())));
            }
        }
        for (check, _) in tiers.as_table().into_iter().flatten() {
            assert!(all.contains(&&**check), "{check}: no such check on SessionStart/UserPromptSubmit");
        }
    }

    /// #463: a check that has not started when its request is past the hard deadline answers by its own failure policy, never a
    /// deferral to a Node hook that no longer runs.
    #[test]
    fn a_check_past_the_hard_deadline_answers_by_its_policy_not_a_deferral() {
        // a session left on this worker thread by an earlier request must not take the notice of this one (Codex P2)
        crate::script::set_session("");
        let p = json!({"session_id": "s-463-pre-start-notice", "cwd": "/", "hook_event_name": "UserPromptSubmit", "prompt": "hi"});
        let meta = Meta {
            host: "claude".into(),
            event: "UserPromptSubmit".into(),
            tool: None,
            root: None,
            env: crate::reqenv::RequestEnv::from_pairs(Vec::<(String, String)>::new()),
            only: Some(vec!["switch-notice".into()]),
            plan: Vec::new(),
            cfg: String::new(),
            payload_sha1: None,
            deadline_ms: None,
            load_permille: None,
            notice: None,
        };
        let skipped = || crate::metrics::bumped_on_this_thread("upfront_skipped", &[("event", &meta.event), ("reason", "hard_deadline")]);
        let before = skipped();
        let executions = std::cell::Cell::new(0);
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_secs(60));
        crate::deadline::client_deadline(0);
        let got = evaluate(&meta, &p, &|_| false, &|_, _, _| executions.set(executions.get() + 1));
        crate::deadline::end();
        assert_eq!(executions.get(), 0, "a cut placeholder cannot schedule a late execution");
        assert_eq!(skipped(), before + 1);
        let a = got.iter().find(|(id, _)| id == "switch-notice").map(|(_, a)| a.clone());
        assert!(matches!(a, Some(Answer::Decided(..))), "past the deadline the check still answers by its policy: {a:?}");
        // #953: switch-notice is advisory on UserPromptSubmit (not a guard event): its dropped answer is a missing hint, so the user is told
        // nothing (the guard-event case, where the notice is still told once per session, is script::tests)
        assert!(!format!("{a:?}").contains(crate::defaults::text("script.notice_key")), "no guard-down notice for an advisory check: {a:?}");
        assert_eq!(crate::script::session(), "s-463-pre-start-notice");
    }

    #[test]
    fn the_git_check_answers_its_entry_with_the_node_guards_bytes() {
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        let got = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        let ids: Vec<&str> = got.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "compact-declaration-guard",
                "git-guard",
                "command-guard",
                "engine-role-guard",
                "coordinator-work-guard",
                "merge-side-pick",
                "push-cadence",
                "workspace-reuse-guard",
                "chain-of-command-guard",
                "merge-gate",
                "scan-throttle",
                "api-guard",
                "ship-it-guard",
                "swarm-guard-create",
                "procwatch-advisory",
                "broad-kill-guard",
                "burn-breaker",
                "uncommitted-guard",
                "queued-wait-guard",
                "lane-test-guard",
                "wide-search-guard",
                "cache-ttl-wait-guard",
                "switch-notice",
                "fresh-pretool"
            ],
            "the Bash entries a built-in check answers, in dispatch.toml row order (uncommitted-guard only records the write on a Bash call)"
        );
        let (id, a) = got.iter().find(|(id, _)| id == "git-guard").unwrap();
        assert_eq!(id, "git-guard");
        match a {
            Answer::Decided(r, _) => {
                assert_eq!(r.code, Some(2));
                assert!(r.err.ends_with('\n') && r.out.is_empty());
            }
            Answer::Defer => panic!("force push should be decided"),
        }
    }

    /// Load: past the client's deadline no entry is started and each gives no answer (the dispatcher then applies the check's failure
    /// policy: a loaded machine costs single entries, never the whole event's reply). A check that fails closed on a guard event keeps
    /// only its own limit, so it still decides.
    #[test]
    fn past_the_clients_deadline_every_open_entry_answers_by_its_policy_without_running() {
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::client_deadline(0);
        let got = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        crate::deadline::end();
        assert!(!got.is_empty());
        // #463: a cut check answers by its own failure policy (an open one allows), never a deferral to a Node hook
        for (id, a) in &got {
            assert!(!matches!(a, Answer::Defer), "{id}: a cut never defers");
            let closed = crate::script::failure_mode(&entry_check(id)) == crate::defaults::text("script.failure_mode_closed");
            if !closed {
                assert!(matches!(a, Answer::Decided(r, _) if r.code != Some(2)), "{id}: an open check cut at the deadline allows");
            }
        }
        let again = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        assert!(again.iter().any(|(id, a)| id == "git-guard" && matches!(a, Answer::Decided(r, _) if r.code == Some(2))), "in time it decides");
    }

    #[test]
    fn stop_dispatch_shares_the_claim_ledger_window_and_still_refuses_an_unchecked_claim() {
        let home = crate::tmpsweep::scratch("ah-stop-share-", "claims");
        let path = home.join("session.jsonl");
        let reply = "X is now live";
        let rows = [
            json!({"type":"user","message":{"role":"user","content":"Status?"}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"b","name":"Bash","input":{"command":"ls"}}]}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"b","content":"ok"}]}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
        ];
        let body = rows.iter().map(|row| format!("{row}\n")).collect::<String>();
        std::fs::write(&path, &body).unwrap();
        let stop = Meta {
            event: "Stop".into(),
            root: None,
            env: crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]),
            only: Some(vec!["claim-ledger".into(), "claim-evidence-guard".into()]),
            ..meta()
        };
        let payload = json!({"hook_event_name":"Stop","session_id":"shared-stop","cwd":home,"transcript_path":path,"last_assistant_message":reply});
        crate::load::take_scan();
        let answers = evaluate(&stop, &payload, &|_| false, &|_, _, _| {});
        let fetched = crate::load::take_scan();
        assert_eq!(answers.len(), 2, "{answers:?}");
        assert!(matches!(&answers[0].1, Answer::Decided(r, _) if r.code==Some(0)), "{answers:?}");
        assert!(matches!(&answers[1].1, Answer::Decided(r, _) if r.code==Some(2) || super::super::combine::json_blocks(&r.out)), "{answers:?}");
        assert!(fetched >= body.len() as u64);
        // A session holds an identical reply only once. Give the second
        // decision independent block state while keeping the same file.
        let mut warm = payload;
        warm["session_id"] = json!("shared-stop-warm");
        let again = evaluate(&stop, &warm, &|_| false, &|_, _, _| {});
        assert!(matches!(&again[1].1, Answer::Decided(r, _) if r.code==Some(2) || super::super::combine::json_blocks(&r.out)), "{again:?}");
        assert_eq!(crate::load::take_scan(), 0, "a warm Stop must reuse the content");
    }

    /// #684: on a loaded host a Stop request spends its wall time waiting for a core (and on child processes), not computing. Past
    /// the former 2000 ms wall deadline, with every core busy, the Stop guards must still run and decide: the budget that drops a
    /// check counts its own thread CPU (`daemon.eval_budget_us`), and the wall clock is only the higher ceiling `daemon.request_hard_ms`.
    #[test]
    fn a_cpu_starved_stop_request_past_the_old_wall_deadline_still_runs_its_guards() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let p = json!({"session_id": "s-684-starved", "cwd": "/", "hook_event_name": "Stop", "stop_hook_active": false, "last_assistant_message": "done"});
        let stop = Meta { event: "Stop".into(), ..meta() };
        // starve the host: one spinner per core plus one, for the length of the request only
        let spin = std::sync::Arc::new(AtomicBool::new(true));
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let spinners: Vec<_> = (0..=cores)
            .map(|_| {
                let on = spin.clone();
                std::thread::spawn(move || {
                    while on.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        // the request already waited 2.5 s of wall time for a core (the live log: 1.2-2 s per Stop check under load 18-24)
        let waited = std::time::Duration::from_millis(2500);
        // the first read of a setting parses the shipped files (seconds in a debug build under load): not inside the request window
        crate::defaults::millis("daemon.reply_slack_ms");
        crate::deadline::ceiling_ms("Stop");
        crate::deadline::begin(std::time::Instant::now() - waited);
        crate::deadline::client_window(crate::defaults::num("client.deadline_ms"));
        crate::deadline::set_event("Stop"); // the daemon names the event right after the window: Stop has the longer ceiling
        let reasons = std::cell::RefCell::new(Vec::new());
        let got = evaluate(&stop, &p, &|_| false, &|e, _, _| {
            if let Some(r) = crate::budget::take_drop_reason() {
                reasons.borrow_mut().push(format!("{}:{r}", e.id));
            }
        });
        crate::deadline::end();
        spin.store(false, Ordering::Relaxed);
        for s in spinners {
            s.join().unwrap();
        }
        assert!(got.len() >= 5, "the Stop guards were evaluated: {got:?}");
        let cut: Vec<String> = reasons.into_inner().into_iter().filter(|r| r.ends_with(":hard_deadline")).collect();
        assert!(cut.is_empty(), "a CPU-starved request inside the wall ceiling drops no guard to the deadline: {cut:?}");
    }

    /// #684: the wall ceiling still cuts a request that is truly stuck (here: one that arrived further back than the ceiling), so a
    /// hung check fails open there instead of holding the hook.
    #[test]
    fn past_the_wall_ceiling_the_stop_guards_still_fail_open() {
        let p = json!({"session_id": "s-684-hung", "cwd": "/", "hook_event_name": "Stop", "stop_hook_active": false, "last_assistant_message": "done"});
        let stop = Meta { event: "Stop".into(), ..meta() };
        let ceiling = crate::deadline::ceiling_ms("Stop") + crate::defaults::num("diagnostics.deadline_grace_cap_ms") + 1000;
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(ceiling));
        crate::deadline::client_window(crate::defaults::num("client.deadline_ms"));
        crate::deadline::set_event("Stop");
        let reasons = std::cell::RefCell::new(Vec::new());
        let got = evaluate(&stop, &p, &|_| false, &|e, _, _| {
            if let Some(r) = crate::budget::take_drop_reason() {
                reasons.borrow_mut().push(format!("{}:{r}", e.id));
            }
        });
        crate::deadline::end();
        assert!(!got.is_empty());
        assert!(reasons.borrow().iter().any(|r| r.ends_with(":hard_deadline")), "past the ceiling the guards are cut: {:?}", reasons.borrow());
        assert!(got.iter().all(|(_, a)| !matches!(a, Answer::Defer)), "a cut answers by its policy, never a deferral");
    }

    /// A client that closed its connection (an ack-mode client gave up) has no use for the rest of the checks: none is started.
    #[test]
    fn once_the_client_has_gone_the_remaining_entries_are_not_run() {
        use std::os::fd::AsRawFd;
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        // As in run_chain, load the plugin before starting the request.
        // Otherwise a cold debug parse alone exhausts the advisory surplus
        // and quiet answers take precedence over the disconnect probe.
        crate::deadline::ceiling_ms("PreToolUse");
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::watch_peer(ours.as_raw_fd());
        let started = std::cell::Cell::new(0usize);
        let alive = evaluate(&meta(), &p, &|_| false, &|_, _, _| started.set(started.get() + 1));
        assert!(alive.iter().any(|(id, a)| id == "git-guard" && matches!(a, Answer::Decided(r, _) if r.code == Some(2))), "a client that waits is answered");
        assert_eq!(crate::deadline::take_client_gone_skips(), 0);
        drop(theirs);
        let gone = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        crate::deadline::end();
        assert!(!gone.is_empty() && gone.iter().all(|(_, a)| matches!(a, Answer::Defer)), "no entry is run for a client that has gone");
        assert_eq!(crate::deadline::take_client_gone_skips(), gone.len() as u64, "each skipped entry is counted");
        assert!(!crate::deadline::client_gone(), "outside a request nothing is watched");
    }

    #[test]
    fn a_disconnected_prompt_and_its_retry_advance_the_gate_once() {
        use std::os::fd::AsRawFd;
        let sid = "t1157-prompt";
        let gate = crate::gate::global();
        gate.reset(sid);
        let event = crate::defaults::text("inject_gate.ups_event");
        let m = Meta { event: event.into(), only: Some(vec![]), ..meta() };
        let p = json!({"session_id":sid,"hook_event_name":event,"prompt":"same prompt"});
        let run = || {
            let _ = evaluate_checks(&m, &p, &|_| false, &|_, _, _| {});
            let report = gate.report();
            report["per_session"].as_array().unwrap().iter().find(|r| r["session"] == sid).map_or(0, |r| r["turn"].as_u64().unwrap())
        };
        let (dead, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::watch_peer(dead.as_raw_fd());
        drop(peer);
        assert_eq!(run(), 0);
        assert_eq!(crate::deadline::take_client_gone_skips(), 0);
        crate::deadline::end();
        let (live, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::watch_peer(live.as_raw_fd());
        assert_eq!(run(), 1);
        crate::deadline::end();
        // Identical text in a genuine next submission, including a legacy
        // request with no watched peer, is still another turn.
        assert_eq!(run(), 2);
        gate.reset(sid);
    }

    /// Past the client's fail-fast wait (the SOFT deadline) every entry still runs and decides; only the hard deadline cuts.
    #[test]
    fn past_the_soft_deadline_the_entries_still_run_and_decide() {
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::client_window(0); // the fail-fast wait is over, the hard deadline is not
        let got = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        crate::deadline::end();
        assert!(got.iter().any(|(id, a)| id == "git-guard" && matches!(a, Answer::Decided(r, _) if r.code == Some(2))), "the guard still decides");
    }

    /// A check that alone crossed the CPU budget loses its own answer; the checks after it still run and answer (one slow check must
    /// never sink the others' answers).
    #[test]
    fn a_check_over_the_cpu_budget_loses_only_its_own_answer() {
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        let polls = std::cell::Cell::new(0usize);
        let got = evaluate(
            &meta(),
            &p,
            &|_| {
                let n = polls.get();
                polls.set(n + 1);
                n == 0 // only the first check that decides crosses the budget
            },
            &|_, _, _| {},
        );
        assert!(got.len() > 2);
        let dropped: Vec<&str> = got.iter().filter(|(_, a)| matches!(a, Answer::Defer)).map(|(id, _)| id.as_str()).collect();
        assert_eq!(dropped.len(), 1, "exactly the check that crossed the budget lost its answer: {dropped:?}");
        assert!(
            got.iter().any(|(id, a)| id == "git-guard" && matches!(a, Answer::Decided(r, _) if r.code == Some(2))) || dropped == ["git-guard"],
            "the git guard either decided or is the one that crossed"
        );
    }

    /// A payload each of the five stateless checks settles as "nothing to say".
    fn quiet_payload(check: &str) -> Value {
        let base = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ls"}});
        match check {
            // No transcript path: Node allows whatever the call is.
            "compact-declaration-guard" => base,
            // A subagent call: the coordinator guard leaves it alone.
            "coordinator-work-guard" => {
                let mut p = base;
                p["agent_id"] = json!("a1");
                p
            }
            // A command that neither picks a side, tests nor pushes.
            "merge-side-pick" => base,
            // No scan-throttle patterns in the environment.
            "scan-throttle" => base,
            // A Bash call names no file for the plan guard.
            "ship-it-guard" => base,
            _ => unreachable!(),
        }
    }

    /// Regression: a check that returned `None` ("nothing to say, allow") was answered `Defer` here, so its Node hook
    /// still ran (0% native answers for these five checks in a 1819-payload replay). It must be answered natively with
    /// the quiet bytes, which are what the silent Node hook produces.
    #[test]
    fn a_check_that_decided_allow_is_answered_natively_not_deferred() {
        let mut deferred = Vec::new();
        // the checks that keep their state in the client's home need one (without it they defer, D74): an empty one here
        let home = crate::testtmp::path(format!("ah-native-quiet-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        let mut m = meta();
        m.env = crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_string_lossy().to_string())]);
        for name in ["compact-declaration-guard", "coordinator-work-guard", "merge-side-pick", "scan-throttle", "ship-it-guard"] {
            let p = quiet_payload(name);
            let got = evaluate(&m, &p, &|_| false, &|_, _, _| {});
            let (_, a) = got.iter().find(|(id, _)| id == name).unwrap_or_else(|| panic!("{name} entry missing"));
            if a != &Answer::Decided(HookResult::quiet(name), Vec::new()) {
                deferred.push(name);
            }
        }
        assert!(deferred.is_empty(), "these checks must answer natively, not defer: {deferred:?}");
    }

    /// A relative payload cwd resolves against the Node hook's own working directory, which no longer exists: git-guard answers
    /// natively (quiet for a command that blocks nothing, as Node is) and never defers to a hook that cannot run.
    #[test]
    fn a_relative_cwd_is_answered_natively_not_deferred() {
        let p = json!({"session_id": "s", "cwd": "sub", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git status"}});
        let got = evaluate(&meta(), &p, &|_| false, &|_, _, _| {});
        assert_eq!(got.iter().find(|(id, _)| id == "git-guard").unwrap().1, Answer::Decided(HookResult::quiet("git-guard"), Vec::new()));
    }

    /// The check name of the table entry `id` (PreToolUse, Claude).
    fn entry_check(id: &str) -> String {
        crate::dispatch::table::entries("claude", "PreToolUse").into_iter().find(|e| e.id == id).and_then(|e| e.check).unwrap_or_else(|| id.to_string())
    }

    /// Review P1: an incomplete request environment (dropped over the cap, absent, no HOME) must not be evaluated: with
    /// it the ship-it gate reads as off and the engine would allow an Edit Node blocks. No check is evaluated: each takes its
    /// failure policy, and a blocking guard (ship-it-guard) fails closed.
    #[test]
    fn an_incomplete_environment_applies_the_failure_policy_to_every_check() {
        let p = json!({"session_id": "s", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Edit", "tool_input": {"file_path": "migrations/a.sql"}});
        let mut m = meta();
        m.env = crate::reqenv::RequestEnv::from_pairs([("ANTIHALL_SHIPIT_GATE", "1"), ("HOME", "/h")]);
        let whole = evaluate(&m, &p, &|_| false, &|_, _, _| {});
        let ship = |got: &[(String, Answer)]| got.iter().find(|(id, _)| id == "ship-it-guard").unwrap().1.clone();
        assert!(matches!(ship(&whole), Answer::Decided(ref r, _) if r.code == Some(2)), "control: the gate is on, so it blocks");
        m.env = crate::reqenv::RequestEnv::incomplete();
        let got = evaluate(&m, &p, &|_| false, &|_, _, _| {});
        assert!(!got.is_empty() && got.iter().all(|(_, a)| !matches!(a, Answer::Defer)), "every check is decided by its policy: {got:?}");
        assert!(matches!(ship(&got), Answer::Decided(ref r, _) if r.code == Some(2) && r.err.contains("request environment incomplete")), "{got:?}");
        let big = "x".repeat(crate::defaults::num("request_env.max_bytes") as usize);
        m.env = crate::reqenv::RequestEnv::from_pairs([("ANTIHALL_SHIPIT_GATE", "1".to_string()), ("ANTIHALL_X", big)]);
        assert!(
            matches!(ship(&evaluate(&m, &p, &|_| false, &|_, _, _| {})), Answer::Decided(ref r, _) if r.code == Some(2)),
            "an environment dropped over the cap takes the same policy"
        );
    }

    /// Replay payload L3 (a force push): Node's command-guard blocks it as a state-changing remote command in the main thread. The
    /// engine's `command` script makes the same decision (exit 2) or defers; it never answers allow for the main thread (D74).
    #[test]
    fn a_force_push_is_never_a_native_allow_for_the_command_guard() {
        let cmd = ["git push", "--force", "origin main"].join(" ");
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}});
        let home = crate::testtmp::path(format!("ah-native-fp-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        let mut m = meta();
        m.env = crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_string_lossy().to_string()), ("CLAUDE_CODE_ENTRYPOINT", "cli".to_string())]);
        let got = evaluate(&m, &p, &|_| false, &|_, _, _| {});
        // Command delegation allows this lightweight command; git safety owns force-push blocking.
        assert!(matches!(&got.iter().find(|(id, _)| id == "command-guard").unwrap().1, Answer::Decided(r, _) if r.code == Some(0)));
        assert!(matches!(&got.iter().find(|(id, _)| id == "git-guard").unwrap().1, Answer::Decided(r, _) if r.code == Some(2)));
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: cleanup of a scratch directory
    }

    #[test]
    fn the_session_and_subagent_start_entries_are_answered_with_the_node_hooks_bytes() {
        let d = crate::testtmp::path(format!("ah-native-vf-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
        std::fs::create_dir_all(d.join("plugin/hooks")).unwrap();
        std::fs::write(d.join("plugin/hooks/install.sh"), "").unwrap();
        std::fs::create_dir_all(d.join("home")).unwrap();
        let root = std::fs::canonicalize(d.join("plugin")).unwrap().to_string_lossy().to_string();
        let env = crate::reqenv::RequestEnv::from_pairs([("HOME", d.join("home").to_string_lossy().to_string())]);
        let p = json!({"session_id": "s", "hook_event_name": "SessionStart"});
        for (host, event, ids) in [
            ("claude", "SessionStart", vec!["verify-first-full", "fable-availability"]),
            ("codex", "SessionStart", vec!["verify-first-full"]),
            ("claude", "SubagentStart", vec!["verify-first-subagent"]),
        ] {
            let meta = Meta {
                host: host.into(),
                event: event.into(),
                tool: None,
                root: Some(root.clone()),
                env: env.clone(),
                only: None,
                plan: Vec::new(),
                cfg: String::new(),
                payload_sha1: None,
                deadline_ms: None,
                load_permille: None,
                notice: None,
            };
            // the other batches' checks of the same event answer here too (their own tests pin their bytes): only the verify-first
            // family and fable-availability are looked at
            let got: Vec<_> = evaluate(&meta, &p, &|_| false, &|_, _, _| {}).into_iter().filter(|(id, _)| ids.contains(&id.as_str())).collect();
            assert_eq!(got.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ids, "{host} {event}");
            for (id, a) in &got {
                let Answer::Decided(r, _) = a else { panic!("{id} deferred") };
                assert_eq!(r.code, Some(0), "{id}");
                if id != "fable-availability" {
                    assert!(
                        r.out.starts_with(&format!("{{\"hookSpecificOutput\":{{\"hookEventName\":\"{event}\",\"additionalContext\":\"ANTI-HALL VERIFY-FIRST"))
                            && r.out.ends_with("}}\n"),
                        "{id}: {}",
                        r.out
                    );
                    assert!(r.out.contains(&format!("{root}/PROTOCOL.md")), "{id}");
                } else {
                    assert!(r.out.is_empty(), "no fable in an empty home");
                }
            }
        }
        // With no request root, the loaded plugin root supplies the protocol path.
        let meta = Meta {
            host: "claude".into(),
            event: "SubagentStart".into(),
            tool: None,
            root: None,
            env,
            only: None,
            plan: Vec::new(),
            cfg: String::new(),
            payload_sha1: None,
            deadline_ms: None,
            load_permille: None,
            notice: None,
        };
        let answers = evaluate(&meta, &p, &|_| false, &|_, _, _| {});
        let (_, answer) = answers.iter().find(|(id, _)| id == "verify-first-subagent").unwrap();
        let Answer::Decided(result, _) = answer else { panic!("loaded root must answer: {answer:?}") };
        // The protocol helper resolves its probe with realpath; Cargo's root may still contain `..`.
        let root = crate::defaults::root().unwrap().canonicalize().unwrap();
        assert!(result.out.contains(&format!("{}/PROTOCOL.md", root.display())), "{}", result.out);
    }

    #[test]
    fn an_exact_verdict_becomes_the_entrys_exact_bytes() {
        let x = crate::checks::Exact::json_block("stop");
        let a = answer_of("e", Some(Verdict::Exact(x.clone())));
        assert_eq!(a, Answer::Decided(HookResult { id: "e".into(), code: Some(2), out: x.out.clone(), err: x.err.clone() }, Vec::new()));
        assert_eq!(decode(&encode(&[("e".into(), a.clone())])), Some(vec![("e".to_string(), a)]));
        assert_eq!(x.out, "{\"decision\":\"block\",\"reason\":\"stop\"}\n");
    }

    #[test]
    fn the_reply_round_trips() {
        let a = vec![
            ("x".to_string(), Answer::Defer),
            ("y".to_string(), Answer::Decided(HookResult { id: "y".into(), code: Some(2), out: "o".into(), err: "e\n".into() }, Vec::new())),
        ];
        assert_eq!(decode(&encode(&a)), Some(a));
        assert_eq!(decode("not json"), None);
        assert_eq!(decode("[[1]]"), None);
    }

    fn bash_pkill() -> Value {
        json!({"session_id": "s-763", "cwd": "/", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "pkill -f node"}})
    }

    /// Run the `event` chain of `p` on a fresh request that arrived `ago_ms` ago, with the calls of `held` held (#763 tests: see
    /// [`crate::script::hold`]); the answers, the drop reason of each entry that had one (`id:reason`), and how long it took.
    fn run_chain(
        event: &str,
        p: &Value,
        held: &[(&str, std::time::Duration, Option<&str>)],
        ago_ms: u64,
    ) -> (Vec<(String, Answer)>, Vec<String>, std::time::Duration) {
        CUT_LINES.with(|l| l.borrow_mut().clear());
        // settings are read (parsed from the shipped files) before the request window opens
        crate::defaults::millis("daemon.reply_slack_ms");
        crate::deadline::ceiling_ms(event);
        crate::script::hold::set(held);
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(ago_ms));
        crate::deadline::set_event(event);
        let t = std::time::Instant::now();
        let reasons = std::cell::RefCell::new(Vec::new());
        let m = Meta { event: event.into(), ..meta() };
        let got = evaluate(&m, p, &|_| false, &|e, _, _| {
            if let Some(r) = crate::budget::take_drop_reason() {
                reasons.borrow_mut().push(format!("{}:{r}", e.id));
            }
        });
        let took = t.elapsed();
        crate::deadline::end();
        crate::script::hold::set(&[]);
        (got, reasons.into_inner(), took)
    }

    /// T-1207: a whole request past its deadline, as Claude and as Codex send it: the guards of a deploy script run by a relative path
    /// still give their own answer, those of a harmless script are cut. The guards' answers are the test's own (held calls), so this
    /// shows that they run, not what the shipped guards say about the command.
    #[test]
    fn past_the_deadline_the_guards_of_a_relative_deploy_script_still_answer() {
        let dir = crate::testkit::TempDir::new("late-relative");
        std::fs::create_dir_all(dir.0.join("tools")).unwrap();
        std::fs::write(dir.0.join("tools/run.sh"), "firebase deploy --only functions\n").unwrap();
        std::fs::write(dir.0.join("tools/look.sh"), "echo ok\n").unwrap();
        let event = "PreToolUse";
        let late = crate::deadline::ceiling_ms(event) + crate::defaults::num("diagnostics.deadline_grace_cap_ms") + 1000;
        let scan = std::time::Duration::from_millis(20);
        let guards = ["git-guard", "command-guard"];
        for host in ["claude", "codex"] {
            let m = Meta {
                host: host.into(),
                env: crate::reqenv::RequestEnv::from_pairs([("HOME", dir.0.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]),
                only: Some(guards.map(String::from).to_vec()),
                ..meta()
            };
            let run = |script: &str| {
                let mut p = json!({"session_id": format!("s-1207-{host}"), "cwd": dir.0, "hook_event_name": event, "tool_name": "Bash", "tool_input": {"command": format!("bash tools/{script}")}});
                if host == "codex" {
                    p["turn_id"] = "turn".into();
                    p["model"] = "gpt".into();
                }
                crate::script::hold::set(&[("git", scan, Some(r#"{"block":"git verdict"}"#)), ("command", scan, Some(r#"{"block":"command verdict"}"#))]);
                crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(late));
                crate::deadline::set_event(event);
                let reasons = std::cell::RefCell::new(Vec::new());
                let got = evaluate(&m, &p, &|_| false, &|e, _, _| {
                    if let Some(r) = crate::budget::take_drop_reason() {
                        reasons.borrow_mut().push(format!("{}:{r}", e.id));
                    }
                });
                crate::deadline::end();
                crate::script::hold::set(&[]);
                (got, reasons.into_inner())
            };
            let (got, reasons) = run("run.sh");
            assert!(guards.iter().all(|id| blocks(&got, id)) && reasons.is_empty(), "{host}: {got:?}, {reasons:?}");
            let (got, reasons) = run("look.sh");
            assert!(!guards.iter().any(|id| blocks(&got, id)), "{host}: a harmless script is let through: {got:?}");
            assert_eq!(reasons, guards.map(|id| format!("{id}:hard_deadline")), "{host}");
        }
    }

    /// The ids T-1213 gives a grace, in table order, and how late (ms past the hard deadline) a request of the test is.
    const GRACED: [&str; 3] = ["git-guard", "command-guard", "engine-role-guard"];

    /// T-1213: run the graced checks on `command` as `host` sends it, in a request `past` ms after its hard deadline: the answers, the
    /// drop reasons, and how long after that deadline the answer came.
    fn run_late(host: &str, env: &crate::reqenv::RequestEnv, cwd: &std::path::Path, command: &str, past: u64) -> (Vec<(String, Answer)>, Vec<String>, u64) {
        let event = "PreToolUse";
        let m = Meta { host: host.into(), env: env.clone(), only: Some(GRACED.map(String::from).to_vec()), ..meta() };
        let mut p =
            json!({"session_id": format!("s-1213-{host}"), "cwd": cwd, "hook_event_name": event, "tool_name": "Bash", "tool_input": {"command": command}});
        if host == "codex" {
            p["turn_id"] = "turn".into();
            p["model"] = "gpt".into();
        }
        let hard = crate::deadline::ceiling_ms(event) - crate::defaults::num("daemon.reply_slack_ms");
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(hard + past));
        crate::deadline::set_event(event);
        let reasons = std::cell::RefCell::new(Vec::new());
        let got = evaluate(&m, &p, &|_| false, &|e, _, _| {
            if let Some(r) = crate::budget::take_drop_reason() {
                reasons.borrow_mut().push(format!("{}:{r}", e.id));
            }
        });
        let after = crate::deadline::past_hard_ms();
        crate::deadline::end();
        (got, reasons.into_inner(), after)
    }

    /// T-1213: a request that waited in the queue until after its hard deadline still gets its git, command and role checks inside
    /// their grace, as Claude and as Codex; past the grace a call outside the hold classes passes without them. The answers are the
    /// test's own (held calls), so this shows that the checks run.
    #[test]
    fn inside_the_grace_a_late_bash_call_still_gets_its_git_command_and_role_checks() {
        let dir = crate::testkit::TempDir::new("late-grace");
        let env = crate::reqenv::RequestEnv::from_pairs([("HOME", dir.0.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
        let command = "ah-engine status; git status; pkill -f node"; // names what each of the three checks reads
        let scan = std::time::Duration::from_millis(1);
        let held = ["git", "command", "engine-role-guard"].map(|c| (c, scan, Some(r#"{"block":"late verdict"}"#)));
        for host in ["claude", "codex"] {
            crate::script::hold::set(&held);
            let _ = run_late(host, &env, &dir.0, command, 0); // loads the scripts before a timed run
            for past in [50, 250] {
                // real time: a busy machine can use up the rest of the grace, so one full answer out of a few runs is enough
                let mut last = None;
                let all_ran = (0..5).any(|_| {
                    let (got, reasons, after) = run_late(host, &env, &dir.0, command, past);
                    let all = GRACED.iter().all(|id| blocks(&got, id));
                    last = Some((got, reasons, after));
                    all
                });
                assert!(all_ran, "{host}, {past} ms late: {last:?}");
            }
            let (got, reasons, _) = run_late(host, &env, &dir.0, command, 600);
            crate::script::hold::set(&[]);
            assert!(!GRACED.iter().any(|id| blocks(&got, id)), "{host}: {got:?}");
            assert_eq!(reasons, GRACED.map(|id| format!("{id}:hard_deadline")), "{host}");
        }
    }

    /// T-1213: the shipped git check on an alias of the repository that force pushes. Late but inside the grace the alias is looked up
    /// and the push refused; when the lookup gives no answer (git too slow, no grace left, git that does not start or leaves its
    /// output open) that is not "no alias": the call is held and told to try again. A harmless alias passes.
    #[test]
    fn a_late_alias_is_looked_up_inside_the_grace_and_held_when_the_lookup_is_cut_off() {
        let dir = crate::testkit::TempDir::new("late-alias");
        let repo = dir.0.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let home = dir.0.to_str().unwrap();
        for args in [&["init", "-q"][..], &["config", "alias.ship", "push --force origin main"], &["config", "alias.look", "status --short"]] {
            let ok = std::process::Command::new("git").args(args).current_dir(&repo).env("HOME", home).env("GIT_CONFIG_NOSYSTEM", "1").status().unwrap();
            assert!(ok.success(), "{args:?}");
        }
        let fake = |name: &str, script: &str| {
            let bin = dir.0.join(name);
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("git"), script).unwrap();
            std::fs::set_permissions(bin.join("git"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            bin.display().to_string()
        };
        // each is the only git on its path: one that does not start would be passed over for the next
        let slow = fake("slow", "#!/bin/sh\nexec /bin/sleep 20\n");
        let no_start = fake("no-start", "#!/nonexistent-ah/sh\n");
        let unread = fake("unread", "#!/bin/sh\n/bin/sleep 20 &\n");
        let env = |path: &str| crate::reqenv::RequestEnv::from_pairs([("HOME", home), ("PATH", path), ("GIT_CONFIG_NOSYSTEM", "1")]);
        let (fast, slow) = (env("/usr/bin:/bin"), env(&slow));
        let text = |got: &[(String, Answer)]| match &got.iter().find(|(id, _)| id == "git-guard").unwrap().1 {
            Answer::Decided(r, _) => format!("{}{}", r.out, r.err),
            Answer::Defer => panic!("the git check always answers"),
        };
        let why = crate::defaults::text("git.lookup_cut_error");
        let cut = crate::defaults::render("script.msg_unsure_held", &[("check", &"git"), ("why", &why)]);
        let cut = cut.as_str();
        for host in ["claude", "codex"] {
            let _ = run_late(host, &fast, &repo, "git ship", 0); // loads the scripts before a timed run
            let (got, reasons, _) = run_late(host, &fast, &repo, "git ship", 50);
            assert!(blocks(&got, "git-guard") && !text(&got).contains(cut), "{host}: the alias is read: {got:?}, {reasons:?}");
            let (got, reasons, _) = run_late(host, &fast, &repo, "git look", 50);
            assert!(!blocks(&got, "git-guard"), "{host}: a harmless alias: {got:?}, {reasons:?}");
            let (got, reasons, after) = run_late(host, &slow, &repo, "git ship", 50);
            assert!(blocks(&got, "git-guard") && text(&got).contains(cut), "{host}: a cut lookup holds: {got:?}, {reasons:?}");
            // well under git's own limit in a test build (git.git_timeout_ms times the test scale); deadline.rs tests the exact end
            assert!(after < 5000, "{host}: the lookup ends with the grace, not with git: {after} ms");
            let (got, reasons, _) = run_late(host, &fast, &repo, "git ship", 2000);
            assert!(blocks(&got, "git-guard") && text(&got).contains(cut), "{host}: no time left for the lookup: {got:?}, {reasons:?}");
            for (what, path) in [("does not start", &no_start), ("leaves its output open", &unread)] {
                let (got, reasons, _) = run_late(host, &env(path), &repo, "git ship", 0);
                assert!(blocks(&got, "git-guard") && text(&got).contains(cut), "{host}: a git that {what}: {got:?}, {reasons:?}");
            }
        }
    }

    /// T-1213: the shipped git check reads a late `git commit` and refuses its AI credit line. The call is in no hold class, so only
    /// the check's own verdict can refuse it, inside its share of the grace (at most `daemon.check_reserve_ms`).
    #[test]
    fn a_late_commit_with_an_ai_credit_line_is_refused_by_the_shipped_check() {
        let dir = crate::testkit::TempDir::new("late-credit");
        let env = crate::reqenv::RequestEnv::from_pairs([("HOME", dir.0.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
        let clean = "git commit -m 'tidy up'";
        let credit = concat!("git commit -m 'tidy up\n\nCo-Authored", "-By: Claude <noreply@anthropic.com>'");
        for host in ["claude", "codex"] {
            let _ = run_late(host, &env, &dir.0, credit, 0); // loads the scripts before a timed run
            let mut last = None;
            // real time: a busy machine can cut the check, so one answer out of a few runs is enough
            let refused = (0..5).any(|_| {
                let (got, reasons, after) = run_late(host, &env, &dir.0, credit, 50);
                let hit = blocks(&got, "git-guard");
                last = Some((got, reasons, after));
                hit
            });
            assert!(refused, "{host}: {last:?}");
            let (got, reasons, _) = run_late(host, &env, &dir.0, clean, 50);
            assert!(!blocks(&got, "git-guard"), "{host}: a clean commit passes: {got:?}, {reasons:?}");
        }
    }

    fn blocks(got: &[(String, Answer)], id: &str) -> bool {
        got.iter().any(|(i, a)| i == id && matches!(a, Answer::Decided(r, _) if r.code == Some(2)))
    }

    const LONG: std::time::Duration = std::time::Duration::from_secs(30);

    #[test]
    fn the_shipped_pretooluse_chain_gives_command_400_ms_and_keeps_the_tail_block() {
        let p = bash_pkill();
        let event = "PreToolUse";
        let _ = run_chain(event, &p, &[], 0); // warm the real list before timing the held scan
        let entries = table::select("claude", event, &p, None);
        let command = entries.iter().position(|e| e.check.as_deref() == Some("command")).unwrap();
        let after = &entries[command + 1..];
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(80));
        crate::deadline::set_event(event);
        let cap = budget(after, "command", event);
        crate::deadline::end();
        let held = [("command", std::time::Duration::from_millis(400), Some(r#"{"block":"command verdict"}"#))];
        let (got, reasons, _) = run_chain(event, &p, &held, 80);
        let cuts = CUT_LINES.with(|l| l.borrow().clone());
        assert!(blocks(&got, "command-guard"), "cap at 80 ms: {cap:?}, drops: {reasons:?}, cuts: {cuts:?}");
        assert!(blocks(&got, "broad-kill-guard"), "the later guard must answer too: {reasons:?}");
    }

    /// The engine's own trigger prompt is answered by the recap alone: no later check runs, is observed or adds text.
    #[test]
    fn a_block_of_the_clear_recap_is_the_whole_answer_on_both_hosts() {
        let p = json!({"session_id": "s-1205", "cwd": "/", "hook_event_name": "UserPromptSubmit", "prompt": "please fix the lamp"});
        let block = r#"{"exact":{"code":0,"out":"{\"decision\":\"block\",\"reason\":\"the kettle is teal\"}\n","err":""}}"#;
        for host in ["claude", "codex"] {
            let m = Meta { host: host.into(), event: "UserPromptSubmit".into(), ..meta() };
            let entries = table::select(host, "UserPromptSubmit", &p, None);
            assert_eq!(entries[0].id, "clear-recap", "{host}: listed first");
            assert!(entries.len() > 3, "{host}");
            let run = |verdict| {
                crate::script::hold::set(&[("clear-recap", std::time::Duration::ZERO, Some(verdict))]);
                let seen = std::cell::RefCell::new(Vec::new());
                let got = evaluate_checks(&m, &p, &|_| false, &|e, _, _| seen.borrow_mut().push(e.id.clone()));
                crate::script::hold::set(&[]);
                (got, seen.into_inner())
            };
            let (got, seen) = run(block);
            assert_eq!(seen, ["clear-recap"], "{host}");
            assert!(matches!(&got[0].1, Answer::Decided(r, _) if is_block(r) && r.out.contains("teal")), "{host}: {got:?}");
            assert_eq!(got.len(), entries.len(), "{host}: every entry is answered");
            assert!(got[1..].iter().all(|(id, a)| *a == Answer::Decided(HookResult::quiet(id), Vec::new())), "{host}: {got:?}");
            // the same prompt that is not the trigger: the later checks do run
            assert!(run(r#""allow""#).1.len() > 1, "{host}");
        }
    }

    #[test]
    fn short_windows_share_time_and_zero_surplus_advice_is_quiet() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(guard_share(ms(490), 500, 800), Some(std::time::Duration::from_micros(188_461)));
        assert_eq!(guard_share(ms(1000), 500, 1300), Some(std::time::Duration::from_micros(277_777)));
        assert_eq!(guard_share(ms(1870), 500, 800), Some(ms(1070)));
        let minimum = ms(crate::defaults::num("daemon.advisory_min_ms"));
        let tiny = minimum - std::time::Duration::from_micros(1);
        assert_eq!(budget_with_clock(&[], "scan-throttle", "PreToolUse", || Some(tiny)), Some(std::time::Duration::ZERO));
        assert_eq!(budget_with_clock(&[], "scan-throttle", "PreToolUse", || Some(minimum)), None);
        let p = bash_pkill();
        // Start at the advisory. Cold setup and earlier git probes can exhaust
        // 450 ms before we ever reach the code under test. Keep the real tail.
        let entries = table::select("claude", "PreToolUse", &p, None);
        let at = entries.iter().position(|e| e.id == "scan-throttle").unwrap();
        let m = Meta { only: Some(entries[at..].iter().map(|e| e.id.clone()).collect()), ..meta() };
        let warm = evaluate_checks(&m, &p, &|_| false, &|_, _, _| {});
        assert!(blocks(&warm, "broad-kill-guard"));
        let skips = || crate::metrics::bumped_on_this_thread("advisory_no_surplus", &[("event", "PreToolUse"), ("check", "scan-throttle")]);
        let before = skips();
        let reasons = std::cell::RefCell::new(Vec::new());
        crate::script::hold::set(&[("scan-throttle", LONG, None)]);
        crate::deadline::begin(std::time::Instant::now() - ms(1500));
        crate::deadline::set_event("PreToolUse");
        let got = evaluate_checks(&m, &p, &|_| false, &|e, _, _| {
            if let Some(reason) = crate::budget::take_drop_reason() {
                reasons.borrow_mut().push(format!("{}:{reason}", e.id));
            }
        });
        crate::deadline::end();
        crate::script::hold::set(&[]);
        let reasons = reasons.into_inner();
        assert_eq!(skips(), before + 1);
        assert!(got.iter().any(|(id, a)| id == "scan-throttle" && matches!(a, Answer::Decided(r, _) if r.code != Some(2))));
        assert!(!reasons.iter().any(|r| r.starts_with("scan-throttle:")), "{reasons:?}");
        assert!(blocks(&got, "broad-kill-guard"), "{reasons:?}");
    }

    fn late_bash(ago: u64, held: &[(&str, std::time::Duration, Option<&str>)]) {
        let p = bash_pkill();
        let _ = run_chain("PreToolUse", &p, &[], 0);
        let (got, reasons, _) = run_chain("PreToolUse", &p, held, ago);
        assert!(blocks(&got, "broad-kill-guard"), "after {ago} ms: {reasons:?}");
        for (name, _, _) in held {
            assert!(reasons.contains(&format!("{name}-guard:check_cut")), "{name} must yield to the later guards: {reasons:?}");
        }
    }

    #[test]
    fn late_bash_command_cannot_starve_the_tail_guard() {
        late_bash(1460, &[("command", LONG, None)]);
    }

    #[test]
    fn late_bash_git_and_command_cannot_starve_the_tail_guard() {
        late_bash(950, &[("git", LONG, None), ("command", LONG, None)]);
    }

    #[test]
    fn a_slow_git_still_leaves_command_and_the_tail_guard_time() {
        let p = bash_pkill();
        let _ = run_chain("PreToolUse", &p, &[], 0);
        let held = [("git", LONG, None), ("command", std::time::Duration::from_millis(400), Some(r#"{"block":"command verdict"}"#))];
        let (got, reasons, _) = run_chain("PreToolUse", &p, &held, 0);
        assert!(reasons.contains(&"git-guard:check_cut".to_string()), "{reasons:?}");
        let cuts = CUT_LINES.with(|l| l.borrow().clone());
        assert!(blocks(&got, "command-guard") && blocks(&got, "broad-kill-guard"), "{reasons:?}, {cuts:?}");
        assert!(cuts.iter().any(|l| l.starts_with("check_cut|git|") && l.contains(" cap_ms=") && l.contains(" load_permille=1000")), "{cuts:?}");
    }

    #[test]
    fn even_an_unchecked_overlay_cannot_turn_a_guard_into_advice() {
        crate::defaults::set_overlay(&[
            ("daemon.advisory_checks", json!({"PreToolUse":["command"]})),
            ("daemon.advisory_cap_ms", json!({"PreToolUse":{"command":0,"broad-kill-guard":0,"scan-throttle":17}})),
        ]);
        let caps = ["command", "broad-kill-guard", "scan-throttle"].map(|name| advisory_cap(name, "PreToolUse"));
        crate::defaults::set_overlay(&[]);
        assert_eq!(caps, [None, None, Some(17)]);
    }

    #[test]
    fn both_hosts_reserve_guard_time_but_advice_only_gets_spare_time() {
        let p = bash_pkill();
        let event = "PreToolUse";
        for host in ["claude", "codex"] {
            let entries = table::select(host, event, &p, None);
            let commands = |name: &str| entries.iter().position(|e| e.check.as_deref() == Some(name)).unwrap();
            let after = &entries[commands("command") + 1..];
            let placeholder = &entries[commands("switch-notice")..=commands("switch-notice")];
            assert_eq!(advisory_cap("switch-notice", event), None);
            assert_eq!(advisory_cap("merge-side-pick", event), None);
            crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(80));
            crate::deadline::set_event(event);
            crate::script::set_call_env(&meta().env);
            crate::script::set_call(&p);
            assert!(crate::script::cut_at_deadline("command", event));
            assert_eq!(reserve_ms("command", event), 500);
            assert_eq!(budget(placeholder, "command", event), None);
            if let Some(row) = entries.iter().find(|e| e.id == "scan-throttle") {
                assert_eq!(budget(std::slice::from_ref(row), "command", event), None);
            }
            let advisory = budget(&[], "scan-throttle", event).unwrap();
            assert_eq!(advisory.as_millis(), 100);
            // Compare shares at the same instant. Cold classification and the
            // preceding assertions must not consume the simulated 80 ms start.
            let left = crate::deadline::ceiling_ms(event) - crate::defaults::num("daemon.reply_slack_ms") - 80;
            let clock = || Some(std::time::Duration::from_millis(left));
            let git = budget_with_clock(&entries[commands("git") + 1..], "git", event, clock).unwrap();
            let command = budget_with_clock(after, "command", event, clock).unwrap();
            assert!(command > git, "{host} must reserve time for command");
            assert!(git.as_millis() >= 500, "{host} git {git:?}");
            crate::deadline::end();
        }
    }

    #[test]
    fn subagent_stop_finish_checks_keep_their_deadline_policy() {
        for host in ["claude", "codex"] {
            let event = "SubagentStop";
            let rows = table::select(host, event, &json!({}), None);
            assert!(rows.iter().any(|e| e.check.as_deref() == Some("sibling-sweep")));
            assert!(!crate::script::cut_at_deadline("sibling-sweep", event));
            assert_eq!(reserve_ms("task-guard", event), 300);
        }
    }

    /// #763: ONE slow check must not use up the request clock the guards after it need. coordinator-work-guard (open, so it may be cut)
    /// runs a scan that only ends at its cut, through the real script call: on dev it ran to the request's hard deadline and every open
    /// guard behind it was dropped (`hard_deadline`), so the `pkill` block of broad-kill-guard was lost.
    #[test]
    fn a_slow_first_check_does_not_drop_the_guard_block_behind_it() {
        let (base, _, _) = run_chain("PreToolUse", &bash_pkill(), &[], 0);
        assert!(blocks(&base, "broad-kill-guard"), "without a slow check broad-kill-guard blocks pkill: {base:?}");
        let (got, reasons, took) = run_chain("PreToolUse", &bash_pkill(), &[("coordinator-work-guard", LONG, None)], 0);
        assert!(blocks(&got, "broad-kill-guard"), "a slow first check must not drop the later guard's block: {reasons:?}");
        assert!(!reasons.iter().any(|r| r.ends_with(":hard_deadline")), "no guard is dropped to the deadline: {reasons:?}");
        assert!(reasons.iter().any(|r| r == "coordinator-work-guard:check_cut"), "the slow check is cut at its cap, as a drop: {reasons:?}");
        assert!(took < std::time::Duration::from_millis(crate::deadline::ceiling_ms("PreToolUse")), "cut at its cap, not the ceiling: {took:?}");
    }

    /// #763 (Codex P1 on 865420dbf): THREE slow checks in a row must still leave the guards behind them their time. With a fixed share per
    /// check (40% of the ceiling, at least 1000 ms) the first two used the whole PreToolUse clock and broad-kill-guard was dropped.
    #[test]
    fn three_slow_checks_still_leave_the_tail_guard_its_time() {
        let held = [("coordinator-work-guard", LONG, None), ("merge-side-pick", LONG, None), ("push-cadence", LONG, None)];
        let (got, reasons, _) = run_chain("PreToolUse", &bash_pkill(), &held, 0);
        assert!(blocks(&got, "broad-kill-guard"), "the tail guard still runs and blocks: {reasons:?}");
        assert!(!reasons.iter().any(|r| r.ends_with(":hard_deadline")), "no check is dropped to the request deadline: {reasons:?}");
        for (check, _, _) in held {
            assert!(reasons.contains(&format!("{check}:check_cut")), "{check} is cut at its own cap: {reasons:?}");
        }
    }

    /// #763 (Codex P1 on 865420dbf): a cut must not turn task-guard's block into an allow nobody sees. task-guard (failure mode open)
    /// would have blocked the Stop, but its scan is still running at its cap: the entry is recorded as a drop (`check_cut`, counted
    /// `deadline_cut.task-guard.unsure`) and logged by name, not counted as task-guard's allow. The request arrived late enough that
    /// task-guard gets its proportional share, so the test needs no 8 s Stop clock.
    #[test]
    fn a_cut_task_guard_is_a_logged_drop_not_its_allow() {
        let stop = json!({"session_id": "s-763-stop", "cwd": "/", "hook_event_name": "Stop", "transcript_path": "/nonexistent-763.jsonl"});
        let ceiling = crate::deadline::ceiling_ms("Stop");
        let held = [("task-guard", LONG, Some(r#"{"block":"open tasks have no agent working on them"}"#))];
        let (got, reasons, _) = run_chain("Stop", &stop, &held, ceiling - 1500);
        assert!(reasons.contains(&"task-guard:check_cut".to_string()), "the cut is a drop with its own reason: {reasons:?}");
        assert!(!blocks(&got, "task-guard"), "the held verdict never came: {got:?}");
        let lines = CUT_LINES.with(|l| l.borrow().clone());
        assert!(
            lines.iter().any(|l| l.starts_with("check_cut|task-guard|") && l.contains("request_id=") && l.contains("command_class=none")),
            "the cut is logged by name: {lines:?}"
        );
        // and a task-guard that answers inside its cap keeps its block
        let quick = [("task-guard", std::time::Duration::from_millis(20), Some(r#"{"block":"open tasks have no agent working on them"}"#))];
        let (got, reasons, _) = run_chain("Stop", &stop, &quick, 0);
        assert!(blocks(&got, "task-guard"), "an answer inside the cap is the check's own: {reasons:?}");
    }

    /// #763: a check that fails closed on a guard event is never capped (its host calls are not clamped either): held past the cap a
    /// cut-eligible check would get, it still runs to its own answer and is not dropped.
    #[test]
    fn a_fail_closed_check_is_never_capped() {
        let ceiling = crate::deadline::ceiling_ms("PreToolUse");
        let held = [("compact-declaration-guard", std::time::Duration::from_millis(400), None)];
        let (got, reasons, _) = run_chain("PreToolUse", &bash_pkill(), &held, ceiling - 1300);
        assert!(!reasons.iter().any(|r| r.starts_with("compact-declaration-guard:")), "the closed check answered: {reasons:?}");
        assert!(got.iter().any(|(id, a)| id == "compact-declaration-guard" && matches!(a, Answer::Decided(..))), "{got:?}");
    }

    #[test]
    fn grace_keeps_both_stop_blocks_across_short_windows() {
        let stop = json!({"session_id":"s-1161","cwd":"/","hook_event_name":"Stop","transcript_path":"/nonexistent-1161.jsonl"});
        let entries = table::select("claude", "Stop", &stop, None);
        let first = entries.iter().position(|e| e.check.as_deref() == Some("tasklist-guard")).unwrap();
        let later = entries[first + 1..].iter().find(|e| e.check.as_deref() == Some("compact-advice-guard")).unwrap();
        // Pin the arithmetic against the entire real tail. Isolate just the two
        // actual 50 ms calls in the wall-clock check from unrelated script and disk work.
        let ids = vec![entries[first].id.clone(), later.id.clone()];
        let m = Meta { event: "Stop".into(), only: Some(ids), ..meta() };
        let held = [
            ("tasklist-guard", std::time::Duration::from_millis(50), Some(r#"{"block":"1161 grace"}"#)),
            ("compact-advice-guard", std::time::Duration::from_millis(50), Some(r#"{"block":"1161 later"}"#)),
        ];
        crate::script::hold::set(&held);
        let warm = evaluate_checks(&m, &stop, &|_| false, &|_, _, _| {});
        assert!(blocks(&warm, &entries[first].id) && blocks(&warm, &later.id), "{warm:?}");
        let window = crate::deadline::ceiling_ms("Stop") - crate::defaults::num("daemon.reply_slack_ms");
        let windows = [10, 20, 100, 400, 800];
        let caps = windows.map(|left| budget_with_clock(&entries[first + 1..], "tasklist-guard", "Stop", || Some(std::time::Duration::from_millis(left))));
        assert!(caps.iter().all(|cap| cap.is_some_and(|c| c > held[0].1)), "full tail {windows:?} ms left: {caps:?}");
        let mut lost = Vec::new();
        let delivered = |got: &[(String, Answer)], id: &str, message: &str| {
            got.iter().any(|(key, a)| key == id && matches!(a,Answer::Decided(r,_) if r.code==Some(2) && r.err.contains(message)))
        };
        for left in windows {
            let start = std::time::Instant::now() - std::time::Duration::from_millis(window - left);
            crate::deadline::begin(start);
            crate::deadline::set_event("Stop");
            let got = evaluate_checks(&m, &stop, &|_| false, &|_, _, _| {});
            crate::deadline::end();
            assert!(start.elapsed() < std::time::Duration::from_millis(8600));
            if !delivered(&got, &entries[first].id, "1161 grace") || !delivered(&got, &later.id, "1161 later") {
                lost.push((left, delivered(&got, &entries[first].id, "1161 grace"), delivered(&got, &later.id, "1161 later")));
            }
        }
        crate::script::hold::set(&[]);
        assert!(lost.is_empty(), "left, first block, later block: {lost:?}");
        CUT_LINES.with(|l| l.borrow_mut().clear());
        // Even a hung first guard must yield before the later guard runs out of grace.
        crate::script::hold::set(&[("tasklist-guard", LONG, None), held[1]]);
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(window - 10));
        crate::deadline::set_event("Stop");
        let got = evaluate_checks(&m, &stop, &|_| false, &|_, _, _| {});
        crate::deadline::end();
        crate::script::hold::set(&[]);
        assert!(delivered(&got, &later.id, "1161 later"), "lost later block after hung tasklist: {got:?}");
        assert!(CUT_LINES.with(|l| l.borrow().iter().any(|line| line.starts_with("check_cut|tasklist-guard|"))));
    }

    #[test]
    fn grace_yields_to_a_later_shorter_grace_deadline() {
        let stop = json!({"hook_event_name":"Stop"});
        let entries = table::select("claude", "Stop", &stop, None);
        let later = entries.iter().find(|e| e.id == "compact-advice-guard").unwrap();
        crate::defaults::set_overlay(&[("diagnostics.deadline_grace_ms", json!({"tasklist-guard":400,"compact-advice-guard":20}))]);
        let cap = budget_with_clock(std::slice::from_ref(later), "tasklist-guard", "Stop", || Some(std::time::Duration::ZERO));
        crate::defaults::set_overlay(&[]);
        assert_eq!(cap, Some(std::time::Duration::from_millis(10)));
    }

    #[test]
    fn tiny_share_still_caps_an_ordinary_guard_in_microseconds() {
        assert_eq!(guard_share(std::time::Duration::from_millis(10), 300, 4500), Some(std::time::Duration::from_micros(625)));
    }

    /// During grace the budget is still shared with a later guard that has grace.
    #[test]
    fn a_check_inside_its_deadline_grace_is_not_capped_to_nothing() {
        let grace = crate::script::deadline_grace_ms("silent-agent-nudge");
        assert!(grace > 200, "the shipped grace of silent-agent-nudge: {grace}");
        let stop = json!({"session_id": "s-763-grace", "cwd": "/", "hook_event_name": "Stop", "transcript_path": "/nonexistent-763.jsonl"});
        let ceiling = crate::deadline::ceiling_ms("Stop");
        let held = [("silent-agent-nudge", std::time::Duration::from_millis(50), Some(r#"{"block":"763 grace"}"#))];
        let m = Meta { event: "Stop".into(), only: Some(vec!["silent-agent-nudge".into(), "compact-advice-guard".into()]), ..meta() };
        crate::script::hold::set(&held);
        // Load the dispatcher and script before starting the deliberately late
        // request. The grace is for the held check, not cold fixture setup.
        let warm = evaluate(&m, &stop, &|_| false, &|_, _, _| {});
        assert!(blocks(&warm, "silent-agent-nudge"), "{warm:?}");
        // the request is 50 ms past its hard deadline (ceiling less the reply slack) when the check starts
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(ceiling + 50 - crate::defaults::num("daemon.reply_slack_ms")));
        crate::deadline::set_event("Stop");
        assert_eq!(crate::deadline::remaining(), Some(std::time::Duration::ZERO));
        assert_eq!(budget(&[], "silent-agent-nudge", "Stop"), None);
        let entries = table::select("claude", "Stop", &stop, None);
        let later = entries.iter().find(|e| e.id == "compact-advice-guard").unwrap();
        assert!(crate::script::cut_at_deadline("compact-advice-guard", "Stop"));
        let cap = budget(std::slice::from_ref(later), "silent-agent-nudge", "Stop").unwrap();
        assert!(cap > std::time::Duration::from_millis(50) && cap <= std::time::Duration::from_millis(grace / 2));
        assert_eq!(crate::deadline::cut_point(grace), crate::deadline::at().map(|at| at + std::time::Duration::from_millis(grace)));
        let got = evaluate(&m, &stop, &|_| false, &|_, _, _| {});
        crate::deadline::end();
        crate::script::hold::set(&[]);
        assert!(blocks(&got, "silent-agent-nudge"), "inside its grace the check still answers: {got:?}");
    }

    /// #763: the log names the check that held the clock and the checks it did not leave time for (here the request is already at its
    /// hard deadline when the second check starts: the first one is the running check).
    #[test]
    fn the_cut_log_names_the_running_check_and_the_skipped_ones() {
        let ceiling = crate::deadline::ceiling_ms("PreToolUse");
        // the request has 1 ms left (less the reply slack: none): the first check runs past it, the rest are cut
        crate::defaults::millis("daemon.reply_slack_ms");
        CUT_LINES.with(|l| l.borrow_mut().clear());
        crate::script::hold::set(&[("compact-declaration-guard", std::time::Duration::from_millis(5), None)]);
        crate::deadline::begin(std::time::Instant::now() - std::time::Duration::from_millis(ceiling - 1));
        crate::deadline::client_window(crate::defaults::num("client.deadline_ms"));
        crate::deadline::set_event("PreToolUse");
        let id = crate::deadline::request_id();
        let got = evaluate(&meta(), &bash_pkill(), &|_| false, &|_, _, _| {});
        crate::deadline::end();
        crate::script::hold::set(&[]);
        assert!(!got.is_empty());
        let lines = CUT_LINES.with(|l| l.borrow().clone());
        let hard: Vec<&String> = lines.iter().filter(|l| l.starts_with("deadline_hard|")).collect();
        assert_eq!(hard.len(), 1, "one hard-cut line per request: {lines:?}");
        assert!(hard[0].contains("while compact-declaration-guard was running"), "it names the running check: {}", hard[0]);
        assert!(hard[0].contains("broad-kill-guard"), "it lists the skipped checks: {}", hard[0]);
        assert!(!id.is_empty() && hard[0].ends_with(&format!(" request_id={id}")), "it names the request {id}: {}", hard[0]);
    }
}
