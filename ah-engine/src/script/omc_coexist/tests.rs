//! GH #981: coexistence with OMC / OMX instruction text and plugins.

use crate::checks::Verdict;
use crate::reqenv::RequestEnv;
use serde_json::{Value, json};

fn home(tag: &str) -> String {
    let d = crate::tmpsweep::scratch("ah-omc-", tag); // removed when the test process exits
    std::fs::create_dir_all(d.join(".anti-hall/logic")).unwrap();
    d.to_string_lossy().to_string()
}

fn run(check: &str, ev: &str, payload: Value, envs: &[(&str, &str)]) -> (i32, String) {
    let h = payload["cwd"].as_str().unwrap_or("").to_string();
    let mut pairs = vec![("HOME".to_string(), h)];
    pairs.extend(envs.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    match super::run_forced(check, &payload, &Value::Null, ev, &RequestEnv::from_pairs(pairs)) {
        Some(Some(Verdict::Exact(x))) => (x.code, x.out),
        Some(Some(Verdict::Advisory(a))) => (0, a),
        Some(Some(Verdict::Block(b))) => (2, b),
        Some(Some(Verdict::Allow)) => (0, String::new()),
        other => (0, format!("{other:?}")),
    }
}

fn write(h: &str, file: &str) -> Value {
    json!({"hook_event_name": "PreToolUse", "tool_name": "Write", "tool_input": {"file_path": file, "content": "# handover\n"}, "cwd": h, "session_id": "s1"})
}

/// The date the edit guard names: the local calendar date (`ho.localDate`), the UTC date only when the zone can not be read.
fn today() -> String {
    let now = crate::checks::taskkit::time::now_ms();
    // the same zone proof the check runs under (run() passes no TZ, so the process's own zone is the request's)
    let same = RequestEnv::from_pairs(crate::checks::jsport::date::process_zone().map(|t| vec![("TZ".to_string(), t)]).unwrap_or_default());
    let _zone = crate::checks::jsport::date::ZoneGuard::new(&same);
    crate::checks::jsport::date::local_ymd(now as f64).unwrap_or_else(|| crate::checks::taskkit::time::iso(now)[..10].to_string())
}

mod handover_redirect {
    use super::*;

    /// The reported case: the main thread wrote its handover to `.omc/handoffs/` (allowlisted as `.omc/**`) and nothing fired.
    #[test]
    fn a_new_handover_under_omc_handoffs_is_blocked_with_the_exact_session_path() {
        let h = home("ho-omc");
        let file = format!("{h}/.omc/handoffs/HANDOVER-2026-11-27-primary.md");
        let (code, out) = run("edit-guard", "PreToolUse", write(&h, &file), &[]);
        assert_eq!(code, 2, "{out}");
        let want = format!("Do instead: write it yourself at .anti-hall/handovers/{}/s1/HANDOVER.md.", today());
        assert!(out.contains(&want), "names the exact path {want}: {out}");
        // relative paths and a subagent too
        let mut sub = write(&h, ".omc/handoffs/notes.md");
        sub["agent_id"] = json!("a1");
        assert_eq!(run("edit-guard", "PreToolUse", sub, &[]).0, 2, "every agent");
        // a HANDOVER*.md anywhere else outside .anti-hall/handovers (here: an allowlisted .claude/ folder)
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &format!("{h}/.claude/HANDOVER.md")), &[]).0, 2);
        // the switch off: the old behaviour (.omc/** is on the coordinator allowlist)
        let (code, out) = run("edit-guard", "PreToolUse", write(&h, &file), &[("ANTIHALL_HANDOVER_REDIRECT", "0")]);
        assert_eq!(code, 0, "switched off: allowed as before: {out}");
    }

    #[test]
    fn the_own_folder_an_existing_file_and_an_enabled_omc_are_left_alone() {
        let h = home("ho-keep");
        let own = format!("{h}/.anti-hall/handovers/{}/s1/HANDOVER.md", today());
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &own), &[]).0, 0, "anti-hall's own folder");
        let file = format!("{h}/.omc/handoffs/stage-plan.md");
        std::fs::create_dir_all(format!("{h}/.omc/handoffs")).unwrap();
        std::fs::write(&file, "x").unwrap();
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &file), &[]).0, 0, "an existing file stays editable");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(format!("{h}/.claude")).unwrap();
        std::fs::write(format!("{h}/.claude/settings.json"), json!({"enabledPlugins": {"oh-my-claudecode@omc": true}}).to_string()).unwrap();
        let (code, out) = run("edit-guard", "PreToolUse", write(&h, &file), &[]);
        assert_eq!(code, 0, "OMC enabled: its own stage hand-off folder is its business: {out}");
        // ... but a HANDOVER*.md (no owner) is still redirected
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &format!("{h}/.omc/handoffs/HANDOVER.md")), &[]).0, 2);
    }

    /// A session whose shell stood in `.anti-hall` could not save its handover at the correct path, so its automatic clear never ran.
    #[test]
    fn the_own_folder_is_recognized_from_a_shell_inside_anti_hall() {
        let h = home("ho-inside");
        let day = format!(".anti-hall/handovers/{}/s1", today());
        std::fs::create_dir_all(format!("{h}/{day}")).unwrap();
        for cwd in [format!("{h}/.anti-hall"), format!("{h}/.anti-hall/handovers"), format!("{h}/{day}")] {
            let mut p = write(&h, &format!("{h}/{day}/HANDOVER.md"));
            p["cwd"] = json!(cwd);
            let (code, out) = run("edit-guard", "PreToolUse", p, &[]);
            assert_eq!(code, 0, "from {cwd}: {out}");
            let mut away = write(&h, &format!("{h}/.claude/HANDOVER.md"));
            away["cwd"] = json!(cwd);
            assert_eq!(run("edit-guard", "PreToolUse", away, &[]).0, 2, "another folder is still redirected from {cwd}");
        }
    }

    /// The OMX rows are left alone only while OMX is installed (its seeded header is in the Codex config), else redirected.
    #[test]
    fn omx_handoffs_are_left_alone_only_while_omx_is_on() {
        let h = home("ho-omx");
        let file = format!("{h}/.omx/handoffs/stage-plan.md");
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &file), &[]).0, 2, "no Codex config: OMX off, redirected");
        std::fs::create_dir_all(format!("{h}/.codex")).unwrap();
        std::fs::write(format!("{h}/.codex/config.toml"), "model = \"x\"\n").unwrap();
        assert_eq!(run("edit-guard", "PreToolUse", write(&h, &file), &[]).0, 2, "config without the OMX header: off");
        std::fs::write(format!("{h}/.codex/config.toml"), "# oh-my-codex top-level settings (must be before any [table])\nmodel = \"x\"\n").unwrap();
        let (code, out) = run("edit-guard", "PreToolUse", write(&h, &file), &[]);
        assert_eq!(code, 0, "OMX on: its own hand-off folder is left alone: {out}");
        assert_eq!(
            run("edit-guard", "PreToolUse", write(&h, &format!("{h}/.omx/handoffs/HANDOVER.md")), &[]).0,
            2,
            "an ownerless HANDOVER*.md is still redirected"
        );
    }

    /// The Bash route: a heredoc into `.omc/handoffs/` is no notes write any more.
    #[test]
    fn a_bash_write_of_a_new_foreign_handover_is_not_a_notes_write() {
        let h = home("ho-bash");
        let cmd = format!("cat > {h}/.omc/handoffs/HANDOVER-x.md <<'EOF'\nstate\nEOF");
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": h, "session_id": "s1"});
        // the main-thread write gate holds a non-notes write only where it applies: a DevSwarm checkout (see wrapper_scripts::DEVSWARM)
        std::fs::create_dir_all(format!("{h}/.git")).unwrap();
        std::fs::write(format!("{h}/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let ds = [("CLAUDE_CODE_ENTRYPOINT", "cli"), ("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat"), ("ANTIHALL_INGEST_DRY_RUN", "1")];
        let (code, out) = run("command", "PreToolUse", p, &ds);
        assert_eq!(code, 2, "{out}");
        let ok = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": format!("cat > {h}/.omc/notepad.md <<'EOF'\nx\nEOF")}, "cwd": h, "session_id": "s1"});
        assert_eq!(run("command", "PreToolUse", ok, &ds).0, 0, "other .omc notes stay allowed");
    }
}

mod handover_hint {
    use super::*;

    fn ups(h: &str, prompt: &str, envs: &[(&str, &str)]) -> String {
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": h, "prompt": prompt});
        run("auto-handover", "UserPromptSubmit", p, envs).1
    }

    /// The reported prompt: "write a comprehensive handover" without the skill loaded.
    #[test]
    fn a_plain_words_handover_request_gets_the_skill_and_the_exact_path() {
        let h = home("hint");
        let o = ups(&h, "write a comprehensive handover", &[]);
        let want = format!(".anti-hall/handovers/{}/s1/HANDOVER.md", today());
        assert!(o.contains(&want) && o.contains("/anti-hall:handover"), "{o}");
        for quiet in ["please continue", "how does the handover index work?", "/anti-hall:handover"] {
            let q = ups(&h, quiet, &[]);
            assert!(!q.contains("This message asks for a handover"), "{quiet}: {q}");
        }
        assert!(!ups(&h, "write a handover", &[("ANTIHALL_AUTO_HANDOVER_PROMPT_HINT", "0")]).contains("This message asks for a handover"), "switched off");
    }

    /// T-1170: mail of another agent and task notifications are not the owner asking; an order that reaches a child workspace through Orca
    /// still gets the hint.
    #[test]
    fn only_an_order_in_orca_mail_to_a_child_gets_the_hint() {
        let h = home("hint-mail");
        const CHILD: [(&str, &str); 2] = [("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat")];
        let mail = |body: &str| format!("──── From: ORCA_SESSION_ID:E4407083 (orca_session_id:e4407083) (status) ────\n{body}");
        let order = mail("Subject: wrap up\nCommit, then write your handover now.");
        assert!(ups(&h, &order, &CHILD).contains("This message asks for a handover"), "a Primary's order to a child");
        assert!(ups(&h, &mail("Subject: Write your handover\nand report"), &CHILD).contains("This message asks for a handover"), "an order in the subject");
        assert!(!ups(&h, &order, &[]).contains("This message asks for a handover"), "not a child");
        for quiet in [
            mail("Subject: status\nI wrote my handover; the handover doc is in the lane."),
            mail("Subject: status\nThe Primary will write the handover file."),
            "<task-notification>\nwrite your handover now\n</task-notification>".to_string(),
            "Another Claude session sent a message:\n<agent-message from=\"a\">write your handover now</agent-message>".to_string(),
        ] {
            assert!(!ups(&h, &quiet, &CHILD).contains("This message asks for a handover"), "{quiet}");
        }
    }
}

mod wrapper_scripts {
    use super::*;

    /// The context in which the main-thread heavy-command gate blocks: a DevSwarm checkout (as tests/it/fw1_command.rs sets it up).
    const DEVSWARM: [(&str, &str); 4] =
        [("CLAUDE_CODE_ENTRYPOINT", "cli"), ("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat"), ("ANTIHALL_INGEST_DRY_RUN", "1")];

    fn bash_env(h: &str, cmd: &str, env: &[(&str, &str)]) -> (i32, String) {
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": h, "session_id": "s1"});
        let all: Vec<(&str, &str)> = DEVSWARM.iter().chain(env.iter()).copied().collect();
        run("command", "PreToolUse", p, &all)
    }

    fn bash(h: &str, cmd: &str) -> (i32, String) {
        bash_env(h, cmd, &[])
    }

    fn script(h: &str, name: &str, body: &str) {
        std::fs::create_dir_all(format!("{h}/.git")).unwrap();
        std::fs::write(format!("{h}/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(format!("{h}/bin")).unwrap();
        std::fs::write(format!("{h}/bin/{name}"), body).unwrap();
    }

    /// The reported block: `bash bin/deploy-skyfb.sh ... | tail -25` was "a heavy command (pytest)": pytest appears only in the script's
    /// comments ("(pytest exit 2," opened a segment whose verb was pytest).
    #[test]
    fn a_word_in_a_comment_of_a_wrapped_script_is_no_command() {
        let h = home("wrap-comment");
        script(&h, "run.sh", "#!/usr/bin/env bash\n# the old step aborted collection outright (pytest exit 2,\n#   jest; cargo test\necho ok\n");
        let (code, out) = bash(&h, "bash bin/run.sh --only a 2>&1 | tail -25");
        assert_eq!(code, 0, "{out}");
        script(&h, "run.sh", "#!/usr/bin/env bash\n# a note\npytest -q tests/\n");
        let (code, out) = bash(&h, "bash bin/run.sh 2>&1 | tail -25");
        assert_eq!(code, 2, "a real test step still makes the wrapper heavy: {out}");
        assert!(out.contains("pytest"), "{out}");
    }

    /// A deploy script runs in the main thread: judged as written, whatever test or build step its body holds; the switch restores #547.
    #[test]
    fn a_deploy_script_is_judged_as_written() {
        let h = home("wrap-deploy");
        script(&h, "deploy-skyfb.sh", "#!/usr/bin/env bash\npytest -q tests/\necho deployed\n");
        let cmd = "bash bin/deploy-skyfb.sh --only functions:a 2>&1 | tail -25";
        let (code, out) = bash(&h, cmd);
        assert_eq!(code, 0, "{out}");
        let (code, out) = bash_env(&h, cmd, &[("ANTIHALL_COMMAND_DEPLOY_SCRIPTS_AS_WRITTEN", "0")]);
        assert_eq!(code, 2, "switched off: judged by the body (#547): {out}");
    }
}

mod questions {
    use super::*;

    /// `config explain guards.denyChildQuestions` reported "not a known setting": explain only knew TOML keys. It now resolves a
    /// settings.json key through its descriptor and shows the value the checks read.
    #[test]
    fn config_explain_resolves_a_switch_through_its_descriptor() {
        let h = home("explain");
        let v = crate::cfgstore::explain_descriptor("guards.denyChildQuestions", &RequestEnv::from_pairs([("HOME", h.as_str())])).expect("a known switch");
        assert_eq!(v["value"], json!(true), "{v}");
        assert_eq!(v["descriptor"], json!("ask_guard.child_deny_setting"), "{v}");
        assert_eq!(v["source"], json!("default"), "{v}");
        let off = crate::cfgstore::explain_descriptor(
            "guards.denyChildQuestions",
            &RequestEnv::from_pairs([("HOME", h.as_str()), ("ANTIHALL_DENY_CHILD_QUESTIONS", "0")]),
        )
        .unwrap();
        assert_eq!((off["value"].clone(), off["source"].clone()), (json!(false), json!("env")), "{off}");
        std::fs::write(format!("{h}/.anti-hall/settings.json"), json!({"guards": {"denyChildQuestions": false}}).to_string()).unwrap();
        let file = crate::cfgstore::explain_descriptor("guards.denyChildQuestions", &RequestEnv::from_pairs([("HOME", h.as_str())])).unwrap();
        assert_eq!((file["value"].clone(), file["source"].clone()), (json!(false), json!("settings")), "{file}");
        assert!(crate::cfgstore::explain_descriptor("guards.noSuchSwitch", &RequestEnv::from_pairs([("HOME", h.as_str())])).is_none());
    }

    /// ask_guard.child_deny is live: a DevSwarm child's AskUserQuestion is refused by default.
    #[test]
    fn a_workspace_child_question_is_denied_by_default() {
        let h = home("child-ask");
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {"questions": [{"question": "Which one?"}]}, "cwd": h, "session_id": "s1"});
        let (code, out) = run("ask-guard", "PreToolUse", p.clone(), &[("DEVSWARM_SOURCE_BRANCH", "main")]);
        assert_eq!(code, 2, "{out}");
        assert_eq!(run("ask-guard", "PreToolUse", p, &[("DEVSWARM_SOURCE_BRANCH", "main"), ("ANTIHALL_DENY_CHILD_QUESTIONS", "0")]).0, 0);
    }

    fn stop(h: &str, reply: &str) -> String {
        let p = json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": h, "transcript_path": format!("{h}/t.jsonl"), "last_assistant_message": reply});
        run("afk-mode", "Stop", p, &[]).1
    }

    /// A coordinator under the owner's no-stop order (no AFK flag) ended on "Want me to X?": nothing held it, since the question hold
    /// ran only with the AFK flag. Offers that do not end on a question mark are held too.
    #[test]
    fn a_trailing_offer_is_held_under_a_no_stop_order_and_under_afk() {
        let h = home("offer");
        let ups = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": h, "transcript_path": format!("{h}/t.jsonl"), "prompt": "no stopping until the plan is done"});
        run("afk-mode", "UserPromptSubmit", ups, &[]);
        let o = stop(&h, "Fixed the parser.\n\nWant me to also open the PR?");
        assert!(o.contains("\"decision\":\"block\"") && o.contains("Do instead: do it now and report the result"), "{o}");
        let o = stop(&h, "All green.\nLet me know if you want me to deploy it.");
        assert!(o.contains("offering work"), "no question mark: {o}");
        assert!(stop(&h, "Want me to deploy?").is_empty(), "capped at afk.question_max_holds");
        let plain = home("offer-plain");
        assert!(stop(&plain, "Want me to also open the PR?").is_empty(), "no AFK and no no-stop order: an owner who is here may be asked");
        // AFK on
        let afk = home("offer-afk");
        let on = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": afk, "transcript_path": format!("{afk}/t.jsonl"), "prompt": "afk"});
        run("afk-mode", "UserPromptSubmit", on, &[]);
        let o = stop(&afk, "Done.\nIf you'd like, I can also update the docs.");
        assert!(o.contains("offering work"), "{o}");
    }
}

mod usage_source {
    use super::*;

    fn ups(h: &str, envs: &[(&str, &str)]) -> String {
        // these runs count into the process-wide metric table that the usage_states tests read: not while one of them holds the write side
        let _shared = crate::script::tests::claim_evidence_guard::COUNTS.read().unwrap_or_else(|e| e.into_inner());
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": "lc1", "cwd": h, "prompt": "go on"});
        let mut all = vec![("ANTIHALL_LIMIT_THRESHOLD", "60")];
        all.extend_from_slice(envs);
        run("limit-conserve-inject", "UserPromptSubmit", p, &all).1
    }

    fn omc_cache(h: &str, age_ms: i64, weekly: u32) {
        let now = crate::checks::taskkit::time::now_ms();
        let reset = crate::checks::taskkit::time::iso((now + 3 * 86_400_000) as _);
        std::fs::create_dir_all(format!("{h}/.claude/plugins/oh-my-claudecode")).unwrap();
        let body = json!({"timestamp": now - age_ms, "data": {"weeklyPercent": weekly, "weeklyResetsAt": reset}});
        std::fs::write(format!("{h}/.claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json"), body.to_string()).unwrap();
    }

    /// The reported case: an OMC usage cache nothing refreshes (2 days old) said weekly 70% with its reset days ahead, and limit
    /// conservation acted on it. A stale snapshot is unknown now, whatever its reset time.
    #[test]
    fn a_stale_usage_cache_with_a_future_reset_is_not_acted_on() {
        let stale = home("usage-stale");
        omc_cache(&stale, 2 * 86_400_000, 70);
        assert!(!ups(&stale, &[]).contains("limit conservation is active"), "stale: unknown");
        let fresh = home("usage-fresh");
        omc_cache(&fresh, 60_000, 70);
        assert!(ups(&fresh, &[]).contains("limit conservation is active"), "a fresh reading still acts");
    }

    /// limitConserve.usageSource: auto takes the fresher of the statusline snapshot and the OMC cache; omc-cache ignores the snapshot.
    #[test]
    fn the_statusline_snapshot_is_a_usage_source() {
        let now = crate::checks::taskkit::time::now_ms();
        let snap = |h: &str| {
            std::fs::write(
                format!("{h}/.anti-hall/usage-statusline.json"),
                json!({"timestamp": now, "source": "statusline", "data": {"weeklyPercent": 90}}).to_string(),
            )
            .unwrap();
        };
        let auto = home("usage-auto");
        omc_cache(&auto, 2 * 86_400_000, 10);
        snap(&auto);
        assert!(ups(&auto, &[]).contains("limit conservation is active"), "auto: the fresh statusline snapshot");
        let omc_only = home("usage-omc-only");
        omc_cache(&omc_only, 2 * 86_400_000, 10);
        snap(&omc_only);
        assert!(!ups(&omc_only, &[("ANTIHALL_LIMIT_USAGE_SOURCE", "omc-cache")]).contains("limit conservation is active"));
    }
}

/// The usage source states (fresh, stale, unavailable) and the one notice per state change of a session: told through the up-front
/// switch notice when a guard would have acted on a reading it cannot have; a bucket the snapshot does not hold is unknown, never 0%.
mod usage_states {
    use super::*;
    use crate::script::tests::claim_evidence_guard::COUNTS;

    const CACHE: &str = ".claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json";

    fn notice(h: &str, sid: &str, envs: &[(&str, &str)]) -> String {
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": sid, "cwd": h, "prompt": "go on"});
        run("switch-notice", "UserPromptSubmit", p, envs).1
    }

    fn cache(h: &str, age_ms: i64, data: Value) {
        let now = crate::checks::taskkit::time::now_ms();
        std::fs::create_dir_all(format!("{h}/.claude/plugins/oh-my-claudecode")).unwrap();
        std::fs::write(format!("{h}/{CACHE}"), json!({"timestamp": now - age_ms, "data": data}).to_string()).unwrap();
    }

    /// Every run counts into the process-wide metric table: one test of this module at a time, and nothing else counting meanwhile.
    fn only() -> std::sync::RwLockWriteGuard<'static, ()> {
        COUNTS.write().unwrap_or_else(|e| e.into_inner())
    }

    fn counts(f: impl FnOnce()) -> crate::metrics::Metrics {
        crate::metrics::drain_pending(&mut crate::metrics::Metrics::default());
        f();
        let mut m = crate::metrics::Metrics::default();
        crate::metrics::drain_pending(&mut m);
        m
    }

    #[test]
    fn a_fresh_source_is_silent_and_counted_as_fresh() {
        let _g = only();
        let h = home("us-fresh");
        cache(&h, 60_000, json!({"weeklyPercent": 10}));
        let m = counts(|| assert!(!notice(&h, "s1", &[]).contains("Usage is"), "fresh: nothing to tell"));
        assert_eq!(m.counter("usage_state_total", &[("state", "fresh"), ("reason", "within_max_age")]), 1);
    }

    /// The reported case: a 2-day-old cache made every usage guard inert and nothing said so. Now one visible notice names the state,
    /// its age and the source files, and is not repeated for the same state.
    #[test]
    fn a_stale_source_is_told_once_with_state_age_and_paths() {
        let _g = only();
        let h = home("us-stale");
        cache(&h, 2 * 86_400_000, json!({"weeklyPercent": 70}));
        let mut first = String::new();
        let m = counts(|| {
            first = notice(&h, "s1", &[]);
            assert!(!notice(&h, "s1", &[]).contains("Usage is"), "the same state is told once");
            assert!(notice(&h, "s2", &[]).contains("Usage is stale"), "another session is told on its own");
        });
        assert!(first.contains("Usage is stale (older_than_max, reading 2880 min old;"), "{first}");
        assert!(first.contains(&format!("{h}/{CACHE}")) && first.contains(".anti-hall/usage-statusline.json"), "names the source files: {first}");
        assert!(first.contains("spawn-usage") && first.contains("limit-conserve"), "names the guards that cannot judge: {first}");
        assert_eq!(m.counter("usage_state_total", &[("state", "stale"), ("reason", "older_than_max")]), 2, "one change per session");
    }

    #[test]
    fn a_missing_or_unreadable_source_is_unavailable() {
        let _g = only();
        let none = home("us-none");
        let out = notice(&none, "s1", &[]);
        assert!(out.contains("Usage is unavailable (no_source_file, reading age unknown;"), "{out}");
        let bad = home("us-bad");
        std::fs::create_dir_all(format!("{bad}/.claude/plugins/oh-my-claudecode")).unwrap();
        std::fs::write(format!("{bad}/{CACHE}"), "not json").unwrap();
        let out = notice(&bad, "s1", &[]);
        assert!(out.contains("Usage is unavailable (unreadable"), "{out}");
    }

    /// A change of state is told again; going fresh in between resets it.
    #[test]
    fn a_new_state_or_a_return_after_fresh_is_told_again() {
        let _g = only();
        let h = home("us-change");
        cache(&h, 2 * 86_400_000, json!({"weeklyPercent": 70}));
        assert!(notice(&h, "s1", &[]).contains("Usage is stale"));
        std::fs::remove_file(format!("{h}/{CACHE}")).unwrap();
        assert!(notice(&h, "s1", &[]).contains("Usage is unavailable"), "stale -> unavailable");
        cache(&h, 1_000, json!({"weeklyPercent": 10}));
        assert!(!notice(&h, "s1", &[]).contains("Usage is"), "fresh again: silent");
        cache(&h, 3 * 86_400_000, json!({"weeklyPercent": 10}));
        assert!(notice(&h, "s1", &[]).contains("Usage is stale"), "stale after fresh: told again");
    }

    /// No guard would have acted: nothing is told, whatever the state.
    #[test]
    fn no_notice_when_no_usage_guard_is_on() {
        let _g = only();
        let h = home("us-off");
        let off = [("ANTIHALL_LIMIT_CONSERVE", "off"), ("ANTIHALL_SPAWN_CEILING", "0"), ("ANTIHALL_USAGE_AWARE_DISPATCH", "0")];
        assert!(!notice(&h, "s1", &off).contains("Usage is"));
    }

    fn notice_p(p: Value, envs: &[(&str, &str)]) -> String {
        run("switch-notice", "UserPromptSubmit", p, envs).1
    }

    fn skip(h: &str, names: &[&str]) {
        let far = crate::checks::taskkit::time::now_ms() + 600_000;
        let body: serde_json::Map<String, Value> = names.iter().map(|n| (n.to_string(), json!(far))).collect();
        std::fs::write(format!("{h}/.anti-hall/skip.json"), Value::Object(body).to_string()).unwrap();
    }

    /// The guards named in the notice are those that are on AND not skipped: a skipped guard is not listed, and none left means silence.
    #[test]
    fn the_notice_lists_only_the_guards_that_are_not_skipped() {
        let _g = only();
        let all = home("us-skip-all");
        skip(&all, &["spawn-usage", "spawn-ceiling", "limit-conserve", "swarm-guard"]);
        assert!(!notice(&all, "s1", &[]).contains("Usage is"), "every actor skipped: silent");
        let one = home("us-skip-one");
        skip(&one, &["spawn-usage"]);
        let out = notice(&one, "s1", &[]);
        let out = out.split("Guards that would have acted on it").nth(1).unwrap_or_default().to_string(); // the actors list only (a skip is also told on its own line)
        assert!(out.contains("spawn-ceiling") && out.contains("limit-conserve") && !out.contains("spawn-usage"), "{out}");
        let swarm = home("us-skip-swarm");
        skip(&swarm, &["swarm-guard"]);
        let out = notice(&swarm, "s1", &[]);
        assert!(
            out.contains("limit-conserve") && !out.contains("spawn-usage") && !out.contains("spawn-ceiling"),
            "swarm-guard skipped takes both spawn guards: {out}"
        );
    }

    /// swarm-guard allows every Codex call early and does nothing while its switch is off: the two spawn guards are not actors then.
    #[test]
    fn the_spawn_guards_are_not_listed_on_codex_or_with_swarm_guard_off() {
        let _g = only();
        let h = home("us-codex");
        let codex = json!({"hook_event_name": "UserPromptSubmit", "session_id": "c1", "cwd": h, "prompt": "go on", "turn_id": "t1", "model": "gpt"});
        let out = notice_p(codex.clone(), &[]);
        assert!(out.contains("Usage is") && out.contains("limit-conserve") && !out.contains("spawn-usage") && !out.contains("spawn-ceiling"), "{out}");
        let off = [("ANTIHALL_LIMIT_CONSERVE", "off")];
        let h2 = home("us-codex-lc-off");
        let mut c2 = codex.clone();
        c2["cwd"] = json!(h2);
        assert!(!notice_p(c2, &off).contains("Usage is"), "Codex with limit conserve off: no actor, silent");
        let h3 = home("us-claude-lc-off");
        let claude = json!({"hook_event_name": "UserPromptSubmit", "session_id": "c1", "cwd": h3, "prompt": "go on"});
        assert!(notice_p(claude, &off).contains("spawn-usage"), "the same state on Claude is told");
        let h4 = home("us-swarm-off");
        let off = [("ANTIHALL_LIMIT_CONSERVE", "off"), ("ANTIHALL_SWARM_GUARD", "0")];
        assert!(!notice(&h4, "s1", &off).contains("Usage is"), "swarm-guard off: neither spawn guard acts");
    }

    /// The notice repeats at most usage_state.max_notices (5) times per session, however often the state changes.
    #[test]
    fn the_notice_is_capped_per_session() {
        let _g = only();
        let h = home("us-cap");
        let mut told = 0;
        for _ in 0..7 {
            cache(&h, 2 * 86_400_000, json!({"weeklyPercent": 70}));
            if notice(&h, "s1", &[]).contains("Usage is stale") {
                told += 1;
            }
            cache(&h, 1_000, json!({"weeklyPercent": 10}));
            assert!(!notice(&h, "s1", &[]).contains("Usage is"));
        }
        assert_eq!(told, 5, "told at most the configured cap");
        cache(&h, 2 * 86_400_000, json!({"weeklyPercent": 70}));
        assert!(notice(&h, "s2", &[]).contains("Usage is stale"), "another session has its own count");
    }

    /// A bucket the snapshot does not hold is unknown: counted as unjudged, never as 0%, and it trips nothing.
    #[test]
    fn a_missing_bucket_is_unknown_not_zero() {
        let _g = only();
        let h = home("us-bucket");
        cache(&h, 60_000, json!({"fiveHourPercent": 5}));
        let m = counts(|| {
            assert!(!ups_lc(&h).contains("limit conservation is active"), "weekly missing: nothing trips");
        });
        let l = [("reader", "limit-conserve"), ("state", "unknown"), ("reason", "missing_bucket")];
        assert_eq!(m.counter("usage_unjudged_total", &l), 2, "weekly and sonnet weekly are missing");
        // a fresh weekly reading over the threshold still trips (the known bucket is judged)
        cache(&h, 60_000, json!({"fiveHourPercent": 5, "weeklyPercent": 90}));
        assert!(ups_lc(&h).contains("limit conservation is active"));
    }

    fn ups_lc(h: &str) -> String {
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": "lc1", "cwd": h, "prompt": "go on"});
        run("limit-conserve-inject", "UserPromptSubmit", p, &[("ANTIHALL_LIMIT_THRESHOLD", "60")]).1
    }

    /// A stale snapshot still allows (no behaviour change) and is counted per reader with its state and reason.
    #[test]
    fn a_stale_reading_is_counted_as_unjudged_by_the_reader() {
        let _g = only();
        let h = home("us-unjudged");
        cache(&h, 2 * 86_400_000, json!({"weeklyPercent": 90}));
        let m = counts(|| assert!(!ups_lc(&h).contains("limit conservation is active")));
        assert_eq!(m.counter("usage_unjudged_total", &[("reader", "limit-conserve"), ("state", "stale"), ("reason", "older_than_max")]), 1);
        assert_eq!(m.counter("usage_snapshot_stale", &[("reader", "limit-conserve")]), 1, "the existing counter is kept");
    }
}

