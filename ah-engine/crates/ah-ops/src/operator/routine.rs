//! The ONE install routine (task #229): `ah-engine update --from-local <dir>`, `update --rollback`, and the install step every update
//! path ends in. Three paths feed it and none installs by itself:
//!
//! 1. a GitHub release: the thin client (`ah-hook update`) downloads and checksum-verifies it (the engine has no network code), unpacks it
//!    into a staging directory and runs the NEW engine's `update --from-local <staging> --source release --yes`;
//! 2. a local build: `ah-engine update --from-local <dir> --yes` (the layout of `<dir>` is `routine.*_candidates`);
//! 3. `scripts/engine-deploy.sh`: one line that calls path 2.
//!
//! Steps: pre-check (the new binary runs, loads the new defaults on every plugin root, passes the entry-path audit) -> downgrade gate ->
//! install with a rollback copy of the previous binaries and every replaced plugin file -> settle -> validate (one daemon, the new sha,
//! a client round trip, the guards answer, nothing bad in the event log since the start) -> on ANY failure automatic rollback to the saved
//! copy and the same validation again -> cleanup (stray processes by verified pid, old binary and deploy copies beyond the kept count)
//! -> record what was installed (`routine.state_file`) -> one summary. Nothing is hardcoded here: every name, limit and text is in
//! `engine/defaults/routine.toml`.
use crate::clidata::Parsed;
use crate::operator::{post_update, sweep};
use crate::{client, defaults, health, paths};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn t(key: &str) -> &'static str {
    defaults::text(key)
}

fn flag(name: &str) -> &'static str {
    defaults::text(&format!("routine.flag_{name}"))
}

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn short(sha: &str) -> String {
    sha.chars().take(defaults::num("post_update.sha_chars") as usize).collect()
}

// ---- options --------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Opts {
    from: Option<PathBuf>,
    engine: Option<PathBuf>,
    hook: Option<PathBuf>,
    web: Option<PathBuf>,
    tree: Option<PathBuf>,
    deploy: Option<PathBuf>,
    source: String,
    check: bool,
    rollback: bool,
    yes: bool,
    force: bool,
    leftovers: bool,
    /// A scheduled or session-start run (`--auto`): it never moves the install record's plugin root, whoever started it (#1272).
    auto: bool,
    /// `--lock-held <dir>`: the caller holds the shared update lock (T-360).
    lock_held: Option<PathBuf>,
    /// `--handoff`: release the lock and the caller's stage at the end, record a failure (T-360).
    handoff: bool,
    /// `--allow-downgrade <version>`: lift the downgrade refusal for exactly this target version, nothing else (T-360).
    allow_downgrade: Option<String>,
    json: bool,
}

/// An install refusal an option can lift.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Refusal {
    Dirty,
    Mismatch,
    Downgrade,
}

/// How a refusal was lifted.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Lift {
    /// `--force`: every refusal.
    Forced,
    /// `--allow-downgrade <version>`: the downgrade refusal, for that exact target version only.
    Allowed,
}

/// Whether the options lift `refusal` of installing `target` (None: the install is refused).
fn lifted(o: &Opts, refusal: Refusal, target: &str) -> Option<Lift> {
    if o.force {
        Some(Lift::Forced)
    } else if refusal == Refusal::Downgrade && !target.is_empty() && o.allow_downgrade.as_deref() == Some(target) {
        Some(Lift::Allowed)
    } else {
        None
    }
}

/// Whether `value` is an update channel (`updater.channel_stable` or `updater.channel_dev`).
fn is_channel(value: &str) -> bool {
    value == defaults::text("updater.channel_stable") || value == defaults::text("updater.channel_dev")
}

/// True when `update`'s arguments ask for the install routine (rather than the plugin update).
pub fn wanted(p: &Parsed) -> bool {
    p.rest.iter().any(|a| a == flag("from_local") || a == flag("rollback"))
}

fn parse(p: &Parsed) -> Result<Opts, String> {
    let mut o = Opts { source: t("routine.source_local").to_string(), json: p.json, ..Opts::default() };
    let mut it = p.rest.iter();
    while let Some(a) = it.next() {
        let mut val = |a: &str| it.next().cloned().ok_or_else(|| defaults::render("routine.msg_flag_value", &[("flag", &a)]));
        match a.as_str() {
            x if x == flag("from_local") => o.from = Some(PathBuf::from(val(a)?)),
            x if x == flag("engine_bin") => o.engine = Some(PathBuf::from(val(a)?)),
            x if x == flag("hook_bin") => o.hook = Some(PathBuf::from(val(a)?)),
            x if x == flag("web_bin") => o.web = Some(PathBuf::from(val(a)?)),
            x if x == flag("tree") => o.tree = Some(PathBuf::from(val(a)?)),
            x if x == flag("deploy") => o.deploy = Some(PathBuf::from(val(a)?)),
            x if x == flag("source") => {
                o.source = val(a)?;
                if !defaults::list("routine.sources").contains(&o.source.as_str()) {
                    return Err(defaults::render(
                        "routine.msg_bad_source",
                        &[("source", &o.source), ("allowed", &defaults::list("routine.sources").join(", "))],
                    ));
                }
            }
            x if x == flag("check") => o.check = true,
            x if x == flag("rollback") => o.rollback = true,
            x if x == flag("yes") => o.yes = true,
            x if x == flag("force") => o.force = true,
            x if x == flag("allow_leftovers") => o.leftovers = true,
            x if x == flag("auto") => o.auto = true,
            x if x == flag("lock_held") => o.lock_held = Some(PathBuf::from(val(a)?)),
            x if x == flag("handoff") => o.handoff = true,
            x if x == flag("allow_downgrade") => o.allow_downgrade = Some(val(a)?),
            x if x == flag("channel") => {
                let ch = val(a)?;
                if !is_channel(&ch) {
                    return Err(defaults::render("routine.msg_bad_channel", &[("channel", &ch)]));
                }
            }
            "--json" => {}
            other => return Err(defaults::render("routine.msg_bad_arg", &[("arg", &other)])),
        }
    }
    if !o.rollback && o.from.is_none() && o.engine.is_none() {
        return Err(t("routine.msg_no_source").to_string());
    }
    Ok(o)
}

// ---- output ---------------------------------------------------------------------------------------------------------------

/// The lines of one run: printed as they happen (not in `--json` mode) and kept for the JSON report.
struct Log {
    json: bool,
    lines: Vec<String>,
}

impl Log {
    fn say(&mut self, line: String) {
        if !self.json {
            let mut out = std::io::stdout().lock();
            crate::discard::harmless(writeln!(out, "{line}")); // keep: a closed pipe must not stop an install half way
            crate::discard::harmless(out.flush()); // keep: same
        }
        self.lines.push(line);
    }
}

// ---- subprocesses ---------------------------------------------------------------------------------------------------------

struct Ran {
    /// None: it did not start or ran out of time.
    code: Option<i32>,
    out: String,
}

static RUNS: AtomicU32 = AtomicU32::new(0);

/// Run `bin args` with only the given environment (plus PATH), output to a file in `scratch`, bounded by `limit`.
fn run(bin: &Path, args: &[&str], envs: &[(String, String)], limit: Duration, scratch: &Path, stdin: Option<&Path>) -> Ran {
    let n = RUNS.fetch_add(1, Ordering::Relaxed);
    let outf = scratch.join(format!("out.{n}"));
    let Ok(file) = std::fs::File::create(&outf) else { return Ran { code: None, out: String::new() } };
    let Ok(err) = file.try_clone() else { return Ran { code: None, out: String::new() } };
    let mut cmd = Command::new(bin);
    cmd.args(args).env_clear().envs(envs.iter().map(|(k, v)| (k, v))).stdout(file).stderr(err);
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    match stdin.and_then(|p| std::fs::File::open(p).ok()) {
        Some(f) => cmd.stdin(f),
        None => cmd.stdin(Stdio::null()),
    };
    let Ok(mut child) = cmd.spawn() else { return Ran { code: None, out: String::new() } };
    let until = Instant::now() + limit;
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) if Instant::now() < until => std::thread::sleep(defaults::millis("post_update.poll_ms")),
            _ => {
                crate::discard::harmless(child.kill()); // keep: a child that already exited is the outcome we wanted
                crate::discard::harmless(child.wait()); // keep: reaping only
                break None;
            }
        }
    };
    Ran { code, out: std::fs::read_to_string(&outf).unwrap_or_default() }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().trim().to_string()
}

// ---- source and target ----------------------------------------------------------------------------------------------------

struct Source {
    engine: PathBuf,
    hook: Option<PathBuf>,
    web: Option<PathBuf>,
    tree: Option<PathBuf>,
}

fn first_file(dir: &Path, rels: &[&str]) -> Option<PathBuf> {
    rels.iter().map(|r| dir.join(r)).find(|p| p.is_file())
}

fn resolve_source(o: &Opts) -> Result<Source, String> {
    let dir = o.from.clone();
    let under = |key: &str| dir.as_deref().and_then(|d| first_file(d, &defaults::list(key)));
    let engine = o
        .engine
        .clone()
        .or_else(|| under("routine.engine_candidates"))
        .ok_or_else(|| defaults::render("routine.msg_no_engine", &[("dir", &dir.as_deref().map_or(String::new(), |d| d.display().to_string()))]))?;
    if !engine.is_file() {
        return Err(defaults::render("routine.msg_not_file", &[("path", &engine.display())]));
    }
    let hook = o.hook.clone().or_else(|| under("routine.hook_candidates")).filter(|h| h.is_file());
    let web = o.web.clone().or_else(|| under("routine.web_candidates")).filter(|w| w.is_file());
    let marker = t("routine.tree_marker");
    let tree = o
        .tree
        .clone()
        .or_else(|| dir.as_deref().and_then(|d| defaults::list("routine.tree_candidates").iter().map(|r| d.join(r)).find(|p| p.join(marker).is_file())));
    if let Some(tr) = tree.as_ref().filter(|tr| !tr.join(marker).is_file()) {
        return Err(defaults::render("routine.msg_bad_tree", &[("path", &tr.display()), ("marker", &marker)]));
    }
    Ok(Source { engine, hook, web, tree })
}

#[derive(Clone)]
struct Target {
    state: PathBuf,
    bin_dir: PathBuf,
    engine: PathBuf,
    hook: PathBuf,
    roots: Vec<PathBuf>,
    /// Live-hook plugin roots the check could not validate (unresolvable, missing, or without the plugin tree): reported, never dropped.
    unresolved: Vec<String>,
}

fn fill_home(s: &str, home: &str) -> String {
    s.replace(t("routine.home_token"), home)
}

fn roots_of_installed(home: &str) -> Vec<PathBuf> {
    let file = PathBuf::from(fill_home(t("routine.installed_json"), home));
    let Some(v) = std::fs::read_to_string(file).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return Vec::new() };
    let reg = v.get("plugins").unwrap_or(&v);
    reg.get(t("routine.plugin_key"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("installPath").and_then(Value::as_str))
        .map(PathBuf::from)
        .collect()
}

/// The plugin directory a hook command runs from, through the one hook-command reader the install record's resolver shares
/// ([`ah_installrec::command_roots`]): shell words decoded, `$HOME` / `${HOME}` / `~` expanded (`routine.live_hook_home_vars`,
/// `routine.live_hook_tilde`), and the word that matches `routine.live_hook_root_rx` gives the root (group 1). A candidate that
/// cannot become an absolute path (an unknown variable, a relative path, broken quoting) goes to `unresolved`.
fn live_candidates(cmd: &str, home: &str, re: &regex::Regex, depth: u8, roots: &mut Vec<PathBuf>, unresolved: &mut Vec<String>) {
    let vars = defaults::list("routine.live_hook_home_vars");
    let root_of = |w: &str| re.captures(w).and_then(|c| c.get(1)).map(|m| m.as_str().to_string());
    let words = ah_installrec::Words { home_vars: &vars, tilde: t("routine.live_hook_tilde"), root_of: &root_of, marker: t("routine.live_hook_marker") };
    ah_installrec::command_roots(cmd, home, &words, depth, roots, unresolved);
}

/// The plugin roots the LIVE hook commands run from, and the candidates that could not be resolved to a path: every `command`
/// string in the hook registrations of `routine.live_hook_files` (the Codex `hooks.json`, global and project-local). Nothing is
/// assumed about where the plugin is installed.
fn roots_of_live_hooks(home: &str) -> (Vec<PathBuf>, Vec<String>) {
    let Ok(re) = regex::Regex::new(t("routine.live_hook_root_rx")) else { return (Vec::new(), Vec::new()) };
    let (mut roots, mut unresolved) = (Vec::new(), Vec::new());
    for f in defaults::list("routine.live_hook_files") {
        let Some(v) = std::fs::read_to_string(fill_home(f, home)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
        let mut stack = vec![&v];
        while let Some(n) = stack.pop() {
            match n {
                Value::Object(o) => {
                    for (k, c) in o {
                        match c.as_str() {
                            Some(cmd) if k == t("routine.live_hook_command_key") => {
                                live_candidates(cmd, home, &re, defaults::num("routine.live_hook_depth") as u8, &mut roots, &mut unresolved);
                            }
                            _ => stack.push(c),
                        }
                    }
                }
                Value::Array(a) => stack.extend(a),
                _ => {}
            }
        }
    }
    (roots, unresolved)
}

/// The live-hook plugin roots (resolved or not, as text) that are NOT `deployed`: what `doctor` reports when a host runs hooks
/// from another plugin directory than the one deployed here.
pub fn live_root_mismatches(home: &str, deployed: &Path) -> Vec<String> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let want = canon(deployed);
    let (roots, unresolved) = roots_of_live_hooks(home);
    let mut out: Vec<String> = roots.iter().filter(|r| canon(r) != want).map(|r| r.display().to_string()).collect();
    out.extend(unresolved);
    out.sort();
    out.dedup();
    out
}

/// The plugin roots the install routine keeps in step (the engine's own, the registered installs, `routine.default_roots`).
pub fn plugin_roots() -> Vec<PathBuf> {
    resolve_target().roots
}

fn resolve_target() -> Target {
    let state = paths::dir();
    let bin_dir = state.join(t("rollback.bin_dir"));
    let home = defaults::env_var("home").unwrap_or_default();
    let explicit = std::env::var(t("routine.env_roots")).ok();
    let primary = std::env::var_os(t("routine.env_primary_root")).map(PathBuf::from).or_else(defaults::root);
    let (roots, unresolved) = resolve_roots(&home, explicit.as_deref(), primary);
    Target { engine: bin_dir.join(t("rollback.bin_name")), hook: bin_dir.join(t("rollback.client")), state, bin_dir, roots, unresolved }
}

/// Replace only the runtime's own root during automatic discovery. Explicit root lists retain priority.
fn resolve_roots(home: &str, explicit: Option<&str>, primary: Option<PathBuf>) -> (Vec<PathBuf>, Vec<String>) {
    let mut roots: Vec<PathBuf> =
        explicit.filter(|s| !s.is_empty()).map(|s| s.split(':').filter(|p| !p.is_empty()).map(PathBuf::from).collect()).unwrap_or_default();
    let mut unresolved = Vec::new();
    if roots.is_empty() {
        let (live, bad) = roots_of_live_hooks(home);
        unresolved = bad;
        for r in live {
            if r.join(t("routine.tree_marker")).is_file() {
                roots.push(r);
            } else {
                unresolved.push(r.display().to_string());
            }
        }
        roots.extend(primary);
        roots.extend(roots_of_installed(home));
        roots.extend(
            defaults::list("routine.default_roots").iter().map(|r| PathBuf::from(fill_home(r, home))).filter(|r| r.join(t("routine.tree_marker")).is_file()),
        );
    }
    let mut seen = Vec::new();
    roots.retain(|r| {
        let key = std::fs::canonicalize(r).unwrap_or_else(|_| r.clone());
        let fresh = !seen.contains(&key);
        seen.push(key);
        fresh && r.join(t("routine.tree_marker")).is_file()
    });
    (roots, unresolved)
}

fn sha_of(p: &Path) -> Option<String> {
    crate::doctor::facts::sha256_file(p).ok()
}

// ---- the install record -----------------------------------------------------------------------------------------------------

/// The directory the install record lives in: the account's own engine state directory ([`crate::bootstrap::owner_state_dir`]), the
/// one the role gate READS it from, so every writer and the reader always agree (#1272). Falls back to the engine's state directory
/// only when no account home resolves.
fn record_dir() -> PathBuf {
    crate::bootstrap::owner_state_dir().unwrap_or_else(paths::dir)
}

fn record_path() -> PathBuf {
    record_dir().join(t("routine.state_file"))
}

/// The install record's names for the one shared writer (#1282): the shipped file name and atomic-write suffix, and the plugin-root
/// field the bootstrap reader needs before any settings exist.
pub(crate) fn record_names() -> ah_installrec::Names<'static> {
    ah_installrec::Names { file: t("routine.state_file"), root_field: crate::bootstrap::INSTALL_ROOT_FIELD, tmp_suffix: t("atomic.tmp_suffix") }
}

/// Write `record` (a JSON object) as the whole install record of `tg` through the one writer every install path shares (#1282).
fn write_record(record: &Value) -> std::io::Result<()> {
    ah_installrec::write(&record_dir(), &record_names(), record.as_object().cloned().unwrap_or_default(), ah_installrec::Mode::Replace)
}

/// What an install or rollback may record as the plugin root (#1282 R10).
enum RootChoice {
    /// Record this root (the host's live hook root; a registry root only while exactly one entry is enabled).
    Set(PathBuf),
    /// Nothing resolves: record no root of its own (the record's current root, if any, stays).
    Keep,
    /// Two enabled registry entries name two roots and the record names neither: an install refuses, a rollback warns.
    Conflict { roots: String, record: String },
}

/// The plugin root the host says is live after an install or a rollback (#1282): [`crate::bootstrap::recorded_root_source`], the root
/// the host's own hook configuration runs hooks from, and nothing a variable, flag or the record itself says. A registry root is
/// taken only while exactly one entry is enabled; with several enabled the record is kept when it names one of them, else it is a
/// conflict. WHETHER the record moves onto it is [`with_recorded_root`]'s call, never this one's.
fn root_choice() -> RootChoice {
    if let Some((r, _)) = crate::bootstrap::recorded_root_source() {
        return RootChoice::Set(r);
    }
    let roots = crate::bootstrap::registry_conflict();
    if roots.is_empty() {
        return RootChoice::Keep;
    }
    let current = ah_installrec::root(&record_dir(), &record_names());
    if current.as_ref().is_some_and(|c| roots.iter().any(|r| ah_installrec::same_dir(c, r))) {
        return RootChoice::Keep;
    }
    let list = roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ");
    let rec = current.map_or_else(|| t("routine.word_none").to_string(), |c| c.display().to_string());
    RootChoice::Conflict { roots: list, record: rec }
}

/// `record` with its plugin root and manifest pin settled. THE ONLY code that moves the root (#1272): it moves onto the host's live
/// root only for an owner call ([`crate::bootstrap::owner_call`]: a positive signal, a consumed owner-force grant or a human holding a
/// controlling terminal, never the mere absence of agent evidence or of `--auto`) that is not an `--auto` run, and then pins the new
/// root's manifest ([`crate::bootstrap::manifest_pin`]), printing `recorded root: X (was Y)` when the root moved and
/// `manifest pin: A (was B)` whenever the pin changed. Any other caller keeps the recorded root and pin (so the record only goes
/// stale, which fails closed), still writes the version fields, and prints the conflict when the host's live root differs.
///
/// Accepted residual (owner threat model, #1311): the guards stop negligent or confused agents, not a deliberately adversarial agent
/// of the same user id. A double-forked process that escapes the ancestry walk (V15) and deliberate edits of the plugin tree or the
/// record are out of scope here; closing them needs a separate user id or an OS sandbox.
fn with_recorded_root(mut record: Value, auto: bool, log: &mut Log) -> Value {
    let before = ah_installrec::read(&record_dir(), &record_names()).unwrap_or_default();
    let current = ah_installrec::root(&record_dir(), &record_names());
    let current_pin = before.get(t("routine.manifest_field")).cloned();
    let owner = crate::bootstrap::owner_call() && !auto;
    let none = || t("routine.word_none").to_string();
    let (root, pin) = match root_choice() {
        RootChoice::Set(live) if owner => {
            if !current.as_ref().is_some_and(|c| ah_installrec::same_dir(c, &live)) {
                let was = current.as_ref().map_or_else(none, |c| c.display().to_string());
                log.say(defaults::render("routine.msg_root_moved", &[("root", &live.display()), ("was", &was)]));
            }
            let pin = crate::bootstrap::manifest_pin(&live);
            if let Some(line) = pin_change_line(current_pin.as_ref().and_then(Value::as_str), pin.as_deref()) {
                log.say(line);
            }
            (Some(live), pin.map(Value::String))
        }
        RootChoice::Set(live) => {
            if !current.as_ref().is_some_and(|c| ah_installrec::same_dir(c, &live)) {
                let kept = current.as_ref().map_or_else(none, |c| c.display().to_string());
                log.say(defaults::render("routine.msg_root_kept", &[("kept", &kept), ("live", &live.display())]));
            }
            (current, current_pin)
        }
        RootChoice::Keep | RootChoice::Conflict { .. } => (current, current_pin),
    };
    if let Some(o) = record.as_object_mut() {
        if let Some(r) = root {
            o.insert(crate::bootstrap::INSTALL_ROOT_FIELD.to_string(), json!(r));
        }
        if let Some(p) = pin {
            o.insert(t("routine.manifest_field").to_string(), p);
        }
    }
    record
}

