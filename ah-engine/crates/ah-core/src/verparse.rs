//! Version text: the semver test and the comparison of `update.js` (`isSemver`, `compareVersions`), the core of
//! `operator::update`. The patterns are the shipped `update.*` defaults, compiled once per active defaults.
use crate::defaults;
use crate::jsws::js_trim;
use regex::Regex;

/// The compiled version patterns.
pub struct VerRx {
    pub(crate) semver: Regex,
    pub(crate) vprefix: Regex,
    pub(crate) v_strip: Regex,
}

fn rx(key: &str) -> Result<Regex, String> {
    Regex::new(defaults::text(key)).map_err(|e| format!("{key}: {e}"))
}

impl VerRx {
    /// Builds the version regexes from the configured update patterns.
    pub fn new() -> Result<VerRx, String> {
        Ok(VerRx { semver: rx("update.semver_re")?, vprefix: rx("update.version_prefix_re")?, v_strip: rx("update.v_strip_re")? })
    }
}

/// Whether `v`, after trimming and stripping the version prefix, is a semver string.
pub fn is_semver(rx: &VerRx, v: &str) -> bool {
    let t = js_trim(v);
    rx.semver.is_match(&rx.v_strip.replace(t, ""))
}

fn parse_version(rx: &VerRx, v: &str) -> Option<Vec<f64>> {
    let t = rx.v_strip.replace(js_trim(v), "").into_owned();
    let m = rx.vprefix.captures(&t)?;
    let parts: Vec<f64> = m.get(1).map_or("", |x| x.as_str()).split('.').map(|n| n.parse::<f64>().unwrap_or(f64::NAN)).collect();
    parts.iter().all(|n| n.is_finite()).then_some(parts)
}

/// -1, 0 or 1; an unparseable version reads as 0.
pub fn compare(rx: &VerRx, a: &str, b: &str) -> i32 {
    let pa = parse_version(rx, a).unwrap_or_else(|| vec![0.0]);
    let pb = parse_version(rx, b).unwrap_or_else(|| vec![0.0]);
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or(0.0), pb.get(i).copied().unwrap_or(0.0));
        if x < y {
            return -1;
        }
        if x > y {
            return 1;
        }
    }
    0
}

fn cached_rx() -> Option<std::sync::Arc<VerRx>> {
    static RX: defaults::Cache<Option<std::sync::Arc<VerRx>>> = defaults::Cache::new();
    (*RX.get_or_init(|| VerRx::new().ok().map(std::sync::Arc::new))).clone()
}

/// `isSemver(v)` of `update.js`.
pub fn semver_ok(v: &str) -> bool {
    cached_rx().is_some_and(|rx| is_semver(&rx, v))
}

/// `compareVersions(a, b)` of `update.js`: -1, 0 or 1.
pub fn compare_versions(a: &str, b: &str) -> i32 {
    cached_rx().map_or(0, |rx| compare(&rx, a, b))
}
