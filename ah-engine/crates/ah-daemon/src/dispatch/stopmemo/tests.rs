//! #857 R5/R6: a repeated unchanged Stop hits the memo; a new transcript row, a task change or a non-quiet answer misses.
use super::*;
use serde_json::json;

fn meta() -> Meta {
    meta_in(None)
}

/// A request whose environment names `home` (D76: the stamps start from the request's home, not the test process's).
fn meta_in(home: Option<&std::path::Path>) -> Meta {
    Meta {
        host: "claude".into(),
        event: "Stop".into(),
        tool: None,
        root: None,
        env: home.map(|h| crate::reqenv::RequestEnv::from_pairs([("HOME", h.to_string_lossy().into_owned())])).unwrap_or_default(),
        only: None,
        plan: vec![],
        cfg: String::new(),
        payload_sha1: None,
        deadline_ms: None,
        load_permille: None,
        notice: None,
    }
}

/// The key of a request whose state can be stamped.
fn stamped(m: &Meta, p: &Value) -> u64 {
    key(m, p).unwrap()
}

fn quiet_answers() -> Answers {
    vec![("a".into(), Answer::Decided(crate::dispatch::combine::HookResult::quiet("a"), Vec::new()))]
}

fn setup(tag: &str) -> (std::path::PathBuf, Value) {
    // the key hashes the defaults generation: load before the first key, as `applies` does in the daemon
    crate::defaults::init().unwrap();
    let d = crate::testtmp::path(format!("ah-stopmemo-{tag}-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&d));
    std::fs::create_dir_all(&d).unwrap();
    let t = d.join("t.jsonl");
    std::fs::write(&t, "{\"row\":1}\n").unwrap();
    let p = json!({"session_id": format!("s-857-{tag}"), "cwd": "/", "hook_event_name": "Stop", "stop_hook_active": false, "transcript_path": t});
    (t, p)
}

#[test]
fn a_repeat_with_unchanged_state_hits_and_a_new_transcript_row_misses() {
    let (t, p) = setup("row");
    let m = meta();
    let k = stamped(&m, &p);
    assert!(recall(&m, &p, k).is_none(), "nothing remembered yet");
    store(&m, &p, k, &quiet_answers());
    assert_eq!(recall(&m, &p, stamped(&m, &p)), Some(quiet_answers()), "same state: the memo answers");
    let mut f = std::fs::OpenOptions::new().append(true).open(&t).unwrap();
    std::io::Write::write_all(&mut f, b"{\"row\":2}\n").unwrap();
    assert_ne!(stamped(&m, &p), k, "a new row changes the key");
    assert!(recall(&m, &p, stamped(&m, &p)).is_none(), "a new row misses");
}

/// Review P1-1: the state the blocking Stop checks read outside the transcript is part of the key, so a change to any of it is a miss.
#[test]
fn a_change_to_blocking_check_state_misses() {
    let (_t, p) = setup("blockstate");
    let home = crate::testtmp::path(format!("ah-stopmemo-blockhome-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: this test's own scratch dir, named by pid
    let m = meta_in(Some(&home));
    let mut seen = vec![stamped(&m, &p)];
    for rel in [
        ".anti-hall/agent-tracker/runtime-escalations.json",
        ".anti-hall/ah-engine/runtime-block-stops.json",
        ".anti-hall/devswarm/summaries/k.json",
        ".anti-hall/devswarm/parent-gate/k.json",
    ] {
        let f = home.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "{}").unwrap();
        let k = stamped(&m, &p);
        assert_ne!(seen.last(), Some(&k), "{rel} appearing changes the key");
        seen.push(k);
    }
}

#[test]
fn a_task_change_misses() {
    let (_t, p) = setup("task");
    let home = crate::testtmp::path(format!("ah-stopmemo-home-{}", std::process::id()));
    let dir = home.join(".claude/tasks/s-857-task");
    std::fs::create_dir_all(&dir).unwrap();
    let m = meta_in(Some(&home));
    let before = stamped(&m, &p);
    std::fs::write(dir.join("1.json"), r#"{"id":"1","status":"pending"}"#).unwrap();
    let after = stamped(&m, &p);
    assert_ne!(before, after, "a task file appearing changes the key");
}

#[test]
fn a_block_is_never_remembered() {
    let (_t, p) = setup("block");
    let m = meta();
    let k = stamped(&m, &p);
    store(&m, &p, k, &quiet_answers());
    let blocked = vec![(
        "a".to_string(),
        Answer::Decided(crate::dispatch::combine::HookResult { id: "a".into(), code: Some(2), out: String::new(), err: "no\n".into() }, Vec::new()),
    )];
    store(&m, &p, k, &blocked);
    assert!(recall(&m, &p, k).is_none(), "a block forgets the entry, so a repeated block runs again");
}

#[test]
fn a_non_stop_event_or_no_session_does_not_apply() {
    if !switched_on() {
        return;
    }
    let (_t, p) = setup("na");
    let mut m = meta();
    m.event = "PreToolUse".into();
    assert!(applies(&meta(), &p));
    assert!(!applies(&m, &p));
    assert!(!applies(&meta(), &json!({"hook_event_name": "Stop"})));
}

/// The memo ships off and has no environment override: this runs the calling test again in a child that reads a scratch plugin copy
/// with `stopmemo.enabled` on (and its own state directory), and returns `true` in that child.
pub(crate) fn switched_on() -> bool {
    let child = "AH_TEST_STOPMEMO_ON";
    if std::env::var_os(child).is_some() {
        crate::defaults::init().unwrap();
        assert_eq!(crate::defaults::num("stopmemo.enabled"), 1, "the scratch plugin copy was not loaded");
        return true;
    }
    let name = std::thread::current().name().expect("a named test thread").to_string();
    let dir = crate::testtmp::path(format!("ah-stopmemo-on-{}-{}", std::process::id(), name.replace("::", "-")));
    crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a stale scratch directory
    let root = dir.join("plugin");
    copy_dir(&crate::repo::root().join("../plugins/anti-hall/engine"), &root.join("engine"));
    let file = root.join("engine/defaults/stopmemo.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let at = text.find("[stopmemo.enabled]").unwrap();
    let on = text[at..].replacen("\nvalue = 0\n", "\nvalue = 1\n", 1);
    std::fs::write(&file, format!("{}{on}", &text[..at])).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact"])
        .env(child, "1")
        .env("AH_ENGINE_PLUGIN_ROOT", &root)
        .env("AH_ENGINE_DIR", dir.join("state"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "with the memo on:\n{said}\n{}", String::from_utf8_lossy(&out.stderr));
    false
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_dir(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

#[test]
fn switched_off_no_key_is_computed() {
    let (_t, p) = setup("off");
    let m = Meta { only: Some(Vec::new()), ..meta() };
    assert!(!applies(&m, &p), "the memo ships off");
    KEYS.with(|k| k.set(0));
    crate::dispatch::native::evaluate(&m, &p, &|_| false, &|_, _, _| {});
    assert_eq!(KEYS.with(std::cell::Cell::get), 0);
}

#[test]
fn a_directory_above_the_bound_has_no_key() {
    let (_t, p) = setup("bound");
    let home = crate::testtmp::path(format!("ah-stopmemo-boundhome-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: this test's own scratch dir, named by pid
    let dir = home.join(".anti-hall/devswarm/parent-gate");
    std::fs::create_dir_all(&dir).unwrap();
    let max = crate::defaults::num("stopmemo.max_dir_entries");
    for i in 0..max {
        std::fs::write(dir.join(format!("{i}.json")), "{}").unwrap();
    }
    let m = meta_in(Some(&home));
    assert!(key(&m, &p).is_some(), "at the bound");
    std::fs::write(dir.join("one-more.json"), "{}").unwrap();
    assert!(key(&m, &p).is_none(), "above the bound");
}