/// The `manifest pin: A (was B)` line when a re-pin changed the pin (`None`: nothing changed, nothing to say). Each side is shortened
/// to `post_update.sha_chars` characters; a missing pin reads as `none`.
fn pin_change_line(was: Option<&str>, now: Option<&str>) -> Option<String> {
    if was == now {
        return None;
    }
    let shown = |p: Option<&str>| p.map_or_else(|| t("routine.word_none").to_string(), short);
    Some(defaults::render("routine.msg_pin_changed", &[("pin", &shown(now)), ("was", &shown(was))]))
}

/// The refusal text when an install must not run because the recorded root cannot be settled (see [`RootChoice::Conflict`]).
fn root_refusal() -> Option<String> {
    match root_choice() {
        RootChoice::Conflict { roots, record } => Some(defaults::render("routine.msg_root_ambiguous", &[("roots", &roots), ("record", &record)])),
        _ => None,
    }
}

/// The warning a rollback prints for the same conflict: it proceeds, and the record keeps the root it names.
fn root_warning() -> Option<String> {
    match root_choice() {
        RootChoice::Conflict { roots, record } => Some(defaults::render("routine.msg_rollback_root_conflict", &[("roots", &roots), ("record", &record)])),
        _ => None,
    }
}

fn read_record() -> Value {
    std::fs::read_to_string(record_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn mtime_s(p: &Path) -> u64 {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok()).and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// What runs now: its build version (the daemon's own answer, else the record, else the binary's), sha, build time and source.
struct Running {
    version: String,
    sha: Option<String>,
    built: u64,
    source: String,
}

fn running(tg: &Target, scratch: &Path) -> Running {
    let rec = read_record();
    let sha = sha_of(&tg.engine);
    let same_as_record = sha.is_some() && rec["sha"].as_str() == sha.as_deref();
    let status = client::status_value();
    let version = status["version"]
        .as_str()
        .map(str::to_string)
        .filter(|_| status["running"] == json!(true))
        .or_else(|| rec["version"].as_str().map(str::to_string).filter(|_| same_as_record))
        .unwrap_or_else(|| {
            let envs = scratch_env(scratch, tg.roots.first().map(PathBuf::as_path));
            first_line(&run(&tg.engine, &["version"], &envs, defaults::secs("routine.call_timeout_s"), scratch, None).out)
        });
    let built = if same_as_record { rec["built_at"].as_u64().unwrap_or_else(|| mtime_s(&tg.engine)) } else { mtime_s(&tg.engine) };
    let source = if same_as_record { rec["source"].as_str().unwrap_or(t("routine.source_manual")).to_string() } else { t("routine.source_manual").to_string() };
    Running { version, sha, built, source }
}

fn scratch_env(scratch: &Path, root: Option<&Path>) -> Vec<(String, String)> {
    let home = scratch.join("home");
    let mut v = vec![
        (defaults::env_name("home").to_string(), home.display().to_string()),
        (defaults::env_name("dir").to_string(), home.join("st").display().to_string()),
    ];
    if let Some(r) = root {
        v.push((defaults::env_name("plugin_root").to_string(), r.display().to_string()));
    }
    v
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.{}", t("routine.tmp_ext"), std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

// ---- file sync with a journal ---------------------------------------------------------------------------------------------

enum Stage {
    Replace(PathBuf),
    Retire(PathBuf),
}

struct Staged {
    action: Stage,
    dst: PathBuf,
}

/// Every file of the plugin tree the sync handles, relative to its root: `engine/defaults*` go first (their own step), then the rest.
fn tree_files(src: &Path) -> Vec<PathBuf> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<PathBuf>, skip_dirs: &[&str]) {
        let mut ents: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
        ents.sort_by_key(std::fs::DirEntry::file_name);
        for e in ents {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !skip_dirs.contains(&name.as_str()) {
                    walk(base, &p, out, skip_dirs);
                }
            } else if (ft.is_file() || ft.is_symlink())
                && let Ok(rel) = p.strip_prefix(base)
            {
                out.push(rel.to_path_buf());
            }
        }
    }
    let skip_dirs = defaults::list("routine.tree_skip_dirs");
    let mut all = Vec::new();
    walk(src, src, &mut all, &skip_dirs);
    let skip = defaults::list("routine.tree_skip_substrings");
    let (mut first, mut rest): (Vec<_>, Vec<_>) = all
        .into_iter()
        .filter(|r| !skip.iter().any(|s| r.to_string_lossy().contains(s)))
        .partition(|r| defaults::list("routine.defaults_dirs").iter().any(|d| r.starts_with(d)));
    first.append(&mut rest);
    first
}

/// Where a file the tree sync does not copy comes from: the defaults dirs are taken whole (also the files the skip list would hide).
fn defaults_files(src: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in defaults::list("routine.defaults_dirs") {
        let mut ents: Vec<_> = std::fs::read_dir(src.join(d)).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).collect();
        ents.sort_by_key(std::fs::DirEntry::file_name);
        out.extend(
            ents.into_iter()
                .filter(|e| !defaults::list("routine.tree_skip_substrings").iter().any(|s| e.file_name().to_string_lossy().contains(s)))
                .map(|e| Path::new(d).join(e.file_name())),
        );
    }
    out
}

/// Paths that can contain owner configuration. Unchanged previous defaults are upgraded with the release.
fn owner_path(rel: &Path) -> bool {
    defaults::list("updater.owner_paths").iter().any(|p| rel.starts_with(p))
}

/// True only when an editable defaults file still contains the previous release's shipped bytes.
/// Read the old manifest before staging replaces pristine files. Unknown files and symbolic links are owner data.
pub(super) fn unchanged_default(root: &Path, rel: &Path) -> bool {
    let Ok(relative) = rel.strip_prefix(crate::bootstrap::DEFAULTS_DIR) else { return false };
    let path = root.join(rel);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(bytes) = std::fs::read(&path) else { return false };
    if let Some(manifest) = defaults::Manifest::load(root) {
        return manifest.matches(&relative.to_string_lossy(), &bytes);
    }
    std::fs::read(root.join(crate::bootstrap::PRISTINE_DIR).join(relative)).is_ok_and(|previous| previous == bytes)
}

fn preserve_owner(root: &Path, rel: &Path) -> bool {
    owner_path(rel) && std::fs::symlink_metadata(root.join(rel)).is_ok() && !unchanged_default(root, rel)
}

/// Paths outside release ownership, explicit keeps and edited configuration remain owner data.
pub(super) fn owner_data(root: &Path, rel: &Path) -> bool {
    !defaults::list("routine.release_owned_trees").iter().any(|p| rel.starts_with(p))
        || defaults::list("routine.tree_skip_substrings").iter().any(|s| rel.to_string_lossy().contains(s))
        || defaults::list("routine.sweep_keep").iter().any(|p| rel.starts_with(p))
        || rel.components().any(|part| defaults::list("routine.tree_skip_dirs").iter().any(|skip| part.as_os_str() == *skip))
        || preserve_owner(root, rel)
}

/// Inventory the release-owned trees strictly: a failed read is a failed verification, never an empty inventory.
fn release_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    ah_core::release_inventory::scan_paths(root)
}

fn extra_files(src: &Path, root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let shipped: std::collections::HashSet<_> = release_files(src)?.into_iter().collect();
    Ok(release_files(root)?.into_iter().filter(|p| !shipped.contains(p) && !preserve_owner(root, p)).collect())
}

/// Dropped files are journaled and moved outside the live tree. Retired copies survive deploy pruning.
fn stage_extras(src: &Path, root: &Path, state: &Path, journal: &mut Journal, staged: &mut Vec<Staged>) -> Result<usize, String> {
    let mut extras = extra_files(src, root).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &root.display()), ("why", &e)]))?;
    // Retire a directory as a unit when the release replaces it with a file. This also
    // retains owner files within that directory without following any symbolic links.
    for rel in tree_files(src) {
        if std::fs::symlink_metadata(root.join(&rel)).is_ok_and(|meta| meta.is_dir()) && !preserve_owner(root, &rel) {
            extras.retain(|extra| !extra.starts_with(&rel));
            extras.push(rel);
        }
    }
    let retired_root = sweep::retired_root(state, now_s(), &sweep::root_label(root));
    for rel in &extras {
        let dst = root.join(rel);
        journal.save_file(&dst).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &dst.display()), ("why", &e)]))?;
        let retired = retired_root.join(rel);
        staged.push(Staged { action: Stage::Retire(retired), dst });
    }
    Ok(extras.len())
}

/// Shared inventory verification for the install routine and the version-pinned cache publisher.
pub(super) fn verify_tree(tree: &Path, root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    match extra_files(tree, root) {
        Ok(extras) => {
            for rel in extras {
                problems.push(defaults::render("routine.problem_extra", &[("path", &root.join(rel).display())]));
            }
        }
        Err(e) => problems.push(defaults::render("routine.problem_inventory", &[("root", &root.display()), ("why", &e)])),
    }
    for rel in tree_files(tree).into_iter().filter(|rel| !preserve_owner(root, rel)) {
        if !same_file(&tree.join(&rel), &root.join(&rel)) {
            problems.push(defaults::render("routine.problem_changed", &[("path", &root.join(rel).display())]));
        }
    }
    problems
}

/// Compare the full release inventory, including extra installed files, and run the installed binary's doctor for every root.
fn verify_installed(tg: &Target, tree: Option<&Path>, scratch: &Path, home: &str, skipped: &mut usize, log: &mut Log) -> Vec<String> {
    let mut problems = Vec::new();
    for root in &tg.roots {
        if let Some(tree) = tree {
            problems.extend(verify_tree(tree, root));
        }
        let check_file = root.join(ah_core::bootstrap::INSTALL_CHECK_FILE);
        let contract = (|| -> std::io::Result<Option<String>> {
            let entry = match std::fs::symlink_metadata(&check_file) {
                Ok(entry) => entry,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let inventory = root.join(ah_core::release_inventory::relative_path());
                    let entry = match std::fs::symlink_metadata(&inventory) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                        Err(error) => return Err(error),
                        Ok(entry) => entry,
                    };
                    let regular = entry.is_file() || entry.file_type().is_symlink() && std::fs::metadata(&inventory).is_ok_and(|target| target.is_file());
                    if !regular {
                        return Err(std::io::ErrorKind::InvalidData.into());
                    }
                    if ah_core::release_inventory::read(root)?.iter().any(|file| file == ah_core::bootstrap::INSTALL_CHECK_FILE) {
                        return Err(error);
                    }
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            let regular = entry.is_file() || entry.file_type().is_symlink() && std::fs::metadata(&check_file).is_ok_and(|target| target.is_file());
            if !regular {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            std::fs::read_to_string(&check_file).map(Some)
        })();
        let text = match contract {
            Ok(Some(text)) => text,
            Ok(None) => {
                *skipped += 1;
                log.say(defaults::render("routine.line_doctor_skipped", &[("root", &root.display())]));
                continue;
            }
            Err(error) => {
                problems.push(defaults::render("routine.problem_doctor", &[("root", &root.display()), ("out", &error)]));
                continue;
            }
        };
        let release_args = text.parse::<toml::Table>().map_err(|e| e.to_string()).and_then(|config| {
            config
                .get("routine")
                .and_then(|value| value.get("doctor_args"))
                .and_then(|value| value.get("value"))
                .and_then(toml::Value::as_array)
                .and_then(|args| args.iter().map(|value| value.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
                .filter(|args| !args.is_empty())
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData).to_string())
        });
        let args: Vec<String> = match release_args {
            Ok(args) => args.into_iter().map(|a| a.replace(t("routine.root_token"), &root.display().to_string())).collect(),
            Err(out) => {
                problems.push(defaults::render("routine.problem_doctor", &[("root", &root.display()), ("out", &out)]));
                continue;
            }
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let envs = vec![
            (defaults::env_name("home").to_string(), home.to_string()),
            (defaults::env_name("dir").to_string(), tg.state.display().to_string()),
            (defaults::env_name("plugin_root").to_string(), root.display().to_string()),
        ];
        let doctor = run(&tg.engine, &args, &envs, defaults::secs("routine.doctor_timeout_s"), scratch, None);
        if doctor.code != Some(0) {
            problems.push(defaults::render("routine.problem_doctor", &[("root", &root.display()), ("out", &doctor.out)]));
        }
    }
    problems
}

fn same_file(a: &Path, b: &Path) -> bool {
    if std::fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink()) {
        return std::fs::read_link(a).ok().is_some_and(|target| std::fs::read_link(b).ok().as_ref() == Some(&target));
    }
    if std::fs::symlink_metadata(b).is_ok_and(|m| m.file_type().is_symlink()) {
        return false;
    }
    std::fs::read(a).ok().is_some_and(|x| std::fs::read(b).ok().as_ref() == Some(&x))
}

fn stage_copy(src: &Path, dst: &Path) -> std::io::Result<PathBuf> {
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dst.with_file_name(format!(".{name}{}{}", t("routine.stage_infix"), std::process::id()));
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::symlink_metadata(&tmp).is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, tmp.display().to_string()));
    }
    copy_entry(src, &tmp)?;
    Ok(tmp)
}

/// Copy a saved entry without following symbolic links, including retained directories.
fn copy_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(src)?.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(src)?, dst)?;
    } else if kind.is_dir() {
        std::fs::create_dir(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_entry(&entry.path(), &dst.join(entry.file_name()))?;
        }
        std::fs::set_permissions(dst, std::fs::metadata(src)?.permissions())?;
    } else {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// The journal of one install: where replaced files were saved. Written before the first rename so an interrupted install can be rolled back.
struct Journal {
    dir: PathBuf,
    entries: Vec<Value>,
}

impl Journal {
    fn save_file(&mut self, dst: &Path) -> std::io::Result<()> {
        let n = self.entries.len();
        if std::fs::symlink_metadata(dst).is_ok() {
            let backup = self.dir.join(t("routine.files_dir")).join(n.to_string());
            std::fs::create_dir_all(&backup)?;
            let b = backup.join(dst.file_name().unwrap_or_default());
            copy_entry(dst, &b)?;
            self.entries.push(json!({"dst": dst.display().to_string(), "backup": b.display().to_string()}));
        } else {
            self.entries.push(json!({"dst": dst.display().to_string(), "backup": Value::Null}));
        }
        Ok(())
    }

    fn write(&self, head: &Value) -> std::io::Result<()> {
        let mut v = head.clone();
        v["entries"] = Value::Array(self.entries.clone());
        let path = self.dir.join(t("routine.manifest_file"));
        write_atomic(&path, &serde_json::to_string_pretty(&v).unwrap_or_default())?;
        std::fs::File::open(path)?.sync_all()?;
        std::fs::File::open(&self.dir)?.sync_all()
    }
}

/// Stage `src_rel` files of `src` into `dst_root`, saving every replaced file in the journal. Returns the staged renames and the count.
fn stage_tree(src: &Path, dst_root: &Path, files: &[PathBuf], j: &mut Journal, out: &mut Vec<Staged>) -> Result<usize, String> {
    let mut n = 0;
    for rel in files {
        let (from, to) = (src.join(rel), dst_root.join(rel));
        let linked = rel
            .parent()
            .into_iter()
            .flat_map(Path::ancestors)
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| dst_root.join(p))
            .find(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()));
        if let Some(link) = linked {
            if owner_path(rel) {
                continue;
            }
            return Err(defaults::render("routine.msg_stage_failed", &[("path", &to.display()), ("why", &link.display())]));
        }
        if preserve_owner(dst_root, rel) {
            continue;
        }
        if same_file(&from, &to) {
            continue;
        }
        if !out.iter().any(|entry| entry.dst == to && matches!(entry.action, Stage::Retire(_))) {
            j.save_file(&to).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &to.display()), ("why", &e)]))?;
        }
        // Keep the staged file on the destination filesystem, above any old file
        // that will become a directory. Commit creates the new parents after retiring it.
        let parent = to.ancestors().skip(1).find(|path| path.is_dir()).ok_or_else(|| {
            defaults::render("routine.msg_stage_failed", &[("path", &to.display()), ("why", &std::io::Error::from(std::io::ErrorKind::NotFound))])
        })?;
        let staged_name =
            format!("{}{}{}", to.file_name().unwrap_or_default().to_string_lossy(), t("routine.stage_infix"), RUNS.fetch_add(1, Ordering::Relaxed));
        let tmp =
            stage_copy(&from, &parent.join(staged_name)).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &to.display()), ("why", &e)]))?;
        out.push(Staged { action: Stage::Replace(tmp), dst: to });
        n += 1;
    }
    Ok(n)
}

fn commit(staged: &[Staged]) -> Result<(), String> {
    // Clear old shapes before creating the new ones. Every retired entry is moved aside.
    for s in staged.iter().filter(|s| matches!(s.action, Stage::Retire(_))).chain(staged.iter().filter(|s| matches!(s.action, Stage::Replace(_)))) {
        let result = match &s.action {
            Stage::Replace(tmp) => s.dst.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::rename(tmp, &s.dst)),
            Stage::Retire(retired) => sweep::move_aside(&s.dst, retired),
        };
        result.map_err(|e| defaults::render("routine.msg_commit_failed", &[("path", &s.dst.display()), ("why", &e)]))?;
    }
    Ok(())
}

fn unstage(staged: &[Staged]) {
    for s in staged {
        if let Stage::Replace(tmp) = &s.action {
            crate::discard::harmless(std::fs::remove_file(tmp)); // keep: our own temp file; absent is fine
        }
    }
}

// ---- the maintenance hold ---------------------------------------------------------------------------------------------------

/// While held, hooks pass through and start no engine (the thin client's "daemon down" marker, a future time in ms). Dropping it puts the
/// previous content back; the TTL makes a crashed install leave the guards off for at most that long.
struct Hold {
    file: PathBuf,
    before: Option<String>,
    ttl: Duration,
    on: bool,
}

impl Hold {
    fn take(tg: &Target) -> Hold {
        let file = tg.state.join(t("files.daemon_down_marker"));
        let ttl = defaults::secs("routine.hold_ttl_s");
        let h = Hold { before: std::fs::read_to_string(&file).ok(), file, ttl, on: !ttl.is_zero() };
        h.refresh();
        h
    }

    fn refresh(&self) {
        if self.on {
            let until = (now_s() + self.ttl.as_secs()) * 1000;
            crate::discard::harmless(write_atomic(&self.file, &until.to_string())); // keep: a failed refresh only shortens the hold
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if self.on {
            crate::discard::harmless(write_atomic(&self.file, self.before.as_deref().unwrap_or("0"))); // keep: the TTL expires it anyway
        }
    }
}

// ---- the daemon ------------------------------------------------------------------------------------------------------------

fn daemon_pid() -> Option<u32> {
    let s = client::status_value();
    (s["running"] == json!(true)).then(|| s["pid"].as_u64().and_then(|p| u32::try_from(p).ok())).flatten()
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only tests that the process exists.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Ask the daemon to stop and wait for its process to be gone; the verified-pid kill when it will not. True when none runs.
fn stop_daemon() -> bool {
    let Some(pid) = daemon_pid() else { return true };
    let _ = client::ctl(t("routine.ctl_stop")); // keep: the pid wait below is the check
    let until = Instant::now() + defaults::secs("routine.stop_wait_s");
    while alive(pid) && Instant::now() < until {
        std::thread::sleep(defaults::millis("post_update.poll_ms"));
    }
    !alive(pid) || post_update::stop_pid(pid)
}

/// A daemon start of the routine: whether a daemon answered, and the child it started (held until validation ends, so its exit is
/// seen and reaped, T-355) with the file its stderr goes to.
struct Started {
    up: bool,
    child: Option<std::process::Child>,
    stderr: PathBuf,
}

/// The two ways the routine starts a daemon, replaceable in tests: `ask` the service manager (true when it accepted; the real one
/// asks only when the unit runs the target engine, see [`ask_unit`]) and `spawn` the target engine as the routine's own child.
struct Starter<'a> {
    ask: &'a dyn Fn(&Target) -> bool,
    spawn: &'a dyn Fn(&Target, Option<std::fs::File>) -> Option<std::process::Child>,
    up: &'a dyn Fn() -> bool,
}

/// The real ask: only when the service unit runs the binary just installed (`tg.engine`), so the manager starts the very binary being
/// validated; [`crate::setup::supervise::kickstart_with`] then makes its own checks (switch, test home, unit current). The routine's
/// launcher always sets the state directory and the plugin root (`AH_ENGINE_DIR`, `AH_ENGINE_PLUGIN_ROOT`), which the unit does not
/// carry: each is let through only when it names what the unit's daemon uses anyway ([`unit_uses`]); any other override, or one of
/// these naming something else, still makes the routine spawn the daemon itself.
fn ask_unit(tg: &Target) -> bool {
    if !crate::setup::units::unit_runs(&tg.engine) {
        return false;
    }
    let home = defaults::env_var("home").unwrap_or_default();
    let mut daemon_roots: Vec<PathBuf> = crate::bootstrap::recorded_root().into_iter().collect();
    daemon_roots.extend(roots_of_live_hooks(&home).0);
    crate::setup::supervise::kickstart_with(true, &|k, v| unit_uses(&home, &daemon_roots, k, v))
}

/// Whether the variable `name` set to `value` names what the unit's daemon uses: the state directory (`env.dir`) when it is the
/// unit's (`paths.base_dir`/`paths.state_dir` under `home`), the plugin root (`env.plugin_root`) when it is one of `daemon_roots`:
/// the host's recorded root and its live hook roots, which no variable chooses (never the routine's own target roots, whose primary
/// entry is this very variable). Paths compare canonically; any other variable is not the unit's.
fn unit_uses(home: &str, daemon_roots: &[PathBuf], name: &str, value: &str) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).ok();
    let given = canon(Path::new(value));
    if given.is_none() || home.is_empty() {
        return false;
    }
    if name == defaults::env_name("dir") {
        return given == canon(&PathBuf::from(home).join(t("paths.base_dir")).join(t("paths.state_dir")));
    }
    if name == defaults::env_name("plugin_root") {
        return daemon_roots.iter().any(|r| canon(r) == given);
    }
    false
}

