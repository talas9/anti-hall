//! Merge retained local error logs without contacting the daemon.
use crate::{defaults, health, telemetry::event::parse_rfc3339_ms};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

enum Source {
    Engine { family: Regex, routine: Vec<&'static str>, kinds: BTreeMap<&'static str, &'static str> },
    Launcher,
    Defaults,
    Wrapper,
    Integrity(Regex),
    Harness,
    Stderr { benign: Regex, epoch_ms: Regex },
}

enum Record<'a> {
    Ignored,
    Undated,
    Event { ts: u64, kind: Cow<'a, str>, severity: &'static str },
}

fn severity(source: &str) -> &'static str {
    defaults::raw("diagnostics.errors_source_severity")
        .get(source)
        .and_then(defaults::V::as_str)
        .filter(|level| !level.is_empty())
        .unwrap_or_else(|| defaults::shipped("diagnostics.errors_source_severity").str_field(source))
}

impl Source {
    // None is malformed input. A recognized, routine event is explicitly Ignored.
    fn classify<'a>(&self, line: &'a str, file: &'a str) -> Option<Record<'a>> {
        let mut fields = line.split_whitespace();
        let stamp = fields.next()?;
        let (ts, kind, severity) = match self {
            Self::Engine { family, routine, kinds } => {
                let mut cols = line.split('\t');
                let ts = cols.next()?.parse().ok()?;
                let kind = cols.next()?.trim();
                let code = cols.next()?.trim();
                cols.next()?;
                if kind.is_empty() {
                    return None;
                }
                let by_code = defaults::raw("diagnostics.errors_engine_codes").get(kind).and_then(|codes| codes.get(code)).and_then(defaults::V::as_str);
                let level = by_code.or_else(|| kinds.get(kind).copied()).or_else(|| family.is_match(kind).then(|| severity("family")));
                if level.is_some_and(|level| level == severity("routine")) || (level.is_none() && routine.contains(&kind)) {
                    return Some(Record::Ignored);
                }
                (ts, kind.into(), level.unwrap_or_else(|| severity("unknown")))
            }
            Self::Launcher => {
                let ts = stamp.parse().ok()?;
                let kind = fields.next().unwrap_or(file);
                let level = defaults::raw("diagnostics.errors_launcher_kinds").get(kind).and_then(defaults::V::as_str);
                (ts, kind.into(), level.unwrap_or_else(|| severity("launcher")))
            }
            Self::Wrapper | Self::Defaults => {
                let ts = stamp.parse::<u64>().ok()?.checked_mul(1000)?;
                let source = if matches!(self, Self::Wrapper) { "wrapper" } else { "defaults" };
                (ts, file.into(), severity(source))
            }
            Self::Integrity(benign) => {
                let ts = parse_rfc3339_ms(stamp)?;
                if benign.is_match(line) {
                    return Some(Record::Ignored);
                }
                (ts, file.into(), severity("integrity"))
            }
            Self::Harness => {
                let row: Value = serde_json::from_str(line).ok()?;
                let field = |key: &str| row.get(key).and_then(Value::as_str);
                let ts = parse_rfc3339_ms(field("ts")?)?;
                let (harness, op, outcome) = (field("harness")?, field("op")?, field("outcome")?);
                if outcome == defaults::text("harness.word_ok") {
                    return Some(Record::Ignored);
                }
                (ts, format!("{harness}.{op}.{outcome}").into(), severity("harness"))
            }
            Self::Stderr { benign, epoch_ms } => {
                let ts = parse_rfc3339_ms(stamp).or_else(|| epoch_ms.is_match(stamp).then(|| stamp.parse().ok()).flatten());
                let message = if ts.is_some() { line.strip_prefix(stamp)?.trim_start() } else { line };
                if benign.is_match(message) {
                    return Some(Record::Ignored);
                }
                let Some(ts) = ts else { return Some(Record::Undated) };
                (ts, file.into(), severity("stderr"))
            }
        };
        Some(Record::Event { ts, kind, severity })
    }
}

#[derive(Default, Serialize)]
struct Sample {
    count: u64,
    latest_ms: u64,
    sample: String,
}