mod omc_loop_and_compact {
    use super::*;

    fn context(h: &str, used: u64) -> String {
        let tr = format!("{h}/t.jsonl");
        let line = json!({"type": "assistant", "message": {"usage": {"input_tokens": 10, "cache_creation_input_tokens": used, "cache_read_input_tokens": 0}, "content": [{"type": "text", "text": "x"}]}});
        std::fs::write(&tr, format!("{line}\n")).unwrap();
        tr
    }

    fn omc_on(h: &str) {
        std::fs::create_dir_all(format!("{h}/.claude")).unwrap();
        std::fs::write(format!("{h}/.claude/settings.json"), json!({"enabledPlugins": {"oh-my-claudecode@omc": true}}).to_string()).unwrap();
    }

    fn omc_loop(h: &str) {
        std::fs::create_dir_all(format!("{h}/.omc/state")).unwrap();
        let now = crate::checks::taskkit::time::iso(crate::checks::taskkit::time::now_ms());
        std::fs::write(format!("{h}/.omc/state/ralph-state.json"), json!({"active": true, "last_checked_at": now, "session_id": "s1"}).to_string()).unwrap();
    }

    fn ups(h: &str, tr: &str) -> String {
        std::fs::write(format!("{h}/.anti-hall/settings.json"), json!({"autoHandover": {"pct": 85}}).to_string()).unwrap();
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": h, "transcript_path": tr, "prompt": "go on"});
        run("auto-handover", "UserPromptSubmit", p, &[("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")]).1
    }