fn spawn_child(tg: &Target, file: Option<std::fs::File>) -> Option<std::process::Child> {
    client::spawn_daemon_capture(Ok(tg.engine.clone()), tg.roots.first().map(PathBuf::as_path), health::starts::reason("routine"), file)
}

fn pinged() -> bool {
    client::ping(&paths::socket()).is_some()
}

/// Start the daemon from the installed binary and wait until it answers. The service manager is asked first, the way production
/// starts the daemon: a daemon the routine spawns is its child, so the `serve` role gate walks the routine's ancestry to the agent
/// session that ran it and refuses it (exit `roles.refuse_exit`), while the unit's daemon is the service manager's child. After the
/// manager accepted, nothing is spawned (a second, unsupervised daemon would be the one validated). Otherwise the routine spawns
/// the child itself: it is kept and its stderr goes to `routine.daemon_stderr_file` (emptied first); the wait ends early when the
/// child has already exited with a failure.
fn start_daemon(tg: &Target) -> Started {
    start_daemon_with(tg, &Starter { ask: &ask_unit, spawn: &spawn_child, up: &pinged })
}

fn start_daemon_with(tg: &Target, s: &Starter) -> Started {
    let stderr = tg.state.join(t("routine.daemon_stderr_file"));
    if (s.up)() {
        return Started { up: true, child: None, stderr };
    }
    let until = Instant::now() + defaults::secs("routine.start_wait_s");
    let wait = |child: &mut Option<std::process::Child>| {
        while Instant::now() < until {
            if (s.up)() {
                return true;
            }
            // a failed exit ends the wait; an exit 0 is a start that lost the lock to a daemon already starting (the service
            // manager's), which may still come up: the wait goes on
            if child.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_some_and(|st| !st.success())) {
                break;
            }
            std::thread::sleep(defaults::millis("post_update.poll_ms"));
        }
        (s.up)()
    };
    if (s.ask)(tg) {
        health::log_event(t("routine.child_log_kind"), t("routine.word_unit_asked"), &tg.engine.display().to_string());
        let up = wait(&mut None);
        return Started { up, child: None, stderr };
    }
    let file = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&stderr);
    let file = crate::discard::logged_ok("routine_daemon_stderr", file); // keep: no file, the start still runs (its stderr is then discarded)
    let mut child = (s.spawn)(tg, file);
    let up = wait(&mut child);
    Started { up, child, stderr }
}

/// The last `routine.stderr_tail_chars` characters of `text`, one line (newlines as `routine.tail_line_sep`).
fn stderr_tail(text: &str) -> String {
    let n = defaults::num("routine.stderr_tail_chars") as usize;
    let chars: Vec<char> = text.trim().chars().collect();
    chars.iter().skip(chars.len().saturating_sub(n)).collect::<String>().replace('\n', t("routine.tail_line_sep"))
}

/// How an exit status is told: a code (`routine.status_code`) or a signal (`routine.status_signal`).
fn exit_words(st: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (st.code(), st.signal()) {
        (Some(c), _) => defaults::render("routine.status_code", &[("code", &c)]),
        (None, Some(s)) => defaults::render("routine.status_signal", &[("signal", &s)]),
        (None, None) => String::new(),
    }
}

/// What became of the daemon a start launched, once validation is over.
struct Observed {
    /// Its state, exit status and stderr tail, as JSON for the result.
    value: Value,
    /// The problem when it exited with a failure (a non-zero code or a signal: an exit 0 is a start that found a daemon already
    /// running and left).
    problem: Option<String>,
    /// The failure was the `serve` role gate refusing the routine's spawn context (exit `roles.refuse_exit`): the environment the
    /// routine ran in, not the binary. The install is then not validated for that reason, and a rollback says so.
    refused: bool,
}

/// Logged to the engine log and said as a line either way. The child is reaped when it has exited; a running one is released (the
/// daemon outlives the routine).
fn observe_daemon(s: &mut Started, log: &mut Log) -> Observed {
    let pid = s.child.as_ref().map(std::process::Child::id);
    let status = s.child.as_mut().and_then(|c| c.try_wait().ok().flatten());
    let state = match (pid, status) {
        (None, _) => t("routine.word_child_none"),
        (Some(_), None) => t("routine.word_child_running"),
        (Some(_), Some(_)) => t("routine.word_child_exited"),
    };
    let tail = if pid.is_some() { stderr_tail(&std::fs::read_to_string(&s.stderr).unwrap_or_default()) } else { String::new() };
    let words = status.map(exit_words).unwrap_or_default();
    let detail = defaults::render("routine.child_detail", &[("pid", &pid.unwrap_or(0)), ("state", &state), ("status", &words), ("tail", &tail)]);
    health::log_event(t("routine.child_log_kind"), state, &detail);
    log.say(defaults::render("routine.line_daemon", &[("detail", &detail)]));
    let failed = status.is_some_and(|st| !st.success());
    let refused = status.and_then(|st| st.code()).is_some_and(|c| i64::from(c) == defaults::num("roles.refuse_exit") as i64);
    let key = if refused { "routine.problem_child_refused" } else { "routine.problem_child_exited" };
    let problem = failed.then(|| defaults::render(key, &[("pid", &pid.unwrap_or(0)), ("status", &words), ("tail", &tail)]));
    let value = json!({
        "pid": pid, "state": state, "up": s.up,
        "exit_code": status.and_then(|st| st.code()),
        "signal": status.and_then(|st| std::os::unix::process::ExitStatusExt::signal(&st)),
        "stderr_file": s.stderr.display().to_string(), "stderr_tail": tail,
        "refused": refused,
    });
    s.child = None;
    Observed { value, problem, refused }
}

/// The unit refresh: [`crate::setup::units::refresh_after_swap`], or a stand-in under test.
type Refresher = fn(&Path, bool) -> crate::setup::units::Report;

/// Reload the engine's service unit after its binary was swapped (T-355), and say what that did. `force` loads the agent even
/// when it is not loaded (the rollback after a refresh that failed and may have left it unloaded).
fn refresh_unit(tg: &Target, force: bool, refresh: Refresher, log: &mut Log) -> (Value, Option<String>) {
    unit_outcome(&refresh(&tg.engine, force), log)
}

/// Whether the install's unit refresh (its JSON) failed: the unload may have run and the load not, so the agent may be unloaded.
fn refresh_left_unloaded(unit: &Value) -> bool {
    unit.get("failed") == Some(&json!(true))
}

/// What a unit refresh did, as JSON for the result, and the problem when it failed (a reload that unloaded the agent and could
/// not load it again leaves no agent: the install is not OK).
fn unit_outcome(report: &crate::setup::units::Report, log: &mut Log) -> (Value, Option<String>) {
    let text = report.to_text().replace('\n', t("routine.refresh_line_sep"));
    if !text.is_empty() {
        log.say(defaults::render("routine.line_unit_refresh", &[("text", &text)]));
    }
    (report.to_json(), report.failed.then(|| defaults::render("routine.problem_unit_refresh", &[("text", &text)])))
}

fn integrity_accept(tg: &Target, scratch: &Path) {
    if tg.hook.is_file() {
        let envs = tg
            .roots
            .first()
            .map(|r| {
                vec![
                    (defaults::env_name("plugin_root").to_string(), r.display().to_string()),
                    (defaults::env_name("dir").to_string(), tg.state.display().to_string()),
                    (defaults::env_name("home").to_string(), defaults::env_var("home").unwrap_or_default()),
                ]
            })
            .unwrap_or_default();
        let args: Vec<&str> = defaults::list("routine.integrity_accept_args");
        let _ = run(&tg.hook, &args, &envs, defaults::secs("routine.call_timeout_s"), scratch, None); // keep: the next integrity check records it if this one could not
    }
}

// ---- pre-check ------------------------------------------------------------------------------------------------------------

struct Pre {
    problems: Vec<String>,
    version: String,
    /// The version stamps the new thin client and dashboard report (empty when not part of the set).
    hook_version: String,
    web_version: String,
    /// The lowest client and dashboard versions the new engine serves (`version --json` `compat`); empty when it did not say.
    hook_min: String,
    web_min: String,
    sha: String,
}

fn precheck(o: &Opts, src: &Source, tg: &Target, scratch: &Path, log: &mut Log) -> Pre {
    let mut pre = Pre {
        problems: Vec::new(),
        version: String::new(),
        hook_version: String::new(),
        web_version: String::new(),
        hook_min: String::new(),
        web_min: String::new(),
        sha: sha_of(&src.engine).unwrap_or_default(),
    };
    let limit = defaults::secs("routine.call_timeout_s");
    let envs = scratch_env(scratch, src.tree.as_deref().or(tg.roots.first().map(PathBuf::as_path)));
    let v = run(&src.engine, &["version"], &envs, limit, scratch, None);
    pre.version = first_line(&v.out);
    if v.code != Some(0) || !pre.version.starts_with(|c: char| c.is_ascii_digit()) {
        pre.problems.push(defaults::render("routine.problem_new_binary", &[("path", &src.engine.display()), ("got", &pre.version)]));
        return pre;
    }
    log.say(defaults::render("routine.line_new_binary", &[("path", &src.engine.display()), ("version", &pre.version), ("sha", &short(&pre.sha))]));
    let facts = run(&src.engine, &["version", "--json"], &envs, limit, scratch, None);
    if let Ok(j) = serde_json::from_str::<Value>(facts.out.trim()) {
        pre.hook_min = j["compat"]["hook_min"].as_str().unwrap_or_default().to_string();
        pre.web_min = j["compat"]["web_min"].as_str().unwrap_or_default().to_string();
    }
    if let Some(h) = &src.hook {
        let args: Vec<&str> = defaults::list("routine.hook_version_args");
        let r = run(h, &args, &[], limit, scratch, None);
        if r.code != Some(0) {
            pre.problems.push(defaults::render("routine.problem_new_hook", &[("path", &h.display()), ("got", &first_line(&r.out))]));
        } else {
            pre.hook_version = first_line(&r.out);
            log.say(defaults::render("routine.line_new_hook", &[("path", &h.display()), ("version", &pre.hook_version)]));
        }
    }
    if let Some(w) = &src.web {
        let args: Vec<&str> = defaults::list("routine.web_version_args");
        let r = run(w, &args, &[], limit, scratch, None);
        if r.code != Some(0) {
            pre.problems.push(defaults::render("routine.problem_new_web", &[("path", &w.display()), ("got", &first_line(&r.out))]));
        } else {
            pre.web_version = first_line(&r.out);
            log.say(defaults::render("routine.line_new_web", &[("path", &w.display()), ("version", &pre.web_version)]));
        }
    }
    if let Some(tree) = &src.tree {
        let args = defaults::list("routine.audit_args");
        let root = tree.display().to_string();
        let args: Vec<String> = args.iter().map(|a| a.replace(t("routine.root_token"), &root)).collect();
        let argr: Vec<&str> = args.iter().map(String::as_str).collect();
        let a = run(&src.engine, &argr, &envs, limit, scratch, None);
        match a.code {
            Some(0) => log.say(defaults::render("routine.line_audit_clean", &[("root", &root)])),
            Some(1) if o.leftovers => log.say(defaults::render("routine.line_audit_override", &[("root", &root)])),
            Some(1) => {
                log.say(a.out.trim_end().to_string());
                pre.problems.push(defaults::render("routine.problem_audit", &[("root", &root)]));
            }
            other => pre.problems.push(defaults::render(
                "routine.problem_audit_run",
                &[("code", &other.map_or_else(|| t("routine.no_code").to_string(), |c| c.to_string())), ("out", &first_line(&a.out))],
            )),
        }
    }
    let empty = scratch.join(t("routine.empty_toml"));
    crate::discard::harmless(std::fs::write(&empty, "")); // keep: validate only needs a readable empty file; a failure shows as a validate problem
    for (i, root) in tg.roots.iter().enumerate() {
        let sim = scratch.join(format!("sim{i}"));
        let mut copy_ok = true;
        for d in defaults::list("routine.defaults_dirs") {
            copy_ok &= copy_dir(&root.join(d), &sim.join(d)).is_ok();
        }
        if let Some(tree) = &src.tree {
            for rel in defaults_files(tree) {
                let to = sim.join(&rel);
                if !preserve_owner(root, &rel) {
                    copy_ok &= to.parent().is_none_or(|p| std::fs::create_dir_all(p).is_ok()) && std::fs::copy(tree.join(&rel), &to).is_ok();
                }
            }
        }
        if !copy_ok {
            pre.problems.push(defaults::render("routine.problem_scratch", &[("root", &root.display())]));
            continue;
        }
        let e = scratch_env(scratch, Some(&sim));
        let r = run(&src.engine, &["config", "validate", &empty.display().to_string()], &e, limit, scratch, None);
        if r.code == Some(0) {
            log.say(defaults::render("routine.line_root_ok", &[("root", &root.display())]));
        } else {
            pre.problems.push(defaults::render(
                "routine.problem_root",
                &[
                    ("root", &root.display()),
                    ("code", &r.code.map_or_else(|| t("routine.no_code").to_string(), |c| c.to_string())),
                    ("out", &first_line(&r.out)),
                ],
            ));
        }
    }
    for u in &tg.unresolved {
        pre.problems.push(defaults::render("routine.problem_live_root", &[("root", u)]));
    }
    if tg.roots.is_empty() && src.tree.is_none() {
        log.say(t("routine.line_no_roots").to_string());
    }
    pre
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        if e.file_type()?.is_file() {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

// ---- downgrade gate ---------------------------------------------------------------------------------------------------------

/// Why installing `target` over `cur` is a downgrade, or None: the plugin version decides, then (same version) the build time.
fn downgrade(cur: &Running, target_version: &str, target_built: u64, target_source: &str) -> Option<String> {
    if cur.version.is_empty() {
        return None;
    }
    match crate::component_cmp(target_version, &cur.version) {
        std::cmp::Ordering::Less => Some(t("routine.why_plugin_lower").to_string()),
        // a release (or a file) of the SAME engine version is not newer than a local or hand-installed build of it
        std::cmp::Ordering::Equal if target_source != t("routine.source_local") && (cur.source != t("routine.source_release") || cur.version.contains('+')) => {
            Some(t("routine.why_local_running").to_string())
        }
        std::cmp::Ordering::Equal if cur.built > 0 && target_built > 0 && target_built < cur.built => Some(t("routine.why_build_older").to_string()),
        _ => None,
    }
}

// ---- validation -------------------------------------------------------------------------------------------------------------

/// The guard probe: the thin client answers a force push to main with the block exit code, `routine.probe_n` times in a row.
fn guard_probe(tg: &Target, scratch: &Path) -> Option<String> {
    if !tg.hook.is_file() {
        return Some(t("routine.problem_no_hook").to_string());
    }
    let root = tg.roots.last()?;
    let payload = scratch.join(t("routine.probe_file"));
    let body = (|| -> Result<Vec<u8>, serde_json::Error> {
        let mut body: serde_json::Map<String, Value> = serde_json::from_str(t("routine.probe_payload"))?;
        body.insert("cwd".to_string(), json!(scratch));
        serde_json::to_vec(&body)
    })();
    let body = match body {
        Ok(body) => body,
        Err(error) => return Some(error.to_string()),
    };
    if let Err(error) = std::fs::write(&payload, body) {
        return Some(error.to_string());
    }
    let envs = vec![
        (defaults::env_name("home").to_string(), defaults::env_var("home").unwrap_or_default()),
        (defaults::env_name("dir").to_string(), tg.state.display().to_string()),
        (t("routine.probe_root_env").to_string(), root.display().to_string()),
    ];
    let limit = defaults::secs("routine.call_timeout_s");
    let call = || run(&tg.hook, &[t("routine.probe_event")], &envs, limit, scratch, Some(&payload)).code;
    let _ = call(); // keep: the warm-up call may start the daemon
    let n = defaults::num("routine.probe_n").max(1);
    let blocked = (0..n).filter(|_| call() == i32::try_from(defaults::num("routine.probe_block_code")).ok()).count() as u64;
    (blocked != n).then(|| defaults::render("routine.problem_probe", &[("blocked", &blocked), ("n", &n)]))
}

/// Everything that must hold after an install. Each failure is one problem text; none is a reason to stop looking.
fn validate(tg: &Target, expect_sha: &str, started_ms: u64, scratch: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    // settle: the first ticks, jobs and hooks run before the evidence is read
    std::thread::sleep(defaults::secs("routine.settle_s"));
    let post = post_update::evaluate(true, Some(expect_sha.to_string()));
    problems.extend(post.problems);
    let daemons = post_update::daemon_count();
    if daemons != 1 {
        problems.push(defaults::render("routine.problem_daemons", &[("n", &daemons)]));
    }
    if let Some(p) = guard_probe(tg, scratch) {
        problems.push(p);
    }
    let bad = defaults::list("routine.bad_event_kinds");
    let failed_codes = defaults::list("routine.failed_job_codes");
    let job_kind = t("routine.job_event_kind");
    for e in health::events().into_iter().filter(|e| e.ts >= started_ms) {
        let job_failed = e.kind == job_kind && failed_codes.contains(&e.code.as_str());
        if bad.contains(&e.kind.as_str()) || job_failed {
            problems.push(defaults::render(
                "routine.problem_event",
                &[("kind", &e.kind), ("code", &e.code), ("detail", &e.detail.chars().take(defaults::num("routine.detail_chars") as usize).collect::<String>())],
            ));
        }
    }
    let derr = tg.state.join(crate::bootstrap::ERROR_FILE);
    if let Ok(text) = std::fs::read_to_string(&derr) {
        let stamp = text.split_whitespace().next().and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
        if stamp * 1000 >= started_ms || stamp == 0 && !text.trim().is_empty() {
            // Keep the writer context even when the error itself exceeds the detail limit. Old lines have no suffix.
            let (detail, writer) = text.trim().rsplit_once("\tpid=").map(|(d, w)| (d, format!("pid={w}"))).unwrap_or((text.trim(), String::new()));
            problems.push(defaults::render(
                "routine.problem_defaults_error",
                &[("text", &detail.chars().take(defaults::num("routine.detail_chars") as usize).collect::<String>()), ("writer", &writer)],
            ));
        }
    }
    problems
}

// ---- rollback ---------------------------------------------------------------------------------------------------------------

fn latest_deploy(tg: &Target) -> Option<PathBuf> {
    let mut d: Vec<PathBuf> = std::fs::read_dir(tg.state.join(t("routine.deploys_dir")))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join(t("routine.manifest_file")).is_file())
        .collect();
    d.sort();
    d.pop()
}

/// Put the saved copies of one install back: files, then binaries (a file the install added is moved aside, never deleted).
/// `force_unit`: the install's own unit refresh failed, so the agent is loaded again whatever the probe says.
fn restore(dir: &Path, tg: &Target, scratch: &Path, force_unit: bool, log: &mut Log) -> Result<Restored, String> {
    let m: Value = std::fs::read_to_string(dir.join(t("routine.manifest_file")))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or_else(|| defaults::render("routine.msg_no_manifest", &[("dir", &dir.display())]))?;
    if !stop_daemon() {
        return Err(t("routine.msg_stop_failed").to_string());
    }
    let n = restore_files(dir, &m)?;
    integrity_accept(tg, scratch);
    log.say(defaults::render("routine.line_restored", &[("n", &n), ("dir", &dir.display())]));
    Ok(restore_unit(&m, tg, force_unit, crate::setup::units::refresh_after_swap, log))
}

/// The unit step of [`restore`]: the old binary is back at the unit's path, so it is registered again like a new one (T-355).
/// After a refresh that failed (`force`) the agent is loaded even when the probe says it is not, and even when no binary came
/// back. A failed reload is a problem of the restore.
fn restore_unit(m: &Value, tg: &Target, force: bool, refresh: Refresher, log: &mut Log) -> Restored {
    let engine = tg.engine.display().to_string();
    let swapped = m.get("bins").and_then(Value::as_array).into_iter().flatten().any(|b| b.get("dst").and_then(Value::as_str) == Some(engine.as_str()));
    let (unit, problem) = if swapped || force { refresh_unit(tg, force, refresh, log) } else { (Value::Null, None) };
    Restored { unit, problems: problem.into_iter().collect() }
}

/// What [`restore`] did after the files were back: the unit refresh's JSON and its problem (a failed reload).
struct Restored {
    unit: Value,
    problems: Vec<String>,
}

/// Restore the journal's plugin files and binaries together, including files dropped by the release.
fn restore_files(dir: &Path, manifest: &Value) -> Result<usize, String> {
    let mut n = 0;
    let aside = dir.join(t("routine.added_dir"));
    for e in manifest["entries"].as_array().into_iter().flatten().rev().chain(manifest["bins"].as_array().into_iter().flatten()) {
        let Some(dst) = e["dst"].as_str().map(PathBuf::from) else { continue };
        match e["backup"].as_str().map(PathBuf::from) {
            Some(b) if std::fs::symlink_metadata(&b).is_ok() => {
                if std::fs::symlink_metadata(&dst).is_ok_and(|m| m.is_dir()) || b.is_dir() && std::fs::symlink_metadata(&dst).is_ok() {
                    let to = aside.join(format!("{}-{}", n, dst.file_name().unwrap_or_default().to_string_lossy()));
                    sweep::move_aside(&dst, &to).map_err(|e| defaults::render("routine.msg_restore_failed", &[("path", &dst.display()), ("why", &e)]))?;
                }
                let tmp = stage_copy(&b, &dst).map_err(|e| defaults::render("routine.msg_restore_failed", &[("path", &dst.display()), ("why", &e)]))?;
                if dst.is_file() && !std::fs::symlink_metadata(&tmp).is_ok_and(|m| m.file_type().is_symlink()) {
                    std::fs::set_permissions(&tmp, std::fs::metadata(&dst).map(|m| m.permissions()).unwrap_or_else(|_| PermissionsExt::from_mode(0o755))).ok();
                }
                std::fs::rename(&tmp, &dst).map_err(|e| defaults::render("routine.msg_restore_failed", &[("path", &dst.display()), ("why", &e)]))?;
                n += 1;
            }
            Some(b) => return Err(defaults::render("routine.msg_backup_missing", &[("path", &b.display())])),
            None if std::fs::symlink_metadata(&dst).is_ok() => {
                std::fs::create_dir_all(&aside).map_err(|e| e.to_string())?;
                let to = aside.join(format!("{}-{}", n, dst.file_name().unwrap_or_default().to_string_lossy()));
                std::fs::rename(&dst, &to).map_err(|e| defaults::render("routine.msg_restore_failed", &[("path", &dst.display()), ("why", &e)]))?;
                n += 1;
            }
            None => {}
        }
    }
    Ok(n)
}

// ---- install ----------------------------------------------------------------------------------------------------------------

enum Done {
    Ok,
    Failed,
    Refused,
    Usage,
}

impl Done {
    fn code(&self) -> i32 {
        match self {
            Done::Ok => 0,
            Done::Failed => 1,
            Done::Usage => 2,
            Done::Refused => 3,
        }
    }
}

fn summary(log: &mut Log, o: &Opts, fields: Value, done: &Done) -> i32 {
    if o.json {
        let mut v = fields;
        v["ok"] = json!(matches!(done, Done::Ok));
        v["lines"] = json!(log.lines);
        let mut out = std::io::stdout().lock();
        crate::discard::harmless(writeln!(out, "{v}")); // keep: nothing to do about a closed pipe at the very end
    }
    done.code()
}

/// The words [`nothing_to_undo`] matches before any settings exist: the verb, `routine.flag_rollback` and `routine.flag_deploy`.
/// They are the routine's command-line contract with every shipped updater (`updater.live_rollback_cmd`), fixed like the engine's
/// own `--plugin-root`; a test holds them equal to the shipped keys.
pub fn undo_words() -> UndoWords {
    UndoWords { verb: "update", rollback: "--rollback", deploy: "--deploy-dir" }
}

/// The words [`undo_words`] names, one field each.
pub struct UndoWords {
    /// The command word.
    pub verb: &'static str,
    /// The rollback flag.
    pub rollback: &'static str,
    /// The deploy-dir flag.
    pub deploy: &'static str,
}

/// The status word [`nothing_to_undo`] prints before the directory when the settings that hold `routine.msg_nothing_to_undo` cannot
/// be read (one word, the shipped message's start with dashes: no text is kept in the binary).
pub fn undo_line_words() -> &'static str {
    "nothing-to-undo"
}

