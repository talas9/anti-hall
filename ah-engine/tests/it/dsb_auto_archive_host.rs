//! The two `auto-archive` plan tests that need the script layer: `decide()` runs the plugin's decision script through the
//! `SCRIPT_RUNNER` slot, which only `ah-script` fills, and `ah-script` depends on `ah-mesh`. A unit test of `ah-mesh` can never
//! have it, so they run in the facade, which links every crate (#848).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)] // a test crate: a panic is the failure report

use crate::common::testtmp;
use ah_engine::checks::guardkit::ojson::OVal;
use ah_engine::meshw::args::Args;
use ah_engine::meshw::common::{self, Inv};
use ah_engine::meshw::send::Answer;
use ah_engine::meshw::dsbverbs::auto_archive;
use ah_engine::meshw::idlock::devswarm_root;
use ah_engine::meshw::ident;
use ah_engine::defaults;
use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(tag: &str) -> PathBuf {
    let d = testtmp::path(format!("ah-dsb-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok(); // a stale directory of an earlier run of this test
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo(tag: &str) -> PathBuf {
    let r = scratch(tag);
    git(&r, &["init", "-q", "-b", "main"]);
    git(&r, &["config", "user.email", "t@example.invalid"]);
    git(&r, &["config", "user.name", "t"]);
    git(&r, &["commit", "-q", "--allow-empty", "-m", "one"]);
    r
}

fn inv(home: &Path, cwd: &Path, path: Option<&Path>) -> Inv {
    let mut env: ident::Env = Default::default();
    env.insert("PATH".into(), path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    Inv { home: home.to_path_buf(), write_home: home.to_path_buf(), env, cwd: cwd.to_string_lossy().into_owned(), now: 2_000_000, stdin: None, store_override: None }
}

fn args(words: &[&str]) -> Args {
    ah_engine::meshw::args::parse(&words.iter().map(|w| (*w).to_string()).collect::<Vec<_>>())
}

/// `'' + v` for the string-valued gate and detail fields these tests read.
fn concat(v: Option<&OVal>) -> String {
    match v {
        Some(OVal::Str(t)) => t.clone(),
        None => "undefined".into(),
        Some(other) => other.stringify(),
    }
}

fn json(a: &Answer) -> OVal {
    OVal::parse(a.stdout.trim()).unwrap_or_else(|| panic!("not JSON: {}", a.stdout))
}

    /// The plan is answered from the action layer's own facts: a candidate with its gates, blockers and facts, and the DevSwarm CLI's
    /// absence as the capability and the dormant text.
    #[test]
    fn auto_archive_prints_the_plan_with_the_app_database_present() {
        let (home, wt) = (scratch("aa-home"), scratch("aa-wt"));
        let db = home.join("devswarm.db");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TABLE builders (id TEXT, isActive INTEGER, isHidden INTEGER, worktreePath TEXT, builderType TEXT, branchName TEXT, repositoryId TEXT, label TEXT, pullRequestId TEXT);",
            )
            .unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("INSERT INTO builders VALUES ('child-1', 1, 0, ?1, 'child', 'feat', 'repo-1', 'Child', NULL)", [wt.to_string_lossy().as_ref()])
            .unwrap();
        let dir = devswarm_root(&home);
        std::fs::create_dir_all(dir.join("workspaces")).unwrap();
        std::fs::write(dir.join("workspaces/child-1.json"), format!(r#"{{"id":"child-1","worktreePath":"{}","sessionId":"s"}}"#, wt.display())).unwrap();
        let mut i = inv(&home, &wt, None);
        i.env.insert("ANTIHALL_DEVSWARM_APP_DB".into(), db.to_string_lossy().into_owned());
        let ans = auto_archive(&i, &args(&["auto-archive"])).unwrap();
        let v = json(&ans);
        assert_eq!(ans.code, 0, "{}", ans.stdout);
        let c = match v.get("candidates") {
            Some(OVal::Arr(c)) if c.len() == 1 => c[0].clone(),
            other => panic!("one candidate expected: {other:?} in {}", ans.stdout),
        };
        assert_eq!(c.get("id").map(OVal::stringify).as_deref(), Some(r#""child-1""#));
        assert_eq!((c.get("label").map(OVal::stringify), c.get("repositoryId").map(OVal::stringify)), (Some(r#""Child""#.into()), Some(r#""repo-1""#.into())));
        assert!(matches!(c.get("eligible"), Some(OVal::Bool(false))));
        let gates: Vec<String> = match c.get("blockers") {
            Some(OVal::Arr(b)) => b.iter().map(|x| concat(x.get("gate"))).collect(),
            _ => Vec::new(),
        };
        assert!(gates.contains(&"a-done".to_string()) && gates.contains(&"b-merged".to_string()), "{gates:?}");
        assert!(matches!(v.get("toArchive"), Some(OVal::Arr(a)) if a.is_empty()));
        assert!(v.get("facts").is_none() && c.get("facts").is_some_and(|f| f.get("merged").is_some() && f.get("unread").is_some()));
    }

    /// Node's idle rule is the stricter one: a workspace whose last turn the transcript cannot show finished, or that launched background
    /// work, is held ("idle uncertain") and never planned for archive; one whose last turn ended is judged by its clock.
    #[test]
    fn an_idle_that_cannot_be_proven_holds_the_workspace() {
        let (home, wt) = (scratch("idle-home"), repo("idle-wt"));
        // a project whose store exists: the newest inbound message is then known (none)
        let setup = inv(&home, &wt, None);
        let key = ident::repo_key_for_worktree(wt.to_str().unwrap()).unwrap().unwrap();
        common::init_new_store(&setup, &key).unwrap();
        common::open_store(&setup, &key).unwrap();
        let db = home.join("devswarm.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE builders (id TEXT, isActive INTEGER, isHidden INTEGER, worktreePath TEXT, builderType TEXT, branchName TEXT, repositoryId TEXT, label TEXT, pullRequestId TEXT);").unwrap();
        c.execute("INSERT INTO builders VALUES ('child-1', 1, 0, ?1, 'child', 'feat', 'repo-1', 'Child', NULL)", [wt.to_string_lossy().as_ref()]).unwrap();
        let dir = devswarm_root(&home);
        std::fs::create_dir_all(dir.join("workspaces")).unwrap();
        std::fs::write(dir.join("workspaces/child-1.json"), format!(r#"{{"id":"child-1","worktreePath":"{}","sessionId":"sess"}}"#, wt.display())).unwrap();
        let transcript = ah_engine::dswire::facts::transcript_path(&home, wt.to_str().unwrap(), "sess");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let g_idle = |lines: &str| -> String {
            std::fs::write(&transcript, lines).unwrap();
            let mut i = inv(&home, &wt, None);
            i.env.insert("ANTIHALL_DEVSWARM_APP_DB".into(), db.to_string_lossy().into_owned());
            let v = json(&auto_archive(&i, &args(&["auto-archive"])).unwrap());
            let Some(OVal::Arr(c)) = v.get("candidates") else { panic!("no candidates: {}", v.stringify()) };
            let b = match c[0].get("blockers") {
                Some(OVal::Arr(b)) => b.clone(),
                _ => Vec::new(),
            };
            b.iter()
                .find(|x| concat(x.get("gate")) == "g-idle")
                .map(|x| concat(x.get("detail")))
                .unwrap_or_default()
        };
        let held = defaults::text("devswarm_act.msg_idle_uncertain");
        let ended = r#"{"type":"user","message":{"role":"user","content":"go"}}
{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[]}}
{"type":"system","subtype":"turn_duration"}
"#;
        assert_ne!(g_idle(ended), held, "a finished turn is judged by its clock");
        let open = format!("{ended}{}", r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result"}]}}"#);
        assert_eq!(g_idle(&open), held, "a tool result after the last end_turn: the turn is open");
        let tool = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"tool_use","content":[]}}"#;
        assert_eq!(g_idle(tool), held, "an assistant entry that did not end its turn");
        let bg = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"tool_use","input":{"run_in_background":true}}]}}"#.to_string();
        assert_eq!(g_idle(&bg), held, "background work launched and not shown finished");
        assert_eq!(g_idle("not json at all"), held, "a tail with no turn entry proves nothing");
    }
