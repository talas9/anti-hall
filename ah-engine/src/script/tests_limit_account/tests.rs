//! The account the limit-conserve switch guard follows: the config directory of the session (a relocated profile), the account uuid
//! (not the install id), a hashed stored id, and the one-time migration of a state written before hashing. Scratch homes only.
use super::golden;
use serde_json::{Value, json};

const CACHE: &str = ".claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json";
const STATE: &str = ".anti-hall/limit-conserve-account.json";
const FRESH: &str = r#"{"timestamp":{MS:-60000},"data":{"fiveHourPercent":90,"weeklyPercent":10,"sonnetWeeklyPercent":10,"fiveHourResetsAt":"{ISO:7200000}","weeklyResetsAt":"{ISO:7200000}","sonnetWeeklyResetsAt":"{ISO:7200000}"}}"#;

fn id(raw: &str) -> String {
    let h: String = ring::digest::digest(&ring::digest::SHA256, raw.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    h[..crate::defaults::num("ctxbudget.account_hash_len") as usize].to_string()
}

/// A stored entry: the config directory (relative to the scratch home, "" for the home itself) and the account it last saw.
type Seed<'a> = (&'a str, &'a str);

fn dir_of(home: &str, rel: &str) -> String {
    if rel.is_empty() { home.to_string() } else { format!("{home}/{rel}") }
}

/// One UserPromptSubmit on a scratch home seeded with `files` (plus the fresh 90% usage cache), the stored `seeds` and `env`: whether
/// conservation was announced, the unable kinds logged, and the account state file afterwards. `state` is written verbatim instead of
/// the seeds when given.
fn run_with(files: Value, env: Value, seeds: &[Seed], state: Option<&str>) -> (bool, Option<String>) {
    let mut f = files.as_object().unwrap().clone();
    f.insert(CACHE.into(), Value::String(FRESH.into()));
    let mut e = json!({"HOME": "{HOME}"});
    e.as_object_mut().unwrap().extend(env.as_object().unwrap().clone());
    let case = json!({
        "env": e, "event": "UserPromptSubmit", "files": f, "mask_iso": true, "opts": {},
        "payload": {"cwd": "/tmp", "hook_event_name": "UserPromptSubmit", "prompt": "hello", "session_id": "s1", "transcript_path": "{HOME}/t/s.jsonl"},
        "watch": [STATE, ".anti-hall/emit-dedupe/dedupe-s1.json"],
    });
    let l = golden::lay(&case);
    let body = state.map(str::to_string).or_else(|| {
        if seeds.is_empty() {
            return None;
        }
        let dirs: serde_json::Map<String, Value> = seeds
            .iter()
            .map(|(rel, acct)| (id(&dir_of(&l.home, rel)), json!({"account": id(acct), "usageCacheMtime": 99999999999999u64})))
            .collect();
        Some(json!({"dirs": dirs}).to_string())
    });
    if let Some(b) = body {
        let p = std::path::Path::new(&l.home).join(STATE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }
    let got = golden::run_case("limit-conserve-inject", &l, 1).expect("shipped script");
    let out = golden::verdict_json(&got, &l).to_string();
    let after = golden::watched_all_pub(&case, &l)[STATE].as_str().map(str::to_string);
    crate::discard::harmless(std::fs::remove_dir_all(&l.home)); // keep: cleanup of a scratch directory
    (out.contains("limit conservation is active"), after)
}

fn run(files: Value, env: Value, seeds: &[Seed]) -> (bool, Option<String>) {
    run_with(files, env, seeds, None)
}

const PROFILE: &str = r#"{"userID":"i","oauthAccount":{"accountUuid":"profile-acct"}}"#;
const HOME_ACCT: &str = r#"{"userID":"i","oauthAccount":{"accountUuid":"home-acct"}}"#;

#[test]
fn the_profile_config_dir_account_is_the_one_followed() {
    // the state holds the profile's account for the profile dir; HOME's file names another account. Reading HOME would flag a switch.
    let files = json!({".claude.json": HOME_ACCT, "profile/.claude.json": PROFILE});
    assert!(run(files.clone(), json!({"CLAUDE_CONFIG_DIR": "{HOME}/profile"}), &[("profile", "profile-acct")]).0, "unchanged: conservation stays on");
    // without the variable the home config is the directory: the stored account there is another one, so the stale cache is held back
    assert!(!run(files, json!({}), &[("", "other-acct")]).0);
}

#[test]
fn two_config_dirs_with_different_accounts_alternating_never_report_a_switch() {
    let files = json!({".claude.json": HOME_ACCT, "profile/.claude.json": PROFILE});
    let env = json!({"CLAUDE_CONFIG_DIR": "{HOME}/profile"});
    // the state already holds both directories' accounts (each seen by its own sessions): either session sees no switch
    let seeds = [("", "home-acct"), ("profile", "profile-acct")];
    assert!(run(files.clone(), json!({}), &seeds).0, "the home session");
    assert!(run(files.clone(), env.clone(), &seeds).0, "the profile session");
    assert!(run(files.clone(), json!({}), &seeds).0, "the home session again");
    // a state written by one session keeps the other's entry: the second session writes its own, then both stay quiet
    let (_, after) = run(files, env, &[("", "home-acct")]);
    let after = after.expect("the profile directory's first reading is stored");
    assert!(after.contains(&id("profile-acct")) && after.contains(&id("home-acct")), "{after}");
}

#[test]
fn a_blank_config_dir_variable_falls_back_to_home() {
    let files = json!({".claude.json": r#"{"oauthAccount":{"accountUuid":"home-acct"}}"#});
    assert!(run(files, json!({"CLAUDE_CONFIG_DIR": ""}), &[("", "home-acct")]).0);
}

#[test]
fn the_account_uuid_decides_not_the_install_id() {
    let files = json!({".claude.json": r#"{"userID":"same","oauthAccount":{"accountUuid":"new-acct"}}"#});
    assert!(!run(files, json!({}), &[("", "old-acct")]).0, "same install id, another account: a switch");
    let files = json!({".claude.json": r#"{"userID":"other","oauthAccount":{"accountUuid":"acct"}}"#});
    assert!(run(files, json!({}), &[("", "acct")]).0, "another install id, same account: no switch");
}

#[test]
fn the_install_id_stands_in_only_when_the_account_field_is_absent() {
    assert!(run(json!({".claude.json": r#"{"userID":"inst"}"#}), json!({}), &[("", "inst")]).0);
    assert!(!run(json!({".claude.json": r#"{"userID":"inst2"}"#}), json!({}), &[("", "inst")]).0);
}

#[test]
fn a_state_written_before_hashing_is_no_state_and_reports_no_switch() {
    // the old state holds a raw install id that differs from the current one: a first run under another config dir, not a switch
    let old = r#"{"userID":"inst","usageCacheMtime":99999999999999}"#;
    let files = json!({".claude.json": r#"{"userID":"other","oauthAccount":{"accountUuid":"acct"}}"#});
    let (active, after) = run_with(files, json!({}), &[], Some(old));
    assert!(active, "no switch is reported");
    let after = after.expect("an announcement migrates the state");
    assert!(after.contains(&id("acct")) && !after.contains("userID"), "{after}");
}

#[test]
fn only_a_hash_prefix_is_stored() {
    let files = json!({".claude.json": r#"{"userID":"inst","oauthAccount":{"accountUuid":"secret-account-uuid"}}"#});
    let (active, after) = run(files, json!({}), &[]);
    assert!(active);
    let after = after.expect("the first reading is stored");
    let want = id("secret-account-uuid");
    assert_eq!(want.len(), crate::defaults::num("ctxbudget.account_hash_len") as usize);
    assert!(after.contains(&want), "{after}");
    assert!(!after.contains("secret-account-uuid") && !after.contains("inst"), "{after}");
}

fn counted(kind_key: &str) -> u64 {
    let site = format!("{}{}", crate::defaults::text("script.unable_prefix"), crate::defaults::text(kind_key));
    crate::obs::counters::snapshot()["node_handback"]["sites"][site.as_str()]["stand_in"].as_u64().unwrap_or(0)
}

#[test]
fn an_unreadable_config_dir_is_logged_and_assumes_no_switch() {
    let files = json!({".claude.json": HOME_ACCT});
    for (dir, key) in [("{HOME}/gone", "ctxbudget.account_unable_dir_missing"), ("relative/dir", "ctxbudget.account_unable_dir_relative")] {
        let before = counted(key);
        let active = run(files.clone(), json!({"CLAUDE_CONFIG_DIR": dir}), &[("", "other")]).0;
        assert!(active, "{dir}: no account change is assumed");
        assert_eq!(counted(key), before + 1, "{dir}: logged under {key}");
    }
}