/// The words [`handoff_release`] matches before any settings exist: `routine.flag_handoff`, `routine.flag_lock_held`,
/// `routine.flag_from_local`, `routine.handoff_stage_prefix`, the `env.dir` variable, `updater.file_lock` and
/// `routine.lock_token_file`. The hand-off contract with the updater, held equal to the shipped keys by a test.
pub fn handoff_words() -> HandoffWords {
    HandoffWords {
        handoff: "--handoff",
        lock_held: "--lock-held",
        from_local: "--from-local",
        prefix: "stage.",
        env_dir: "AH_ENGINE_DIR",
        lock_name: "update.lock",
        holder: "holder",
    }
}

/// The words [`handoff_words`] names, one field each.
pub struct HandoffWords {
    /// The hand-off flag.
    pub handoff: &'static str,
    /// The lock-held flag.
    pub lock_held: &'static str,
    /// The from-local flag.
    pub from_local: &'static str,
    /// The stage directory name prefix.
    pub prefix: &'static str,
    /// The state-directory environment variable.
    pub env_dir: &'static str,
    /// The update lock file name.
    pub lock_name: &'static str,
    /// The lock token file name.
    pub holder: &'static str,
}

/// T-360: what a `--handoff` run was handed, decided from the words alone for an engine that cannot load the plugin's settings (it
/// exits before any run starts, or aborts later on a missing key): the lock it was named with `--lock-held` (only the state
/// directory's update lock) and the updater's stage (a real directory directly under the state directory, named with the stage
/// prefix). `None`: nothing to give back, or no explicit state directory to check the paths against.
pub fn handoff_release(p: &Parsed) -> Option<crate::handoff::Release> {
    let HandoffWords { handoff, lock_held, from_local, prefix, env_dir, lock_name, holder } = handoff_words();
    if p.command != undo_words().verb || !p.rest.iter().any(|a| a == handoff) {
        return None;
    }
    let state = std::env::var_os(env_dir).filter(|d| !d.is_empty()).map(PathBuf::from)?;
    let lock = state.join(lock_name);
    let lock = word_after(p, lock_held).is_some_and(|d| same_path(Path::new(d), &lock)).then_some(lock);
    let stage = word_after(p, from_local).map(PathBuf::from).filter(|d| stage_under(d, &state, prefix));
    let token = lock.as_deref().and_then(|l| crate::handoff::token_of(l, holder));
    (lock.is_some() || stage.is_some()).then(|| crate::handoff::Release { lock, holder: holder.to_string(), token, stage })
}

/// `update --from-local <dir>` without `--rollback`, decided from the words alone: an install of a local build. Its owner-force grant is
/// settled by the routine ([`hold_grant`]): every path of it that changes a live file passes [`grant_began_changing`] first.
pub fn is_local_install(p: &Parsed) -> bool {
    let UndoWords { verb, rollback, .. } = undo_words();
    p.command == verb && !p.rest.iter().any(|a| a == rollback) && p.rest.iter().any(|a| a == handoff_words().from_local)
}

/// [`is_local_install`] that may start on a plugin older than this engine. A new engine meets the installed plugin's defaults before
/// the tree it installs is read, and the installed plugin lacks the keys of the release being deployed, so a strict start-up would stop
/// it before the install could switch to the tree's defaults ([`defaults::init_older`]). Not when the caller named a plugin root (a
/// flag or the engine's variable): that choice is final and stays strict.
pub fn installs_a_local_tree(p: &Parsed) -> bool {
    is_local_install(p) && crate::bootstrap::explicit_root().is_none()
}

/// T-360: `update --rollback --deploy-dir <dir>` naming a directory that does not exist has nothing to undo: the install it names
/// never created its saved copy, so no live file changed. Decided from the words alone, BEFORE the settings load: an engine that
/// cannot load the plugin's settings must still answer the updater's rollback with success instead of a false restore failure.
pub fn nothing_to_undo(p: &Parsed) -> bool {
    let UndoWords { verb, rollback, deploy } = undo_words();
    p.command == verb
        && p.rest.iter().any(|a| a == rollback)
        && p.rest
            .iter()
            .position(|a| a == deploy)
            .and_then(|i| p.rest.get(i + 1))
            .map(Path::new)
            .is_some_and(|d| !d.as_os_str().is_empty() && !d.exists() && d.parent().is_some_and(Path::is_dir))
}

/// The settle requests of the owner-force grant this process consumed at the role gate ([`hold_grant`]): `(commit, refund)`, built from
/// the INSTALLED plugin's settings at the gate and sent unchanged, so the tree being installed (whose settings the install reads) can
/// never change what is sent. Emptied by whichever of [`grant_began_changing`] or [`refund_unused_grant`] settles first.
static GRANT: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// Remember the settle requests of the grant the role gate consumed for this run.
pub fn hold_grant(commit: String, refund: String) {
    *GRANT.lock().unwrap_or_else(|e| e.into_inner()) = Some((commit, refund));
}

/// The run is about to change live files: tell the daemon the grant is spent for good. Once told (or when no grant is held) it does
/// nothing; the refund then never happens, so a run that began installing cannot give its grant back. A daemon that cannot be reached
/// leaves the grant spent too (the refund is only ever sent for a run that never got here).
fn grant_began_changing() {
    let held = GRANT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((commit, _)) = held {
        drop(client::ctl_owner(&commit)); // keep: unanswered, the grant simply stays spent until it expires
    }
}

/// The run ended: when it never began changing live files, give its grant back to the owner. Called by the command line once the
/// verb returned; a run that began installing already settled it.
pub fn refund_unused_grant() {
    let held = GRANT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((_, refund)) = held {
        drop(client::ctl_owner(&refund)); // keep: unanswered (an older daemon), the grant stays spent
    }
}

/// `update --from-local <dir> | --rollback` and their flags.
pub fn run_routine(p: &Parsed) -> i32 {
    // T-360: the hand-off is read from the words first, so a run that cannot even parse still releases what it was handed
    let mut run = Run::of(p, &paths::dir());
    let o = match parse(p) {
        Ok(o) => o,
        Err(e) => {
            super::warn(&e);
            run.failed(t("routine.failure_code_usage"), &e, Value::Null);
            return Done::Usage.code();
        }
    };
    let changing = o.yes && !o.check;
    // SAFETY: getppid takes no arguments and cannot fail.
    let parent = u32::try_from(unsafe { libc::getppid() }).unwrap_or_default();
    if changing && let Err(e) = run.lock(&o, parent, &health::pid_alive, &is_client) {
        super::warn(&e);
        run.failed(t("routine.failure_code_refused"), &e, Value::Null);
        return Done::Refused.code();
    }
    let scratch = std::env::temp_dir().join(format!("{}{}", t("routine.scratch_prefix"), std::process::id()));
    if std::fs::create_dir_all(scratch.join("home")).is_err() {
        let e = defaults::render("routine.msg_scratch", &[("path", &scratch.display())]);
        super::warn(&e);
        run.failed(t("routine.failure_code_failed"), &e, Value::Null);
        return 1;
    }
    let mut log = Log { json: o.json, lines: Vec::new() };
    let (code, fields) = if o.rollback { manual_rollback(&o, &scratch, &mut log) } else { install(&o, &scratch, &mut log) };
    crate::discard::harmless(std::fs::remove_dir_all(&scratch)); // keep: our own scratch directory (created above under the temp dir)
    match code {
        // a successful install answers any earlier failed automatic update (a rollback or a check does not)
        Done::Ok if changing && !o.rollback => run.succeeded(&mut log),
        Done::Ok => {}
        Done::Refused => run.failed_with(t("routine.failure_code_refused"), &fields, &mut log),
        Done::Usage => run.failed_with(t("routine.failure_code_usage"), &fields, &mut log),
        Done::Failed => run.failed_with(t("routine.failure_code_failed"), &fields, &mut log),
    }
    let exit = summary(&mut log, &o, fields, &code);
    drop(run); // releases the stage and the lock only now, after the record was written under it
    exit
}

// ---- the shared update lock and the hand-off (T-360) ----------------------------------------------------------------------

/// One routine run's hold on the shared update lock (`<state>/<updater.file_lock>`, the thin client's updater's lock: a directory
/// holding one `routine.lock_token_file` whose text, `<pid> <nonce>`, names its holder) and, on a `--handoff` run, the updater's
/// stage. Dropping it releases what it owns: the stage first, then the lock while its holder text is still the one it holds.
struct Run {
    state: PathBuf,
    lock: PathBuf,
    holder: &'static str,
    /// The holder text the lock is released against: written by this run when it took the lock, read when it was handed over.
    token: Option<String>,
    /// The lock is ours to release: we took it, or a `--handoff` caller named it with `--lock-held`.
    own: bool,
    /// The --from-local directory a `--handoff` run removes at its end, already checked to be the updater's stage.
    stage: Option<PathBuf>,
    /// The failure record may be written: an automatic (`--auto`) run that holds the lock.
    records: bool,
    /// The failure record's channel: `--channel`, else the configured one.
    channel: String,
}

/// The value after `name` in the words of the call.
fn word_after<'a>(p: &'a Parsed, name: &str) -> Option<&'a String> {
    p.rest.iter().position(|a| a == name).and_then(|i| p.rest.get(i + 1))
}

/// The same path, compared through symlinks when both exist.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// `dir` is a stage: directly under `state`, a real directory (not a link), named `prefix`... (no settings read: the words-only
/// release uses it too).
fn stage_under(dir: &Path, state: &Path, prefix: &str) -> bool {
    let named = dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() > prefix.len() && n.starts_with(prefix));
    let real = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    let under = match (dir.parent().map(std::fs::canonicalize), std::fs::canonicalize(state)) {
        (Some(Ok(parent)), Ok(state)) => parent == state,
        _ => false,
    };
    named && real && under
}

/// Whether an executable file name is the thin client (`rollback.client`), also after an update replaced its file under the running
/// process: Linux then reports `<name> (deleted)`, and a kept previous copy is `<name>.<suffix>`.
fn is_client_name(name: &str) -> bool {
    let client = t("rollback.client");
    let name = name.strip_suffix(" (deleted)").unwrap_or(name);
    name == client || name.strip_prefix(client).is_some_and(|rest| rest.starts_with('.'))
}

/// Whether the process `parent` runs the thin client's executable.
fn is_client(parent: u32) -> bool {
    crate::procid::exe(parent).is_some_and(|exe| exe.file_name().and_then(|n| n.to_str()).is_some_and(is_client_name))
}

/// The pid an updater wrote into the name of `dir`: `<prefix><anything>-<pid>` or `<prefix><pid>`.
fn named_pid(dir: &Path, prefix: &str) -> Option<u32> {
    let rest = dir.file_name()?.to_str()?.strip_prefix(prefix)?;
    rest.rsplit_once('-').map_or(rest, |(_, pid)| pid).parse().ok()
}

/// This process's holder text for the update lock: `<pid> <nonce>`.
fn holder_token() -> String {
    format!("{} {}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()))
}

impl Run {
    fn of(p: &Parsed, state: &Path) -> Run {
        let lock = state.join(defaults::text("updater.file_lock"));
        let holder = t("routine.lock_token_file");
        let handoff = p.rest.iter().any(|a| a == flag("handoff"));
        let named = word_after(p, flag("lock_held")).is_some_and(|d| same_path(Path::new(d), &lock));
        let stage = word_after(p, flag("from_local")).map(PathBuf::from).filter(|d| handoff && stage_under(d, state, t("routine.handoff_stage_prefix")));
        let auto = p.rest.iter().any(|a| a == flag("auto"));
        let channel = word_after(p, flag("channel")).filter(|c| is_channel(c)).cloned().unwrap_or_else(super::update::configured_channel);
        let own = handoff && named;
        // a handed lock becomes this run's: its holder file now names this process, so the updater that handed it over and exits
        // (a dead pid) does not make it stale while the run goes on; kept as it was if it cannot be written
        let token = if own && lock.is_dir() {
            let ours = holder_token();
            std::fs::write(lock.join(holder), &ours).map_or_else(|_| crate::handoff::token_of(&lock, holder), |()| Some(ours))
        } else {
            None
        };
        let run = Run { state: state.to_path_buf(), lock, holder, token, own, stage, records: auto && own, channel };
        run.arm();
        run
    }

    /// What this run gives back when it ends.
    fn release(&self) -> crate::handoff::Release {
        crate::handoff::Release {
            lock: self.own.then(|| self.lock.clone()),
            holder: self.holder.to_string(),
            token: self.token.clone(),
            stage: self.stage.clone(),
        }
    }

    /// Register the release for an abort on a defaults fault, which skips `Drop` (nothing to register: clear it).
    fn arm(&self) {
        let r = self.release();
        crate::handoff::arm((r.lock.is_some() || r.stage.is_some()).then_some(r));
    }

    /// The process that started this run (`parent`) holds the lock and proves it. A lock with a holder file: only when its text
    /// names `parent`. One without (an updater released before the holder file): a path it handed over carries its pid (the
    /// transaction `<state>/<routine.deploys_dir>/<updater.live_deploy_prefix><nonce>-<pid>` or the stage inside its scratch
    /// directory `<state>/<updater.tmp_prefix><pid>/`), or that scratch directory exists, made under the lock ([`Run::scratch_of`]), or, the legacy path that released clients need, `parent` is the thin client
    /// (`is_client`), told as such.
    fn caller_holds(&self, o: &Opts, parent: u32, is_client: &dyn Fn(u32) -> bool) -> bool {
        if parent <= 1 || !self.lock.is_dir() {
            return false;
        }
        if let Some(token) = crate::handoff::token_of(&self.lock, self.holder) {
            return crate::handoff::token_pid(&token) == Some(parent);
        }
        let deploy = o.deploy.as_deref().is_some_and(|d| {
            d.parent().is_some_and(|dir| same_path(dir, &self.state.join(t("routine.deploys_dir"))))
                && named_pid(d, defaults::text("updater.live_deploy_prefix")) == Some(parent)
        });
        let scratch =
            o.from.as_deref().and_then(Path::parent).is_some_and(|dir| {
                dir.parent().is_some_and(|s| same_path(s, &self.state)) && named_pid(dir, defaults::text("updater.tmp_prefix")) == Some(parent)
            });
        if deploy || scratch {
            return true;
        }
        if self.scratch_of(parent) {
            super::warn(&defaults::render("routine.msg_lock_legacy_scratch", &[("lock", &self.lock.display())]));
            return true;
        }
        let legacy = is_client(parent);
        if legacy {
            super::warn(&defaults::render("routine.msg_lock_legacy_caller", &[("lock", &self.lock.display())]));
        }
        legacy
    }

    /// The legacy shell updater's proof (it predates the holder file and names no path of its own): `parent`'s scratch directory
    /// `<state>/<updater.tmp_prefix><parent>` is a real directory made no earlier than the lock. Both updaters create it only
    /// after taking the lock, so a leftover from before the lock proves nothing.
    fn scratch_of(&self, parent: u32) -> bool {
        let dir = self.state.join(format!("{}{parent}", defaults::text("updater.tmp_prefix")));
        // the time a directory was MADE, not last written: the legacy updater keeps writing into its scratch directory after a second
        // updater took its lock as stale, and those writes must not make the old run look as if it began under the new lock. Where the
        // platform records no creation time the modification time stands in (the pre-existing, weaker proof).
        let made = |p: &Path| {
            std::fs::symlink_metadata(p)
                .and_then(|m| if m.is_dir() { m.created().or_else(|_| m.modified()) } else { Err(std::io::ErrorKind::NotADirectory.into()) })
        };
        matches!((made(&dir), made(&self.lock)), (Ok(made), Ok(lock)) if made >= lock)
    }

    /// Hold the lock for a changing run: the caller's (`--lock-held`, which must name it exactly, or proven by
    /// [`Run::caller_holds`]), else take it; a stale one is taken over only after that proof failed.
    fn lock(&mut self, o: &Opts, parent: u32, alive: &dyn Fn(u32) -> bool, is_client: &dyn Fn(u32) -> bool) -> Result<(), String> {
        let shown = self.lock.display().to_string();
        if let Some(given) = &o.lock_held {
            if !same_path(given, &self.lock) {
                return Err(defaults::render("routine.msg_lock_held_mismatch", &[("given", &given.display()), ("lock", &shown)]));
            }
            return Ok(());
        }
        if self.caller_holds(o, parent, is_client) {
            return Ok(());
        }
        if let Some(parent) = self.lock.parent() {
            crate::discard::harmless(std::fs::create_dir_all(parent)); // keep: the create below reports the failure
        }
        if self.take(o) || (self.break_stale(alive) && self.take(o)) {
            return Ok(());
        }
        Err(defaults::render("routine.msg_lock_busy", &[("lock", &shown)]))
    }

    /// Create the lock and write this run's holder text into it.
    fn take(&mut self, o: &Opts) -> bool {
        if std::fs::create_dir(&self.lock).is_err() {
            return false;
        }
        let token = holder_token();
        if std::fs::write(self.lock.join(self.holder), &token).is_err() {
            crate::discard::harmless(std::fs::remove_dir(&self.lock)); // keep: the lock we just created, given back unused
            return false;
        }
        self.token = Some(token);
        self.own = true;
        self.records = o.auto;
        self.arm();
        true
    }

    /// Remove a stale lock: its holder's pid is gone (or it held it past `routine.lock_live_holder_max_s`, a reused pid); a lock
    /// with no holder text is stale past `updater.stale_lock_s`. The holder text is checked again right before the removal.
    fn break_stale(&self, alive: &dyn Fn(u32) -> bool) -> bool {
        let age = std::fs::metadata(&self.lock).and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok());
        let older = |key: &str| age.is_some_and(|a| a > defaults::secs(key));
        let seen = crate::handoff::token_of(&self.lock, self.holder);
        let stale = match seen.as_deref().and_then(crate::handoff::token_pid) {
            Some(pid) => !alive(pid) || older("routine.lock_live_holder_max_s"),
            None => older("updater.stale_lock_s"),
        };
        if !stale || crate::handoff::token_of(&self.lock, self.holder) != seen {
            return false;
        }
        if seen.is_some() {
            crate::discard::harmless(std::fs::remove_file(self.lock.join(self.holder))); // keep: a stale holder's file; the rmdir below decides
        }
        std::fs::remove_dir(&self.lock).is_ok()
    }

    /// A failed run before any install step: record it (an automatic run holding the lock only).
    fn failed(&self, code: &str, detail: &str, target: Value) {
        if self.records {
            self.write(code, detail, target, Value::Null, t("routine.failure_state_unchanged"), None);
        }
    }

    /// A finished run that failed: record it with what the routine's report says.
    fn failed_with(&self, code: &str, fields: &Value, log: &mut Log) {
        if !self.records {
            return;
        }
        let state = failure_state(fields);
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_string);
        let detail = fields
            .get("problems")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| text("refused"))
            .or_else(|| text("error"))
            .or_else(|| log.lines.last().cloned())
            .unwrap_or_default();
        let version = |end: &str| fields.pointer(&format!("/{end}/version")).cloned().unwrap_or(Value::Null);
        self.write(code, &detail, version("to"), version("from"), state, Some(log));
    }

    fn write(&self, code: &str, detail: &str, target: Value, running: Value, state: &str, log: Option<&mut Log>) {
        let detail: String = detail.chars().take(defaults::num("routine.failure_detail_chars") as usize).collect();
        let roots: Vec<String> = plugin_roots().iter().map(|r| r.display().to_string()).collect();
        let subject = json!({
            "channel": self.channel, "target": target, "running": running, "phase": t("routine.failure_phase"), "reason_code": code,
            "detail": detail, "roots": roots, "state": state, "log": self.state.join(defaults::text("updater.file_log")).display().to_string(),
        });
        let file = crate::health::update_failure::path();
        let line = match crate::health::update_failure::record(subject.as_object().unwrap_or(&serde_json::Map::new()), now_s()) {
            Ok(_) => defaults::render("routine.msg_failure_recorded", &[("file", &file.display()), ("reason", &detail)]),
            Err(e) => defaults::render("routine.msg_record_failed", &[("why", &e)]),
        };
        match log {
            Some(l) => l.say(line),
            None => super::warn(&line),
        }
    }

    /// A successful install: the failure record, if any, no longer applies.
    fn succeeded(&self, log: &mut Log) {
        if let Err(e) = crate::health::update_failure::clear() {
            log.say(defaults::render("routine.msg_record_failed", &[("why", &e)]));
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        crate::handoff::arm(None);
        crate::handoff::release(&self.release());
    }
}

