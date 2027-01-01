//! Built-in checks: real logic that a regex rule cannot express (D29, D30).
//!
//! A rule names a check (`"check": "git"`); the engine looks it up in the registry here and runs it on the
//! hook payload. Adding a check means implementing [`Check`] in its own module and listing it in
//! [`registry`]; nothing else in the engine changes.
//!
//! Why a trait plus a registry instead of a `match` on names: rules refer to checks by name from data
//! files, so the set of valid names must be discoverable at runtime (rule validation, `docs`, `status`).
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

pub use ah_tasks::checks::agent_scan;
pub mod compact_decl;
pub use ah_scan::checks::devswarm_role;
pub mod emit_dedupe;
pub use ah_scan::checks::git;
pub use ah_scan::checks::guardkit;
pub mod idle_agent_sweep;
pub use ah_scan::checks::jsport;
pub mod account_usage;
pub mod folder_size;
pub mod mcp_reaper;
pub use ah_scan::checks::replykit;
pub mod scripted;
pub use ah_scan::checks::session;
pub use ah_scan::checks::spawnctx;
pub use ah_scan::checks::taskkit;
pub use ah_tasks::checks::taskstate;

use crate::reqenv::RequestEnv;
use crate::rules::Subject;
use serde_json::Value;

pub use ah_scan::checks::runner;
pub use ah_scan::checks::verdict;
pub use runner::lit_re;
pub use runner::{CheckHost, get, run_env_guarded};
pub use verdict::{Check, Exact, RouteMeta, Verdict};

/// How many registry checks still decide in compiled Rust (`compiled_logic_checks_remaining`, the v1.0 gate of D88: it
/// reaches 0 when every check's logic is a plugin script).
pub fn compiled_logic_checks_remaining() -> usize {
    registry().iter().filter(|c| !c.scripted()).count()
}

/// Hand the scan layer the list of checks and the unmeasured runner (called by `init()`).
pub fn install_host() {
    runner::install(CheckHost { registry, run_env: run_env_unmeasured });
}

fn run_env_unmeasured(check: &dyn Check, subject: &Subject<'_>, payload: &Value, opts: &Value, env: &RequestEnv) -> Option<Verdict> {
    crate::script::set_session(payload.get("session_id").and_then(Value::as_str).unwrap_or_default());
    crate::script::set_check_call(payload);
    crate::script::set_call_env(env);
    if env.is_incomplete() {
        return Some(crate::script::failed(check.name(), subject.event, crate::defaults::text("script.msg_env_incomplete")));
    }
    // a settings file only JavaScript can parse (a number like 1e400, nesting past 128) is not "missing": the failure policy decides
    let home = env.get(crate::defaults::env_name("home")).or_else(|| env.get(crate::defaults::env_name("home_alt"))).unwrap_or_default();
    if guardkit::settings::unreadable_settings_file(home) {
        return Some(crate::script::failed(check.name(), subject.event, crate::defaults::text("script.msg_settings_unreadable")));
    }
    // D88: a check whose logic ships as a plugin script runs the script (unless `script.enabled` is 0).
    if !check.script_is_helper()
        && let Some(v) = crate::script::run(check.name(), payload, opts, subject.event, env)
    {
        return v;
    }
    check.run_env(subject, payload, opts, env)
}

