//! Golden parity corpus of the scripted checks (D88): `tests/golden/<check>.jsonl`, one case per line, each with the
//! payload, the request environment, the files to lay out under a fresh home directory and `expect`, the answer the
//! compiled port gave before it was removed. The script must give the byte-identical answer; `parity/run-golden.js` replays
//! the same corpus against the Node hook, which is the oracle.
//!
//! Placeholders in every string of a case: `{HOME}` is the case's fresh home directory, `{HOMEREAL}` its canonical path,
//! `{PLUGIN}` the canonical plugin root (for a check whose answer names it), `{PLUGIN_VERSION}` the `version` of that root's
//! `.claude-plugin/plugin.json` (a case that runs against the real plugin root, so its answer follows every release bump).
//! `files` maps a path under the home to its text, or to `{"link": target}` (a symbolic link), `{"dir": true}` or
//! `{"text": t, "age_ms": n, "mode": m}` (a file last modified `n` ms before the case's clock, with permission bits `m`: 493 is 0755).
//!
//! Time: a case runs at a pinned clock ([`NOW0`], the script's `ah.clock.now()`); a string may carry `{MS:-300000}` (that many
//! ms from the clock, as a number), `{ISO:-300000}` (its ISO text), `{HM:-300000}` (its `hh:mm UTC` text), `{DATE:..}` / `{LDATE:..}`
//! (its UTC / local calendar day) or `{LSTART:..}` (the local time as `ps -o lstart=` prints it). An answer is stored with the same
//! tokens, so the corpus does not depend on the day it is replayed. A case that places events at the real moment (`{NOW-5000}`,
//! `{ISO}`, `{DATE}`, no colon) or sets `normTs` runs at the real clock instead.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test support: a panic is the failure report
use super::*;
use serde_json::json;
use std::collections::BTreeMap;

fn dir() -> PathBuf {
    crate::repo::root().join("tests/golden")
}

/// The recorded cases of `check`, one JSON value per line of its golden corpus.
pub fn load(check: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(dir().join(format!("{check}.jsonl"))).unwrap_or_else(|e| panic!("golden {check}: {e}"));
    let all: Vec<Value> =
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("golden {check}: {e}"))).collect();
    // `"os": "macos"`: a case whose answer depends on a macOS-only service (launchd), replayed on macOS only
    all.into_iter().filter(|c| c.get("os").and_then(Value::as_str).is_none_or(|os| os != "macos" || cfg!(target_os = "macos"))).collect()
}

/// The canonical plugin root.
fn plugin() -> String {
    let _ = defaults::text("script.ext"); // the root is known once the defaults are loaded
    let root = defaults::root().expect("plugin root");
    std::fs::canonicalize(root).unwrap().to_string_lossy().into_owned()
}

/// The version the plugin root declares (`{PLUGIN_VERSION}`); read from the shipped `plugin.json`, never written into the corpus.
fn plugin_version() -> String {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        let raw = std::fs::read_to_string(Path::new(&plugin()).join(".claude-plugin/plugin.json")).expect("plugin.json");
        let v: Value = serde_json::from_str(&raw).expect("plugin.json parses");
        v["version"].as_str().expect("plugin.json version").to_string()
    })
    .clone()
}

/// The pinned clock a golden case with `{MS:..}`/`{ISO:..}`/`{HM:..}` tokens or an `age_ms` file runs at.
pub const NOW0: f64 = 1_790_000_000_000.0;

fn time_tokens(s: &str) -> Vec<(String, String, i64)> {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"\{(MS|ISO|HM|DATE|LDATE|LSTART):(-?[0-9]+)\}").unwrap());
    re.captures_iter(s).map(|c| (c[0].to_string(), c[1].to_string(), c[2].parse().unwrap())).collect()
}

