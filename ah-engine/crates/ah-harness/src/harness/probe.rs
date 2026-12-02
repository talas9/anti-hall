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
    let r = runner.run(&RunSpec { bin: Some(bin.display().to_string()), args: argv.to_vec(), timeout_ms: defaults::num("harness.probe_timeout_ms"), ..RunSpec::default() });
    r.ok.then_some(r.stdout)
}

/// Probe `h`'s CLI at `bin` (from the cache when the key matches). `None`: no `[capabilities]`, or the probe failed.
pub fn probe(h: &Harness, bin: &Path, runner: &dyn Runner) -> Option<Probe> {
    let caps = h.file.capabilities.as_ref()?;
    let k = key(h, bin)?;
    let path = cache_path();
    let mut cache: Value = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    if let Some(hit) = cache.get(&k) {
        let raw = hit.get("raw").and_then(Value::as_str).unwrap_or_default().to_string();
        let version = hit.get("version").and_then(Value::as_str).and_then(parse_version);
        return Some(Probe { raw, version, cached: true });
    }
    let raw = run(runner, bin, &caps.probe_argv)?;
    let version_text = match (&caps.version_argv, caps.format) {
        (Some(v), _) => run(runner, bin, v).unwrap_or_default(),
        (None, ProbeFormat::Version) => raw.clone(),
        (None, _) => String::new(),
    };
    if let (Some(p), Some(obj)) = (&path, cache.as_object_mut()) {
        obj.insert(k, json!({"raw": raw, "version": version_text}));
        if let Some(d) = p.parent() {
            crate::discard::harmless(std::fs::create_dir_all(d)); // keep: a cache that cannot be written only costs a probe next time
        }
        crate::discard::harmless(std::fs::write(p, cache.to_string())); // keep: as above
    }
    Some(Probe { version: parse_version(&version_text), raw, cached: false })
}