fn manual_rollback(o: &Opts, scratch: &Path, log: &mut Log) -> (Done, Value) {
    let tg = resolve_target();
    let Some(dir) = o.deploy.clone().or_else(|| latest_deploy(&tg)) else {
        log.say(defaults::render("routine.msg_no_deploy", &[("dir", &tg.state.join(t("routine.deploys_dir")).display())]));
        return (Done::Failed, json!({"action": "rollback"}));
    };
    if o.deploy.is_some() && !dir.exists() {
        // the named install never made its saved copy: nothing changed, nothing to undo (the same answer as before the settings load)
        log.say(defaults::render("routine.msg_nothing_to_undo", &[("dir", &dir.display())]));
        return (Done::Ok, json!({"action": "rollback", "deploy": dir.display().to_string(), "no_mutation": true}));
    }
    if !dir.is_dir() {
        log.say(defaults::render("routine.msg_no_deploy", &[("dir", &dir.display())]));
        return (Done::Failed, json!({"action": "rollback", "deploy": dir.display().to_string()}));
    }
    log.say(defaults::render("routine.line_rollback_plan", &[("dir", &dir.display())]));
    if !o.yes {
        log.say(t("routine.line_dry").to_string());
        return (Done::Ok, json!({"action": "rollback", "dry_run": true, "deploy": dir.display().to_string()}));
    }
    if let Some(m) = root_warning() {
        log.say(m); // a rollback restores files and the version fields: a root conflict is told, never a reason to leave a broken install
    }
    // An explicitly identified install can be interrupted before it prepares its commit. No live files changed in that state.
    if o.deploy.is_some() {
        let manifest = dir.join(t("routine.manifest_file"));
        let unprepared = match std::fs::read_to_string(&manifest) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => dir.is_dir(),
            Ok(text) => serde_json::from_str::<Value>(&text).is_ok_and(|m| m["prepared"] == false),
            _ => false,
        };
        if unprepared {
            return (Done::Ok, json!({"action": "rollback", "deploy": dir.display().to_string(), "no_mutation": true}));
        }
    }
    let hold = Hold::take(&tg);
    let started = health::now_ms();
    match restore(&dir, &tg, scratch, false, log) {
        Ok(back) => {
            drop(hold); // the guards must answer during the validation below: the hold makes every hook pass through
            let mut daemon = start_daemon(&tg); // validation below reports a daemon that did not come up
            let sha = sha_of(&tg.engine).unwrap_or_default();
            let mut doctor_skipped = 0;
            let mut problems = back.problems;
            problems.extend(verify_installed(&tg, None, scratch, &defaults::env_var("home").unwrap_or_default(), &mut doctor_skipped, log));
            problems.extend(validate(&tg, &sha, started, scratch));
            let seen = observe_daemon(&mut daemon, log);
            problems.extend(seen.problem);
            for pr in &problems {
                log.say(defaults::render("routine.line_problem", &[("text", pr)]));
            }
            if seen.refused {
                log.say(defaults::render("routine.line_rollback_env", &[("sha", &short(&sha))]));
            }
            let (refused, seen) = (seen.refused, seen.value);
            if problems.is_empty() {
                // the record says what is installed now: what the restored install had been before (its manifest's `from`)
                let from = std::fs::read_to_string(dir.join(t("routine.manifest_file")))
                    .ok()
                    .and_then(|m| serde_json::from_str::<Value>(&m).ok())
                    .map(|m| m["from"].clone())
                    .unwrap_or(Value::Null);
                let record = with_recorded_root(
                    json!({
                        "version": from["version"], "sha": sha, "source": from["source"].as_str().unwrap_or(t("routine.source_manual")),
                        "time": now_s(), "built_at": mtime_s(&tg.engine), "rolled_back_from": dir.display().to_string(),
                    }),
                    o.auto,
                    log,
                );
                if let Err(e) = write_record(&record) {
                    log.say(defaults::render("routine.msg_record_failed", &[("why", &e)]));
                }
                log.say(defaults::render("routine.line_rollback_ok", &[("sha", &short(&sha))]));
            }
            (
                if problems.is_empty() { Done::Ok } else { Done::Failed },
                json!({"action": "rollback", "deploy": dir.display().to_string(), "problems": problems, "sha": sha, "doctor_skipped": doctor_skipped, "daemon": seen, "unit_refresh": back.unit, "not_validated": not_validated(refused)}),
            )
        }
        Err(e) => {
            log.say(defaults::render("routine.line_rollback_failed", &[("why", &e)]));
            (Done::Failed, json!({"action": "rollback", "error": e}))
        }
    }
}

fn install(o: &Opts, scratch: &Path, log: &mut Log) -> (Done, Value) {
    let src = match resolve_source(o) {
        Ok(s) => s,
        Err(e) => {
            log.say(e);
            return (Done::Usage, json!({"action": "install"}));
        }
    };
    // T-355: a new engine reads the keys of its own release. The install runs on the settings of the tree it installs, not the
    // live plugin's, unless the caller named a root (`--plugin-root`, the engine's root variable). The role gate has already judged
    // this call by the INSTALLED plugin (#1282), so the tree's files never decide who may run it.
    // Only a local source tree switches (a release carries its own keys in the binary's bundle). The targets are resolved
    // BEFORE the switch: inside it the active root is the tree, which is never a target, so the boot root would drop out.
    let boot = resolve_target();
    let local = o.source == t("routine.source_local");
    if let Some(tree) = tree_settings_root(src.tree.as_deref(), !local || crate::bootstrap::explicit_root().is_some(), defaults::root().as_deref()) {
        let shown = tree.display().to_string();
        let tg = boot.clone();
        match defaults::with_root(&tree, None, || {
            log.say(defaults::render("routine.line_tree_defaults", &[("path", &shown)]));
            install_from(o, &src, tg, scratch, log)
        }) {
            Ok(done) => return done,
            Err(e) => log.say(defaults::render("routine.line_tree_defaults_failed", &[("path", &shown), ("why", &e)])),
        }
    }
    install_from(o, &src, boot, scratch, log)
}

/// The plugin tree whose settings the install runs on: the tree being installed, when the caller named no root and it is not
/// already the active one. `keep` (a named root, or a source that is not a local tree) keeps the active settings. `None`: they stay.
fn tree_settings_root(tree: Option<&Path>, keep: bool, active: Option<&Path>) -> Option<PathBuf> {
    let tree = std::fs::canonicalize(tree?).ok()?;
    let same = active.and_then(|a| std::fs::canonicalize(a).ok()).as_ref() == Some(&tree);
    (!keep && !same).then_some(tree)
}

/// The install targets: `tg` (resolved on the boot settings) without the tree being installed (the installer may run against it).
fn install_targets(mut tg: Target, tree: Option<&Path>) -> Target {
    if let Some(tree) = tree.and_then(|t| std::fs::canonicalize(t).ok()) {
        tg.roots.retain(|r| std::fs::canonicalize(r).ok().as_ref() != Some(&tree));
    }
    tg
}

fn install_from(o: &Opts, src: &Source, tg: Target, scratch: &Path, log: &mut Log) -> (Done, Value) {
    let tg = install_targets(tg, src.tree.as_deref());
    let pre = precheck(o, src, &tg, scratch, log);
    let cur = running(&tg, scratch);
    // only a build directory keeps the time its binary was built; an unpacked release or a staged copy carries the time it was written
    let new_built = if o.source == t("routine.source_local") { mtime_s(&src.engine) } else { 0 };
    let head = json!({"action": "install", "source": o.source, "from": {"version": cur.version, "sha": cur.sha, "source": cur.source}, "to": {"version": pre.version, "sha": pre.sha}});
    log.say(defaults::render(
        "routine.line_running",
        &[("version", &cur.version), ("sha", &cur.sha.as_deref().map_or_else(String::new, short)), ("source", &cur.source)],
    ));
    if !pre.problems.is_empty() {
        for pr in &pre.problems {
            log.say(defaults::render("routine.line_problem", &[("text", pr)]));
        }
        log.say(t("routine.line_check_failed").to_string());
        return (Done::Failed, json!({"action": "install", "problems": pre.problems}));
    }
    if let Some(m) = root_refusal() {
        log.say(m.clone());
        return (Done::Failed, json!({"action": "install", "problems": [m]}));
    }
    // a set to install is one build: no uncommitted changes in it, and one version stamp across engine, client and dashboard
    let set: Vec<(&str, &str)> = [
        (t("routine.word_engine"), pre.version.as_str()),
        (t("routine.word_hook"), pre.hook_version.as_str()),
        (t("routine.word_web"), pre.web_version.as_str()),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect();
    let dirty = set.iter().filter(|(_, v)| v.ends_with(t("routine.dirty_suffix"))).map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>();
    if !dirty.is_empty() {
        let msg = defaults::render("routine.msg_dirty", &[("which", &dirty.join(", ")), ("flag", &flag("force"))]);
        if lifted(o, Refusal::Dirty, &pre.version).is_none() {
            log.say(msg);
            return (Done::Refused, json!({"action": "install", "refused": "dirty", "which": dirty}));
        }
        log.say(defaults::render("routine.line_dirty_forced", &[("which", &dirty.join(", "))]));
    }
    // each part has its own version: the set must satisfy the minimums the new engine declares of the client and the dashboard
    let (eng, hook, web) = (t("compat.part_engine"), t("compat.part_hook"), t("compat.part_web"));
    let incompatible: Vec<String> = [
        crate::compat::check(eng, &pre.version, hook, &pre.hook_min, &pre.hook_version),
        crate::compat::check(eng, &pre.version, web, &pre.web_min, &pre.web_version),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !incompatible.is_empty() {
        let list = incompatible.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n");
        let msg = defaults::render("routine.msg_mismatch", &[("set", &list), ("flag", &flag("force"))]);
        if lifted(o, Refusal::Mismatch, &pre.version).is_none() {
            log.say(msg);
            return (Done::Refused, json!({"action": "install", "refused": "mismatch", "problems": incompatible}));
        }
        log.say(defaults::render("routine.line_mismatch_forced", &[]));
    }
    if !cur.version.is_empty() && crate::legacy_scheme(&cur.version) && !crate::legacy_scheme(&pre.version) {
        log.say(defaults::render("routine.line_legacy_scheme", &[("running", &cur.version), ("target", &pre.version)]));
    }
    if let Some(why) = downgrade(&cur, &pre.version, new_built, &o.source) {
        let msg = defaults::render("routine.msg_downgrade", &[("running", &cur.version), ("target", &pre.version), ("why", &why), ("flag", &flag("force"))]);
        match lifted(o, Refusal::Downgrade, &pre.version) {
            None => {
                log.say(msg);
                return (Done::Refused, json!({"action": "install", "refused": "downgrade", "running": cur.version, "target": pre.version}));
            }
            Some(Lift::Forced) => log.say(defaults::render("routine.line_downgrade_forced", &[("running", &cur.version), ("target", &pre.version)])),
            Some(Lift::Allowed) => log.say(defaults::render(
                "routine.line_downgrade_allowed",
                &[("running", &cur.version), ("target", &pre.version), ("flag", &flag("allow_downgrade"))],
            )),
        }
    }
    let same = cur.sha.as_deref() == Some(pre.sha.as_str());
    if o.check || !o.yes {
        log.say(defaults::render(
            if o.check { "routine.line_check_ok" } else { "routine.line_dry_plan" },
            &[("roots", &tg.roots.len()), ("same", &if same { t("routine.word_same") } else { "" })],
        ));
        sweep::run(src.tree.as_deref(), &tg.roots, true, true, &mut |l| log.say(l));
        return (
            Done::Ok,
            json!({"action": "install", "dry_run": true, "plan": {"roots": tg.roots.len(), "same_binary": same}, "from": head["from"], "to": head["to"]}),
        );
    }
    do_install(o, src, &tg, &pre, &cur, same, new_built, scratch, log, head)
}

/// Allocate a transaction identity exclusively. Explicit paths resolve the existing parent before creating a new directory.
fn create_deploy_dir(explicit: Option<&Path>, tg: &Target, ts: u64, sha: &str) -> std::io::Result<PathBuf> {
    let dir = if let Some(path) = explicit {
        if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, path.display().to_string()));
        }
        let name = path.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, path.display().to_string()))?;
        std::fs::canonicalize(path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, path.display().to_string()))?)?.join(name)
    } else {
        let parent = tg.state.join(t("routine.deploys_dir"));
        std::fs::create_dir_all(&parent)?;
        parent.join(format!("{ts:012}-{}", short(sha)))
    };
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

#[allow(clippy::too_many_arguments)]
fn do_install(
    o: &Opts,
    src: &Source,
    tg: &Target,
    pre: &Pre,
    cur: &Running,
    same: bool,
    new_built: u64,
    scratch: &Path,
    log: &mut Log,
    head: Value,
) -> (Done, Value) {
    let ts = now_s();
    // everything above only read; the deploy journal is the first live change, and from here the owner's grant is spent for good
    grant_began_changing();
    let jdir = match create_deploy_dir(o.deploy.as_deref(), tg, ts, &pre.sha) {
        Ok(dir) => dir,
        Err(e) => {
            log.say(defaults::render("routine.msg_stage_failed", &[("path", &o.deploy.as_deref().unwrap_or(&tg.state).display()), ("why", &e)]));
            return (Done::Failed, head);
        }
    };
    let mut j = Journal { dir: jdir.clone(), entries: Vec::new() };
    let mut pending = head.clone();
    pending["prepared"] = json!(false);
    if let Err(e) = j.write(&pending) {
        log.say(defaults::render("routine.msg_stage_failed", &[("path", &jdir.display()), ("why", &e)]));
        return (Done::Failed, head);
    }
    let mut bins: Vec<Value> = Vec::new();
    let mut staged: Vec<Staged> = Vec::new();
    // plugin files first, into every root; then the binaries
    let mut changed = 0;
    for root in &tg.roots {
        if let Some(tree) = &src.tree {
            let mut files = defaults_files(tree);
            let rest: Vec<PathBuf> = tree_files(tree).into_iter().filter(|r| !files.contains(r)).collect();
            files.extend(rest);
            let retired = match stage_extras(tree, root, &tg.state, &mut j, &mut staged) {
                Ok(n) => n,
                Err(e) => {
                    unstage(&staged);
                    log.say(e);
                    return (Done::Failed, head);
                }
            };
            match stage_tree(tree, root, &files, &mut j, &mut staged) {
                Ok(n) => changed += n + retired,
                Err(e) => {
                    unstage(&staged);
                    log.say(e);
                    return (Done::Failed, head);
                }
            }
        }
    }
    log.say(defaults::render("routine.line_staged", &[("files", &changed), ("roots", &tg.roots.len())]));
    let stage_bin = |from: &Path, to: &Path, bins: &mut Vec<Value>, staged: &mut Vec<Staged>| -> Result<(), String> {
        let backup = jdir.join(to.file_name().unwrap_or_default());
        let had = to.is_file();
        if had {
            std::fs::copy(to, &backup).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &backup.display()), ("why", &e)]))?;
        }
        let tmp = stage_copy(from, to).map_err(|e| defaults::render("routine.msg_stage_failed", &[("path", &to.display()), ("why", &e)]))?;
        std::fs::set_permissions(&tmp, PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
        bins.push(json!({"dst": to.display().to_string(), "backup": had.then(|| backup.display().to_string())}));
        staged.push(Staged { action: Stage::Replace(tmp), dst: to.to_path_buf() });
        Ok(())
    };
    if let Err(e) = std::fs::create_dir_all(&tg.bin_dir).map_err(|e| e.to_string()).and_then(|()| {
        if !same {
            stage_bin(&src.engine, &tg.engine, &mut bins, &mut staged)?;
        }
        match &src.hook {
            Some(h) if sha_of(h) != sha_of(&tg.hook) => stage_bin(h, &tg.hook, &mut bins, &mut staged),
            _ => Ok(()),
        }
    }) {
        unstage(&staged);
        log.say(e);
        return (Done::Failed, head);
    }
    let mut manifest = head.clone();
    manifest["bins"] = Value::Array(bins.clone());
    manifest["time"] = json!(ts);
    manifest["prepared"] = json!(true);
    if let Err(e) = j.write(&manifest) {
        unstage(&staged);
        log.say(defaults::render("routine.msg_stage_failed", &[("path", &jdir.display()), ("why", &e)]));
        return (Done::Failed, head);
    }
    // commit: hold, stop, rename everything into place, accept the integrity record, stop again, start, release
    let hold = Hold::take(tg);
    if !stop_daemon() {
        unstage(&staged);
        log.say(t("routine.msg_stop_failed").to_string());
        return (Done::Failed, head);
    }
    hold.refresh();
    let had_prev = tg.engine.is_file() && !same;
    if had_prev {
        let prev = tg.engine.with_file_name(format!("{}{}", t("rollback.bin_name"), t("updater.prev_suffix")));
        crate::discard::harmless(stage_copy(&tg.engine, &prev).and_then(|tmp| std::fs::rename(tmp, &prev))); // keep: the journal copy is the real rollback source
    }
    if let Err(e) = commit(&staged) {
        unstage(&staged);
        log.say(e);
        return fail_and_restore(&jdir, tg, pre, cur, scratch, log, head, vec![t("routine.problem_commit").to_string()]);
    }
    integrity_accept(tg, scratch);
    if !stop_daemon() {
        log.say(t("routine.msg_stop_failed").to_string());
    }
    // a new binary at the unit's path: the service manager registers it again before anything starts it (T-355)
    let (unit, unit_problem) = if same { (Value::Null, None) } else { refresh_unit(tg, false, crate::setup::units::refresh_after_swap, log) };
    hold.refresh();
    let started_ms = health::now_ms();
    let mut started = start_daemon(tg);
    drop(hold);
    log.say(defaults::render(
        "routine.line_installed",
        &[("sha", &short(&pre.sha)), ("started", &if started.up { t("routine.word_up") } else { t("routine.word_down") })],
    ));
    let mut doctor_skipped = 0;
    let mut problems = verify_installed(tg, src.tree.as_deref(), scratch, &defaults::env_var("home").unwrap_or_default(), &mut doctor_skipped, log);
    problems.extend(validate(tg, &pre.sha, started_ms, scratch));
    // the started child was held through validation: what became of it goes into the result either way
    let seen = observe_daemon(&mut started, log);
    let daemon = seen.value;
    problems.extend(seen.problem);
    problems.extend(unit_problem);
    if !problems.is_empty() {
        for pr in &problems {
            log.say(defaults::render("routine.line_problem", &[("text", pr)]));
        }
        let mut head = head;
        if let Some(h) = head.as_object_mut() {
            h.insert("daemon".to_string(), daemon);
            h.insert("unit_refresh".to_string(), unit);
            h.insert("not_validated".to_string(), not_validated(seen.refused));
        }
        return fail_and_restore(&jdir, tg, pre, cur, scratch, log, head, problems);
    }
    log.say(defaults::render("routine.line_validated", &[("pid", &daemon_pid().unwrap_or(0))]));
    // the legacy sweep: files of the old install the new tree does not hold, artefacts of the old installers, state migrations
    let swept = sweep::run(None, &tg.roots, false, true, &mut |l| log.say(l));
    manifest["retired"] = swept.to_json();
    if let Err(e) = j.write(&manifest) {
        log.say(defaults::render("routine.msg_record_failed", &[("why", &e)]));
    }
    // cleanup, record, summary
    let clean = post_update::evaluate(false, Some(pre.sha.clone()));
    if !clean.human.is_empty() {
        log.say(clean.human.clone());
    }
    let kept = prune_deploys(tg, &jdir);
    let record = with_recorded_root(
        json!({
            "version": pre.version, "sha": pre.sha, "source": o.source, "time": now_s(), "built_at": new_built,
            "previous": {"version": cur.version, "sha": cur.sha, "source": cur.source},
            "deploy": jdir.display().to_string(),
        }),
        o.auto,
        log,
    );
    if let Err(e) = write_record(&record) {
        log.say(defaults::render("routine.msg_record_failed", &[("why", &e)]));
    }
    log.say(sweep::retained_summary(&tg.state));
    log.say(defaults::render(
        "routine.line_summary",
        &[("version", &pre.version), ("sha", &short(&pre.sha)), ("source", &o.source), ("files", &changed), ("kept", &kept), ("deploy", &jdir.display())],
    ));
    (
        Done::Ok,
        json!({
            "action": "install", "installed": record, "cleanup": clean.value, "files": changed, "retired": swept.to_json(),
            "doctor_skipped": doctor_skipped, "daemon": daemon, "unit_refresh": unit,
        }),
    )
}