fn time_text(kind: &str, now: f64, off: i64) -> String {
    let t = now + off as f64;
    match kind {
        "MS" => format!("{}", t as i64),
        "ISO" => crate::checks::agent_scan::iso_utc(t),
        "DATE" => crate::checks::agent_scan::iso_utc(t)[..10].to_string(),
        "LDATE" => {
            // the machine's local calendar date (what a hook that names a directory after "today" sees)
            let v: Value = serde_json::from_str(&super::hostlib::local_time(t)).unwrap();
            format!("{:04}-{:02}-{:02}", v["year"].as_i64().unwrap(), v["month"].as_i64().unwrap(), v["day"].as_i64().unwrap())
        }
        "LSTART" => {
            // `ps -o lstart=` as macOS and Linux print it: `Mon Jan  5 03:04:05 2026`, in the local zone
            let v: Value = serde_json::from_str(&super::hostlib::local_time(t)).unwrap();
            let (wd, mon) =
                (["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"], ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]);
            let n = |k: &str| v[k].as_i64().unwrap();
            format!(
                "{} {} {:>2} {:02}:{:02}:{:02} {}",
                wd[n("weekday") as usize],
                mon[n("month") as usize - 1],
                n("day"),
                n("hour"),
                n("minute"),
                n("second"),
                n("year")
            )
        }
        _ => crate::checks::agent_scan::hhmm(t),
    }
}

fn fill_time(s: &str, now: f64) -> String {
    let mut out = s.to_string();
    for (tok, kind, off) in time_tokens(s) {
        out = out.replace(&tok, &time_text(&kind, now, off));
    }
    out
}

/// Does the case run at the pinned clock? A case with time tokens or an `age_ms` file does; so does one that sets `"pin_clock": true`
/// (a check whose answer depends on the calendar date, e.g. repo-self-drift's model-KB audit age, must not drift with the real clock).
/// A pinned case may set `"now_ms": n` to run at that clock instead of [`NOW0`] (the stale model-KB advisory needs a date past the threshold).
fn pinned(case: &Value) -> bool {
    let text = case.to_string();
    !time_tokens(&text).is_empty() || text.contains("\"age_ms\"") || case.get("pin_clock") == Some(&Value::Bool(true))
}

fn fill(s: &str, home: &str, real: &str, now: f64) -> String {
    // `{HOMEENC}`: the real home path as the host names a project directory (`/`, `\\`, `:` and `.` become `-`)
    let enc: String = real.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '.') { '-' } else { c }).collect();
    super::expand_now(
        &fill_time(
            &s.replace("{PLUGIN_VERSION}", &plugin_version())
                .replace("{PLUGIN}", &plugin())
                .replace("{HOMEENC}", &enc)
                .replace("{HOMEREAL}", real)
                .replace("{HOME}", home),
            now,
        ),
        now,
    )
}

fn sub(v: &Value, home: &str, real: &str, now: f64) -> Value {
    match v {
        Value::String(s) => Value::String(fill(s, home, real, now)),
        Value::Array(a) => Value::Array(a.iter().map(|x| sub(x, home, real, now)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (fill(k, home, real, now), sub(x, home, real, now))).collect()),
        other => other.clone(),
    }
}

/// The inverse of [`sub`] for an answer (canonical path first: it contains the plain one; then the time texts the case's
/// tokens produced, longest first).
fn unsub(s: &str, home: &str, real: &str, times: &[(String, String)]) -> String {
    let mut out = s
        .replace(&plugin(), "{PLUGIN}")
        .replace(&format!("v{}", plugin_version()), "v{PLUGIN_VERSION}")
        .replace(&format!("\"{}\"", plugin_version()), "\"{PLUGIN_VERSION}\"")
        .replace(&format!("\\\"{}\\\"", plugin_version()), "\\\"{PLUGIN_VERSION}\\\"")
        .replace(real, "{HOMEREAL}")
        .replace(home, "{HOME}");
    for (text, tok) in times {
        out = out.replace(text, tok);
    }
    out
}

/// A case laid out on disk: `(payload, opts, event, env, home, real home)`.
pub struct Laid {
    /// The hook payload.
    pub payload: Value,
    /// The check options.
    pub opts: Value,
    /// The hook event name.
    pub event: String,
    /// The request environment.
    pub env: RequestEnv,
    /// The fresh home directory the case runs under.
    pub home: String,
    /// The real home directory the case stands in for.
    pub real: String,
    /// The case sets `normTs`: runs of 12 or more digits (a clock reading) are `{TS}` in its stored and compared answers.
    pub norm: bool,
    /// The clock the case was laid out at.
    pub now: f64,
    /// The case runs at the pinned clock ([`NOW0`]) rather than the real one.
    pub pinned: bool,
    /// `(text, token)` for every time token of the case, longest text first.
    pub times: Vec<(String, String)>,
    /// The case sets `mask_iso`: written ISO clock readings are not compared, only that one was written.
    pub mask_iso: bool,
    /// The case's `vmask`: regular expressions whose matches in an answer's text are not compared.
    pub vmask: Vec<String>,
}