/// Every built-in check, in a fixed order.
pub fn registry() -> &'static [&'static dyn Check] {
    static ALL: [&dyn Check; 97] = [
        &scripted::GIT_GUARD,
        &scripted::MERGE_SIDE_PICK,
        &scripted::PUSH_CADENCE,
        &scripted::SHIP_IT_GUARD,
        &scripted::SCAN_THROTTLE,
        &scripted::COORDINATOR_WORK_GUARD,
        &scripted::COMPACT_DECLARATION_GUARD,
        &scripted::COMMAND_GUARD,
        &scripted::MODEL_ROUTING,
        &scripted::FAILURE_ROOT_CAUSE_NUDGE,
        &scripted::GIT_AUDIT,
        &scripted::VERIFY_FIRST_SUBAGENT,
        &scripted::VERIFY_FIRST_FULL,
        &scripted::CLEAR_RECAP,
        &scripted::FABLE_AVAILABILITY,
        &scripted::RULE_DIGEST,
        &scripted::SESSION_BANNER,
        &scripted::SESSION_SUMMARY,
        &scripted::INBOX_READ_GUARD,
        &scripted::PHASE_TRACKER,
        &scripted::ORCH_ON_SPAWN,
        &scripted::VERIFY_FIRST_ORCH,
        &scripted::VERIFY_FIRST_ORCH_CODEX,
        &scripted::IDLE_AGENT_SWEEP,
        &scripted::EMIT_DEDUPE_RESET,
        &scripted::LIMIT_CONSERVE_INJECT,
        &scripted::AUTO_HANDOVER,
        &scripted::AUTO_HANDOVER_PAUSE_NAG,
        &scripted::AUTO_ROTATE,
        &scripted::CONTEXT_PCT_WRITER,
        &scripted::FRESH_PRETOOL,
        &scripted::WORKSPACE_REUSE_GUARD,
        &scripted::CHAIN_OF_COMMAND_GUARD,
        &scripted::COMPACT_ADVICE_GUARD,
        &scripted::VERSION_ALERT,
        &scripted::DEVSWARM_VERSION,
        &scripted::CLAUDE_CLI_VERSION,
        &scripted::REPO_SELF_DRIFT,
        &scripted::DEFECT_NUDGE,
        &scripted::PROGRESS_PRUNE,
        &scripted::SPECULATION_GUARD,
        &scripted::SPECULATION_JUDGE,
        &scripted::CLAIM_LEDGER,
        &scripted::CLAIM_EVIDENCE_GUARD,
        &scripted::REPLY_LENGTH_GUARD,
        &scripted::OUTPUT_VERIFY_GUARD,
        &scripted::ASK_GUARD,
        &scripted::SILENT_AGENT_NUDGE,
        &scripted::STALE_AGENT_STOP_NOTE,
        &scripted::MERGE_GATE,
        &scripted::API_GUARD,
        &scripted::EDIT_GUARD,
        &scripted::ENGINE_ROLE_GUARD,
        &scripted::BROAD_KILL_GUARD,
        &scripted::QUEUED_WAIT_GUARD,
        &scripted::CACHE_TTL_WAIT_GUARD,
        &scripted::LANE_TEST_GUARD,
        &scripted::WIDE_SEARCH_GUARD,
        &scripted::ADVISOR_GUARD,
        &scripted::SWITCH_NOTICE,
        &scripted::TASKLIST_HYGIENE,
        &scripted::AFK_MODE,
        &scripted::ENGINE_ROLE_NOTE,
        &scripted::GH_RT_ADVISORY,
        &scripted::DEVSWARM_COMMS_GUARD,
        &scripted::SWARM_GUARD,
        &scripted::JEV_WEEKLY_SCORECARD,
        &scripted::JEV_REVIEW_REMINDER,
        &scripted::REPAIR_ON_RELOAD,
        &scripted::CODEX_AVAILABILITY,
        &scripted::CODEX_QUOTA_DETECT,
        &scripted::CODEX_NUDGE,
        &scripted::PRECOMPACT_SNAPSHOT,
        &scripted::HANDOVER_RESUME,
        &scripted::TASK_LIFECYCLE_LOG,
        &scripted::DISPATCH_TIER,
        &scripted::TASK_GUARD,
        &scripted::TASK_PAIR_GUARD,
        &scripted::TASKLIST_GUARD,
        &scripted::DEVSWARM_PARENT_INBOX,
        &scripted::DEVSWARM_CHILD_TURN,
        &scripted::DEVSWARM_CHILD_ROLE,
        &scripted::CM_WORKER_ROLE,
        &scripted::DEVSWARM_PARENT_GATE,
        &scripted::DEVSWARM_CHILD_GATE,
        &scripted::DEVSWARM_PARENT_REPLY_TRACKER,
        &scripted::DEVSWARM_CHILD_DRAIN,
        &scripted::TAB_OPEN_RECORD,
        &scripted::SIBLING_SWEEP,
        &scripted::HANDOVER_HYGIENE,
        &scripted::AGENT_REMINDERS,
        &crate::dswire::consume::RtAdvisory,
        &scripted::SESSION_END_MCP_REAPER,
        &scripted::PROCWATCH_ADVISORY,
        &scripted::TASK_TRACKER,
        &scripted::BURN_BREAKER,
        &scripted::UNCOMMITTED_GUARD,
    ];
    &ALL
}