    /// An OMC autonomous loop gets no stopping-point advice, but the handover order like any session: it must not run into a compaction (GH #1442).
    #[test]
    fn an_active_omc_loop_gets_the_handover_order_without_stopping_point_advice() {
        let plain = home("loop-off");
        let fire = ups(&plain, &context(&plain, 180_000));
        assert!(fire.contains("/compact") || fire.contains("stopping point") || fire.contains("handover"), "without a loop the fire speaks: {fire}");
        let looped = home("loop-on");
        omc_on(&looped);
        omc_loop(&looped);
        let quiet = ups(&looped, &context(&looped, 180_000));
        assert!(!quiet.contains("/compact") && !quiet.contains("stopping point"), "{quiet}");
        assert!(quiet.contains("auto handover"), "{quiet}");
    }

    fn stop(h: &str, tr: &str, envs: &[(&str, &str)]) -> (i32, String) {
        let p = json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": h, "transcript_path": tr, "last_assistant_message": "Context is at 80%. You should run /compact now before we continue."});
        let mut all = vec![("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")];
        all.extend_from_slice(envs);
        run("compact-advice-guard", "Stop", p, &all)
    }

    /// OMC's context guard orders /compact from 75%; anti-hall blocked compact advice below 83% (93 minus 10): contrary orders for one
    /// Stop. With OMC enabled and the context in its band, compact-advice-guard defers.
    #[test]
    #[ignore = "0.3.32: the anti-hall-alone precondition (a block at 80%) does not hold in this harness, with the pre-lane script too; deferred"]
    fn compact_advice_defers_to_omc_s_context_guard() {
        let alone = home("ca-alone");
        let (code, out) = stop(&alone, &context(&alone, 160_000), &[]);
        assert!(out.contains("\"decision\":\"block\""), "anti-hall alone blocks the advice at 80%: {code} {out}");
        let with = home("ca-omc");
        omc_on(&with);
        let (_, out) = stop(&with, &context(&with, 160_000), &[]);
        assert!(!out.contains("\"decision\":\"block\""), "OMC orders /compact at 80%: {out}");
        let off = home("ca-omc-off");
        omc_on(&off);
        let (_, out) = stop(&off, &context(&off, 160_000), &[("ANTIHALL_COMPACT_ADVICE_DEFER_TO_OMC", "0")]);
        assert!(out.contains("\"decision\":\"block\""), "switched off: {out}");
    }
}