/// The case's home lives in the temp dir: it goes with the laid-out case, or every run would leave one per case behind (the
/// live6 replay found ~390,000 such dirs, and a Python probe that lists the temp dir then took tens of seconds).
impl Drop for Laid {
    fn drop(&mut self) {
        crate::discard::harmless(std::fs::remove_dir_all(&self.home)); // keep: cleanup of a scratch directory
    }
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Lay `case` out under a fresh home directory.
pub fn lay(case: &Value) -> Laid {
    if pinned(case) {
        lay_at(case, case.get("now_ms").and_then(Value::as_f64).unwrap_or(NOW0), true)
    } else {
        lay_at(case, crate::checks::replykit::io::now_ms(), false)
    }
}

/// Lay a case out at `now`; `pinned` says the script's clock is set to it when the case runs.
pub fn lay_at(case: &Value, now: f64, pinned: bool) -> Laid {
    let mut times: Vec<(String, String)> = time_tokens(&case.to_string()).into_iter().map(|(tok, kind, off)| (time_text(&kind, now, off), tok)).collect();
    times.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
    times.dedup();
    // A request's temp roots (os.tmpdir() = /tmp by default, plus `command.tmp_fixed_roots`: /tmp and /private/tmp) are not counted as
    // file-changing: a home inside one would silence every case that edits a file there (and let a background script through as a
    // scratch script), so it lives in `command.golden_redirect_root` instead. This holds whatever TMPDIR the test run uses (a lane's TMPDIR sits under /private/tmp).
    let base = std::env::temp_dir();
    let in_tmp_root = |b: &Path| defaults::list("command.tmp_fixed_roots").iter().any(|r| b.starts_with(r));
    let redirect = PathBuf::from(defaults::text("command.golden_redirect_root"));
    let base = if in_tmp_root(&base) && redirect.is_dir() { redirect } else { base };
    let home = base.join(format!("ah-golden-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: cleanup that raced; an absent dir is the goal state
    std::fs::create_dir_all(&home).unwrap();
    // The corpus was recorded where the temp dir sits behind a symlink (macOS /var -> /private/var), so `{HOME}` and `{HOMEREAL}`
    // differ. Where it does not (Linux), make the home a symlink to a real directory so the two stay distinct.
    if std::fs::canonicalize(&home).unwrap() == home {
        let target = home.with_file_name(format!("{}-real", home.file_name().unwrap().to_string_lossy()));
        crate::discard::harmless(std::fs::remove_dir_all(&target)); // keep: cleanup that raced; an absent dir is the goal state
        std::fs::remove_dir(&home).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, &home).unwrap();
    }
    let real = std::fs::canonicalize(&home).unwrap().to_string_lossy().into_owned();
    let home = home.to_string_lossy().into_owned();
    if let Some(files) = case.get("files").and_then(Value::as_object) {
        for (rel, spec) in files {
            // `{TODAY}` in a path is the day the case runs (UTC), so a case can lay the session's own dated progress file
            let rel = rel.replace("{HOME}/", "").replace("{TODAY}", &super::expand_now("{DATE}", now));
            let path = Path::new(&home).join(fill_time(&rel, now));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            match spec {
                Value::String(t) => std::fs::write(&path, fill(t, &home, &real, now)).unwrap(),
                Value::Object(o) if o.contains_key("link") => {
                    let target = fill(o["link"].as_str().unwrap(), &home, &real, now);
                    std::os::unix::fs::symlink(target, &path).unwrap();
                }
                Value::Object(o) if o.contains_key("text") => {
                    std::fs::write(&path, fill(o["text"].as_str().unwrap(), &home, &real, now)).unwrap();
                    if let Some(mode) = o.get("mode").and_then(Value::as_u64) {
                        // an executable fixture (a fake `ps`): the file's permission bits
                        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(mode as u32)).unwrap();
                    }
                    if let Some(age) = o.get("age_ms").and_then(Value::as_f64) {
                        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis((now - age).max(0.0) as u64);
                        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
                    }
                }
                _ => std::fs::create_dir_all(&path).unwrap(),
            }
        }
    }
    let env: Vec<(String, String)> = case
        .get("env")
        .and_then(Value::as_object)
        .map(|o| o.iter().map(|(k, v)| (k.clone(), fill(v.as_str().unwrap_or_default(), &home, &real, now))).collect())
        .unwrap_or_default();
    // The frozen corpora come from the Node hooks. Fixes that deliberately differ from them (dogfood #417, #420, #421) are switched off
    // here so the corpora keep proving parity for everything else; each fix has its own test (tests/guards_dogfood_a.rs).
    let mut env = env;
    for (k, v) in [
        ("ANTIHALL_TASKLIST_INTEGRATION_SKIP", "0"),
        ("ANTIHALL_TASKLIST_CARRY_PROGRESS", "0"),
        ("ANTIHALL_TASKLIST_NAME_COUNTED", "0"),
        ("ANTIHALL_COMMAND_NAME_SEGMENT", "0"),
        ("ANTIHALL_TASK_TRACKER_TERSE", "0"),
        ("ANTIHALL_ROLE_NOTE_SHORT", "0"),
    ] {
        if !env.iter().any(|(ek, _)| ek == k) {
            env.push((k.to_string(), v.to_string()));
        }
    }
    Laid {
        payload: sub(case.get("payload").unwrap_or(&Value::Null), &home, &real, now),
        opts: sub(case.get("opts").unwrap_or(&Value::Null), &home, &real, now),
        event: case.get("event").and_then(Value::as_str).unwrap_or("PreToolUse").to_string(),
        env: RequestEnv::from_pairs(env),
        home,
        real,
        norm: case.get("normTs").and_then(Value::as_bool).unwrap_or(false),
        now,
        pinned,
        times,
        mask_iso: case.get("mask_iso").and_then(Value::as_bool).unwrap_or(false),
        vmask: case.get("vmask").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
    }
}

/// `text` with every run of 12 or more digits (a clock reading) replaced by `{TS}`.
fn norm_ts(text: &str, full: bool) -> String {
    let mut out = String::new();
    let mut run = String::new();
    for ch in text.chars().chain(std::iter::once('\0')) {
        if ch.is_ascii_digit() {
            run.push(ch);
            continue;
        }
        out.push_str(if run.len() >= 12 { "{TS}" } else { &run });
        run.clear();
        if ch != '\0' {
            out.push(ch);
        }
    }
    if full { day_ts(&iso_ts(&out)) } else { out }
}

/// `text` with every calendar day (`2026-10-09`) replaced by `{DATE}`.
fn day_ts(text: &str) -> String {
    let b = text.as_bytes();
    let shape = b"dddd-dd-dd";
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        let digit_before = i > 0 && b[i - 1].is_ascii_digit();
        let hit = !digit_before
            && i + shape.len() <= b.len()
            && shape.iter().zip(&b[i..]).all(|(s, c)| if *s == b'd' { c.is_ascii_digit() } else { s == c })
            && !b.get(i + shape.len()).is_some_and(u8::is_ascii_digit);
        if hit {
            out.push_str("{DATE}");
            i += shape.len();
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// `text` with every ISO-8601 UTC instant with milliseconds (`2026-10-09T00:12:51.123Z`) replaced by `{ISO}`.
fn iso_ts(text: &str) -> String {
    let b = text.as_bytes();
    let shape = b"dddd-dd-ddTdd:dd:dd.dddZ";
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        let hit = i + shape.len() <= b.len() && shape.iter().zip(&b[i..]).all(|(s, c)| if *s == b'd' { c.is_ascii_digit() } else { s == c });
        if hit {
            out.push_str("{ISO}");
            i += shape.len();
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// The verdict as the corpus stores it, with the case's directories replaced by their placeholders.
pub fn verdict_json(v: &Option<Verdict>, l: &Laid) -> Value {
    let u = |s: &str| {
        let mut t = unsub(s, &l.home, &l.real, &l.times);
        for m in &l.vmask {
            t = regex::Regex::new(m).unwrap().replace_all(&t, "{V*}").into_owned();
        }
        if l.norm { norm_ts(&t, true) } else { t }
    };
    match v {
        None => json!({"v": "none"}),
        Some(Verdict::Allow) => json!({"v": "allow"}),
        Some(Verdict::Defer) => json!({"v": "defer"}),
        Some(Verdict::Block(m)) => json!({"v": "block", "text": u(m)}),
        Some(Verdict::Advisory(m)) => json!({"v": "advisory", "text": u(m)}),
        Some(Verdict::Exact(x)) => json!({"v": "exact", "code": x.code, "out": u(&x.out), "err": u(&x.err)}),
        Some(Verdict::Routed(inner, meta)) => {
            let m: Vec<Value> = meta
                .iter()
                .map(|r| {
                    json!({
                        "requested_model": r.requested_model, "parent_model": r.parent_model, "task_class": r.task_class,
                        "recommended_tier": r.recommended_tier, "selected_model": r.selected_model, "outcome": r.outcome,
                        "spawn_key": r.spawn_key, "delegate": r.delegate, "blocked": r.blocked,
                    })
                })
                .collect();
            json!({"v": "routed", "verdict": verdict_json(&Some((**inner).clone()), l), "meta": m})
        }
    }
}

/// The text of a watched file with its timestamps (runs of 12 or more digits) replaced by `{TS}`, or `null` when absent.
fn watched(l: &Laid, masks: &[String], rel: &str) -> Value {
    let Ok(mut text) = std::fs::read_to_string(Path::new(&l.home).join(rel)) else { return Value::Null };
    if l.mask_iso {
        // a case flagged `mask_iso`: the written clock readings (ISO texts) are not compared, only that one was written; they are
        // masked before the case's own time tokens are turned back, or a date inside an ISO text would be tokenized first
        static R0: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        text = R0
            .get_or_init(|| regex::Regex::new(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{3}Z").unwrap())
            .replace_all(&text, "{ISO*}")
            .into_owned();
        // the Jev log row names the project of the PROCESS's working directory, which differs between runs and runners
        static P: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        text = P.get_or_init(|| regex::Regex::new(r#""project":"[^"]*""#).unwrap()).replace_all(&text, r#""project":"{P*}""#).into_owned();
    }
    let mut text = unsub(&text, &l.home, &l.real, &l.times);
    for m in masks {
        // a case's own `mask` list: regular expressions whose matches are not compared (values that depend on the day or the path)
        text = regex::Regex::new(m).unwrap().replace_all(&text, "{M*}").into_owned();
    }
    let out = norm_ts(&text, l.norm);
    // a time with a fraction of a millisecond (a modification time Node read with its nanoseconds): the fraction is not compared
    static F: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let out = F.get_or_init(|| regex::Regex::new(r"\{TS\}\.[0-9]+").unwrap()).replace_all(&out, "{TS}").into_owned();
    Value::String(out)
}

/// What a case's `watch` files hold after a run: `{rel: text-with-{TS}-or-null}`.
pub fn watched_all_pub(case: &Value, l: &Laid) -> Value {
    watched_all(case, l)
}

fn watched_all(case: &Value, l: &Laid) -> Value {
    let masks: Vec<String> =
        case.get("mask").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let rels: Vec<&str> = case.get("watch").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    Value::Object(rels.iter().map(|r| (r.to_string(), watched(l, &masks, &super::expand_now(&fill_time(r, l.now), l.now)))).collect())
}

/// The script's answer to a laid-out case (at the case's pinned clock when it has one).
pub fn run_case(check: &str, l: &Laid, repeat: usize) -> Option<Option<Verdict>> {
    if l.pinned {
        super::host::set_clock(Some(l.now));
    }
    // `repeat` runs: the earlier ones only leave their state behind, the last one is the answer
    for _ in 1..repeat {
        let _ = run_forced(check, &l.payload, &l.opts, &l.event, &l.env);
    }
    let got = run_forced(check, &l.payload, &l.opts, &l.event, &l.env);
    super::host::set_clock(None);
    got
}

/// How many times a case runs on the same home (`"repeat"`, default 1).
pub fn repeat_of(case: &Value) -> usize {
    case.get("repeat").and_then(Value::as_u64).map_or(1, |n| n.max(1) as usize)
}

/// Every case's answer from the script, against its stored `expect`. Returns the number of cases and of each kind.
pub fn regen_defers_local(check: &str) {
    // Explicit authoring mode refreshes current golden answers, then the comparison still runs.
    let all = std::env::var_os("AH_REGEN_GOLDENS").is_some();
    if std::env::var("AH_REGEN_DEFERS").is_err() && !all {
        return;
    }
    let mut out = String::new();
    for c in load(check) {
        let mut c = c;
        if c["expect"]["v"] == "defer" || all {
            let l = lay(&c);
            if check == "task-tracker" {
                // the corpus's dispatch cap was recorded on a 16-core machine (see `golden_report`): pin it the same way here
                let dir = format!("{}/.anti-hall", l.home);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(format!("{dir}/settings.json"), r#"{"guards":{"maxParallelDispatch":14}}"#).unwrap();
            }
            let got = run_case(check, &l, repeat_of(&c)).unwrap();
            c["expect"] = verdict_json(&got, &l);
            if c.get("watch").is_some() {
                c["writes"] = watched_all(&c, &l);
            }
            crate::discard::harmless(std::fs::remove_dir_all(&l.home));
            crate::discard::harmless(std::fs::remove_dir_all(&l.real));
        }
        out.push_str(&serde_json::to_string(&c).unwrap());
        out.push('\n');
    }
    std::fs::write(dir().join(format!("{check}.jsonl")), out).unwrap();
}

/// Both sides of a golden comparison with the one declared intended difference neutralised (a1cc0db2, and the skip hint): Node tells
/// agents to run `node <plugin>/scripts/devswarm.js ...`, the engine names the executable shim under the home, which needs no Node.
/// Applied to the frozen answer and to the script's, so the home a case runs in does not matter.
pub fn intended(v: &serde_json::Value) -> serde_json::Value {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"node '[^']*/devswarm\.js'|'\{HOMEREAL\}[^']*/\.anti-hall/bin/devswarm\.js'").unwrap());
    let t = v.to_string();
    let t = re.replace_all(&t, "'{SHIM}'").replace("node scripts/devswarm.js", "~/.anti-hall/bin/devswarm.js");
    serde_json::from_str(&t).unwrap_or_else(|_| v.clone())
}

/// Run every case of `check` and assert the script's answer equals the recorded one; the count of cases per outcome.
pub fn assert_script_matches(check: &str) -> BTreeMap<String, usize> {
    regen_defers_local(check);
    let mut kinds = BTreeMap::new();
    let cases = load(check);
    assert!(cases.len() >= 20, "{check}: a golden corpus of real size");
    for c in &cases {
        let l = lay(c);
        let got = run_case(check, &l, repeat_of(c)).unwrap_or_else(|| panic!("{check}: no shipped script"));
        let got = verdict_json(&got, &l);
        assert_eq!(
            intended(&got),
            // `expect_now` (beside an `accept` reason): an answer that differs from the recorded one on purpose
            intended(c.get("expect_now").unwrap_or(&c["expect"])),
            "{check}: script differs from the compiled port on case {}: {} (script errors: {:?})",
            c["n"],
            c["payload"],
            crate::discard::captured()
        );
        if c.get("watch").is_some() {
            assert_eq!(watched_all(c, &l), c["writes"], "{check}: the files the script wrote differ from the compiled port's on case {}", c["n"]);
        }
        *kinds.entry(got["v"].as_str().unwrap_or("").to_string()).or_insert(0) += 1;
        crate::discard::harmless(std::fs::remove_dir_all(&l.home)); // keep: cleanup of a scratch directory
        crate::discard::harmless(std::fs::remove_dir_all(&l.real)); // keep: the canonical directory behind a symlinked home
    }
    kinds
}

/// Fill in (or rewrite) every case's `expect` from the compiled port. Used once per check, before its port is removed.
#[allow(dead_code)]
pub fn regenerate(check: &str, compiled: &dyn Fn(&Laid) -> Option<Verdict>) {
    let mut out = String::new();
    let real_now = crate::checks::replykit::io::now_ms();
    for c in load(check) {
        let l = lay_at(&c, real_now, false);
        let mut c = c;
        for _ in 1..repeat_of(&c) {
            let _ = compiled(&l);
        }
        c["expect"] = verdict_json(&compiled(&l), &l);
        if c.get("watch").is_some() {
            c["writes"] = watched_all(&c, &l);
        }
        out.push_str(&serde_json::to_string(&c).unwrap());
        out.push('\n');
        crate::discard::harmless(std::fs::remove_dir_all(&l.home)); // keep: cleanup of a scratch directory
        crate::discard::harmless(std::fs::remove_dir_all(&l.real)); // keep: the canonical directory behind a symlinked home
    }
    std::fs::write(dir().join(format!("{check}.jsonl")), out).unwrap();
}

#[test]
fn a_laid_case_takes_its_temp_home_with_it() {
    // the leak check: every laid-out case used to leave its home in the temp dir
    let homes: Vec<String> = (0..3)
        .map(|i| {
            let l = lay(&serde_json::json!({"files": {"{HOME}/.anti-hall/x.json": format!("{{\"n\":{i}}}")}}));
            assert!(Path::new(&l.home).join(".anti-hall/x.json").is_file(), "the case is laid out");
            l.home.clone()
        })
        .collect();
    for h in homes {
        assert!(!Path::new(&h).exists(), "{h} outlived its case");
    }
}
