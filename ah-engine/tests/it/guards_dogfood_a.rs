//! Dogfood fixes #420 / #421 / #417: tasklist-guard counts only the session's own work and names it, carries the progress file across
//! midnight, and command-guard names the heavy segment of a chain. Each fix has an off switch and a counter.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

use ah_engine::checks::Verdict;
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

// The counters are process-global and the state directory comes from the process environment, so the tests run one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
static REAL_HOME: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();

thread_local! {
    static HELD: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> = const { std::cell::RefCell::new(None) };
}

fn home(tag: &str) -> PathBuf {
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        if h.is_none() {
            *h = Some(SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
        }
    });
    REAL_HOME.get_or_init(|| std::env::var_os("HOME"));
    // NOT std::env::temp_dir(): writes under the request's tmp root (/tmp when TMPDIR is unset, as on Linux CI) are scratch by design
    // and never count as the session's work, so a project there could not show own edits blocking Stop.
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ah-dfa-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall/logic")).unwrap();
    let d = std::fs::canonicalize(&d).unwrap();
    // the scratch state directory is applied BEFORE anything resolves a state path, so no counter, journal or cache reaches the real home
    // SAFETY: the tests are serialized by SERIAL, so no other thread reads the environment while it changes.
    unsafe {
        std::env::set_var("AH_ENGINE_DIR", d.join("state"));
        std::env::set_var("AH_ENGINE_PLUGIN_ROOT", concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/anti-hall"));
    }
    ah_engine::init();
    ah_engine::defaults::init().expect("defaults load");
    let state = ah_engine::paths::dir();
    assert_eq!(state, d.join("state"), "the state directory is the scratch one");
    if let Some(Some(real)) = REAL_HOME.get() {
        // the real state dirs only (default and live); a scratch checkout under `~/.anti-hall/work/scratch/**` is not state (#532)
        for real_state in [".anti-hall/ah-engine", ".anti-hall/ah-engine-live"] {
            assert!(!state.starts_with(Path::new(real).join(real_state)), "the real home's state tree must stay untouched: {state:?}");
        }
    }
    std::fs::create_dir_all(&state).unwrap(); // the counter journal is only written when the state directory exists
    d
}

fn advisory(metric: &str, kind: &str) -> u64 {
    ah_engine::obs::counters::snapshot()["advisory"][kind][metric].as_u64().unwrap_or(0)
}

fn text_of(v: Option<Option<Verdict>>) -> (String, bool) {
    match v {
        Some(Some(Verdict::Exact(x))) => (format!("{}{}", x.out, x.err), x.code == 2 || x.out.contains("\"block\"")),
        Some(Some(Verdict::Block(s))) => (s, true),
        _ => (String::new(), false),
    }
}

// ---- tasklist-guard --------------------------------------------------------------------------------------------------------

fn bash_use(i: usize, cmd: &str) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"2026-10-29T10:00:{:02}.000Z","message":{{"role":"assistant","content":[{{"type":"tool_use","id":"b{i}","name":"Bash","input":{{"command":{}}}}}]}}}}"#,
        i % 60,
        Value::String(cmd.into())
    )
}

fn edit_use(i: usize, path: &str) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"2026-10-29T10:00:{:02}.000Z","message":{{"role":"assistant","content":[{{"type":"tool_use","id":"e{i}","name":"Edit","input":{{"file_path":{}}}}}]}}}}"#,
        i % 60,
        Value::String(path.into())
    )
}

