//! The GitHub advisory of the plugin script `gh-rt-advisory.js`, run through the engine's script runner against edges written to a
//! scratch home. Moved out of `ghrt/tests.rs` (#848): it needs `script::run_forced`, which the mesh layer reaches only through a slot.
use ah_engine::checks::Verdict;
use ah_engine::db::TempDir;
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Fx {
    dir: PathBuf,
    _tmp: TempDir,
}

impl Fx {
    fn new(name: &str) -> Fx {
        ah_engine::init();
        ah_engine::defaults::init().expect("defaults load");
        let tmp = TempDir::new(&format!("ghrt-{name}"));
        let dir = tmp.0.canonicalize().unwrap();
        Fx { dir, _tmp: tmp }
    }
}

fn edge(seq: u64, kind: &str, root: &str, advisory: bool, ts: u64, text: &str) -> Value {
    json!({"seq": seq, "ts": ts, "kind": kind, "root": root, "text": text, "advisory": advisory})
}

fn write_edges(home: &Path, edges: &[Value]) {
    let d = home.join(".anti-hall/ah-engine/ghrt");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("edges.json"), json!({"edges": edges}).to_string()).unwrap();
}

fn advise(home: &Path, sid: &str, cwd: &str) -> Verdict {
    let env = RequestEnv::from_pairs(vec![("HOME".to_string(), home.to_string_lossy().into_owned())]);
    let payload = json!({"hook_event_name": "UserPromptSubmit", "session_id": sid, "cwd": cwd, "prompt": "hi"});
    ah_engine::script::run_forced("gh-rt-advisory", &payload, &Value::Null, "UserPromptSubmit", &env).expect("the shipped script").expect("a verdict")
}

fn text_of(v: &Verdict) -> String {
    match v {
        Verdict::Advisory(t) => {
            serde_json::from_str::<Value>(t).unwrap()["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
        }
        other => format!("{other:?}"),
    }
}

#[test]
fn an_edge_is_told_to_each_session_once_and_only_for_its_repo() {
    use Verdict::Allow;
    let fx = Fx::new("advice");
    let far = 9_999_999_999_999;
    write_edges(&fx.dir, &[edge(1, "ci_red", "/work/r1", true, far, "CI failed on acme/widgets@main (abc1234): test")]);
    let first = advise(&fx.dir, "s1", "/work/r1/src");
    let t = text_of(&first);
    assert!(t.starts_with("GitHub:\nCI failed on acme/widgets@main"), "{t}");
    assert_eq!(advise(&fx.dir, "s1", "/work/r1/src"), Allow, "the same session is not told twice");
    assert!(text_of(&advise(&fx.dir, "s2", "/work/r1")).contains("CI failed"), "another session in the same repo is told");
    assert_eq!(advise(&fx.dir, "s3", "/work/other"), Allow, "a session in another repo is not");
    assert_eq!(advise(&fx.dir, "s4", "/work/r10"), Allow, "a sibling directory with the same prefix is not the repo");
    assert!(text_of(&advise(&fx.dir, "s3", "/work/r1")).contains("CI failed"), "its cursor did not move while it was elsewhere");
    write_edges(
        &fx.dir,
        &[edge(1, "ci_red", "/work/r1", true, far, "old"), edge(2, "ci_green", "/work/r1", true, far, "CI passed on acme/widgets@main (abc1234)")],
    );
    let t = text_of(&advise(&fx.dir, "s1", "/work/r1"));
    assert!(t.contains("CI passed") && !t.contains("old"), "only what is new: {t}");
}

#[test]
fn old_and_unlisted_edges_are_not_told_and_the_count_per_prompt_is_capped() {
    use Verdict::Allow;
    let fx = Fx::new("advice2");
    let far = 9_999_999_999_999;
    write_edges(&fx.dir, &[edge(1, "ci_red", "/r", true, 1, "too old"), edge(2, "approved", "/r", false, far, "not an advisory kind")]);
    assert_eq!(advise(&fx.dir, "s1", "/r"), Allow);
    let many: Vec<Value> = (3..=8).map(|i| edge(i, "ci_red", "/r", true, far, &format!("edge {i}"))).collect();
    write_edges(&fx.dir, &many);
    let t = text_of(&advise(&fx.dir, "s1", "/r"));
    assert_eq!(
        t.lines().skip(1).collect::<Vec<_>>(),
        ["edge 6", "edge 7", "edge 8"],
        "the newest {} only: {t}",
        ah_engine::defaults::num("github_rt.advisory_max_per_prompt")
    );
    assert_eq!(advise(&fx.dir, "s1", "/r"), Allow);
}

#[test]
fn a_missing_corrupt_or_unwritable_state_says_nothing() {
    use Verdict::Allow;
    let fx = Fx::new("advice3");
    assert_eq!(advise(&fx.dir, "s1", "/r"), Allow, "no edge file");
    let d = fx.dir.join(".anti-hall/ah-engine/ghrt");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("edges.json"), "{not json").unwrap();
    assert_eq!(advise(&fx.dir, "s1", "/r"), Allow, "corrupt");
    write_edges(&fx.dir, &[edge(1, "ci_red", "/r", true, 9_999_999_999_999, "x")]);
    std::fs::write(d.join("cursor"), "a file where the cursor directory should be").unwrap();
    assert_eq!(advise(&fx.dir, "s1", "/r"), Allow, "a cursor that cannot be written means no advisory, never a repeat at every prompt");
}
