//! Merge retained local error logs without contacting the daemon.
use crate::{defaults, health, telemetry::event::parse_rfc3339_ms};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::UNIX_EPOCH;

enum Source {
    Millis(Regex),
    Seconds,
    Integrity(Regex),
    Harness,
    Stderr(Regex),
}

impl Source {
    fn classify<'a>(&self, line: &'a str, file: &'a str, modified: u64) -> Option<(u64, std::borrow::Cow<'a, str>)> {
        let stamp = line.split_whitespace().next()?;
        match self {
            Self::Millis(pattern) => Some((stamp.parse().ok()?, pattern.captures(line)?.get(1)?.as_str().into())),
            Self::Seconds => Some((stamp.parse::<u64>().ok()?.checked_mul(1000)?, file.into())),
            Self::Integrity(benign) => (!benign.is_match(line)).then_some((parse_rfc3339_ms(stamp)?, file.into())),
            Self::Harness => {
                let row: Value = serde_json::from_str(line).ok()?;
                let outcome = row["outcome"].as_str()?;
                if outcome == defaults::text("harness.word_ok") {
                    return None;
                }
                let kind = format!("{}.{}.{}", row["harness"].as_str()?, row["op"].as_str()?, outcome);
                Some((parse_rfc3339_ms(row["ts"].as_str()?)?, kind.into()))
            }
            Self::Stderr(benign) => (!benign.is_match(line)).then(|| (stamp.parse().ok().or_else(|| parse_rfc3339_ms(stamp)).unwrap_or(modified), file.into())),
        }
    }
}

#[derive(Default)]
struct Sample {
    count: u64,
    ts: u64,
    line: String,
}

fn scan(path: &Path, file: &str, source: &Source, cutoff: u64, rows: &mut BTreeMap<String, Sample>) -> io::Result<()> {
    let handle = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        opened => opened?,
    };
    let modified = handle.metadata()?.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let mut reader = BufReader::new(handle);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end();
        if let Some((ts, kind)) = source.classify(line, file, modified)
            && ts >= cutoff
        {
            let row = rows.entry(kind.into_owned()).or_default();
            row.count += 1;
            if ts >= row.ts {
                row.ts = ts;
                line.clone_into(&mut row.line);
            }
        }
    }
}

/// Counts and newest samples from each configured source. Missing files have no events.
pub fn run(dir: &Path, args: &[String], now: u64) -> Result<Value, String> {
    let usage = || defaults::text("diagnostics.errors_usage").to_string();
    let duration = match args {
        [] => defaults::text("diagnostics.errors_window"),
        [flag, duration] if flag == defaults::text("diagnostics.errors_since_flag") => duration,
        _ => return Err(usage()),
    };
    let window = super::super::profile::parse_duration(duration).ok_or_else(usage)?;
    let regex = |key| Regex::new(defaults::text(key)).map_err(|e| format!("{key}: {e}"));
    let sources = [
        (defaults::text("files.log"), Source::Millis(regex("diagnostics.errors_engine_pattern")?), 0),
        (defaults::text("files.launcher_log"), Source::Millis(regex("diagnostics.errors_launcher_pattern")?), 1),
        (defaults::text("files.defaults_error"), Source::Seconds, 0),
        (defaults::text("files.integrity_log"), Source::Integrity(regex("diagnostics.errors_integrity_benign")?), 0),
        (defaults::text("harness.events_file"), Source::Harness, defaults::num("harness.events_keep")),
        (defaults::text("units.plist_log"), Source::Stderr(regex("diagnostics.errors_stderr_benign")?), 0),
    ];
    let mut rows = BTreeMap::new();
    let mut read_errors = BTreeMap::new();
    for (file, source, generations) in sources {
        for n in (0..=generations).rev() {
            let name = if n == 0 { file.to_string() } else { format!("{file}.{n}") };
            if let Err(e) = scan(&dir.join(&name), file, &source, now.saturating_sub(window), &mut rows) {
                read_errors.insert(name, e.to_string());
            }
        }
    }
    let kinds: BTreeMap<_, _> =
        rows.into_iter().map(|(kind, r)| (kind, json!({"count": r.count, "latest_ms": r.ts, "sample": health::scrub(&r.line)}))).collect();
    Ok(json!({"window_ms": window, "kinds": kinds, "read_errors": read_errors}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_sources_by_kind_and_time() {
        let dir = crate::db::TempDir::new("diag-errors");
        let d = &dir.0;
        let write = |file: &str, content: &str| std::fs::write(d.join(file), content).unwrap();
        write(
            "ah-engine.log",
            "10000\tcheck_cut\tnewest\n9000\tcheck_cut\tolder\n8999\tcheck_cut\toutside\n9000\tfail_open\tx\n9000\tclient_late\tx\n9000\tclient_slow\tx\n9000\tpanic\tx\n9000\tdispatch_plan\tpanic\n",
        );
        write("launcher.log", "9000 hard_limit x\n9000 soft_limit x\n");
        write("launcher.log.1", "9000 engine_fail_open x\n");
        write("defaults.error", "8 old\n9 defaults unavailable\n");
        write("integrity.log", "1970-01-01T00:00:09Z event=promote\n1970-01-01T00:00:09Z event=rollback_cannot_restore\n");
        std::fs::create_dir(d.join("harness")).unwrap();
        write(
            "harness/events.ndjson.1",
            r#"{"ts":"1970-01-01T00:00:09Z","harness":"devswarm","op":"workspace.list","outcome":"failed","error":"poll failed"}
{"ts":"1970-01-01T00:00:09Z","harness":"devswarm","op":"workspace.list","outcome":"ok"}
"#,
        );
        write(
            "unit.stderr.log",
            "ah-engine daemon already running for socket /tmp/e.sock; exiting (holder pid 99, live_engine=true, answers=true)\nfatal failure\n",
        );
        let report = run(d, &["--since".into(), "1s".into()], 10000).unwrap();
        let kinds = &report["kinds"];
        for kind in [
            "fail_open",
            "client_slow",
            "client_late",
            "panic",
            "engine_fail_open",
            "soft_limit",
            "hard_limit",
            "defaults.error",
            "integrity.log",
            "devswarm.workspace.list.failed",
            "unit.stderr.log",
        ] {
            assert_eq!(kinds[kind]["count"], 1, "{kind}: {report}");
        }
        assert_eq!(kinds.as_object().unwrap().len(), 12);
        assert_eq!(kinds["check_cut"]["count"], 2);
        assert!(kinds["check_cut"]["sample"].as_str().unwrap().contains("newest"));
        assert!(kinds["devswarm.workspace.list.failed"]["sample"].as_str().unwrap().contains("poll failed"));
        assert_eq!(kinds["unit.stderr.log"]["sample"], "fatal failure");
        assert!(run(d, &["--since".into()], 10000).is_err());
        assert!(run(d, &["--since".into(), "bad".into()], 10000).is_err());
    }
}