/// Install failed validation (or its commit): put the saved copies back, start the old binary, validate it, say so. Never a downgrade check.
#[allow(clippy::too_many_arguments)]
fn fail_and_restore(jdir: &Path, tg: &Target, pre: &Pre, cur: &Running, scratch: &Path, log: &mut Log, head: Value, problems: Vec<String>) -> (Done, Value) {
    log.say(defaults::render("routine.line_auto_rollback", &[("sha", &short(&pre.sha))]));
    let hold = Hold::take(tg);
    let mut out = json!({
        "action": "install", "rolled_back": true, "problems": problems, "from": head["from"], "to": head["to"],
        "daemon": head.get("daemon"), "unit_refresh": head.get("unit_refresh"), "not_validated": head.get("not_validated"),
    });
    match restore(jdir, tg, scratch, head.get("unit_refresh").is_some_and(refresh_left_unloaded), log) {
        Ok(back) => {
            let started = health::now_ms();
            let mut daemon = start_daemon(tg);
            drop(hold);
            let up = daemon.up;
            let want = cur.sha.clone().unwrap_or_default();
            let mut doctor_skipped = 0;
            let mut again = back.problems;
            again.extend(verify_installed(tg, None, scratch, &defaults::env_var("home").unwrap_or_default(), &mut doctor_skipped, log));
            if !want.is_empty() {
                again.extend(validate(tg, &want, started, scratch));
            }
            let seen = observe_daemon(&mut daemon, log);
            again.extend(seen.problem);
            for pr in &again {
                log.say(defaults::render("routine.line_problem", &[("text", pr)]));
            }
            let restored = json!({
                "daemon_up": up, "problems": again, "sha": want, "doctor_skipped": doctor_skipped, "daemon": seen.value, "unit_refresh": back.unit,
                "not_validated": not_validated(seen.refused),
            });
            if let Some(o) = out.as_object_mut() {
                o.insert("restored".into(), restored);
            }
            log.say(defaults::render(rolled_back_line(again.is_empty() && up, seen.refused), &[("sha", &short(&want)), ("version", &cur.version)]));
        }
        Err(e) => {
            drop(hold);
            log.say(defaults::render("routine.line_rollback_failed", &[("why", &e)]));
            out["restore_error"] = json!(e);
        }
    }
    (Done::Failed, out)
}

/// The failure record's state for a finished run's report: unchanged (nothing was rolled back), restore_failed (the undo failed or
/// the restored engine did not validate), else restored. A restored daemon the `serve` role gate refused (`not_validated` =
/// `routine.reason_spawn_context`) is restored: the binaries are back and only the spawn context kept them from being validated, so
/// it is no false "restore failed" (whose alert and heal backoff exception it would trigger, #1423 P2-a).
fn failure_state(fields: &Value) -> &'static str {
    let restored = fields.get("restored");
    let field = |key: &str| restored.and_then(|r| r.get(key));
    if fields.get("rolled_back").and_then(Value::as_bool) != Some(true) {
        t("routine.failure_state_unchanged")
    } else if fields.get("restore_error").is_some() {
        t("routine.failure_state_restore_failed")
    } else if field("not_validated") == Some(&json!(t("routine.reason_spawn_context"))) {
        t("routine.failure_state_restored")
    } else if field("daemon_up").and_then(Value::as_bool) == Some(false) || field("problems").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        t("routine.failure_state_restore_failed")
    } else {
        t("routine.failure_state_restored")
    }
}

/// The result's `not_validated` reason: `routine.reason_spawn_context` when the started daemon was refused by the `serve` role gate
/// (the routine's spawn context, not the binary), else null.
fn not_validated(refused: bool) -> Value {
    if refused { json!(t("routine.reason_spawn_context")) } else { Value::Null }
}

/// The verdict line of a rollback: validated, not validated because the routine's spawn context was refused (the previous engine was
/// never judged), or not validated.
fn rolled_back_line(ok: bool, refused: bool) -> &'static str {
    match (ok, refused) {
        (true, _) => "routine.line_rolled_back_ok",
        (false, true) => "routine.line_rolled_back_env",
        (false, false) => "routine.line_rolled_back_bad",
    }
}

/// Remove the saved copies of older installs beyond the kept count (the newest stay). Returns how many remain.
fn prune_deploys(tg: &Target, current: &Path) -> usize {
    let dir = tg.state.join(t("routine.deploys_dir"));
    let mut d: Vec<PathBuf> =
        std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join(t("routine.manifest_file")).is_file()).collect();
    // An explicit transaction name need not sort newest. Retain the journal the caller will use to undo this install.
    let current = std::fs::canonicalize(current).ok();
    d.sort_by_key(|p| (std::fs::canonicalize(p).ok() == current, p.clone()));
    let keep = defaults::num("routine.keep_deploys").max(1) as usize;
    while d.len() > keep {
        let old = d.remove(0);
        crate::discard::harmless(std::fs::remove_dir_all(&old)); // keep: an old saved copy beyond the kept count (owner-specified cleanup); a failure leaves it for the next run
    }
    d.len()
}

// ---- what the Updates page shows --------------------------------------------------------------------------------------------

/// `update --check --json`'s `engine` object: the running build version, where it came from, and the latest release the thin client sees.
pub fn engine_facts() -> Value {
    let tg = resolve_target();
    let scratch = std::env::temp_dir().join(format!("{}{}", t("routine.scratch_prefix"), std::process::id()));
    let made = std::fs::create_dir_all(scratch.join("home")).is_ok();
    let cur = running(&tg, &scratch);
    let rec = read_record();
    let latest = if tg.hook.is_file() && made {
        let args: Vec<&str> = defaults::list("routine.release_check_args");
        let root = tg.roots.first().cloned().or_else(defaults::root);
        let mut envs = vec![
            (defaults::env_name("dir").to_string(), tg.state.display().to_string()),
            (defaults::env_name("home").to_string(), defaults::env_var("home").unwrap_or_default()),
        ];
        envs.extend(root.map(|r| (defaults::env_name("plugin_root").to_string(), r.display().to_string())));
        let r = run(&tg.hook, &args, &envs, defaults::secs("routine.release_check_timeout_s"), &scratch, None);
        r.out
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .and_then(|l| serde_json::from_str::<Value>(l).ok())
            .unwrap_or_else(|| json!({"error": first_line(&r.out)}))
    } else {
        json!({"error": t("routine.word_no_client")})
    };
    crate::discard::harmless(std::fs::remove_dir_all(&scratch)); // keep: our own scratch directory
    // the one place the Updates page's "newer release" is decided: it must not repeat the comparison with its own rules
    let release_newer = latest
        .get("version")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.is_empty() && !cur.version.is_empty() && crate::component_cmp(v, &cur.version) == std::cmp::Ordering::Greater);
    json!({
        "build_version": cur.version, "sha": cur.sha, "source": cur.source, "release_newer": release_newer,
        "installed_at": rec["time"], "previous": rec["previous"], "latest_release": latest,
    })
}

/// The owner's `install-codex --global`: record the host's live hook root and pin its manifest, the one write besides
/// [`with_recorded_root`] (#1272; the global form is owner-only, a project-scope install never calls this). A root only the Claude
/// plugin registry chose never replaces a record that names another one; a record that cannot be read is left alone. Returns the
/// `recorded root: X (was Y)` line when the root changed, `None` when nothing was written or nothing changed.
pub(crate) fn record_live_root_for_owner() -> std::io::Result<Option<String>> {
    if !crate::bootstrap::owner_call() {
        return Ok(None);
    }
    let Some((live, source)) = crate::bootstrap::recorded_root_source() else { return Ok(None) };
    let (dir, names) = (record_dir(), record_names());
    let current = match ah_installrec::load(&dir, &names) {
        ah_installrec::Record::Unreadable => return Ok(None),
        ah_installrec::Record::Found(m) => m.get(names.root_field).and_then(Value::as_str).filter(|r| !r.is_empty()).map(PathBuf::from),
        ah_installrec::Record::Missing | ah_installrec::Record::Unparseable => None,
    };
    let moved = !current.as_ref().is_some_and(|c| ah_installrec::same_dir(c, &live));
    if moved && current.is_some() && source == ah_installrec::Source::Registry {
        return Ok(None);
    }
    let was_pin = ah_installrec::read(&dir, &names).and_then(|m| m.get(crate::bootstrap::INSTALL_MANIFEST_FIELD).and_then(Value::as_str).map(str::to_string));
    let mut fields = serde_json::Map::new();
    fields.insert(names.root_field.to_string(), json!(live));
    let pin = crate::bootstrap::manifest_pin(&live);
    if let Some(pin) = &pin {
        fields.insert(crate::bootstrap::INSTALL_MANIFEST_FIELD.to_string(), Value::String(pin.clone()));
    }
    ah_installrec::write(&dir, &names, fields, ah_installrec::Mode::Merge)?;
    let mut lines = Vec::new();
    if moved {
        let was = current.map_or_else(|| t("routine.word_none").to_string(), |c| c.display().to_string());
        lines.push(defaults::render("routine.msg_root_moved", &[("root", &live.display()), ("was", &was)]));
    }
    lines.extend(pin_change_line(was_pin.as_deref(), pin.as_deref()));
    Ok((!lines.is_empty()).then(|| lines.join("\n")))
}

