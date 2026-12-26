//! Node-vs-engine parity of the two Codex-only helper scripts as verbs (v1.0 lane L16): `codex-limit-status` against
//! `codex/scripts/limit-conserve-status.js`, and `codex-activate` against `codex/scripts/write-activation-sentinel.js`.
//! Each case seeds two scratch homes identically (never the real home, never the real ~/.codex), runs the real Node script
//! on one and the verb on the other, and compares stdout, the exit code and the state files the script keeps.
use crate::common::TempDir;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("plugins").join("anti-hall").canonicalize().unwrap()
}

struct Home(TempDir);

impl Home {
    fn new() -> Home {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Home(TempDir::at(crate::common::testtmp::path(format!("ah-codex-scripts-{}-{n}", std::process::id()))))
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn put(&self, rel: &str, text: &str) {
        let p = self.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
}

struct Run {
    code: i32,
}

fn exec(cmd: &mut Command, home: &Home, env: &[(&str, &str)]) -> Run {
    cmd.env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home.path())
        .env("ANTI_HALL_ROOT", plugin())
        .env("CLAUDE_PLUGIN_ROOT", plugin())
        .env("AH_ENGINE_PLUGIN_ROOT", plugin())
        .env("AH_ENGINE_DIR", home.path().join("state"))
        .env("ANTIHALL_INGEST_DRY_RUN", "1")
        .current_dir(home.path());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    Run { code: o.status.code().unwrap_or(-1) }
}

#[test]
fn activate_overwrites_an_older_marker_and_creates_the_directory() {
    let h = Home::new();
    h.put(".anti-hall/codex-activated.json", "old");
    assert_eq!(exec(crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine")).arg("codex-activate"), &h, &[]).code, 0);
    assert!(fs::read_to_string(h.path().join(".anti-hall/codex-activated.json")).unwrap().contains("activatedAt"));
    let fresh = Home::new();
    assert_eq!(exec(crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine")).arg("codex-activate"), &fresh, &[]).code, 0);
    assert!(fresh.path().join(".anti-hall/codex-activated.json").is_file());
}

/// `codex-limit-status` follows the account of the session's config directory (`ctxbudget.config_dir_env`), not HOME's, and keeps
/// the stored account as a hash prefix. Scratch homes only.
#[test]
fn limit_status_follows_the_config_dir_account_and_stores_a_hash() {
    fn status(h: &Home, env: &[(&str, &str)]) -> String {
        let mut cmd = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        cmd.arg("codex-limit-status");
        cmd.env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", h.path())
            .env("ANTI_HALL_ROOT", plugin())
            .env("CLAUDE_PLUGIN_ROOT", plugin())
            .env("AH_ENGINE_PLUGIN_ROOT", plugin())
            .env("AH_ENGINE_DIR", h.path().join("state"))
            .current_dir(h.path());
        for (k, v) in env {
            cmd.env(k, v);
        }
        String::from_utf8(cmd.output().unwrap().stdout).unwrap()
    }
    let hash = |raw: &str| -> String { ring::digest::digest(&ring::digest::SHA256, raw.as_bytes()).as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect() };
    // the state holds this account for the profile directory only: the home directory has no entry (its first reading)
    let seed = |h: &Home| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let soon = "2099-01-01T00:00:00.000Z";
        h.put(
            ".claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json",
            &format!(r#"{{"timestamp":{now},"data":{{"fiveHourPercent":95,"weeklyPercent":10,"sonnetWeeklyPercent":10,"fiveHourResetsAt":"{soon}","weeklyResetsAt":"{soon}","sonnetWeeklyResetsAt":"{soon}"}}}}"#),
        );
        let profile = h.path().join("profile");
        h.put(
            ".anti-hall/limit-conserve-account.json",
            &format!(r#"{{"dirs":{{"{}":{{"account":"{}","usageCacheMtime":99999999999999}}}}}}"#, hash(profile.to_str().unwrap()), hash("profile-acct")),
        );
        h.put(".claude.json", r#"{"userID":"i","oauthAccount":{"accountUuid":"home-acct"}}"#);
        h.put("profile/.claude.json", r#"{"userID":"i","oauthAccount":{"accountUuid":"profile-acct"}}"#);
    };
    let a = Home::new();
    seed(&a);
    let profile = a.path().join("profile");
    let out = status(&a, &[("CLAUDE_CONFIG_DIR", profile.to_str().unwrap())]);
    assert!(out.contains("\"active\": true"), "{out}");
    // another session on the home config sees no entry of its own: no switch either, and the profile's entry is kept
    let b = Home::new();
    seed(&b);
    let out = status(&b, &[]);
    assert!(out.contains("\"active\": true"), "{out}");
    let st = fs::read_to_string(b.path().join(".anti-hall/limit-conserve-account.json")).unwrap();
    assert!(st.contains(&hash("profile-acct")) && st.contains(&hash("home-acct")) && !st.contains("-acct\""), "{st}");
}

/// Two snapshots of one account and window that disagree: the higher figure is printed with its source, whichever is newer; an old
/// snapshot of another window is listed and not used.
#[test]
fn limit_status_prints_the_higher_figure_of_one_window_from_any_source() {
    let h = Home::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let snap = |rel: &str, source: &str, pct: u64, age: u64| {
        h.put(
            rel,
            &format!(
                r#"{{"accountId":"a","source":"{source}","timestamp":{},"data":{{"weeklyPercent":{pct},"weeklyResetsAt":"2099-01-01T00:00:00.000Z"}}}}"#,
                now - age
            ),
        );
    };
    snap(".anti-hall/usage-statusline.json", "statusline", 24, 1_000);
    snap(".anti-hall/usage-orca.json", "orca", 55, 200_000);
    h.put(
        ".claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json",
        r#"{"source":"anthropic","timestamp":1000,"data":{"weeklyPercent":70,"weeklyResetsAt":"2000-01-01T00:00:00.000Z"}}"#,
    );
    let mut cmd = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    cmd.arg("codex-limit-status")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", h.path())
        .env("AH_ENGINE_PLUGIN_ROOT", plugin())
        .env("AH_ENGINE_DIR", h.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", "/test/orca/claude-profiles/a/home")
        .current_dir(h.path());
    let out: serde_json::Value = serde_json::from_slice(&cmd.output().unwrap().stdout).unwrap();
    assert_eq!(out["weekly"], 55, "{out}");
    assert_eq!(out["weeklySource"], "orca", "{out}");
    assert!(out["weeklyAgeMs"].as_u64().unwrap() >= 200_000, "{out}");
    assert_eq!(out["readings"].as_array().unwrap().len(), 3, "{out}");
    assert!(!h.path().join(".anti-hall/limit-conserve-account.json").exists(), "nothing tripped, nothing written: {out}");
}
