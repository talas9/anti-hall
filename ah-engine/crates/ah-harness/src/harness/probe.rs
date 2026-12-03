//! The capability probe (plan §3 `[capabilities]`): the probe argv (and the version argv, when separate) run once per CLI
//! build; the answer is cached keyed on what `cache_key` names (the resolved path, its mtime, its size), so a moved or updated
//! CLI is probed again and an unchanged one never is. The cache is a JSON file in the engine state directory.
use super::load::Harness;
use super::runner::{RunSpec, Runner, parse_version};
use super::schema::{CacheKey, ProbeFormat};
use crate::{bootstrap, defaults};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A probe's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    /// The probe's stdout.
    pub raw: String,
    /// The host version, when one was printed.
    pub version: Option<Vec<u64>>,
    /// Answered from the cache (no process started).
    pub cached: bool,
}

fn cache_path() -> Option<PathBuf> {
    bootstrap::state_dir().map(|d| d.join(defaults::text("harness.probe_cache_file")))
}

/// The cache key of `h`'s probe for the CLI at `bin`.
pub fn key(h: &Harness, bin: &Path) -> Option<String> {
    let caps = h.file.capabilities.as_ref()?;
    let meta = std::fs::metadata(bin).ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let mut parts = vec![h.name.clone()];
    for k in &caps.cache_key {
        parts.push(match k {
            CacheKey::BinPath => std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf()).display().to_string(),
            CacheKey::BinMtime => mtime.to_string(),
            CacheKey::BinSize => meta.len().to_string(),
        });
    }
    Some(parts.join("\t"))
}

fn run(runner: &dyn Runner, bin: &Path, argv: &[String]) -> Option<String> {
    let r = runner.run(&RunSpec {
        bin: Some(bin.display().to_string()),
        args: argv.to_vec(),
        timeout_ms: defaults::num("harness.probe_timeout_ms"),
        ..RunSpec::default()
    });
    // output cut at the cap is not a complete answer: a prefix of it never authorizes or gets cached
    (r.ok && !r.truncated && !r.unterminated).then_some(r.stdout)
}

/// A cache entry as a probe answer, only when it passes the rules a write follows (marked complete, a parseable version where one is
/// named); `None` is a miss.
fn valid_entry(hit: &Value, needs_version: bool) -> Option<Probe> {
    if hit.get("complete").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let raw = hit.get("raw").and_then(Value::as_str)?;
    let version = hit.get("version").and_then(Value::as_str).and_then(parse_version);
    (version.is_some() || !needs_version).then(|| Probe { raw: raw.to_string(), version, cached: true })
}