/// The owner's plain `update` (the plugin update; no new binary to install): bring the install record's root and manifest pin in step
/// with the host's live hook root, keeping every other field (#1272). This is how a stale record is refreshed after a Claude plugin
/// update moved the plugin folder, with the engine build unchanged. It goes through [`with_recorded_root`], so only an owner call
/// moves anything; any other caller changes nothing. Prints the `recorded root: X (was Y)` line when the root changed, the
/// `manifest pin: A (was B)` line whenever the pin did, and the conflict ([`root_warning`]) when two enabled plugin entries name two
/// roots and the record names neither (the record keeps its root, so the plain update says why it did not move).
pub fn refresh_record_for_owner(json: bool) {
    if !crate::bootstrap::owner_call() {
        return;
    }
    let mut log = Log { json, lines: Vec::new() };
    if let Some(w) = root_warning() {
        log.say(w);
    }
    let fields = read_record().as_object().cloned().map_or_else(|| json!({}), Value::Object);
    let record = with_recorded_root(fields, false, &mut log);
    if let Err(e) = write_record(&record) {
        log.say(defaults::render("routine.msg_record_failed", &[("why", &e)]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cmd: &str) -> (Vec<PathBuf>, Vec<String>) {
        let re = regex::Regex::new(t("routine.live_hook_root_rx")).unwrap();
        let (mut roots, mut bad) = (Vec::new(), Vec::new());
        live_candidates(cmd, "/h", &re, 2, &mut roots, &mut bad);
        (roots, bad)
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// #1272 round 12: ONE directory for the install record. The engine's writers and readers (`record_dir`) are the role gate's
    /// (`bootstrap::owner_state_dir`), and the settings name the file and the field the thin client and the doctor read.
    #[test]
    fn the_record_has_one_directory_and_one_file_for_every_reader_and_writer() {
        assert_eq!(record_dir(), crate::bootstrap::owner_state_dir().unwrap());
        assert_eq!(record_path(), crate::bootstrap::owner_state_dir().unwrap().join(crate::bootstrap::INSTALL_FILE));
        assert_eq!(record_names().file, crate::bootstrap::INSTALL_FILE);
        assert_eq!(record_names().root_field, crate::bootstrap::INSTALL_ROOT_FIELD);
    }

    /// A re-pin says what changed (shortened, `none` for a missing pin) and says nothing when the pin did not change.
    #[test]
    fn a_pin_change_line_names_both_pins_and_is_silent_when_nothing_changed() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let n = defaults::num("post_update.sha_chars") as usize;
        assert_eq!(pin_change_line(Some(&a), Some(&a)), None);
        assert_eq!(pin_change_line(None, None), None);
        let line = pin_change_line(Some(&a), Some(&b)).unwrap();
        assert!(line.contains(&format!("manifest pin: {} (was {})", &b[..n], &a[..n])), "{line}");
        let first = pin_change_line(None, Some(&b)).unwrap();
        assert!(first.contains(&format!("(was {})", t("routine.word_none"))), "{first}");
    }

    #[test]
    fn primary_root_override_preserves_discovery_and_explicit_root_priority() {
        let lab = crate::testtmp::path(format!("ah-routine-discovery-{}", std::process::id()));
        let home = lab.join("home");
        let (primary, hook, registered, explicit) = (lab.join("primary"), lab.join("hook"), lab.join("registered"), lab.join("explicit"));
        for root in [&primary, &hook, &registered, &explicit] {
            write(&root.join(t("routine.tree_marker")), "");
        }
        let home = home.to_str().unwrap();
        let registration = fill_home(defaults::list("routine.live_hook_files")[0], home);
        write(
            Path::new(&registration),
            &json!({"hooks": [{(t("routine.live_hook_command_key")): format!("sh '{}/hooks/install.sh'", hook.display())}]}).to_string(),
        );
        let registry = fill_home(t("routine.installed_json"), home);
        write(Path::new(&registry), &json!({"plugins": {(t("routine.plugin_key")): [{"installPath": registered}]}}).to_string());
        let default = PathBuf::from(fill_home(defaults::list("routine.default_roots")[0], home));
        write(&default.join(t("routine.tree_marker")), "");
        let (roots, unresolved) = resolve_roots(home, None, Some(primary.clone()));
        for root in [&primary, &hook, &registered, &default] {
            assert!(roots.contains(root), "discovery omitted {}", root.display());
        }
        assert!(unresolved.is_empty(), "{unresolved:?}");
        let (roots, unresolved) = resolve_roots(home, explicit.to_str(), Some(primary));
        assert_eq!(roots, vec![explicit]);
        assert!(unresolved.is_empty());
    }

    #[test]
    fn installing_a_release_retires_dropped_files_and_keeps_owner_configuration() {
        let lab = crate::testtmp::path(format!("ah-routine-stale-{}", std::process::id()));
        let (src, root, backup) = (lab.join("source"), lab.join("live"), lab.join("state").join(t("routine.deploys_dir")).join("a-old"));
        write(&src.join("engine/logic/lib/merged.js"), "const merged = true;");
        write(&root.join("engine/logic/lib/dropped.js"), "const merged = false;");
        write(&root.join("skills/my-skill/SKILL.md"), "user skill");
        write(&root.join("agents/mine.md"), "user agent");
        write(&root.join("engine/logic/lib/80-wip.js"), "user lib");
        write(&root.join("engine/defaults/owner.toml"), "owner edit");
        write(&src.join("engine/defaults/owner.toml"), "release default");
        write(&src.join("engine/defaults/local-link.toml"), "release config");
        std::os::unix::fs::symlink("missing-owner-target", root.join("engine/defaults/local-link.toml")).unwrap();
        write(&root.join("engine/defaults/local.toml"), "owner addition");
        write(&root.join("web.toml"), "owner web");
        write(&src.join("web.toml"), "release web");
        write(&root.join("personal.txt"), "owner file");
        write(&root.join("engine/logic/local.bak"), "owner backup");
        write(&root.join("engine/node_modules/owner.js"), "owner dependencies");
        write(&root.join("engine/defaults.pristine/obsolete.toml"), "old shipped defaults");
        let extras = extra_files(&src, &root).unwrap();
        assert_eq!(extras.len(), 5);
        assert!(verify_tree(&src, &root).iter().any(|line| line.contains("dropped.js")), "verification names extra installed files");
        let mut journal = Journal { dir: backup, entries: Vec::new() };
        let mut staged = Vec::new();
        assert_eq!(stage_extras(&src, &root, &lab.join("state"), &mut journal, &mut staged).unwrap(), 5);
        stage_tree(&src, &root, &tree_files(&src), &mut journal, &mut staged).unwrap();
        journal.write(&json!({})).unwrap();
        commit(&staged).unwrap();
        assert!(!root.join("engine/logic/lib/dropped.js").exists());
        assert!(!root.join("engine/defaults.pristine/obsolete.toml").exists());
        let retired = staged
            .iter()
            .find_map(|s| match &s.action {
                Stage::Retire(path) => path.ends_with("engine/logic/lib/dropped.js").then(|| path.ancestors().nth(4).unwrap().to_path_buf()),
                Stage::Replace(_) => None,
            })
            .unwrap();
        let tg = Target {
            state: lab.join("state"),
            bin_dir: lab.join("bin"),
            engine: lab.join("bin/ah-engine"),
            hook: lab.join("bin/ah-hook"),
            roots: vec![root.clone()],
            unresolved: Vec::new(),
        };
        let current = tg.state.join(t("routine.deploys_dir")).join("z-current-0");
        let keep = defaults::num("routine.keep_deploys").max(1) as usize;
        for i in 0..keep {
            write(&tg.state.join(t("routine.deploys_dir")).join(format!("z-current-{i}")).join(t("routine.manifest_file")), "{}");
        }
        assert_eq!(prune_deploys(&tg, &current), keep);
        assert!(!journal.dir.exists(), "the original deploy journal was pruned");
        for (rel, body) in [("skills/my-skill/SKILL.md", "user skill"), ("agents/mine.md", "user agent"), ("engine/logic/lib/80-wip.js", "user lib")] {
            assert!(!root.join(rel).exists());
            assert_eq!(std::fs::read_to_string(retired.join(rel)).unwrap(), body);
        }
        assert_eq!(std::fs::read_to_string(retired.join("engine/logic/lib/dropped.js")).unwrap(), "const merged = false;");
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/owner.toml")).unwrap(), "owner edit");
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/local.toml")).unwrap(), "owner addition");
        assert_eq!(std::fs::read_to_string(root.join("web.toml")).unwrap(), "owner web");
        assert_eq!(std::fs::read_link(root.join("engine/defaults/local-link.toml")).unwrap(), PathBuf::from("missing-owner-target"));
        assert!(root.join("personal.txt").is_file());
        assert!(root.join("engine/logic/local.bak").is_file());
        assert!(root.join("engine/node_modules/owner.js").is_file());
        assert!(verify_tree(&src, &root).is_empty());
    }

    #[test]
    fn untouched_previous_defaults_upgrade_and_owner_edits_survive_schema_changes() {
        let lab = crate::testtmp::path(format!("ah-routine-defaults-upgrade-{}", std::process::id()));
        let (src, root) = (lab.join("source"), lab.join("live"));
        let old_index = "files = ['plain.toml', 'edited.toml', 'dropped.toml']\nextra_dir = 'hooks.d'\n";
        let new_index = "files = ['plain.toml', 'edited.toml', 'added.toml']\nextra_dir = 'hooks.d'\n";
        for (tree, index) in [(&root, old_index), (&src, new_index)] {
            write(&tree.join(crate::bootstrap::DEFAULTS_DIR).join(crate::bootstrap::INDEX_FILE), index);
            write(&tree.join(crate::bootstrap::PRISTINE_DIR).join(crate::bootstrap::INDEX_FILE), index);
        }
        write(&root.join("engine/defaults/plain.toml"), "old unchanged default");
        write(&root.join("engine/defaults/edited.toml"), "old released default");
        write(&root.join("engine/defaults/dropped.toml"), "old dropped default");
        write(&defaults::Manifest::path(&root), &defaults::Manifest::render(&root, &[]).unwrap());
        write(&root.join("engine/defaults/edited.toml"), "owner edited default");
        write(&root.join("engine/defaults/local.toml"), "owner additional config");
        write(&src.join("engine/defaults/plain.toml"), "new unchanged default");
        write(&src.join("engine/defaults/edited.toml"), "new released default");
        write(&src.join("engine/defaults/added.toml"), "new schema file");
        write(&defaults::Manifest::path(&src), &defaults::Manifest::render(&src, &[]).unwrap());
        let mut journal = Journal { dir: lab.join("backup"), entries: Vec::new() };
        let mut staged = Vec::new();
        stage_extras(&src, &root, &lab.join("state"), &mut journal, &mut staged).unwrap();
        stage_tree(&src, &root, &tree_files(&src), &mut journal, &mut staged).unwrap();
        journal.write(&json!({})).unwrap();
        commit(&staged).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/plain.toml")).unwrap(), "new unchanged default");
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/edited.toml")).unwrap(), "owner edited default");
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/added.toml")).unwrap(), "new schema file");
        assert_eq!(std::fs::read_to_string(root.join("engine/defaults/index.toml")).unwrap(), new_index);
        assert!(!root.join("engine/defaults/dropped.toml").exists());
        assert!(root.join("engine/defaults/local.toml").is_file());
        assert!(verify_tree(&src, &root).is_empty());
    }

    #[test]
    fn release_staging_refuses_symlink_ancestors_and_existing_temp_links() {
        let lab = crate::testtmp::path(format!("ah-routine-linked-{}", std::process::id()));
        let (src, root, outside) = (lab.join("source"), lab.join("live"), lab.join("outside"));
        write(&src.join("engine/logic/module.js"), "new release");
        write(&outside.join("logic/module.js"), "owner sentinel");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("engine")).unwrap();
        let mut journal = Journal { dir: lab.join("backup"), entries: Vec::new() };
        let mut staged = Vec::new();
        assert!(stage_tree(&src, &root, &tree_files(&src), &mut journal, &mut staged).is_err());
        assert_eq!(std::fs::read_to_string(outside.join("logic/module.js")).unwrap(), "owner sentinel");
        let destination = root.join("binary");
        let tmp = root.join(format!(".binary{}{}", t("routine.stage_infix"), std::process::id()));
        std::os::unix::fs::symlink(outside.join("logic/module.js"), &tmp).unwrap();
        assert!(stage_copy(&src.join("engine/logic/module.js"), &destination).is_err());
        assert_eq!(std::fs::read_to_string(outside.join("logic/module.js")).unwrap(), "owner sentinel");
    }

    #[test]
    fn explicit_deploy_identity_is_absolute_exclusive_and_resolves_its_parent() {
        let lab = crate::testtmp::path(format!("ah-routine-identity-{}", std::process::id()));
        std::fs::create_dir_all(&lab).unwrap();
        let tg = Target {
            state: lab.join("state"),
            bin_dir: lab.join("bin"),
            engine: lab.join("engine"),
            hook: lab.join("hook"),
            roots: Vec::new(),
            unresolved: Vec::new(),
        };
        assert!(create_deploy_dir(Some(Path::new("relative")), &tg, 1, "sha").is_err());
        assert!(create_deploy_dir(Some(&lab.join("../escape")), &tg, 1, "sha").is_err());
        let dir = lab.join("transaction");
        let actual = create_deploy_dir(Some(&dir), &tg, 1, "sha").unwrap();
        assert_eq!(actual, std::fs::canonicalize(&dir).unwrap());
        write(&actual.join("sentinel"), "prior journal");
        assert!(create_deploy_dir(Some(&dir), &tg, 1, "sha").is_err());
        assert_eq!(std::fs::read_to_string(actual.join("sentinel")).unwrap(), "prior journal");
        let linked = lab.join("linked-transaction");
        std::os::unix::fs::symlink(&actual, &linked).unwrap();
        assert!(create_deploy_dir(Some(&linked), &tg, 1, "sha").is_err());
        let managed = tg.state.join(t("routine.deploys_dir"));
        let current = managed.join("a-current");
        write(&current.join(t("routine.manifest_file")), "{}");
        let keep = defaults::num("routine.keep_deploys").max(1) as usize;
        for i in 0..keep {
            write(&managed.join(format!("z-older-{i}")).join(t("routine.manifest_file")), "{}");
        }
        assert_eq!(prune_deploys(&tg, &current), keep);
        assert!(current.join(t("routine.manifest_file")).is_file());
    }

    #[test]
    fn failed_doctor_restores_dropped_replaced_and_added_files_and_binary() {
        defaults::init().unwrap();
        let lab = crate::testtmp::path(format!("ah-routine-rollback-{}", std::process::id()));
        let (src, root, backup) = (lab.join("source"), lab.join("live"), lab.join("backup"));
        let home = lab.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let old = root.join("engine/logic/lib/dropped.js");
        let changed = root.join("engine/logic/lib/current.js");
        write(&old, "old dropped module");
        let link = root.join("engine/logic/lib/dropped-link.js");
        std::os::unix::fs::symlink("missing-original-target", &link).unwrap();
        write(&changed, "old current module");
        write(&src.join("engine/logic/lib/current.js"), "new current module");
        write(&src.join("engine/logic/lib/added.js"), "new added module");
        let check = ah_core::bootstrap::INSTALL_CHECK_FILE;
        write(&src.join(check), &std::fs::read_to_string(defaults::root().unwrap().join(check)).unwrap());
        let engine = lab.join("bin/ah-engine");
        write(&engine, "old engine binary");
        let mut journal = Journal { dir: backup.clone(), entries: Vec::new() };
        let mut staged = Vec::new();
        stage_extras(&src, &root, &lab.join("state"), &mut journal, &mut staged).unwrap();
        stage_tree(&src, &root, &tree_files(&src), &mut journal, &mut staged).unwrap();
        journal.save_file(&engine).unwrap();
        journal.write(&json!({})).unwrap();
        commit(&staged).unwrap();
        write(&engine, "#!/bin/sh\ntest -d \"$HOME\" || exit 8\necho 'doctor rejected candidate'\nexit 1\n");
        std::fs::set_permissions(&engine, PermissionsExt::from_mode(0o755)).unwrap();
        let tg = Target {
            state: lab.join("state"),
            bin_dir: lab.join("bin"),
            engine: engine.clone(),
            hook: lab.join("bin/ah-hook"),
            roots: vec![root.clone()],
            unresolved: Vec::new(),
        };
        let problems = verify_installed(&tg, Some(&src), &lab, home.to_str().unwrap(), &mut 0, &mut Log { json: true, lines: Vec::new() });
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("doctor rejected candidate"));
        let manifest: Value = serde_json::from_str(&std::fs::read_to_string(backup.join(t("routine.manifest_file"))).unwrap()).unwrap();
        restore_files(&backup, &manifest).unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old dropped module");
        assert_eq!(std::fs::read_link(&link).unwrap(), PathBuf::from("missing-original-target"));
        assert_eq!(std::fs::read_to_string(&changed).unwrap(), "old current module");
        assert_eq!(std::fs::read_to_string(&engine).unwrap(), "old engine binary");
        assert!(!root.join("engine/logic/lib/added.js").exists());
        assert!(backup.join(t("routine.added_dir")).is_dir());
    }

    #[test]
    fn legacy_release_verification_skips_doctor_and_preserves_guard_validation() {
        let lab = crate::testtmp::path(format!("ah-routine-legacy-doctor-{}", std::process::id()));
        std::fs::create_dir_all(&lab).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap();
        let archive = Command::new("git").args(["archive", "v0.308.0", "plugins/anti-hall"]).current_dir(repo).output().unwrap();
        assert!(archive.status.success(), "{}", String::from_utf8_lossy(&archive.stderr));
        let mut extract = Command::new("tar").arg("-xf").arg("-").arg("-C").arg(&lab).stdin(Stdio::piped()).spawn().unwrap();
        extract.stdin.take().unwrap().write_all(&archive.stdout).unwrap();
        assert!(extract.wait().unwrap().success());
        let root = lab.join("plugins/anti-hall");
        let engine = lab.join("bin/ah-engine");
        write(&engine, "#!/bin/sh\nprintf '%s' doctor-ran > \"$HOME/doctor-ran\"\necho 'doctor found errors' >&2\nexit 1\n");
        std::fs::set_permissions(&engine, PermissionsExt::from_mode(0o755)).unwrap();
        let hook = lab.join("bin/ah-hook");
        write(&hook, "#!/bin/sh\nexit 2\n");
        std::fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
        let tg = Target { state: lab.join("state"), bin_dir: lab.join("bin"), engine, hook, roots: vec![root.clone()], unresolved: Vec::new() };
        assert!(!root.join(ah_core::bootstrap::INSTALL_CHECK_FILE).exists());
        let mut skipped = 0;
        let mut log = Log { json: true, lines: Vec::new() };
        let problems = verify_installed(&tg, Some(&root), &lab, lab.to_str().unwrap(), &mut skipped, &mut log);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(skipped, 1);
        assert_eq!(log.lines.len(), 1);
        assert!(log.lines[0].contains("skipped"));
        assert!(!lab.join("doctor-ran").exists());
        assert_eq!(guard_probe(&tg, &lab), None);
    }

    #[test]
    fn invalid_contract_entries_are_errors_without_doctor_or_legacy_skip() {
        let lab = crate::testtmp::path(format!("ah-routine-invalid-contract-{}", std::process::id()));
        for kind in ["dangling", "directory", "fifo"] {
            let root = lab.join(kind);
            let contract = root.join(ah_core::bootstrap::INSTALL_CHECK_FILE);
            std::fs::create_dir_all(contract.parent().unwrap()).unwrap();
            match kind {
                "dangling" => std::os::unix::fs::symlink("missing-target", &contract).unwrap(),
                "directory" => std::fs::create_dir(&contract).unwrap(),
                _ => assert!(Command::new("mkfifo").arg(&contract).status().unwrap().success()),
            }
            let tg = Target {
                state: lab.join("state"),
                bin_dir: lab.join("bin"),
                engine: lab.join("missing-engine"),
                hook: lab.join("missing-hook"),
                roots: vec![root],
                unresolved: Vec::new(),
            };
            let mut skipped = 0;
            let mut log = Log { json: true, lines: Vec::new() };
            let problems = verify_installed(&tg, None, &lab, lab.to_str().unwrap(), &mut skipped, &mut log);
            assert_eq!(problems.len(), 1, "{kind}: {problems:?}");
            assert!(problems[0].contains(&std::io::Error::from(std::io::ErrorKind::InvalidData).to_string()), "{kind}: {problems:?}");
            assert_eq!(skipped, 0, "{kind}");
            assert!(log.lines.is_empty(), "{kind}");
        }
    }

    #[test]
    fn missing_install_contract_uses_the_release_inventory() {
        let lab = crate::testtmp::path(format!("ah-routine-missing-contract-inventory-{}", std::process::id()));
        for (kind, inventory, expected_skips) in [
            ("legacy", None, 1),
            ("unlisted", Some("[\"engine/defaults/index.toml\"]".to_string()), 1),
            ("listed", Some(serde_json::to_string(&[ah_core::bootstrap::INSTALL_CHECK_FILE]).unwrap()), 0),
            ("malformed", Some("invalid json".to_string()), 0),
            ("directory", None, 0),
            ("fifo", None, 0),
            ("dangling", None, 0),
            ("fifo-link", None, 0),
            ("regular-link", None, 1),
        ] {
            let root = lab.join(kind);
            std::fs::create_dir_all(root.join("engine")).unwrap();
            let file = root.join(ah_core::release_inventory::relative_path());
            if let Some(inventory) = inventory {
                write(&file, &inventory);
            }
            match kind {
                "directory" => std::fs::create_dir(&file).unwrap(),
                "fifo" => assert!(Command::new("mkfifo").arg(&file).status().unwrap().success()),
                "dangling" => std::os::unix::fs::symlink("missing-inventory-target", &file).unwrap(),
                "fifo-link" => {
                    let target = root.join("inventory-target");
                    assert!(Command::new("mkfifo").arg(&target).status().unwrap().success());
                    std::os::unix::fs::symlink(&target, &file).unwrap();
                }
                "regular-link" => {
                    let target = root.join("inventory-target");
                    write(&target, "[\"engine/defaults/index.toml\"]");
                    std::os::unix::fs::symlink(&target, &file).unwrap();
                }
                _ => {}
            }
            let tg = Target {
                state: lab.join("state"),
                bin_dir: lab.join("bin"),
                engine: lab.join("missing-engine"),
                hook: lab.join("missing-hook"),
                roots: vec![root],
                unresolved: Vec::new(),
            };
            let mut skipped = 0;
            let mut log = Log { json: true, lines: Vec::new() };
            let problems = verify_installed(&tg, None, &lab, lab.to_str().unwrap(), &mut skipped, &mut log);
            assert_eq!(skipped, expected_skips, "{kind}: {problems:?}");
            assert_eq!(problems.len(), usize::from(expected_skips == 0), "{kind}: {problems:?}");
            assert_eq!(log.lines.len(), expected_skips, "{kind}");
        }
    }

    fn install_shape_change(file_becomes_dir: bool) {
        let lab = crate::testtmp::path(format!("ah-routine-shape-{file_becomes_dir}-{}", std::process::id()));
        let (src, root, backup) = (lab.join("source"), lab.join("live"), lab.join("backup"));
        let path = Path::new("engine/logic/module");
        let (old, new) = if file_becomes_dir { (path.to_path_buf(), path.join("child.js")) } else { (path.join("child.js"), path.to_path_buf()) };
        write(&root.join(&old), "previous release");
        write(&src.join(&new), "new release");
        if !file_becomes_dir {
            write(&root.join(path).join("local.bak"), "owner data");
        }
        let mut journal = Journal { dir: backup.clone(), entries: Vec::new() };
        let mut staged = Vec::new();
        stage_extras(&src, &root, &lab.join("state"), &mut journal, &mut staged).unwrap();
        stage_tree(&src, &root, &tree_files(&src), &mut journal, &mut staged).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(&old)).unwrap(), "previous release", "staging leaves the live tree intact");
        journal.write(&json!({})).unwrap();
        commit(&staged).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(&new)).unwrap(), "new release");
        assert!(verify_tree(&src, &root).is_empty());
        let retired = staged
            .iter()
            .find_map(|entry| match &entry.action {
                Stage::Retire(path) => Some(path),
                Stage::Replace(_) => None,
            })
            .unwrap();
        let saved = if file_becomes_dir { retired.clone() } else { retired.join("child.js") };
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "previous release");
        if !file_becomes_dir {
            assert_eq!(std::fs::read_to_string(retired.join("local.bak")).unwrap(), "owner data");
        }
        let manifest = json!({"entries": journal.entries});
        restore_files(&backup, &manifest).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(&old)).unwrap(), "previous release");
        if !file_becomes_dir {
            assert_eq!(std::fs::read_to_string(root.join(path).join("local.bak")).unwrap(), "owner data");
        }
        assert!(backup.join(t("routine.added_dir")).is_dir());
    }

    #[test]
    fn release_file_can_become_a_directory_and_restore() {
        install_shape_change(true);
    }

    #[test]
    fn release_directory_can_become_a_file_and_restore() {
        install_shape_change(false);
    }

    #[test]
    fn guard_probe_encodes_quoted_and_backslash_paths_as_json() {
        let lab = crate::testtmp::path(format!("ah-routine-probe-{}", std::process::id()));
        let scratch = lab.join("quoted\"path\\directory");
        std::fs::create_dir_all(&scratch).unwrap();
        let hook = lab.join("bin/ah-hook");
        write(&hook, "#!/bin/sh\nexit 2\n");
        std::fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
        let tg = Target {
            state: lab.join("state"),
            bin_dir: lab.join("bin"),
            engine: lab.join("bin/ah-engine"),
            hook,
            roots: vec![lab.join("live")],
            unresolved: Vec::new(),
        };
        assert_eq!(guard_probe(&tg, &scratch), None);
        let payload: Value = serde_json::from_slice(&std::fs::read(scratch.join(t("routine.probe_file"))).unwrap()).unwrap();
        assert_eq!(payload["cwd"], scratch.to_str().unwrap());
        assert_eq!(payload["tool_input"]["command"], "git push --force origin main");
    }

    /// #481 review: `$HOME` is a whole word; `$HOME_OLD` is another variable and must not become `/h_OLD`.
    #[test]
    fn home_is_expanded_as_a_whole_word_only() {
        let (roots, bad) = run("sh \"$HOME_OLD/p/hooks/install.sh\" Stop");
        assert!(roots.is_empty(), "a longer variable name must not be expanded: {roots:?}");
        assert_eq!(bad, vec!["$HOME_OLD/p".to_string()]);
        let (roots, bad) = run("sh \"$HOME/p/hooks/install.sh\" a; sh \"${HOME}/q/hooks/install.sh\" b");
        assert_eq!((roots, bad), (vec![PathBuf::from("/h/p"), PathBuf::from("/h/q")], vec![]));
    }

    /// #481 review: the word splitter decodes quotes and escapes without an extra dependency.
    #[test]
    fn words_are_split_with_quotes_and_escapes() {
        assert_eq!(ah_installrec::split_words(r#"a "b c" 'd e' f\ g"#), Some(vec!["a".into(), "b c".into(), "d e".into(), "f g".into()]));
        assert_eq!(ah_installrec::split_words("a \"b"), None);
    }

    /// A child that runs `script` with its stderr in a file under `dir`, as a [`Started`] the routine would hold.
    fn started(dir: &Path, script: &str) -> Started {
        std::fs::create_dir_all(dir).unwrap();
        let stderr = dir.join("stderr.log");
        let file = std::fs::File::create(&stderr).unwrap();
        let child = Command::new("/bin/sh").args(["-c", script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(file).spawn().unwrap();
        Started { up: false, child: Some(child), stderr }
    }

    /// T-355: the daemon the routine started is held through validation and then looked at. A child that died with a failure is
    /// a problem carrying its status and the end of its stderr; one that left with exit 0 (a daemon already answered) and one
    /// still running are not; no child is said as such. Each is in the result.
    #[test]
    fn the_started_daemon_is_reported_with_its_exit_and_stderr_and_a_failed_exit_is_a_problem() {
        let dir = crate::testtmp::path(format!("ah-routine-child-{}", std::process::id()));
        let mut log = Log { json: true, lines: Vec::new() };
        let wait_exit = |s: &mut Started| {
            let c = s.child.as_mut().unwrap();
            while c.try_wait().unwrap().is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let mut died = started(&dir.join("died"), "echo first >&2; echo 'fatal: missing key' >&2; exit 70");
        wait_exit(&mut died);
        let Observed { value: v, problem, refused } = observe_daemon(&mut died, &mut log);
        assert!(!refused);
        assert_eq!(v["state"], t("routine.word_child_exited"));
        assert_eq!(v["exit_code"], 70);
        assert_eq!(v["stderr_tail"], "first | fatal: missing key");
        let problem = problem.expect("a failed exit is a problem");
        assert!(problem.contains("70") && problem.contains("fatal: missing key"), "{problem}");
        assert!(died.child.is_none(), "released after the look");
        let mut killed = started(&dir.join("killed"), "kill -9 $$");
        wait_exit(&mut killed);
        let Observed { value: v, problem, refused } = observe_daemon(&mut killed, &mut log);
        assert!(!refused);
        assert_eq!(v["signal"], 9);
        assert!(problem.is_some_and(|p| p.contains('9')));
        let mut left = started(&dir.join("left"), "echo 'already running' >&2; exit 0");
        wait_exit(&mut left);
        let Observed { value: v, problem, refused } = observe_daemon(&mut left, &mut log);
        assert!(!refused);
        assert_eq!((v["exit_code"].as_i64(), problem), (Some(0), None), "exit 0: a daemon already answered");
        let mut running = started(&dir.join("running"), "sleep 30");
        let pid = running.child.as_ref().unwrap().id();
        let Observed { value: v, problem, refused } = observe_daemon(&mut running, &mut log);
        assert!(!refused);
        assert_eq!((v["state"].as_str(), problem), (Some(t("routine.word_child_running")), None));
        // SAFETY: the pid of the test's own sleeping child.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        let mut none = Started { up: true, child: None, stderr: dir.join("none.log") };
        let Observed { value: v, problem, refused } = observe_daemon(&mut none, &mut log);
        assert!(!refused);
        assert_eq!((v["state"].as_str(), v["pid"].is_null(), problem), (Some(t("routine.word_child_none")), true, None));
        assert_eq!(log.lines.len(), 5, "one result line per look: {:?}", log.lines);
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    /// The role gate's refusal of the routine's spawn context (exit `roles.refuse_exit`) is its own problem, flagged `refused`, and a
    /// rollback whose daemon was refused says so instead of "does NOT validate"; any other failure stays the plain one.
    #[test]
    fn a_role_gate_refusal_of_the_started_daemon_is_classified_as_an_environment_reason() {
        let dir = crate::testtmp::path(format!("ah-routine-refused-{}", std::process::id()));
        let mut log = Log { json: true, lines: Vec::new() };
        let code = defaults::num("roles.refuse_exit");
        let refusal = defaults::render("roles.msg_refuse", &[("verb", &"serve"), ("role", &"unresolved"), ("allowed", &"main"), ("why", &"")]);
        let mut s = started(&dir.join("refused"), &format!("echo '{refusal}' >&2; exit {code}"));
        while s.child.as_mut().unwrap().try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let o = observe_daemon(&mut s, &mut log);
        assert!(o.refused);
        assert_eq!((o.value["refused"].as_bool(), o.value["exit_code"].as_i64()), (Some(true), Some(code as i64)));
        let problem = o.problem.expect("a refusal is a problem: the install is not validated");
        assert!(problem.contains("NOT validated") && problem.contains("unresolved"), "{problem}");
        assert_eq!(not_validated(true), json!(t("routine.reason_spawn_context")));
        assert_eq!(not_validated(false), Value::Null);
        // #1423 P2-a: a restored daemon refused by the role gate is restored, not a failed undo
        let refused = json!({"rolled_back": true, "restored": {"daemon_up": false, "problems": ["refused"], "not_validated": not_validated(true)}});
        assert_eq!(failure_state(&refused), t("routine.failure_state_restored"));
        let down = json!({"rolled_back": true, "restored": {"daemon_up": false, "problems": [], "not_validated": null}});
        assert_eq!(failure_state(&down), t("routine.failure_state_restore_failed"));
        let lost = json!({"rolled_back": true, "restore_error": "x", "restored": {"not_validated": not_validated(true)}});
        assert_eq!(failure_state(&lost), t("routine.failure_state_restore_failed"));
        assert_eq!(rolled_back_line(false, true), "routine.line_rolled_back_env");
        assert!(!t("routine.line_rolled_back_env").contains("does NOT validate"));
        assert_eq!(rolled_back_line(false, false), "routine.line_rolled_back_bad");
        assert_eq!(rolled_back_line(true, true), "routine.line_rolled_back_ok");
        let mut other = started(&dir.join("other"), "exit 70");
        while other.child.as_mut().unwrap().try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let o = observe_daemon(&mut other, &mut log);
        assert!(!o.refused && o.problem.is_some_and(|p| !p.contains("role gate")));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    fn scratch_target(dir: &Path) -> Target {
        Target {
            state: dir.to_path_buf(),
            bin_dir: dir.to_path_buf(),
            engine: dir.join("ah-engine"),
            hook: dir.join("ah-hook"),
            roots: Vec::new(),
            unresolved: Vec::new(),
        }
    }

    /// The routine starts the daemon the way production does: when the service manager accepts the start (the unit runs the
    /// installed engine), it spawns nothing of its own, even while the daemon is not up yet; only when the manager is not asked or
    /// refuses does it spawn the engine as its child.
    #[test]
    fn the_routine_asks_the_service_manager_first_and_never_spawns_after_it_accepted() {
        use std::cell::Cell;
        let dir = crate::testtmp::path(format!("ah-routine-start-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tg = scratch_target(&dir);
        let spawned = Cell::new(0);
        let pings = Cell::new(0);
        let spawn = |_: &Target, _: Option<std::fs::File>| {
            spawned.set(spawned.get() + 1);
            None
        };
        // accepted: the unit's daemon answers on the third ping; nothing spawned
        let up = || {
            pings.set(pings.get() + 1);
            pings.get() >= 3
        };
        let s = start_daemon_with(&tg, &Starter { ask: &|_| true, spawn: &spawn, up: &up });
        assert!(s.up && s.child.is_none());
        assert_eq!(spawned.get(), 0, "an accepted ask never spawns a second daemon");
        // not asked (no unit for this engine): the routine spawns it itself
        pings.set(0);
        let s = start_daemon_with(&tg, &Starter { ask: &|_| false, spawn: &spawn, up: &up });
        assert!(s.up);
        assert_eq!(spawned.get(), 1);
        // a daemon already answering: neither asked nor spawned
        let asked = Cell::new(false);
        let ask = |_: &Target| {
            asked.set(true);
            true
        };
        let s = start_daemon_with(&tg, &Starter { ask: &ask, spawn: &spawn, up: &|| true });
        assert!(s.up && !asked.get());
        assert_eq!(spawned.get(), 1);
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    /// The real ask is made only for the binary the service unit runs: an engine installed anywhere else is never started by the unit.
    #[test]
    fn the_service_manager_is_asked_only_for_the_unit_binary() {
        let dir = crate::testtmp::path(format!("ah-routine-unitbin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tg = scratch_target(&dir);
        std::fs::write(&tg.engine, b"").unwrap();
        assert!(!crate::setup::units::unit_runs(&tg.engine));
        assert!(!ask_unit(&tg));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    /// #1422 P1: the launcher hands the routine `AH_ENGINE_DIR` and `AH_ENGINE_PLUGIN_ROOT`. When both name what the unit's daemon
    /// uses (its state directory under the home, the recorded or a live hook root), the routine still asks the service manager;
    /// one naming anything else, or any other override, makes it spawn the daemon itself. Every other kickstart caller still
    /// refuses both.
    #[test]
    fn the_launcher_env_keeps_the_kickstart_only_when_it_names_the_units_daemon() {
        let dir = crate::testtmp::path(format!("ah-routine-unitenv-{}", std::process::id()));
        let home = dir.join("home");
        let unit_state = home.join(t("paths.base_dir")).join(t("paths.state_dir"));
        let (root, recorded, other) = (dir.join("root"), dir.join("recorded"), dir.join("other"));
        for d in [&unit_state, &root, &recorded, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let home_s = home.display().to_string();
        let (dir_var, root_var) = (defaults::env_name("dir").to_string(), defaults::env_name("plugin_root").to_string());
        let daemon_roots = vec![recorded.clone(), root.clone()];
        let routine = |vars: Vec<(String, String)>| crate::setup::supervise::env_carried(vars.into_iter(), &|k, v| unit_uses(&home_s, &daemon_roots, k, v));
        let pair = |k: &str, p: &Path| (k.to_string(), p.display().to_string());
        // the launcher-delegated environment, both matching: the ask goes on to the service manager
        assert!(routine(vec![pair(&dir_var, &unit_state), pair(&root_var, &root)]));
        assert!(routine(vec![pair(&dir_var, &unit_state), pair(&root_var, &recorded)]), "the recorded root");
        // a mismatching value: the spawn fallback
        assert!(!routine(vec![pair(&dir_var, &other), pair(&root_var, &root)]), "another state dir");
        assert!(!routine(vec![pair(&dir_var, &unit_state), pair(&root_var, &other)]), "another root");
        assert!(!routine(vec![pair(&dir_var, &dir.join("absent")), pair(&root_var, &root)]), "an unresolvable dir");
        assert!(!routine(vec![pair(&dir_var, &unit_state), (defaults::env_name("debug").to_string(), "1".into())]), "an unknown override");
        assert!(!unit_uses("", &daemon_roots, &dir_var, &unit_state.display().to_string()), "no home: nothing is the unit's");
        assert!(!unit_uses(&home_s, &[], &root_var, &root.display().to_string()), "no root the daemon uses");
        // every other caller of the kickstart is unchanged: either variable refuses it
        let plain = |vars: Vec<(String, String)>| crate::setup::supervise::env_carried(vars.into_iter(), &|_, _| false);
        assert!(!plain(vec![pair(&dir_var, &unit_state)]));
        assert!(!plain(vec![pair(&root_var, &root)]));
        assert!(plain(vec![("AH_ENGINE_ALLOCATOR".into(), "jemalloc".into())]), "the unit carries the allocator");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    /// T-355: the install reads the settings of the tree it installs, unless the caller named a root or that tree is already the
    /// active one; a missing tree changes nothing.
    #[test]
    fn the_install_runs_on_the_trees_settings_unless_a_root_was_named() {
        let dir = crate::testtmp::path(format!("ah-routine-tree-{}", std::process::id()));
        let (tree, live) = (dir.join("tree"), dir.join("live"));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&live).unwrap();
        let canon = std::fs::canonicalize(&tree).unwrap();
        assert_eq!(tree_settings_root(Some(&tree), false, Some(&live)), Some(canon.clone()));
        assert_eq!(tree_settings_root(Some(&tree), false, None), Some(canon));
        assert_eq!(tree_settings_root(Some(&tree), true, Some(&live)), None, "a named root wins");
        assert_eq!(tree_settings_root(Some(&tree), false, Some(&tree)), None, "already active");
        assert_eq!(tree_settings_root(None, false, Some(&live)), None);
        assert_eq!(tree_settings_root(Some(&dir.join("absent")), false, Some(&live)), None);
        assert_eq!(tree_settings_root(Some(&tree), true, None), None, "a source that is not a local tree keeps the active settings");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    /// P1-2: a unit reload that failed (unloaded, then the load failed) is a problem of the install, said once; one that ran or
    /// was skipped is not.
    #[test]
    fn a_failed_unit_refresh_is_a_problem_of_the_install() {
        use crate::setup::units::Report;
        let mut log = Log { json: true, lines: Vec::new() };
        let failed = Report { rows: Vec::new(), notes: vec!["launchctl load failed".into(), "agent unloaded".into()], failed: true };
        let (v, problem) = unit_outcome(&failed, &mut log);
        let problem = problem.expect("a failed reload is a problem");
        let sep = t("routine.refresh_line_sep");
        assert!(problem.contains("launchctl load failed") && problem.contains(sep) && !problem.contains('\n'), "one line: {problem}");
        assert_eq!(v["failed"], true);
        let skipped = Report { rows: Vec::new(), notes: vec!["skipped".into()], failed: false };
        assert_eq!(unit_outcome(&skipped, &mut log).1, None);
        assert_eq!(log.lines.len(), 2, "each refresh is said: {:?}", log.lines);
    }

    /// T-355 re-review: the install refresh unloaded the agent and its load failed (a problem, so a rollback). The restore then
    /// loads the agent whatever the probe says (`force`), and a load that fails again is a problem of the restore. Without a
    /// failed refresh and with no binary back, nothing is reloaded. (`restore` itself stops the live daemon, so its unit step is
    /// driven here.)
    #[test]
    fn a_rollback_after_a_failed_unit_refresh_loads_the_agent_again_and_says_when_that_fails() {
        use crate::setup::units::Report;
        fn failing(_: &Path, force: bool) -> Report {
            Report { rows: Vec::new(), notes: vec![format!("load failed, force={force}")], failed: true }
        }
        fn working(_: &Path, force: bool) -> Report {
            Report { rows: Vec::new(), notes: vec![format!("loaded, force={force}")], failed: false }
        }
        fn never(_: &Path, _: bool) -> Report {
            panic!("no reload without a swapped binary or a failed refresh")
        }
        let dir = crate::testtmp::path(format!("ah-routine-unit-restore-{}", std::process::id()));
        let tg =
            Target { state: dir.clone(), bin_dir: dir.clone(), engine: dir.join("ah-engine"), hook: dir.join("h"), roots: Vec::new(), unresolved: Vec::new() };
        let mut log = Log { json: true, lines: Vec::new() };
        // the install's refresh failed: its JSON says so, and the rollback forces the load
        let (install_unit, install_problem) = unit_outcome(&failing(&tg.engine, false), &mut log);
        assert!(install_problem.is_some() && refresh_left_unloaded(&install_unit));
        let no_bins = json!({"entries": [], "bins": []});
        let back = restore_unit(&no_bins, &tg, refresh_left_unloaded(&install_unit), failing, &mut log);
        assert_eq!(back.problems.len(), 1, "the load failed again: a problem of the restore");
        assert!(back.problems[0].contains("force=true"), "{:?}", back.problems);
        let back = restore_unit(&no_bins, &tg, true, working, &mut log);
        assert!(back.problems.is_empty() && back.unit["notes"][0] == "loaded, force=true", "{}", back.unit);
        // a restore that put the engine back after a refresh that worked: a plain reload
        let with_bin = json!({"bins": [{"dst": tg.engine.display().to_string()}]});
        let back = restore_unit(&with_bin, &tg, refresh_left_unloaded(&json!({"failed": false})), working, &mut log);
        assert_eq!(back.unit["notes"][0], "loaded, force=false");
        assert!(restore_unit(&no_bins, &tg, false, never, &mut log).unit.is_null());
    }

    /// P2-2: with no root list (no `AH_DEPLOY_ROOTS`), the targets come from the boot settings' root. Resolved before the switch
    /// to the tree's settings, the boot root stays a target; resolved inside it, the active root is the tree, which is never a
    /// target, so nothing would be left.
    #[test]
    fn the_install_targets_keep_the_boot_root_resolved_before_the_tree_switch() {
        let dir = crate::testtmp::path(format!("ah-routine-targets-{}", std::process::id()));
        let (home, boot, tree) = (dir.join("home"), dir.join("boot"), dir.join("tree"));
        for r in [&boot, &tree] {
            std::fs::create_dir_all(r.join(t("routine.tree_marker")).parent().unwrap()).unwrap();
            std::fs::write(r.join(t("routine.tree_marker")), "").unwrap();
        }
        std::fs::create_dir_all(&home).unwrap();
        let target = |primary: &Path| {
            let (roots, unresolved) = resolve_roots(home.to_str().unwrap(), None, Some(primary.to_path_buf()));
            Target { state: dir.clone(), bin_dir: dir.clone(), engine: dir.join("e"), hook: dir.join("h"), roots, unresolved }
        };
        let before = install_targets(target(&boot), Some(&tree));
        assert_eq!(before.roots, vec![boot.clone()], "the boot root stays a target");
        let inside = install_targets(target(&tree), Some(&tree));
        assert!(inside.roots.is_empty(), "resolved on the tree's settings, the boot root is gone: {:?}", inside.roots);
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    fn lab_run(tag: &str, held: bool) -> (PathBuf, Run) {
        let state = crate::testtmp::path(format!("ah-routine-lock-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&state)); // keep: a leftover of an earlier run of this test
        std::fs::create_dir_all(&state).unwrap();
        let p = Parsed { command: "update".into(), json: false, rest: vec![], raw: vec![] };
        let run = Run::of(&p, &state);
        if held {
            std::fs::create_dir(&run.lock).unwrap();
        }
        (state, run)
    }

    const PARENT: u32 = 4242;

    /// The process that started the run holds the lock only when it proves it: the holder text names it, or with no holder file
    /// the transaction it named, its scratch directory (named, or made under the lock), or (legacy) it is the thin client. A named rollback of anyone else's transaction is refused like any other run, and a run that
    /// did not take the lock leaves it in place.
    #[test]
    fn only_a_caller_that_proves_its_pid_holds_the_lock_for_the_run() {
        let (state, mut run) = lab_run("proof", true);
        let lock = run.lock.clone();
        let alive = |_: u32| true;
        let plain = Opts { yes: true, ..Opts::default() };
        assert!(run.lock(&plain, PARENT, &alive, &|_| false).is_err(), "no proof: refused");
        let deploys = state.join(t("routine.deploys_dir"));
        std::fs::create_dir_all(&deploys).unwrap();
        let txn = |pid: u32| deploys.join(format!("{}1700000000-{pid}", defaults::text("updater.live_deploy_prefix")));
        let foreign = Opts { yes: true, rollback: true, deploy: Some(txn(PARENT + 1)), ..Opts::default() };
        assert!(run.lock(&foreign, PARENT, &alive, &|_| false).is_err(), "a named rollback of another updater's transaction waits like any run");
        let mine = Opts { yes: true, rollback: true, deploy: Some(txn(PARENT)), ..Opts::default() };
        assert!(run.lock(&mine, PARENT, &alive, &|_| false).is_ok());
        let staged = Opts { yes: true, from: Some(state.join(format!("{}{PARENT}", defaults::text("updater.tmp_prefix"))).join("stage")), ..Opts::default() };
        assert!(run.lock(&staged, PARENT, &alive, &|_| false).is_ok());
        assert!(run.lock(&staged, PARENT + 1, &alive, &|_| false).is_err(), "another process's scratch directory proves nothing");
        assert!(run.lock(&plain, PARENT, &alive, &|p| p == PARENT).is_ok(), "legacy: a thin client parent and no holder file");
        let scratch = state.join(format!("{}{PARENT}", defaults::text("updater.tmp_prefix")));
        std::fs::create_dir(&scratch).unwrap();
        assert!(run.lock(&plain, PARENT, &alive, &|_| false).is_ok(), "legacy shell updater: its scratch directory, made under the lock");
        assert!(run.lock(&plain, PARENT + 1, &alive, &|_| false).is_err(), "an unrelated process without a scratch directory: refused");
        let before = std::fs::metadata(&lock).unwrap().modified().unwrap() - std::time::Duration::from_secs(60);
        std::fs::File::open(&scratch).unwrap().set_modified(before).unwrap();
        assert!(run.lock(&plain, PARENT, &alive, &|_| false).is_err(), "a scratch directory left from before the lock proves nothing");
        std::fs::remove_dir(&scratch).unwrap();
        // #1428: a legacy updater whose lock was taken over as stale keeps writing into the scratch directory it made BEFORE the new
        // lock: the write moves the directory's modification time past the lock's, but it was not made under it
        std::fs::create_dir(&scratch).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::remove_dir(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(scratch.join("late.out"), "x").unwrap();
        assert!(
            std::fs::metadata(&scratch).unwrap().modified().unwrap() >= std::fs::metadata(&lock).unwrap().modified().unwrap(),
            "the premise: the late write moved the scratch directory's modification time past the lock's"
        );
        assert!(run.lock(&plain, PARENT, &alive, &|_| false).is_err(), "a scratch directory made before the lock proves nothing, however late it was written");
        std::fs::remove_dir_all(&scratch).unwrap();
        std::fs::write(lock.join(t("routine.lock_token_file")), format!("{} 7", PARENT + 1)).unwrap();
        assert!(run.lock(&plain, PARENT, &alive, &|_| true).is_err(), "a holder file naming another pid: refused, even for a thin client");
        assert!(run.lock(&mine, PARENT, &alive, &|_| false).is_err(), "and no path proof overrides it");
        std::fs::write(lock.join(t("routine.lock_token_file")), format!("{PARENT} 7")).unwrap();
        assert!(run.lock(&plain, PARENT, &alive, &|_| false).is_ok(), "the holder text names the parent");
        assert!(!run.own);
        drop(run);
        assert!(lock.is_dir(), "the caller's lock stays for the caller to release");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// T-360: the thin client is recognised by its file name, also once an update replaced its file under it.
    #[test]
    fn the_thin_client_is_recognised_after_its_file_was_replaced() {
        let c = t("rollback.client");
        assert!(is_client_name(c));
        assert!(is_client_name(&format!("{c} (deleted)")), "Linux, after the update replaced the file");
        assert!(is_client_name(&format!("{c}.prev")), "the kept previous copy");
        assert!(!is_client_name(&format!("{c}x")) && !is_client_name("zsh") && !is_client_name(t("rollback.bin_name")));
    }

    /// A lock handed over with `--handoff --lock-held` now names this process, so the exiting updater's pid does not make it stale.
    #[test]
    fn a_handed_lock_names_the_run_that_holds_it() {
        let state = crate::testtmp::path(format!("ah-routine-lock-handed-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&state)); // keep: a leftover of an earlier run of this test
        let lock = state.join(defaults::text("updater.file_lock"));
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(lock.join(t("routine.lock_token_file")), "999999 1\n").unwrap();
        let rest = vec![flag("handoff").to_string(), flag("lock_held").to_string(), lock.display().to_string()];
        let run = Run::of(&Parsed { command: "update".into(), json: false, rest, raw: vec![] }, &state);
        let now = std::fs::read_to_string(lock.join(t("routine.lock_token_file"))).unwrap();
        assert!(now.starts_with(&format!("{} ", std::process::id())), "{now}");
        assert!(run.own);
        drop(run);
        assert!(!lock.exists(), "released against its own holder text");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// `--allow-downgrade <version>` lifts only the downgrade refusal, and only for that exact target version; a dirty or mismatched
    /// set stays refused. `--force` still lifts all three.
    #[test]
    fn allow_downgrade_lifts_only_the_downgrade_of_that_exact_version() {
        let o = Opts { allow_downgrade: Some("0.3.42".into()), ..Opts::default() };
        assert_eq!(lifted(&o, Refusal::Downgrade, "0.3.42"), Some(Lift::Allowed));
        assert_eq!(lifted(&o, Refusal::Downgrade, "0.3.41"), None, "another version stays refused");
        assert_eq!(lifted(&o, Refusal::Downgrade, "0.3.42+dirty"), None, "an exact match only");
        assert_eq!(lifted(&o, Refusal::Dirty, "0.3.42"), None, "a dirty set stays refused");
        assert_eq!(lifted(&o, Refusal::Mismatch, "0.3.42"), None, "a mismatched set stays refused");
        assert_eq!(lifted(&Opts::default(), Refusal::Downgrade, ""), None);
        let forced = Opts { force: true, ..Opts::default() };
        assert!([Refusal::Dirty, Refusal::Mismatch, Refusal::Downgrade].iter().all(|r| lifted(&forced, *r, "1") == Some(Lift::Forced)));
        let words = |w: &[&str]| Parsed { command: "update".into(), json: false, rest: w.iter().map(|s| s.to_string()).collect(), raw: vec![] };
        let p = words(&[flag("from_local"), "/x", flag("allow_downgrade"), "0.3.42"]);
        assert_eq!(parse(&p).unwrap().allow_downgrade.as_deref(), Some("0.3.42"));
        assert!(parse(&words(&[flag("from_local"), "/x", flag("allow_downgrade")])).is_err(), "it needs the version");
    }

    /// A lock whose holder is gone is taken over; one whose holder lives is not, whatever its age within the live cap.
    #[test]
    fn a_lock_of_a_dead_holder_is_taken_over() {
        let (state, mut run) = lab_run("stale", true);
        let lock = run.lock.clone();
        let holder = lock.join(t("routine.lock_token_file"));
        std::fs::write(&holder, "999999 1").unwrap();
        let plain = Opts { yes: true, ..Opts::default() };
        assert!(run.lock(&plain, PARENT, &|_| true, &|_| false).is_err(), "a live holder keeps it");
        assert!(run.lock(&plain, PARENT, &|_| false, &|_| false).is_ok(), "a dead holder's lock is taken over");
        assert!(run.own);
        let ours = std::fs::read_to_string(&holder).unwrap();
        assert!(ours.starts_with(&format!("{} ", std::process::id())), "{ours}");
        drop(run);
        assert!(!lock.exists());
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// A free lock is taken with this run's holder text and released when the run ends, but not when another run has since
    /// written its own holder text into it.
    #[test]
    fn a_free_lock_is_taken_and_released_against_its_holder_text() {
        let (state, mut run) = lab_run("free", false);
        let lock = run.lock.clone();
        assert!(run.lock(&Opts { yes: true, ..Opts::default() }, PARENT, &|_| false, &|_| false).is_ok());
        assert!(run.own && lock.is_dir());
        drop(run);
        assert!(!lock.exists());
        let (_, mut run) = lab_run("free", false);
        assert!(run.lock(&Opts { yes: true, ..Opts::default() }, PARENT, &|_| false, &|_| false).is_ok());
        std::fs::write(lock.join(t("routine.lock_token_file")), "1 2").unwrap();
        drop(run);
        assert!(lock.is_dir(), "another holder's lock stays");
        std::fs::remove_dir_all(&state).unwrap();
    }
}