#[derive(Default, Serialize)]
struct SourceCounts {
    unparsed: u64,
    undated: u64,
    /// Lines the writer dropped at its hard size, over the file's life (the counter carries no timestamps).
    #[serde(skip_serializing_if = "is_zero")]
    dropped: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Counts and newest samples within the requested window, plus undatable input across retained files.
#[derive(Default, Serialize)]
pub struct Report {
    window_ms: u64,
    /// Kind, then severity: the same kind can carry different severities in a mixed log and a failure-only log.
    kinds: BTreeMap<String, BTreeMap<&'static str, Sample>>,
    noise: u64,
    sources: BTreeMap<String, SourceCounts>,
    read_errors: BTreeMap<String, String>,
}

impl Report {
    /// Severity-ordered text, with one combined noise count.
    pub fn human(&self) -> String {
        let mut lines = Vec::new();
        let mut rows: Vec<_> = self.kinds.iter().flat_map(|(kind, levels)| levels.iter().map(move |(level, row)| (kind, *level, row))).collect();
        let order = defaults::list("diagnostics.errors_severity_order");
        rows.sort_by_key(|&(_, level, _)| (order.iter().position(|&l| l == level).unwrap_or(order.len()), level));
        for (kind, level, row) in rows {
            lines.push(defaults::render(
                "diagnostics.errors_row",
                &[("severity", &level), ("kind", kind), ("count", &row.count), ("latest_ms", &row.latest_ms), ("sample", &row.sample)],
            ));
        }
        lines.push(defaults::render("diagnostics.errors_noise", &[("severity", &severity("noise")), ("count", &self.noise)]));
        for (file, counts) in &self.sources {
            lines.push(format!("{file}: {}", ah_core::clidata::human(&serde_json::json!(counts)).replace('\n', ", ")));
        }
        for (file, err) in &self.read_errors {
            lines.push(format!("{file}: {err}"));
        }
        lines.join("\n")
    }

    fn scan(&mut self, path: &Path, file: &str, source: &Source, cutoff: u64) -> io::Result<()> {
        let handle = match File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        let mut reader = BufReader::new(handle);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if reader.read_until(b'\n', &mut buf)? == 0 {
                return Ok(());
            }
            let line = std::str::from_utf8(&buf).ok().map(|s| s.trim_end_matches(['\r', '\n']));
            match line.and_then(|s| source.classify(s, file)) {
                None => self.sources.entry(file.into()).or_default().unparsed += 1,
                Some(Record::Undated) => self.sources.entry(file.into()).or_default().undated += 1,
                Some(Record::Event { ts, kind, severity: level }) if ts >= cutoff => {
                    if level == severity("noise") {
                        self.noise += 1;
                        continue;
                    }
                    let row = self.kinds.entry(kind.into_owned()).or_default().entry(level).or_default();
                    row.count += 1;
                    if ts >= row.latest_ms {
                        row.latest_ms = ts;
                        row.sample = line.unwrap_or_default().into();
                    }
                }
                _ => {}
            }
        }
    }
}

/// Parse the diagnostic arguments before opening any files.
pub fn window(args: &[String]) -> Option<u64> {
    let duration = match args {
        [] => defaults::text("diagnostics.errors_window"),
        [flag, duration] if flag == defaults::text("diagnostics.errors_since_flag") => duration,
        _ => return None,
    };
    super::super::profile::parse_duration(duration)
}