/// Probe `h`'s CLI at `bin` (from the cache when the key matches). `None`: no `[capabilities]`, or the probe failed.
pub fn probe(h: &Harness, bin: &Path, runner: &dyn Runner) -> Option<Probe> {
    let caps = h.file.capabilities.as_ref()?;
    let k = key(h, bin)?;
    let path = cache_path();
    let mut cache: Value = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    // an entry is trusted only when it passes the rules a write follows: marked complete, and a parseable version where the probe names one.
    // Anything else (an entry from before these rules included) is a miss: it is ignored and rewritten by the fresh probe below.
    let needs_version = caps.version_argv.is_some() || caps.format == ProbeFormat::Version;
    if let Some(hit) = cache.get(&k).and_then(|e| valid_entry(e, needs_version)) {
        return Some(hit);
    }
    let raw = run(runner, bin, &caps.probe_argv)?;
    let version_text = match (&caps.version_argv, caps.format) {
        // a version command that failed leaves the probe incomplete: answered once, never cached (a later call asks again), and its
        // missing version is not a version
        (Some(v), _) => match run(runner, bin, v) {
            Some(t) => t,
            None => return Some(Probe { version: None, raw, cached: false }),
        },
        (None, ProbeFormat::Version) => raw.clone(),
        (None, _) => String::new(),
    };
    let version = parse_version(&version_text);
    // a probe that should name a version and does not (unparseable output) is incomplete: answered once, never cached
    if version.is_none() && (caps.version_argv.is_some() || caps.format == ProbeFormat::Version) {
        return Some(Probe { version, raw, cached: false });
    }
    if let (Some(p), Some(obj)) = (&path, cache.as_object_mut()) {
        obj.insert(k, json!({"raw": raw, "version": version_text, "complete": true}));
        if let Some(d) = p.parent() {
            crate::discard::harmless(std::fs::create_dir_all(d)); // keep: a cache that cannot be written only costs a probe next time
        }
        crate::discard::harmless(crate::atomic::write(p, cache.to_string())); // keep: as above
    }
    Some(Probe { version, raw, cached: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::load::{Layer, read_text};
    use crate::harness::runner::RunResult;
    use std::sync::Mutex;

    struct Count(Mutex<Vec<Vec<String>>>);
    impl Runner for Count {
        fn run(&self, spec: &RunSpec) -> RunResult {
            self.0.lock().unwrap().push(spec.args.clone());
            RunResult { ok: true, status: Some(0), stdout: format!("tcli {}", if spec.args == ["--version"] { "2.5.7" } else { "{}" }), ..RunResult::default() }
        }
    }

    fn harness(name: &str, extra: &str) -> Harness {
        let text = format!(
            "[harness]\nname = \"{name}\"\nschema_version = 1\n[harness.bin]\nname = \"tcli\"\n[capabilities]\n{extra}cache_key = [\"bin_path\", \"bin_mtime\", \"bin_size\"]\n"
        );
        Harness {
            name: name.into(),
            file: read_text(name, &text).unwrap(),
            layer: Layer::Edited,
            sha256: String::new(),
            fill: String::new(),
            pristine_identical: true,
            rejected: None,
        }
    }

    #[test]
    fn a_probe_runs_once_per_cli_build_and_again_when_the_cli_changes() {
        crate::defaults::init().unwrap();
        let dir = crate::testtmp::path(format!("harness-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("tcli");
        std::fs::write(&bin, "v1").unwrap();
        let h = harness(&format!("p{}", std::process::id()), "probe_argv = [\"--version\"]\nformat = \"version\"\n");
        let r = Count(Mutex::new(Vec::new()));
        let first = probe(&h, &bin, &r).unwrap();
        assert_eq!((first.cached, first.version.clone()), (false, Some(vec![2, 5, 7])));
        let second = probe(&h, &bin, &r).unwrap();
        assert_eq!((second.cached, second.version), (true, Some(vec![2, 5, 7])));
        assert_eq!(r.0.lock().unwrap().len(), 1, "the cache answered the second time");
        std::fs::write(&bin, "a larger v2").unwrap();
        assert!(!probe(&h, &bin, &r).unwrap().cached, "a changed CLI is probed again");
        // a separate version argv is used when the probe itself prints no version
        let h2 = harness(
            &format!("q{}", std::process::id()),
            "probe_argv = [\"agent-context\", \"--json\"]\nformat = \"agent_context\"\nversion_argv = [\"--version\"]\n",
        );
        let p = probe(&h2, &bin, &r).unwrap();
        assert_eq!(p.version, Some(vec![2, 5, 7]));
        assert!(r.0.lock().unwrap().iter().any(|a| a == &["agent-context", "--json"]));
    }

    /// A probe whose separate version command failed is incomplete: it is not cached, so the next call asks again, and it carries no version.
    #[test]
    fn a_failed_version_command_is_not_cached() {
        crate::defaults::init().unwrap();
        struct Failing(Mutex<usize>);
        impl Runner for Failing {
            fn run(&self, spec: &RunSpec) -> RunResult {
                *self.0.lock().unwrap() += 1;
                let version = spec.args == ["--version"];
                RunResult { ok: !version, status: Some(i32::from(version)), stdout: "{}".into(), ..RunResult::default() }
            }
        }
        let dir = crate::testtmp::path(format!("harness-probe-incomplete-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("tcli");
        std::fs::write(&bin, "v1").unwrap();
        let h = harness(
            &format!("i{}", std::process::id()),
            "probe_argv = [\"agent-context\", \"--json\"]\nformat = \"agent_context\"\nversion_argv = [\"--version\"]\n",
        );
        let r = Failing(Mutex::new(0));
        let first = probe(&h, &bin, &r).unwrap();
        assert_eq!((first.version, first.cached), (None, false));
        let second = probe(&h, &bin, &r).unwrap();
        assert!(!second.cached, "the incomplete probe was not kept");
        assert_eq!(*r.0.lock().unwrap(), 4, "both calls ran the probe and the version command");
    }

    /// A truncated probe output, or a version that does not parse, is incomplete: it is never cached and carries no authorizing version.
    #[test]
    fn a_truncated_or_unparseable_probe_is_not_cached_and_names_no_version() {
        crate::defaults::init().unwrap();
        struct Odd(Mutex<usize>, bool);
        impl Runner for Odd {
            fn run(&self, spec: &RunSpec) -> RunResult {
                *self.0.lock().unwrap() += 1;
                let version = spec.args == ["--version"];
                match (version, self.1) {
                    (true, true) => RunResult { ok: true, status: Some(0), stdout: "tcli 2.5.7".into(), truncated: true, ..RunResult::default() },
                    (true, false) => RunResult { ok: true, status: Some(0), stdout: "no version".into(), ..RunResult::default() },
                    _ => RunResult { ok: true, status: Some(0), stdout: "{}".into(), ..RunResult::default() },
                }
            }
        }
        let dir = crate::testtmp::path(format!("harness-probe-odd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("tcli");
        std::fs::write(&bin, "v1").unwrap();
        for (tag, truncated) in [("t", true), ("u", false)] {
            let h = harness(
                &format!("odd{tag}{}", std::process::id()),
                "probe_argv = [\"agent-context\", \"--json\"]\nformat = \"agent_context\"\nversion_argv = [\"--version\"]\n",
            );
            let r = Odd(Mutex::new(0), truncated);
            let first = probe(&h, &bin, &r);
            assert!(first.as_ref().is_none_or(|p| p.version.is_none() && !p.cached), "{tag}: {first:?}");
            let second = probe(&h, &bin, &r);
            assert!(second.as_ref().is_none_or(|p| p.version.is_none() && !p.cached), "{tag}: asked again, never cached: {second:?}");
            assert_eq!(*r.0.lock().unwrap(), 4, "{tag}: both calls ran the probe and the version command");
        }
    }

    /// A probe whose child ended but whose output stream did not (a holder of the pipe is alive) is unknown: not cached, no version.
    #[test]
    fn an_unterminated_probe_is_unknown_not_cached_and_names_no_version() {
        crate::defaults::init().unwrap();
        struct Open(Mutex<usize>);
        impl Runner for Open {
            fn run(&self, _spec: &RunSpec) -> RunResult {
                *self.0.lock().unwrap() += 1;
                RunResult { ok: true, status: Some(0), stdout: "tcli 2.5.7".into(), unterminated: true, ..RunResult::default() }
            }
        }
        let dir = crate::testtmp::path(format!("harness-probe-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("tcli");
        std::fs::write(&bin, "v1").unwrap();
        let h = harness(
            &format!("open{}", std::process::id()),
            "probe_argv = [\"agent-context\", \"--json\"]\nformat = \"agent_context\"\nversion_argv = [\"--version\"]\n",
        );
        let r = Open(Mutex::new(0));
        for _ in 0..2 {
            let p = probe(&h, &bin, &r);
            assert!(p.is_none(), "an unterminated probe output is unknown: {p:?}");
        }
        assert_eq!(*r.0.lock().unwrap(), 2, "never cached: each call ran the probe again");
    }

    /// An entry written before completeness was checked (no completeness marker, or a version that does not parse) is a miss, never an answer.
    #[test]
    fn a_legacy_or_invalid_cache_entry_is_a_miss() {
        crate::defaults::init().unwrap();
        assert!(valid_entry(&json!({"raw": "{}", "version": "tcli 2.5.7"}), true).is_none(), "no completeness marker: legacy");
        assert!(valid_entry(&json!({"raw": "{}", "version": "tcli 2.5", "complete": true}), true).is_none(), "a truncated version prefix");
        assert!(valid_entry(&json!({"raw": "{}", "version": "", "complete": true}), true).is_none(), "an unparseable version where one is named");
        assert!(valid_entry(&json!({"version": "tcli 2.5.7", "complete": true}), true).is_none(), "no raw");
        let ok = valid_entry(&json!({"raw": "{}", "version": "tcli 2.5.7", "complete": true}), true).unwrap();
        assert_eq!((ok.cached, ok.version), (true, Some(vec![2, 5, 7])));
        assert!(valid_entry(&json!({"raw": "{}", "version": "", "complete": true}), false).is_some(), "no version needed: still valid");
    }
}
