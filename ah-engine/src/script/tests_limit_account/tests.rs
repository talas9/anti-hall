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

/// One UserPromptSubmit on a scratch home seeded with `files` (plus the fresh 90% usage cache) and `env`: whether conservation was
/// announced, and the account state file afterwards.
fn run(files: Value, env: Value) -> (bool, Option<String>) {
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
    let got = golden::run_case("limit-conserve-inject", &l, 1).expect("shipped script");
    let out = golden::verdict_json(&got, &l).to_string();
    let after = golden::watched_all_pub(&case, &l)[STATE].as_str().map(str::to_string);
    crate::discard::harmless(std::fs::remove_dir_all(&l.home)); // keep: cleanup of a scratch directory
    (out.contains("limit conservation is active"), after)
}

fn state(account: &str) -> String {
    format!(r#"{{"account":"{}","usageCacheMtime":99999999999999}}"#, id(account))
}

#[test]
fn the_profile_config_dir_account_is_the_one_followed() {
    // the state holds the profile's account; HOME's file names another account. Reading HOME would flag a switch and silence conservation.
    let files = json!({
        STATE: state("profile-acct"),
        ".claude.json": r#"{"userID":"i","oauthAccount":{"accountUuid":"home-acct"}}"#,
        "profile/.claude.json": r#"{"userID":"i","oauthAccount":{"accountUuid":"profile-acct"}}"#,
    });
    assert!(run(files.clone(), json!({"CLAUDE_CONFIG_DIR": "{HOME}/profile"})).0, "the profile account is unchanged: conservation stays on");
    assert!(!run(files, json!({})).0, "without the variable HOME's account is read: another account, so the stale cache is held back");
}

#[test]
fn a_blank_config_dir_variable_falls_back_to_home() {
    let files = json!({STATE: state("home-acct"), ".claude.json": r#"{"oauthAccount":{"accountUuid":"home-acct"}}"#});
    assert!(run(files, json!({"CLAUDE_CONFIG_DIR": ""})).0);
}

#[test]
fn the_account_uuid_decides_not_the_install_id() {
    // same install id, another account: a switch
    let files = json!({STATE: state("old-acct"), ".claude.json": r#"{"userID":"same","oauthAccount":{"accountUuid":"new-acct"}}"#});
    assert!(!run(files, json!({})).0);
    // another install id, same account: no switch
    let files = json!({STATE: state("acct"), ".claude.json": r#"{"userID":"other","oauthAccount":{"accountUuid":"acct"}}"#});
    assert!(run(files, json!({})).0);
}

#[test]
fn the_install_id_stands_in_only_when_the_account_field_is_absent() {
    let files = json!({STATE: state("inst"), ".claude.json": r#"{"userID":"inst"}"#});
    assert!(run(files, json!({})).0);
    let files = json!({STATE: state("inst"), ".claude.json": r#"{"userID":"inst2"}"#});
    assert!(!run(files, json!({})).0);
}

#[test]
fn a_state_written_before_hashing_never_reports_a_false_switch() {
    // the old state holds the raw install id; the account is now read from oauthAccount, which it cannot be compared with
    let old = r#"{"userID":"inst","usageCacheMtime":99999999999999}"#;
    let files = json!({STATE: old, ".claude.json": r#"{"userID":"inst","oauthAccount":{"accountUuid":"acct"}}"#});
    let (active, after) = run(files, json!({}));
    assert!(active, "same install: not a switch");
    let after = after.expect("an announcement migrates the state");
    assert!(after.contains(&format!(r#""account":"{}""#, id("acct"))) && !after.contains("userID"), "{after}");
    // and a pre-hash state of another install is still a switch, as before
    let files = json!({STATE: old, ".claude.json": r#"{"userID":"other","oauthAccount":{"accountUuid":"acct"}}"#});
    assert!(!run(files, json!({})).0);
}

#[test]
fn only_a_hash_prefix_is_stored() {
    let files = json!({".claude.json": r#"{"userID":"inst","oauthAccount":{"accountUuid":"secret-account-uuid"}}"#});
    let (active, after) = run(files, json!({}));
    assert!(active);
    let after = after.expect("the first reading is stored");
    let want = id("secret-account-uuid");
    assert_eq!(want.len(), crate::defaults::num("ctxbudget.account_hash_len") as usize);
    assert!(after.contains(&want), "{after}");
    assert!(!after.contains("secret-account-uuid") && !after.contains("inst"), "{after}");
}