/// The one hook event the dispatch table runs the check `name` under (on every host), if there is exactly one. The
/// dispatcher takes the event from the hook row (`--event`), never from the payload, and a Node hook registered for one
/// event does not read `hook_event_name` at all; so `ah-engine check` answers a payload that names no event as that row
/// would, instead of under an invented event (a Stop gate run as PreToolUse lets the stop through where Node blocks).
fn listed_event(name: &str) -> Option<String> {
    use crate::hookcfg::table;
    let mut found: Option<&'static str> = None;
    for host in table::hosts() {
        for event in table::events(host) {
            if table::entries(host, event).iter().any(|e| e.check.as_deref() == Some(name)) {
                match found {
                    None => found = Some(event),
                    Some(f) if f == event => {}
                    Some(_) => return None,
                }
            }
        }
    }
    found.map(str::to_string)
}

/// `ah-engine check <name>`: run one check in-process on a hook payload from stdin and print what the Node guard
/// would (exit 2 + stderr for a block, a stdout JSON line for an advisory, `AHFALLBACK` for a deferral). The
/// parity harness drives this to compare a Rust check with its Node original without a daemon.
pub fn cli_main(name: &str) -> i32 {
    use std::io::{Read, Write};
    // a one-shot process: the speculation judge may wait for its model call here, never in the daemon
    crate::judge::allow_blocking_calls();
    let Some(check) = get(name) else {
        crate::discard::harmless(writeln!(std::io::stderr(), "{}", crate::defaults::render("msg.err_unknown_check", &[("name", &format!("{name:?}"))]))); // keep: a closed pipe leaves nobody to tell
        return 64;
    };
    let mut raw = String::new();
    crate::discard::harmless(std::io::stdin().read_to_string(&mut raw)); // keep: a closed pipe leaves nobody to tell
    // A payload serde_json rejects is deferred to Node, which may still parse it (a lone surrogate escape): the engine
    // must not block what Node would decide on (D74).
    let Ok(p) = serde_json::from_str::<Value>(&raw) else {
        crate::discard::harmless(writeln!(std::io::stdout(), "{}", crate::hookio::FALLBACK)); // keep: a closed pipe leaves nobody to tell
        return 0;
    };
    let null = Value::Null;
    let listed = listed_event(name);
    let subject = Subject {
        event: p.get("hook_event_name").and_then(Value::as_str).or(listed.as_deref()).unwrap_or("PreToolUse"),
        tool: p.get("tool_name").and_then(Value::as_str),
        cwd: p.get("cwd").and_then(Value::as_str),
        tool_input: p.get("tool_input").unwrap_or(&null),
        prompt: p.get("prompt").and_then(Value::as_str),
    };
    let opts = serde_json::json!({ "payload_sha1": emit_dedupe::sha1_hex(raw.as_bytes()) });
    let _tails = crate::script::host_d::request_tail_scope();
    crate::script::set_call(&p);
    match run_env_guarded(check, &subject, &p, &opts, &RequestEnv::capture()) {
        None | Some(Verdict::Allow) => 0,
        Some(Verdict::Block(m)) => {
            crate::discard::harmless(writeln!(std::io::stderr(), "{m}")); // keep: a closed pipe leaves nobody to tell
            2
        }
        Some(Verdict::Advisory(j)) => {
            crate::discard::harmless(writeln!(std::io::stdout(), "{j}")); // keep: a closed pipe leaves nobody to tell
            0
        }
        Some(Verdict::Exact(x)) => {
            crate::discard::harmless(std::io::stderr().write_all(x.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
            crate::discard::harmless(std::io::stdout().write_all(x.out.as_bytes())); // keep: a closed pipe leaves nobody to tell
            x.code
        }
        Some(Verdict::Defer) => {
            crate::discard::harmless(writeln!(std::io::stdout(), "{}", crate::hookio::FALLBACK)); // keep: a closed pipe leaves nobody to tell
            0
        }
        Some(Verdict::Routed(inner, _)) => match *inner {
            Verdict::Allow => 0,
            Verdict::Block(m) => {
                crate::discard::harmless(writeln!(std::io::stderr(), "{m}")); // keep: a closed pipe leaves nobody to tell
                2
            }
            Verdict::Advisory(j) => {
                crate::discard::harmless(writeln!(std::io::stdout(), "{j}")); // keep: a closed pipe leaves nobody to tell
                0
            }
            Verdict::Exact(x) => {
                crate::discard::harmless(std::io::stderr().write_all(x.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
                crate::discard::harmless(std::io::stdout().write_all(x.out.as_bytes())); // keep: a closed pipe leaves nobody to tell
                x.code
            }
            Verdict::Defer => {
                crate::discard::harmless(writeln!(std::io::stdout(), "{}", crate::hookio::FALLBACK)); // keep: a closed pipe leaves nobody to tell
                0
            }
            Verdict::Routed(_, _) => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review P0 (D74): a settings file that exists but that serde cannot parse while JavaScript can (`1e400` is `Infinity`; nesting
    /// past 128) was read as missing, so an opt-in block mode was ignored and the engine allowed where Node blocks. Every check now
    /// takes its failure policy (a blocking guard fails closed, naming the settings file; no Node hook is launched to defer to); a
    /// file both parsers reject is missing for both and changes nothing.
    #[test]
    fn a_settings_file_only_javascript_can_parse_takes_the_failure_policy_of_every_check() {
        let home = crate::testtmp::path(format!("ah-badsettings-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: cleanup that raced; an absent file is the goal state
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        let h = home.to_string_lossy().to_string();
        let env = RequestEnv::from_pairs([("HOME", h.as_str())]);
        let payload = serde_json::json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": [{"header": "DESTRUCTIVE", "question": "q"}]}});
        let null = Value::Null;
        let subject = Subject { event: "PreToolUse", tool: Some("AskUserQuestion"), cwd: None, tool_input: &null, prompt: None };
        let run = || run_env_guarded(&scripted::ASK_GUARD, &subject, &payload, &Value::Null, &env);
        let held = |v: Option<Verdict>| matches!(v, Some(Verdict::Block(m)) if m.contains(crate::defaults::text("script.msg_settings_unreadable")));
        let write = |text: &str| std::fs::write(home.join(".anti-hall/settings.json"), text).unwrap();
        // the baseline: a readable file with the block mode on is answered, not deferred
        write(r#"{"guards":{"noBlockingQuestions":"block"}}"#);
        assert!(!held(run()), "a readable settings file is answered by the check");
        // a number beyond f64 (JavaScript: Infinity) invalidates its own key only (#569): the block mode in the same file still decides
        write(r#"{"guards":{"noBlockingQuestions":"block"}}"#);
        let baseline = format!("{:?}", run());
        for bad in ["1e400", "-1e400", &format!("1{}", "0".repeat(400))] {
            write(&format!(r#"{{"guards":{{"noBlockingQuestions":"block"}},"x":{bad}}}"#));
            assert_eq!(format!("{:?}", run()), baseline, "{bad}: the same answer as the file without the number");
        }
        // nesting past serde's recursion limit
        write(&format!(r#"{{"guards":{{"noBlockingQuestions":"block"}},"deep":{}1{}}}"#, "[".repeat(200), "]".repeat(200)));
        assert!(held(run()), "depth 200");
        // a lone surrogate escape
        write(r#"{"guards":{"noBlockingQuestions":"block"},"s":"\ud800"}"#);
        assert!(held(run()), "lone surrogate");
        // text both parsers reject is a missing file for both: the check answers (with the defaults)
        write("{oops");
        assert!(!held(run()), "a syntax error is missing for Node too");
        // review 3: the legacy Jev file (`jev.json`) is read below settings.json by Node's resolver, so it counts too
        write(r#"{"guards":{"noBlockingQuestions":"block"}}"#);
        let jev = home.join(".anti-hall/jev.json");
        std::fs::write(&jev, r#"{"enabled":true,"x":"\ud800"}"#).unwrap();
        assert!(held(run()), "jev surrogate");
        for (name, body) in [
            ("jev 1e400", r#"{"enabled":true,"integrations":{"dispatchTier":"on"},"x":1e400}"#.to_string()),
            ("jev bigint", format!(r#"{{"enabled":true,"x":1{}}}"#, "0".repeat(400))),
            ("jev plain", r#"{"enabled":true}"#.to_string()),
        ] {
            std::fs::write(&jev, body).unwrap();
            assert!(!held(run()), "{name}: a jev.json that holds only an out-of-range number is answered (#569)");
        }
        crate::discard::harmless(std::fs::remove_file(&jev)); // keep: cleanup that raced; an absent file is the goal state
        // the host's settings file and the skip file are read by the same chain
        write(r#"{"guards":{"noBlockingQuestions":"block"}}"#);
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/settings.json"), r#"{"pluginConfigs":{"a":{"n":"\ud800"}}}"#).unwrap();
        assert!(held(run()), "~/.claude/settings.json");
        std::fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        std::fs::write(home.join(".anti-hall/skip.json"), r#"{"ask-guard":"\ud800"}"#).unwrap();
        assert!(held(run()), "skip.json");
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: cleanup that raced; an absent file is the goal state
    }

    /// Expected values computed with Node: `io.blockDecision(reason)` from `hooks/lib/guard-io.js`.
    #[test]
    fn the_json_block_matches_node_io_block_decision() {
        let cases = [
            ("plain reason", "{\"decision\":\"block\",\"reason\":\"plain reason\"}\n", "plain reason\n"),
            ("quote \" back \\ nl\nend", "{\"decision\":\"block\",\"reason\":\"quote \\\" back \\\\ nl\\nend\"}\n", "quote \" back \\ nl\nend\n"),
            (
                "tab\t ctl\u{1} uni é \u{1F600} \u{2028}",
                "{\"decision\":\"block\",\"reason\":\"tab\\t ctl\\u0001 uni é \u{1F600} \u{2028}\"}\n",
                "tab\t ctl\u{1} uni é \u{1F600} \u{2028}\n",
            ),
        ];
        for (reason, out, err) in cases {
            assert_eq!(Exact::json_block(reason), Exact { code: 2, out: out.into(), err: err.into() }, "{reason:?}");
        }
    }

    #[test]
    fn registry_names_are_unique_and_resolvable() {
        crate::init(); // `get` reads the CHECKS_HOST slot
        let names: Vec<&str> = registry().iter().map(|c| c.name()).collect();
        for n in &names {
            assert_eq!(names.iter().filter(|x| *x == n).count(), 1, "duplicate check {n}");
            assert!(get(n).is_some());
        }
        assert!(get("nope").is_none());
    }
}