/// Read all configured generations. Missing files have no events.
pub fn run(dir: &Path, window_ms: u64, now: u64) -> Result<Report, String> {
    let regex = |key| Regex::new(defaults::text(key)).map_err(|e| format!("{key}: {e}"));
    let mut kinds = BTreeMap::new();
    for kind in defaults::list("health.degraded_kinds") {
        kinds.insert(kind, severity("degraded"));
    }
    for kind in defaults::list("health.crashy_kinds") {
        kinds.insert(kind, severity("crashy"));
    }
    for (kind, level) in defaults::raw("diagnostics.errors_engine_kinds").as_table().unwrap_or_default() {
        if let Some(level) = level.as_str() {
            kinds.insert(kind, level);
        }
    }
    let generations = |key| defaults::raw("diagnostics.errors_generations").get(key).and_then(defaults::V::as_integer).unwrap_or_default().max(0) as u64;
    let sources = [
        (
            health::log_name(),
            Source::Engine { family: regex("diagnostics.errors_engine_pattern")?, routine: defaults::list("diagnostics.errors_engine_routine"), kinds },
            generations("engine"),
        ),
        (defaults::text("files.launcher_log"), Source::Launcher, generations("launcher")),
        (defaults::text("install.file_defaults_error"), Source::Defaults, generations("defaults")),
        (defaults::text("files.wrapper_fail_log"), Source::Wrapper, generations("wrapper")),
        (defaults::text("files.integrity_log"), Source::Integrity(regex("diagnostics.errors_integrity_benign")?), generations("integrity")),
        (defaults::text("harness.events_file"), Source::Harness, defaults::num("harness.events_keep")),
        (
            defaults::text("units.plist_log"),
            Source::Stderr { benign: regex("diagnostics.errors_stderr_benign")?, epoch_ms: regex("diagnostics.errors_stderr_epoch_ms")? },
            generations("stderr"),
        ),
    ];
    let mut report = Report { window_ms, ..Default::default() };
    for (file, source, generations) in sources {
        for n in (0..=generations).rev() {
            let name = if n == 0 { file.to_string() } else { format!("{file}.{n}") };
            if let Err(e) = report.scan(&dir.join(&name), file, &source, now.saturating_sub(window_ms)) {
                report.read_errors.insert(name, e.to_string());
            }
        }
    }
    let drops = defaults::text("files.launcher_drops");
    match std::fs::read_to_string(dir.join(drops)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            report.read_errors.insert(drops.into(), e.to_string());
        }
        Ok(text) => match text.trim().parse::<u64>() {
            Ok(0) => {}
            Ok(n) => report.sources.entry(defaults::text("files.launcher_log").into()).or_default().dropped = n,
            Err(e) => {
                report.read_errors.insert(drops.into(), e.to_string());
            }
        },
    }
    for row in report.kinds.values_mut().flat_map(BTreeMap::values_mut) {
        row.sample = health::scrub(&row.sample);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one severity row a kind has.
    fn only<'a>(report: &'a Report, kind: &str) -> &'a Sample {
        let levels = &report.kinds[kind];
        assert_eq!(levels.len(), 1, "{kind}");
        levels.values().next().unwrap()
    }

    #[test]
    fn one_kind_keeps_a_row_per_severity() {
        let dir = crate::db::TempDir::new("kind-per-severity");
        std::fs::write(dir.0.join("ah-engine.log"), "9000\tengine_timed\tc\tmixed\n").unwrap();
        std::fs::write(dir.0.join("launcher.log"), "9000 engine_timed failure-only\n9001 engine_timed again\n").unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        let levels = &report.kinds["engine_timed"];
        assert_eq!((levels["unclassified"].count, levels["error"].count), (1, 2));
        let text = report.human();
        assert!(text.contains("error engine_timed: 2") && text.contains("unclassified engine_timed: 1"), "{text}");
    }

    macro_rules! engine_kind {
        ($($kind:ident => $level:literal),+ $(,)?) => {$(
            #[test]
            fn $kind() {
                let dir = crate::db::TempDir::new(stringify!($kind));
                let kind = stringify!($kind);
                std::fs::write(dir.0.join("ah-engine.log"), format!("9000\t{kind}\tcode\tdetail\n")).unwrap();
                let report = run(&dir.0, 1000, 10000).unwrap();
                assert_eq!(report.kinds[kind][$level].count, 1);
            }
        )+};
    }

    engine_kind!(start_fail => "error", crash => "error", watchdog => "error", rss => "error",
        crashloop => "error", breaker_open => "error", client_fail => "error", client_hung_kill => "error",
        defaults_invalid => "error", sqlite => "error", storage => "error", dispatch_stop_open => "error",
        config_invalid => "error", defaults_lkg_failed => "error", dispatch_no_node_open => "error", dispatch_spill_failed => "error",
        watchdog_load => "error", rss_load => "error", defaults_fallback => "warn", defaults_heal_skipped => "warn");

    #[test]
    fn launcher_failures_default_to_error() {
        let dir = crate::db::TempDir::new("launcher-errors");
        let kinds = ["engine_missing", "engine_spawn_failed", "engine_silent_exit", "engine_timed", "engine_output_overflow", "future_failure"];
        let lines: String = kinds.iter().map(|kind| format!("9000 {kind} detail\n")).collect();
        std::fs::write(dir.0.join("launcher.log"), lines).unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        for kind in kinds {
            assert_eq!(report.kinds[kind]["error"].count, 1);
        }
    }

    #[test]
    fn unknown_engine_kind_retains_count_and_latest_sample() {
        let dir = crate::db::TempDir::new("unknown-engine-kind");
        std::fs::write(
            dir.0.join("ah-engine.log"),
            "9000\tschedule\tskipped\tjob\n9000\tdebug\ton\tx\n9000\tfuture_kind\tc\tfirst\n9999\tfuture_kind\tc\tsecond\n",
        )
        .unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        assert_eq!(report.kinds.len(), 1, "a routine code and a routine kind are omitted");
        let row = &report.kinds["future_kind"]["unclassified"];
        assert_eq!(row.count, 2);
        assert!(row.sample.ends_with("second"));
        assert!(report.human().contains("unclassified future_kind: 2"));
    }

    #[test]
    fn schedule_failures_report_as_errors_by_code() {
        let dir = crate::db::TempDir::new("schedule-failures");
        let lines = "9000\tschedule\tfailed\tx\n9000\tschedule\ttimeout\tjob timed out\n9000\tschedule\tunknown_action\tjob y\n9000\tschedule\tskipped\tjob z\n9000\tschedule\tfuture_code\tjob w\n";
        std::fs::write(dir.0.join("ah-engine.log"), lines).unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        let levels = &report.kinds["schedule"];
        assert_eq!(levels["error"].count, 3, "failed, timeout and unknown_action");
        assert_eq!(levels["unclassified"].count, 1, "a code not configured stays visible");
        assert_eq!(levels.len(), 2, "skipped is routine");
    }

    #[test]
    fn dispatch_plan_budget_and_max_rules_cuts_surface() {
        let dir = crate::db::TempDir::new("plan-cuts");
        let lines = "9000\tdispatch_plan\tskipped_budget\tevent=Stop\n9000\tdispatch_plan\tskipped_max_rules\tevent=Stop\n9000\tdispatch_plan\tskipped_predicate\tevent=Stop\n9000\tdispatch_plan\tshadowed\tevent=Stop\n9000\tdispatch_plan\tran\tcfg=abc\n9000\tdispatch_plan\toff\tevent=Stop\n9000\tdispatch_plan\tfuture_cut\tevent=Stop\n";
        std::fs::write(dir.0.join("ah-engine.log"), lines).unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        let levels = &report.kinds["dispatch_plan"];
        assert_eq!((levels.len(), levels["warn"].count), (2, 2), "the budget and max_rules cuts are reported");
        assert_eq!(levels["unclassified"].count, 1, "a code not configured stays visible");
    }

    #[test]
    fn launcher_drops_past_the_hard_size_are_reported() {
        let dir = crate::db::TempDir::new("launcher-drops");
        assert!(run(&dir.0, 1000, 10000).unwrap().sources.is_empty(), "no drop file, no drops");
        std::fs::write(dir.0.join("launcher.drops"), "0\n").unwrap();
        assert!(run(&dir.0, 1000, 10000).unwrap().sources.is_empty(), "a zero count adds nothing");
        std::fs::write(dir.0.join("launcher.drops"), "7\n").unwrap();
        let report = run(&dir.0, 1000, 10000).unwrap();
        assert_eq!(report.sources["launcher.log"].dropped, 7);
        assert!(report.human().contains("dropped: 7"), "{}", report.human());
        std::fs::write(dir.0.join("launcher.drops"), "seven\n").unwrap();
        assert!(run(&dir.0, 1000, 10000).unwrap().read_errors.contains_key("launcher.drops"), "a malformed counter is reported");
    }

    #[test]
    fn text_includes_a_severity_outside_the_preferred_order() {
        let mut report = Report::default();
        report.kinds.entry("custom_kind".into()).or_default().insert("notice", Sample { count: 1, ..Default::default() });
        assert!(report.human().contains("notice custom_kind: 1"));
    }

    #[test]
    fn merges_sources_by_kind_and_time() {
        let dir = crate::db::TempDir::new("diag-errors");
        let d = &dir.0;
        let write = |file: &str, content: &str| std::fs::write(d.join(file), content).unwrap();
        write(
            "ah-engine.log",
            "10000\tcheck_cut\tc\tnewest\n9000\tcheck_cut\tc\tolder\n8999\tcheck_cut\tc\toutside\n9000\tclient_fail_open\tc\tx\n9000\tclient_late\tc\tx\n9000\tclient_slow\tc\tx\n9000\tthread_panic\tc\tx\n9000\tdispatch_plan\tran\tpanic\n9000\tpanic\n",
        );
        write("launcher.log", "9000 hard_limit x\n9000 soft_limit x\n9000 engine_handed_back event=Stop\n");
        write("launcher.log.1", "9000 engine_fail_open x\n9000 cold_guard_gave_up event=Stop\n");
        write("defaults.error", "8 old\n9 defaults unavailable\n");
        std::fs::write(d.join("wrapper.fails"), b"8\n9\ninvalid\n9 \xff\n").unwrap();
        write("integrity.log", "1970-01-01T00:00:09Z event=promote\n1970-01-01T00:00:09Z event=rollback_cannot_restore\n");
        std::fs::create_dir(d.join("harness")).unwrap();
        write(
            "harness/events.ndjson.1",
            r#"{"ts":"1970-01-01T00:00:09Z","harness":"devswarm","op":"workspace.list","outcome":"failed","error":"poll failed"}
{"ts":"1970-01-01T00:00:09Z","harness":"devswarm","op":"workspace.list","outcome":"ok"}
{"ts":
"#,
        );
        write(
            "unit.stderr.log",
            "ah-engine daemon already running for socket /tmp/e.sock; exiting (holder pid 99, live_engine=true, answers=true)\nfatal failure\n404 bad request\n1970-01-01T00:00:09Z dated failure\n",
        );
        let report = run(d, 1000, 10000).unwrap();
        for kind in [
            "client_fail_open",
            "client_slow",
            "thread_panic",
            "engine_fail_open",
            "soft_limit",
            "hard_limit",
            "cold_guard_gave_up",
            "engine_handed_back",
            "defaults.error",
            "wrapper.fails",
            "integrity.log",
            "devswarm.workspace.list.failed",
            "unit.stderr.log",
        ] {
            assert_eq!(only(&report, kind).count, 1, "{kind}");
        }
        assert_eq!(report.kinds.len(), 14);
        assert_eq!(only(&report, "check_cut").count, 2);
        assert!(only(&report, "check_cut").sample.contains("newest"));
        assert!(only(&report, "devswarm.workspace.list.failed").sample.contains("poll failed"));
        assert_eq!(report.sources["unit.stderr.log"].undated, 2);
        assert_eq!(report.sources["wrapper.fails"].unparsed, 2);
        assert_eq!(report.sources["ah-engine.log"].unparsed, 1);
        assert_eq!(report.sources["harness/events.ndjson"].unparsed, 1);
        assert_eq!(report.sources.len(), 4);
        let text = report.human();
        assert!(text.rfind("error ").unwrap() < text.find("warn ").unwrap());
        assert!(text.rfind("warn ").unwrap() < text.find("noise: 1").unwrap());
        assert!(!text.contains("client_late"));
        assert!(text.contains("unparsed: 2"));
        assert_eq!(window(&["--since".into(), "1d".into()]), Some(86400000));
        assert_eq!(window(&["--since".into()]), None);
        assert_eq!(window(&["--since".into(), "bad".into()]), None);
    }
}