fn stop(h: &Path, proj: &Path, lines: &[String], extra: &[(&str, &str)]) -> Option<Option<Verdict>> {
    let tp = h.join("t.jsonl");
    let mut body = String::from(r#"{"type":"user","timestamp":"2026-10-29T09:59:00.000Z","message":{"role":"user","content":"integrate the workers"}}"#);
    body.push('\n');
    body.push_str(&lines.join("\n"));
    body.push('\n');
    std::fs::write(&tp, body).unwrap();
    let mut pairs = vec![("HOME", h.to_string_lossy().into_owned())];
    pairs.extend(extra.iter().map(|(k, v)| (*k, v.to_string())));
    let env = RequestEnv::from_pairs(pairs);
    let payload = json!({"cwd": proj, "hook_event_name": "Stop", "session_id": "sess1", "transcript_path": tp});
    ah_engine::script::run_forced("tasklist-guard", &payload, &json!({}), "Stop", &env)
}

fn project(h: &Path) -> PathBuf {
    let p = h.join("proj");
    std::fs::create_dir_all(p.join(".git/refs/heads")).unwrap();
    std::fs::write(p.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    p
}

fn integration() -> Vec<String> {
    ["git merge fix/a", "git cherry-pick abc123", "git checkout dev", "git merge --no-ff fix/b"].iter().enumerate().map(|(i, c)| bash_use(i, c)).collect()
}

#[test]
fn worker_commits_integrated_by_the_session_do_not_block_stop_and_are_counted() {
    let h = home("tl-int");
    let proj = project(&h);
    let before = advisory("tasklist_integration_skipped", "suppressed");
    // the command-counting mode (guards.tasklistCountFiles off, the count before GH #794)
    let legacy = ("ANTIHALL_TASKLIST_COUNT_FILES", "0");
    let (out, blocked) = text_of(stop(&h, &proj, &integration(), &[legacy]));
    assert!(!blocked, "integration-only commands must not block: {out}");
    assert_eq!(advisory("tasklist_integration_skipped", "suppressed"), before + 1);
    // the off switch restores the old count: the same integration commands block again
    let (out, blocked) = text_of(stop(&h, &proj, &integration(), &[legacy, ("ANTIHALL_TASKLIST_INTEGRATION_SKIP", "0")]));
    assert!(blocked, "with the switch off the integration commands count again: {out}");
    // the shipped count names files: git integration names none, so it never counts, whatever the switch says
    let (out, blocked) = text_of(stop(&h, &proj, &integration(), &[("ANTIHALL_TASKLIST_INTEGRATION_SKIP", "0")]));
    assert!(!blocked, "commands that name no file count nothing: {out}");
}

#[test]
fn own_edits_still_block_stop_and_the_message_names_what_was_counted() {
    let h = home("tl-own");
    let proj = project(&h);
    let mut lines = integration();
    for (i, f) in ["src/a.rs", "src/b.rs", "src/c.rs"].iter().enumerate() {
        lines.push(edit_use(10 + i, &format!("{}/{f}", proj.display())));
    }
    let (out, blocked) = text_of(stop(&h, &proj, &lines, &[]));
    assert!(blocked, "own edits must block: {out}");
    assert!(out.contains("a.rs") && out.contains("c.rs"), "the counted files are named: {out}");
    assert!(!out.contains("git merge"), "integration commands are not counted: {out}");
}

#[test]
fn a_session_that_crossed_midnight_keeps_its_earlier_progress_file() {
    let h = home("tl-mid");
    let proj = project(&h);
    let old = proj.join(".anti-hall/progress/2026-10-28");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("sess1.md"), "# progress\n").unwrap();
    let before = advisory("tasklist_progress_carried", "suppressed");
    let lines: Vec<String> = (0..4).map(|i| edit_use(i, &format!("{}/src/f{i}.rs", proj.display()))).collect();
    let (out, _) = text_of(stop(&h, &proj, &lines, &[]));
    assert_eq!(advisory("tasklist_progress_carried", "suppressed"), before + 1, "the carry is counted");
    assert!(!out.contains("progress/2026-10-29/sess1.md"), "no new-date path is demanded: {out}");
}

// ---- command-guard ---------------------------------------------------------------------------------------------------------

fn command(h: &Path, cmd: &str) -> (String, bool) {
    command_with(h, cmd, &[])
}

fn command_with(h: &Path, cmd: &str, extra: &[(&str, &str)]) -> (String, bool) {
    command_in(h, cmd, extra, "s")
}

fn command_in(h: &Path, cmd: &str, extra: &[(&str, &str)], session: &str) -> (String, bool) {
    let proj = project(h);
    std::fs::create_dir_all(proj.join("src")).unwrap();
    let mut pairs: Vec<(String, String)> = [
        ("HOME", h.to_string_lossy().as_ref()),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("DEVSWARM_REPO_ID", "r1"),
        ("DEVSWARM_SOURCE_BRANCH", "feat"),
        ("ANTIHALL_INGEST_DRY_RUN", "1"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let env = RequestEnv::from_pairs(pairs);
    let p = json!({"tool_name": "Bash", "session_id": session, "cwd": proj, "hook_event_name": "PreToolUse", "tool_input": {"command": cmd}});
    text_of(ah_engine::script::run_forced("command", &p, &json!({}), "PreToolUse", &env))
}

#[test]
fn a_chain_with_one_heavy_part_names_it_and_still_blocks() {
    let h = home("cg-chain");
    let before = advisory("command_heavy_segment_named", "flagged");
    let cmd = "git log --oneline -3 && cat VERSION && git status && for t in a b; do node tests/x.test.js; done";
    let (out, blocked) = command(&h, cmd);
    assert!(blocked, "the heavy part still blocks the chain: {out}");
    assert!(out.contains("Heavy: node tests/x.test.js"), "names the heavy segment: {out}");
    assert!(out.contains("are fine alone"), "says the rest is fine: {out}");
    // the visible text is capped (250 units): the note outranks the owner-run hint (#800), which stays in the saved details the visible link
    // names; a real session id (a UUID, 32 characters kept in the details path) leaves the least room
    let (out, blocked) = command_in(&h, cmd, &[], "0b1c2d3e-4f50-6172-8394-a5b6c7d8e9f0");
    assert!(blocked, "{out}");
    assert!(out.contains("Heavy: node tests/x.test.js") && out.contains("are fine alone"), "the note stays visible: {out}");
    assert!(out.contains("(details: "), "the details link stays: {out}");
    let details = std::fs::read_to_string(h.join(".anti-hall/block-details/command-guard-0b1c2d3e-4f50-6172-8394-a5b6c7d8.md")).expect("details saved");
    assert!(details.contains("ask the owner to run it themselves"), "the owner-run hint is kept in the details: {details}");
    assert_eq!(advisory("command_heavy_segment_named", "flagged"), before + 2);
}

#[test]
fn a_single_heavy_command_gets_no_segment_note() {
    let h = home("cg-single");
    let (out, blocked) = command(&h, "npm test");
    assert!(blocked, "{out}");
    assert!(!out.contains("Heavy: "), "{out}");
}

#[test]
fn the_segment_note_has_an_off_switch_and_the_block_stays() {
    let h = home("cg-off");
    let (out, blocked) = command_with(&h, "git status && npm test", &[("ANTIHALL_COMMAND_NAME_SEGMENT", "0")]);
    assert!(blocked && !out.contains("Heavy: "), "{out}");
}

// The command-counting mode (guards.tasklistCountFiles off, pinned below): commands that restore or resolve real file content are work;
// pure integration is not. The shipped file count is tested in `git_commands_count_only_the_files_they_name`.
#[test]
fn restoring_or_resolving_file_content_is_counted_in_the_command_counting_mode() {
    let rows = [
        "git checkout HEAD -- src/a.js",
        "git checkout HEAD -- src/a.js ",
        "git checkout  HEAD -- src/a.js",
        "git checkout --ours -- src/a.js",
        "git merge --continue",
        "git checkout src/a.js",
        "git cherry-pick --continue",
    ];
    for row in rows {
        let h = home("tl-row");
        let proj = project(&h);
        let lines: Vec<String> = (0..3).map(|i| bash_use(i, row)).collect();
        let (out, blocked) = text_of(stop(&h, &proj, &lines, &[("ANTIHALL_TASKLIST_COUNT_FILES", "0")]));
        assert!(blocked, "must count: {row}: {out}");
    }
    for row in ["git checkout dev", "git switch -c fix/x", "git merge fix/a", "git merge --no-ff fix/b", "git cherry-pick abc123", "git checkout release/1.2"] {
        let h = home("tl-row");
        let proj = project(&h);
        let lines: Vec<String> = (0..3).map(|i| bash_use(i, row)).collect();
        let (out, blocked) = text_of(stop(&h, &proj, &lines, &[("ANTIHALL_TASKLIST_COUNT_FILES", "0")]));
        assert!(!blocked, "must not count: {row}: {out}");
    }
}

// GH #794, the shipped count: a git command that restores or removes files BY NAME writes those files (three distinct ones are work); one
// that changes files without naming them (merge --continue, stash, reset --hard, apply: workdetect.git_unknown_subcommands) counts as one
// unknown file each time it runs (fail toward stale); one that changes none (commit, a checkout of a branch, a soft reset, stash list) counts nothing.
#[test]
fn git_commands_count_only_the_files_they_name() {
    for (row, blocks) in [
        ("git checkout HEAD -- src/f{i}.js", true),
        ("git checkout --ours -- src/f{i}.js", true),
        ("git restore src/f{i}.js", true),
        ("git rm src/f{i}.js", true),
        ("git checkout src/f{i}.js", true), // an existing file: restored
        ("git checkout dev{i}", false),     // not a file: a branch
        ("git commit -q -m x{i}", false),
        ("git merge --continue", true), // resolves file content it does not name: an unknown file per run
        ("git stash", true),
        ("git stash pop", true),
        ("git reset --hard HEAD~{i}", true),
        ("git apply fix{i}.diff", true),
        ("git stash list", false),
        ("git reset --soft HEAD~{i}", false),
    ] {
        let h = home("tl-git");
        let proj = project(&h);
        std::fs::create_dir_all(proj.join("src")).unwrap();
        for i in 0..3 {
            std::fs::write(proj.join(format!("src/f{i}.js")), "x").unwrap();
        }
        let lines: Vec<String> = (0..3).map(|i| bash_use(i, &row.replace("{i}", &i.to_string()))).collect();
        let (out, blocked) = text_of(stop(&h, &proj, &lines, &[]));
        assert_eq!(blocked, blocks, "{row}: {out}");
    }
}

#[test]
fn workdetect_wrapper_candidates_count_writes_and_hold_unknown_directories() {
    for (row, blocks) in [
        ("sudo '-u' bob rm src/f{i}.js", true),
        ("env \"-u\" X rm src/f{i}.js", true),
        ("command -p nice -n 3 rm src/f{i}.js", true),
        ("sudo --mystery rm src/f{i}.js", true),
        ("sudo --x --y --z --q echo f{i}", true),
        ("xargs -i sed -i s/a/b/ {}", true),
        ("xargs -n 1 sed -i s/a/b/", true),
        ("xargs --mystery sed -i s/a/b/", true),
        ("parallel -j 2 sed -i s/a/b/", true),
        ("xargs --x --y --z --q echo f{i}", true),
        ("sudo --mystery cd nested; touch src/f{i}.js", true),
        ("sudo -u bob cat src/f{i}.js", false),
        ("xargs -n 1 sed -n 1p", false),
    ] {
        let h = home("tl-wrapper-candidates");
        let proj = project(&h);
        let lines: Vec<String> = (0..3).map(|i| bash_use(i, &row.replace("{i}", &i.to_string()))).collect();
        let (out, blocked) = text_of(stop(&h, &proj, &lines, &[]));
        assert_eq!(blocked, blocks, "{row}: {out}");
    }
}

// A quoted or escaped redirection character is a wrapper operand. Preserve its raw spelling when an
// indirect runner or nested wrapper is read, while actual redirects still name their output files.
#[test]
fn workdetect_wrapper_operands_keep_quoted_redirection_characters() {
    for (row, blocks) in [
        ("xargs -I '>' rm src/f{i}.js", true),
        ("xargs -I \\> rm src/f{i}.js", true),
        ("xargs -I '<' touch src/f{i}.js", true),
        ("xargs -I '2>&1' rm src/f{i}.js", true),
        ("parallel -a '>' rm src/f{i}.js", true),
        ("parallel --arg-file '>' rm src/f{i}.js", true),
        ("A=1 > /dev/null xargs -I '>' rm src/f{i}.js", true),
        ("A=1 2>&1 sudo -u '>' rm src/f{i}.js", true),
        ("xargs -I '>' xargs -I '<' rm src/f{i}.js", true),
        ("find . -exec xargs -I '>' rm src/f{i}.js \\;", true),
        ("xargs -I '{}' cat src/in.js > src/f{i}.js", true),
        ("xargs -I '>' cat src/f{i}.js", false),
        ("parallel -a '>' cat src/f{i}.js", false),
        ("A=1 > /dev/null sudo -u '>' cat src/f{i}.js", false),
        ("xargs -I '{}' cat src/f{i}.js > /dev/null", false),
    ] {
        let h = home("tl-wrapper-raw-operands");
        let proj = project(&h);
        let lines: Vec<String> = (0..3).map(|i| bash_use(i, &row.replace("{i}", &i.to_string()))).collect();
        let (out, blocked) = text_of(stop(&h, &proj, &lines, &[]));
        assert_eq!(blocked, blocks, "{row}: {out}");
    }
}

#[test]
fn command_wrapper_grammar_checks_every_candidate_and_split_tail() {
    let h = home("command-wrapper-grammar");
    for row in [
        "sudo '-u' bob npm test",
        "timeout --mystery 5 npm test",
        "sudo --mystery ignored npm test",
        "sudo --x --y --z --q echo harmless",
        "sudo -u bob env -S 'npm' test",
        "env --split-string='npm' test",
        "env -S 'sudo -u bob npm' test",
        "sudo --mystery ignored bash -c 'npm test'",
        "sudo --mystery ignored eval 'npm test'",
    ] {
        let (out, blocked) = command(&h, row);
        assert!(blocked, "{row}: {out}");
        if row == "sudo --x --y --z --q echo harmless" {
            assert!(out.contains("wrapper parse ambiguous"), "{out}");
        }
    }
    let (out, blocked) = command(&h, "npm test");
    assert!(blocked, "{out}");
    assert!(!out.contains("wrapper parse ambiguous"), "overflow state leaked into the next request: {out}");
    for row in ["sudo '-u' bob echo harmless", "env -S 'echo' harmless", "nice -n 3 cat README.md"] {
        let (out, blocked) = command(&h, row);
        assert!(!blocked, "{row}: {out}");
    }
}

#[test]
fn command_wrapper_later_devswarm_candidate_preserves_read_and_send_holds() {
    let h = home("command-wrapper-devswarm");
    for (row, label) in [
        ("sudo --mystery ignored hivecontrol workspace monitor", "workspace monitor"),
        ("sudo --mystery ignored hivecontrol workspace read-messages", "workspace read-messages"),
        ("sudo --mystery ignored hivecontrol workspace message-parent hello", "message-parent"),
        ("sudo --mystery ignored hivecontrol workspace message-child child hello", "message-child"),
        ("sudo --mystery ignored env -S 'hivecontrol workspace monitor'", "workspace monitor"),
        ("sudo --mystery ignored env -S 'hivecontrol workspace message-parent' hello", "message-parent"),
        ("hivecontrol workspace read-messages ; sudo --mystery ignored hivecontrol workspace monitor", "workspace monitor"),
    ] {
        let (out, blocked) = command(&h, row);
        assert!(blocked && out.contains(label), "{row}: {out}");
    }
    for row in ["sudo --mystery ignored hivecontrol workspace monitor --help", "sudo --mystery ignored echo 'hivecontrol workspace monitor'"] {
        let (out, blocked) = command(&h, row);
        assert!(!blocked, "{row}: {out}");
    }
}
