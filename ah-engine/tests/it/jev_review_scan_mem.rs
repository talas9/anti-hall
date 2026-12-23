//! #104: the Jev review scan (`jev-setup review-due`, and the SessionStart `jev-review-reminder` through the same code) must not
//! grow with the decision log. It used to parse every retained row into memory at once: on the live 12 MB log that was about
//! 56 MB of heap per SessionStart, which with two overlapping session starts pushed the daemon over its RSS cap and restarted it.
//! The bound is the scan's memory hard limit, `mem.jev_review_scan_hard_bytes`, read from the shipped defaults.
use crate::common::TempDir;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn plugin_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("plugins").join("anti-hall")
}

/// `mem.jev_review_scan_hard_bytes` from the shipped defaults.
fn scan_hard_bytes() -> u64 {
    let text = fs::read_to_string(plugin_src().join("engine/defaults/mem.toml")).unwrap();
    let doc: toml::Table = toml::from_str(&text).unwrap();
    doc["mem"]["jev_review_scan_hard_bytes"]["value"].as_integer().unwrap() as u64
}

/// A home with Jev on, one integration in shadow and `rows` decision rows in the live log.
fn home_with_rows(dir: &Path, rows: usize) {
    let base = dir.join(".anti-hall");
    fs::create_dir_all(base.join("logs")).unwrap();
    fs::write(base.join("jev.json"), r#"{"enabled":true,"integrations":{"devswarmStepMap":"shadow"}}"#).unwrap();
    fs::write(base.join("settings.json"), r#"{"jev":{"enabled":true},"jevIntegrations":{"devswarmStepMap":"shadow"}}"#).unwrap();
    let mut log = std::io::BufWriter::new(fs::File::create(base.join("logs/jev-assist.ndjson")).unwrap());
    for i in 0..rows {
        // the shape of a live decision row (about 350 bytes)
        writeln!(
            log,
            r#"{{"ts":"2026-09-01T10:{:02}:{:02}.000Z","id":"devswarmStepMap","mode":"shadow","decision":"allow","confidence":0.87,"latency_ms":412,"model":"haiku","reason":"the step map matches the workspace plan and no step is skipped or reordered by the child","hash":"{i:016x}","session":"s-{i}"}}"#,
            (i / 60) % 60,
            i % 60
        )
        .unwrap();
    }
    log.flush().unwrap();
}

/// Peak resident bytes of one `jev-setup review-due` run in `home` (wait4 on that one child, so other tests' children do not
/// count), and its stdout.
fn review_due_peak(home: &Path) -> (u64, String) {
    let child = crate::common::engine_command(BIN)
        .args(["jev-setup", "review-due"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("AH_ENGINE_DIR", home.join("eng"))
        .env("CLAUDE_PLUGIN_ROOT", plugin_src())
        .env("AH_ENGINE_PLUGIN_ROOT", plugin_src())
        .env("ANTIHALL_INGEST_DRY_RUN", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut child = child;
    let mut out = child.stdout.take().unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut out, &mut text).unwrap();
    let mut status = 0;
    // SAFETY: an all-zero `rusage` is a valid value; wait4 fills it for the child it reaps.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `child.id()` is a child of this process that nothing else waits for; both out-pointers are valid.
    let pid = unsafe { libc::wait4(child.id() as libc::pid_t, &mut status, 0, &mut usage) };
    assert_eq!(pid, child.id() as libc::pid_t, "wait4 failed");
    // ru_maxrss is bytes on macOS and kilobytes on Linux
    let peak = if cfg!(target_os = "macos") { usage.ru_maxrss as u64 } else { usage.ru_maxrss as u64 * 1024 };
    (peak, text)
}

/// Runs of `review-due` per log size; the lowest peak of each size is compared.
const PEAK_SAMPLES: usize = 3;

#[test]
fn review_scan_memory_does_not_grow_with_the_decision_log() {
    let small = TempDir::at(crate::common::testtmp::path(format!("ah-jrs-small-{}", std::process::id())));
    let large = TempDir::at(crate::common::testtmp::path(format!("ah-jrs-large-{}", std::process::id())));
    home_with_rows(&small, 10);
    home_with_rows(&large, 80_000); // ~28 MB of log
    // Whole-process peak RSS of identical runs differs by up to about 2 MB (startup, allocator and page-fault timing; measured
    // 88.38 to 90.32 MB over eight small-log runs), the same size as the bound, so one pair of runs compares noise. The lowest of
    // a few runs on each side removes that noise; a scan that really grows with the log grows in every run, so the minimum keeps it.
    let base = (0..PEAK_SAMPLES).map(|_| review_due_peak(&small).0).min().unwrap();
    let mut big = u64::MAX;
    for _ in 0..PEAK_SAMPLES {
        let (peak, out) = review_due_peak(&large);
        // the scan still counts every row (the line names the decisions)
        assert!(out.contains("80000 decisions"), "the large log was not counted: {out}");
        big = big.min(peak);
    }
    let growth = big.saturating_sub(base);
    // the scan may hold up to its hard limit; the same again covers allocator rounding between the two processes
    let bound = 2 * scan_hard_bytes();
    assert!(growth <= bound, "review-due peak RSS grew by {growth} bytes on a 28 MB log (small log {base}, large {big}); bound {bound}");
}

/// T-1170: SessionStart also fires on resume and compaction, and the due line is for once per session.
#[test]
fn the_review_due_line_is_shown_once_per_session() {
    let home = TempDir::at(crate::common::testtmp::path(format!("ah-jrs-once-{}", std::process::id())));
    home_with_rows(&home, 200);
    let start = |sid: &str, source: &str| {
        let mut c = crate::common::engine_command(BIN)
            .args(["check", "jev-review-reminder"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", &*home)
            .env("AH_ENGINE_DIR", home.join("eng"))
            .env("AH_ENGINE_PLUGIN_ROOT", plugin_src())
            .env("ANTIHALL_JEV_REVIEW_MIN_DECISIONS", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let p = serde_json::json!({"hook_event_name": "SessionStart", "session_id": sid, "source": source, "cwd": &*home});
        c.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout).into_owned()
    };
    assert!(start("s1", "startup").contains("devswarmStepMap"), "the first due reminder is shown");
    assert!(!start("s1", "resume").contains("devswarmStepMap"));
    assert!(!start("s1", "compact").contains("devswarmStepMap"));
    assert!(start("s2", "startup").contains("devswarmStepMap"), "a new session is told");
}
