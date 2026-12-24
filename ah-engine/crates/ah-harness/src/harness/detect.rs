//! Detection, CLI resolution, identity and role (plan §3, §5). Everything reads a REQUEST environment map (what the client
//! forwarded for this call), never the daemon's own environment, and nothing here starts a process: detection is env reads and
//! file metadata; a field that needs an op is asked of the caller's `lookup` (which may run the op, or answer from a cache).
use super::load::Registry;
use super::schema::{Bin, Cond, File, Paths, Source};
use crate::{bootstrap, defaults};
use ah_core::procid::SpawnRead;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A request environment (variable -> value).
pub type EnvMap = HashMap<String, String>;

/// Asks for `field` of the first row of `op` (None when the op is unavailable or the field absent).
pub type Lookup<'a> = &'a dyn Fn(&str, &str) -> Option<Value>;

fn nonblank<'a>(env: &'a EnvMap, k: &str) -> Option<&'a str> {
    env.get(k).map(String::as_str).filter(|v| !v.trim().is_empty())
}

/// `~/x` -> `<HOME>/x` (HOME from the request environment); anything else as is.
pub fn expand(env: &EnvMap, p: &str) -> Option<PathBuf> {
    match p.strip_prefix(defaults::text("harness.home_prefix")) {
        Some(rest) => nonblank(env, bootstrap::HOME_ENV).map(|h| Path::new(h).join(rest)),
        None => Some(PathBuf::from(p)),
    }
}

/// Whether a `*` glob (wildcards in the last component only) has a match.
fn glob_exists(path: &Path) -> bool {
    let (Some(dir), Some(pat)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return false };
    let re = format!("^{}$", pat.split('*').map(regex::escape).collect::<Vec<_>>().join(".*"));
    let Ok(re) = regex::Regex::new(&re) else { return false };
    crate::fsgate::read_dir(dir).is_ok_and(|rd| rd.flatten().any(|e| e.file_name().to_str().is_some_and(|n| re.is_match(n))))
}

/// How strongly a harness is detected (plan §5): the calling session's own environment outranks files on disk (DevSwarm's
/// app database exists on any machine it is installed on, so a file marker is weak evidence).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    /// Only a file / glob marker matched.
    File,
    /// An environment marker matched.
    Env,
}

/// Whether harness `f`'s own kill variable switches it off for a call with `env` (a named choice honours it like detection does).
fn killed(f: &File, env: &EnvMap) -> bool {
    f.detect.kill_env.as_deref().is_some_and(|k| nonblank(env, k).is_some())
}

/// How strongly harness `f` is present for a call with `env` (an inactive harness or one switched off by its kill variable
/// never is).
pub fn detection(f: &File, env: &EnvMap) -> Option<Strength> {
    let d = &f.detect;
    if !f.harness.active || killed(f, env) {
        return None;
    }
    if d.env_nonblank.iter().any(|k| nonblank(env, k).is_some()) || d.env_equals.iter().any(|e| env.get(&e.var).is_some_and(|v| *v == e.value)) {
        return Some(Strength::Env);
    }
    // an `env_set_unless` hit marks an installed harness (a path to its app database, like a file marker), not the calling
    // session's own environment: it counts as file strength so a session-env harness (Orca's terminal handle) wins over it
    (d.env_set_unless.iter().any(|e| nonblank(env, &e.var).is_some_and(|v| !v.trim().eq_ignore_ascii_case(&e.value)))
        || d.file_exists.iter().filter_map(|p| expand(env, p)).any(|p| p.exists())
        || d.glob_exists.iter().filter_map(|p| expand(env, p)).any(|p| glob_exists(&p)))
    .then_some(Strength::File)
}

/// Whether harness `f` is present for a call with `env` (at any strength).
pub fn detected(f: &File, env: &EnvMap) -> bool {
    detection(f, env).is_some()
}

/// Which harness serves a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// This one.
    Use(String),
    /// None (core anti-hall only).
    None,
    /// More than one detected and no setting names one: none is used, and the notice says so.
    Tie(Vec<String>, String),
}

/// The harness for a call: `harness.active` (or its environment override) names one, says `none`, or `auto` detects.
pub fn resolve(reg: &Registry, env: &EnvMap) -> Resolution {
    let env_choice = nonblank(env, defaults::text("harness.active_env")).map(str::to_string);
    let choice = env_choice.unwrap_or_else(|| defaults::text("harness.active").to_string());
    if choice == defaults::text("harness.word_none") {
        return Resolution::None;
    }
    if choice != defaults::text("harness.word_auto") {
        return match reg.get(&choice) {
            Some(h) if h.file.harness.active && !killed(&h.file, env) => Resolution::Use(choice),
            _ => Resolution::None,
        };
    }
    // only the strongest matches compete: a harness matched by files alone loses to one matched by the environment
    let found: Vec<(Strength, &str)> = reg.harnesses.iter().filter_map(|h| detection(&h.file, env).map(|s| (s, h.name.as_str()))).collect();
    let best = found.iter().map(|(s, _)| *s).max();
    let hits: Vec<String> = found.iter().filter(|(s, _)| Some(*s) == best).map(|(_, n)| n.to_string()).collect();
    match hits.as_slice() {
        [] => Resolution::None,
        [one] => Resolution::Use(one.clone()),
        many => {
            let names = many.join(", ");
            Resolution::Tie(many.to_vec(), defaults::render("harness.notice_tie", &[("names", &names), ("env", &defaults::text("harness.active_env"))]))
        }
    }
}

/// The host of a TARGET session: which harness serves the session whose process is `pid`, decided from the environment that process was
/// started with and from nothing the observer carries per call. One resolver for every gate that asks "whose host is this session"
/// (the agent wake watcher, the mesh wake watcher, the tracker's reminders), so they cannot disagree.
///
/// Defined results:
/// - the process environment is readable: every variable any loaded harness reads for detection or its kill switch, and the per-call
///   `harness.active_env` choice, is taken from THAT environment (unset there means unset: the observer's own markers and its per-call
///   choice never leak in). The owner's persistent `harness.active` and the files/paths of `base` still apply.
/// - `pid` is 0, or the environment cannot be read (process gone, denied, unsupported system): [`TargetHost::Unknown`]. Nothing is
///   inferred from the observer. Callers take the `default` row of their host table, which is the behaviour before hosts were told apart
///   (conservative: nothing is silenced or switched off for a host that could not be verified).
pub fn target_host(reg: &Registry, base: &EnvMap, pid: u32, read: &dyn Fn(u32, &str) -> SpawnRead) -> TargetHost {
    if pid == 0 {
        return TargetHost::Unknown;
    }
    let mut env = base.clone();
    for f in reg.harnesses.iter().map(|h| &h.file) {
        let d = &f.detect;
        let names = d.env_nonblank.iter().map(String::as_str).chain(d.env_equals.iter().map(|e| e.var.as_str()));
        let names = names.chain(d.env_set_unless.iter().map(|e| e.var.as_str())).chain(d.kill_env.as_deref());
        for n in names {
            match read(pid, n) {
                SpawnRead::Unreadable => return TargetHost::Unknown,
                SpawnRead::Value(v) => env.insert(n.to_string(), v),
                SpawnRead::Unset => env.remove(n),
            };
        }
    }
    // the per-call choice is the target's too: the observer's own value must not decide for another session
    let choice = defaults::text("harness.active_env");
    match read(pid, choice) {
        SpawnRead::Unreadable => return TargetHost::Unknown,
        SpawnRead::Value(v) => env.insert(choice.to_string(), v),
        SpawnRead::Unset => env.remove(choice),
    };
    match resolve(reg, &env) {
        Resolution::Use(n) => TargetHost::Host(n),
        _ => TargetHost::Plain,
    }
}

/// [`target_host`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetHost {
    /// The session runs under this harness.
    Host(String),
    /// The session's environment was read and no harness serves it (or none could be picked).
    Plain,
    /// The session's host could not be determined.
    Unknown,
}

impl TargetHost {
    /// The harness name for a per-host table lookup: `None` for a plain or unknown session (the table's `default` row).
    pub fn name(&self) -> Option<&str> {
        match self {
            TargetHost::Host(n) => Some(n),
            _ => None,
        }
    }
}

fn on_path(env: &EnvMap, name: &str) -> Option<PathBuf> {
    let path = env.get(defaults::text("harness.path_env"))?;
    std::env::split_paths(path).map(|d| d.join(name)).find(|p| p.is_file())
}

fn saved(env: &EnvMap, b: &Bin) -> Option<PathBuf> {
    let file = expand(env, b.saved_path_file.as_deref()?)?;
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    v.get(b.saved_path_field.as_deref()?)?.as_str().filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// Every place the CLI of `b` may be, in resolution order: the override variable, the saved path, PATH, the known locations.
/// Only paths that exist are listed (none of them is run), and never a configured shell or interpreter (an override or saved
/// path pointing at one would run the rendered argv as code).
pub fn bin_candidates(b: &Bin, env: &EnvMap) -> Vec<PathBuf> {
    labelled_candidates(b, env).into_iter().map(|(p, _)| p).collect()
}

/// Which step of the resolution a CLI path came from (a status label: the native drain's heartbeat records it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinFrom {
    /// The override variable.
    Override,
    /// The saved path file.
    Saved,
    /// A `PATH` entry.
    Path,
    /// A known location.
    Known,
}

fn labelled_candidates(b: &Bin, env: &EnvMap) -> Vec<(PathBuf, BinFrom)> {
    let mut out: Vec<(PathBuf, BinFrom)> = Vec::new();
    out.extend(b.env_override.as_deref().and_then(|k| nonblank(env, k)).map(|p| (PathBuf::from(p), BinFrom::Override)));
    out.extend(saved(env, b).map(|p| (p, BinFrom::Saved)));
    out.extend(on_path(env, &b.name).map(|p| (p, BinFrom::Path)));
    out.extend(b.known_locations.iter().filter_map(|p| expand(env, p)).map(|p| (p, BinFrom::Known)));
    out.into_iter().filter(|(p, _)| p.is_file() && !p.file_name().and_then(|n| n.to_str()).is_some_and(super::validate::shell_bin)).collect()
}

/// The CLI a call of `f` runs.
pub fn resolve_bin(f: &File, env: &EnvMap) -> Option<PathBuf> {
    resolve_bin_from(f, env).map(|(p, _)| p)
}

/// The CLI a role / identity lookup runs (#1166): the first existing known location of `b`, never the override variable, the
/// saved path or `PATH`, each of which a same-uid caller controls. `~/` expands against `env`'s home, which for a lookup is the
/// account's passwd home ([`super::op::lookup_env`]). None (no known location exists) leaves the role unresolved.
pub fn resolve_known_bin(b: &Bin, env: &EnvMap) -> Option<PathBuf> {
    b.known_locations
        .iter()
        .filter_map(|p| expand(env, p))
        .find(|p| p.is_file() && !p.file_name().and_then(|n| n.to_str()).is_some_and(super::validate::shell_bin))
}

/// [`resolve_bin`] and the step it came from.
pub fn resolve_bin_from(f: &File, env: &EnvMap) -> Option<(PathBuf, BinFrom)> {
    labelled_candidates(&f.harness.bin, env).into_iter().next()
}

fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn source_value(s: &Source, env: &EnvMap, ignored_env: &[String], lookup: Lookup<'_>) -> Option<String> {
    let alternatives = defaults::text("harness.field_alternatives");
    let read = |op: &str, fields: &str| {
        fields.split(alternatives).find_map(|field| {
            let v = lookup(op, field.trim())?;
            if s.encoding.is_some() {
                v.as_str().filter(|v| !v.trim().is_empty()).map(str::to_string)
            } else {
                value_text(&v).filter(|v| !fields.contains(alternatives) || !v.trim().is_empty())
            }
        })
    };
    if let Some(k) = &s.env {
        match env.get(k).filter(|_| !ignored_env.contains(k)) {
            Some(v) if !v.trim().is_empty() => return Some(v.clone()),
            Some(_) if s.empty_means.is_some() => return s.empty_means.clone(),
            _ => {}
        }
        if let (Some(op), Some(field)) = (&s.fallback_op, &s.fallback_field) {
            return read(op, field);
        }
        s.op.as_ref()?;
    }
    let (op, field) = (s.op.as_deref()?, s.field.as_deref()?);
    read(op, field)
}

/// One uniform identity field that comes from the request environment alone (its source names a variable): its non-blank value, `None`
/// for a field with no such source or a blank variable. No op is consulted and no process starts.
pub fn env_identity(f: &File, env: &EnvMap, field: &str) -> Option<String> {
    nonblank(env, f.identity.get(field)?.env.as_deref()?).map(str::to_string)
}

fn encode_identity(value: String, encoding: Option<&super::schema::IdentityEncoding>) -> String {
    match encoding {
        Some(super::schema::IdentityEncoding::Sha256) => super::load::sha256_hex(value.as_bytes()),
        None => value,
    }
}

/// The mesh identity (`[role] child_identity_field`) of the workspace whose host row is `row`, as `f` maps it: the daemon's self form
/// derives it from the checkout it proved ([`super::safety::proof_harness`] supplies `f`). `None` when the field is not mapped from
/// an op alone (a request variable never names it) or the row holds no value.
pub fn mesh_identity_of_row(f: &File, row: &Value) -> Option<String> {
    let field = f.role.child_identity_field.as_deref().unwrap_or_else(|| defaults::text("harness.field_workspace_id"));
    let source = f.identity.get(field).filter(|s| s.env.is_none() && s.op.is_some())?;
    let value = source_value(source, &EnvMap::default(), &[], &|_, path| super::parse::first(row, path))?;
    Some(encode_identity(value, source.encoding.as_ref()))
}

/// The uniform identity fields of the caller.
pub fn identity(f: &File, env: &EnvMap, lookup: Lookup<'_>) -> std::collections::BTreeMap<String, Option<String>> {
    f.identity
        .iter()
        .map(|(k, s)| {
            let value = source_value(s, env, &f.role.lookup_ignore_env, lookup).map(|value| encode_identity(value, s.encoding.as_ref()));
            (k.clone(), value)
        })
        .collect()
}

fn cond_holds(c: &Cond, env: &EnvMap, lookup: Lookup<'_>, ancestor: &dyn Fn() -> bool) -> bool {
    let v: Option<Value> = match (&c.env, &c.op, &c.field) {
        (Some(k), _, _) => env.get(k).map(|s| Value::String(s.clone())),
        (None, Some(op), Some(field)) => lookup(op, field),
        _ => None,
    };
    let Some(v) = v else { return false };
    let text = value_text(&v);
    c.bool_equals.is_none_or(|expected| v.as_bool() == Some(expected))
        && (!c.nonnull || !v.is_null())
        && (!c.nonblank || text.as_deref().is_some_and(|t| !t.trim().is_empty()))
        && c.equals.as_ref().is_none_or(|e| text.as_deref() == Some(e.as_str()))
        && c.matches.as_ref().is_none_or(|re| regex::Regex::new(re).is_ok_and(|re| text.as_deref().is_some_and(|t| re.is_match(t))))
        && (!c.agent_ancestor || ancestor()) // last: the process walk runs only when every other test already holds
}

/// Whether the caller is a child workspace. The fixed engine rule for every harness: when no condition holds (or none can be
/// evaluated) this predicate alone supplies no positive Primary evidence.
pub fn is_child(f: &File, env: &EnvMap, lookup: Lookup<'_>) -> bool {
    is_child_with(f, env, lookup, &|| request_ancestor(env))
}

/// Whether the request's sender has an agent harness among its ancestors. Server side the walk starts at the sender's pid (the
/// request's `request_env.peer_pid_key`), never at this process: the daemon's own parent is init. A missing, zero or unparsable
/// peer pid is an agent (fail closed, never a human).
pub fn request_ancestor(env: &EnvMap) -> bool {
    request_ancestor_with(env, &ah_core::procid::agent_ancestor_from)
}

/// [`request_ancestor`] with the walk from a pid injected.
pub fn request_ancestor_with(env: &EnvMap, walk: &dyn Fn(u32) -> bool) -> bool {
    match env.get(defaults::text("request_env.peer_pid_key")).and_then(|v| v.parse::<u32>().ok()) {
        Some(pid) if pid > 0 => walk(pid),
        _ => true,
    }
}

/// [`is_child`] with the agent-ancestry answer injected (`agent_ancestor` conditions ask it).
pub fn is_child_with(f: &File, env: &EnvMap, lookup: Lookup<'_>, ancestor: &dyn Fn() -> bool) -> bool {
    f.role.child_when_any.iter().any(|c| cond_holds(c, env, lookup, ancestor))
}

/// Whether `path` lies inside a child workspace of harness `f`.
pub fn in_workspace(f: &File, path: &str) -> bool {
    paths_contain(&f.paths, path)
}

fn paths_contain(p: &Paths, path: &str) -> bool {
    p.workspace_root_markers.iter().any(|m| path.contains(m.as_str()))
        || p.workspace_root_regex.iter().any(|re| regex::Regex::new(re).is_ok_and(|re| re.is_match(path)))
}

/// The union of the environment names every loaded harness needs forwarded (detect, identity, role, bin override,
/// env_forward): the input of the client capture filter (plan §5; wired in P2b). Only a TRUSTED harness file contributes (an
/// edited, unreviewed one forwards nothing), and a name matching `harness.forward_deny` (secret-shaped) or
/// `request_env.presence_only` is always dropped, whatever a file declares.
pub fn forward_names(reg: &Registry) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for h in reg.harnesses.iter().filter(|h| super::safety::trusted(h)) {
        let f = &h.file;
        out.extend(f.env_forward.names.iter().cloned());
        out.extend(f.detect.env_nonblank.iter().cloned());
        out.extend(f.detect.env_equals.iter().chain(&f.detect.env_set_unless).map(|e| e.var.clone()));
        out.extend(f.detect.kill_env.iter().cloned());
        out.extend(f.harness.bin.env_override.iter().cloned());
        out.extend(f.identity.values().filter_map(|s| s.env.clone()));
        out.extend(f.role.child_when_any.iter().filter_map(|c| c.env.clone()));
    }
    let deny = defaults::list("harness.forward_deny");
    out.retain(|n| {
        !deny.iter().any(|g| ah_shellwords::dispatch::shellwords::glob_match(g, n)) && !defaults::list("request_env.presence_only").contains(&n.as_str())
    });
    out.sort();
    out.dedup();
    out
}

/// What one request's harness says about the caller (plan §5): everything a consumer needs without knowing a host's name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestHarness {
    /// The harness that serves the call (None: core anti-hall only, or a tie).
    pub name: Option<String>,
    /// More than one harness matched equally and no setting names one (empty otherwise).
    pub tie: Vec<String>,
    /// Whether the caller is a child workspace (also false when the role is unresolved).
    pub is_child: bool,
    /// A serving harness requires role evidence that its lookup could not provide.
    pub role_unresolved: bool,
    /// The serving harness requires positive role lookup evidence for owner operations.
    pub require_resolved_lookup: bool,
    /// Owner-level verbs are refused to agent callers of the serving harness (also set when any tied harness locks them).
    pub owner_agent_lock: bool,
    /// The `"verb subverb"` owner forms a resolved Primary agent may still run under the lock (`[role] agent_owner_allow`).
    pub agent_owner_allow: Vec<String>,
    /// The harness's lineage Primary proof runs on this system (`[role] primary_proof = "lineage"`, `proof_chain.os`): lifting the
    /// owner lock for an agent then needs the daemon's process proof, never the role lookup.
    pub proof_active: bool,
    /// The `"verb subverb"` owner forms a PROVEN Primary agent may run under the lock (`[role] proven_primary_verbs`).
    pub proven_primary_verbs: Vec<String>,
    /// The configured mapped mesh identity field required before child descriptor fallback.
    pub child_identity_field: Option<String>,
    /// The identity field holding the workspace id in the host's own spelling (`[role] workspace_address_field`).
    pub workspace_address_field: Option<String>,
    /// The identity fields the harness file declares (a field only an op can answer comes from the seam's read-only lookup, None where it cannot run).
    pub identity: std::collections::BTreeMap<String, Option<String>>,
    /// The host verb lists of the harness's `[guards]`.
    pub guards: std::collections::BTreeMap<String, Vec<String>>,
    paths: Paths,
}

impl RequestHarness {
    /// The configured mesh identity, or the legacy uniform workspace id.
    pub fn workspace_id(&self) -> Option<&str> {
        let field = self.child_identity_field.as_deref().unwrap_or_else(|| defaults::text("harness.field_workspace_id"));
        self.identity.get(field).and_then(|value| value.as_deref())
    }

    /// The host's own id of the workspace the role lookup placed the caller in (`None`: the harness declares no address field, or the
    /// lookup had no answer). It answers for the caller's directory, so it is a claim: the daemon's process proof is asked whether the
    /// calling session really is that workspace's agent.
    pub fn workspace_address(&self) -> Option<&str> {
        self.identity.get(self.workspace_address_field.as_deref()?).and_then(|v| v.as_deref()).filter(|v| !v.trim().is_empty())
    }

    /// Compare a raw host id in the same representation as the caller's workspace identity.
    pub(super) fn owns_workspace(&self, file: &File, id: &str) -> bool {
        if let Some(field) = &file.role.workspace_address_field {
            return self.identity.get(field).and_then(|v| v.as_deref()) == Some(id);
        }
        let field = self.child_identity_field.as_deref().unwrap_or_else(|| defaults::text("harness.field_workspace_id"));
        let encoding = file.identity.get(field).and_then(|s| s.encoding.as_ref());
        self.workspace_id().is_some_and(|own| own == encode_identity(id.to_owned(), encoding))
    }

    /// Whether the harness positively resolved the caller as Primary.
    pub fn is_primary(&self) -> bool {
        !self.is_child && !self.role_unresolved
    }

    /// The child, primary or unresolved role name configured for the seam.
    pub fn role(&self) -> &'static str {
        if self.role_unresolved {
            defaults::text("harness.role_unresolved")
        } else if self.is_child {
            defaults::text("harness.role_child")
        } else {
            defaults::text("harness.role_primary")
        }
    }

    /// Whether `path` lies inside a child workspace of the serving harness (false with none).
    pub fn in_workspace(&self, path: &str) -> bool {
        self.name.is_some() && paths_contain(&self.paths, path)
    }
}

/// The harness of one request: `harness.active` (auto | none | a name) and each harness's kill variable decide which serves it
/// ([`resolve`]), then role, identity and guards are read from its file. A field or condition only an op can answer is asked of
/// the seam's read-only `Caller::Lookup` path (trust-gated, one host call per op per request); where that op cannot run it is
/// absent. Harnesses requiring lookup evidence remain unresolved when it is missing. The default runner is the real one, which the test guard
/// ([`crate::hcguard`]) keeps off a real host in a test build; [`for_request_with`] takes a runner of its own.
pub fn for_request(reg: &Registry, env: &EnvMap) -> RequestHarness {
    for_request_with(reg, env, &super::runner::System::configured(), &super::tele::FileSink)
}

/// [`for_request`] with an explicit runner and telemetry sink.
pub fn for_request_with(reg: &Registry, env: &EnvMap, runner: &dyn super::runner::Runner, sink: &dyn super::tele::Sink) -> RequestHarness {
    for_request_with_cwd(reg, env, None, runner, sink)
}

/// [`for_request_with`] with the caller's working directory for identity and role lookup ops.
pub fn for_request_with_cwd(
    reg: &Registry,
    env: &EnvMap,
    cwd: Option<&str>,
    runner: &dyn super::runner::Runner,
    sink: &dyn super::tele::Sink,
) -> RequestHarness {
    for_request_with_ancestry(reg, env, cwd, runner, sink, &|| request_ancestor(env))
}

/// [`for_request_with_cwd`] with the agent-ancestry answer injected (asked by `agent_ancestor` role conditions only).
pub fn for_request_with_ancestry(
    reg: &Registry,
    env: &EnvMap,
    cwd: Option<&str>,
    runner: &dyn super::runner::Runner,
    sink: &dyn super::tele::Sink,
    ancestor: &dyn Fn() -> bool,
) -> RequestHarness {
    let r = for_request_static(reg, env);
    let Some(h) = r.name.as_deref().and_then(|n| reg.get(n)) else { return r };
    with_role(r, h, env, cwd, runner, sink, ancestor)
}

/// The request harness of the harness named `name`, whatever the request environment detects or switches off: the command line uses
/// it when the caller's real process chain proves it runs under that harness ([`super::lineage::harness_of_chain`]), so clearing the
/// environment (`env -i`) or setting a kill variable never takes the caller out of the harness's role rules. `None` when no such
/// harness is loaded.
pub fn for_named_with_ancestry(
    reg: &Registry,
    name: &str,
    env: &EnvMap,
    cwd: Option<&str>,
    runner: &dyn super::runner::Runner,
    sink: &dyn super::tele::Sink,
    ancestor: &dyn Fn() -> bool,
) -> Option<RequestHarness> {
    let h = reg.get(name)?;
    Some(with_role(static_of(h, Vec::new()), h, env, cwd, runner, sink, ancestor))
}

fn with_role(
    r: RequestHarness,
    h: &super::Harness,
    env: &EnvMap,
    cwd: Option<&str>,
    runner: &dyn super::runner::Runner,
    sink: &dyn super::tele::Sink,
    ancestor: &dyn Fn() -> bool,
) -> RequestHarness {
    let table = super::safety::Table::current();
    let lookup = super::op::lookup_fields(h, &table, cwd, Some(env), runner, sink);
    role_by(r, h, env, &lookup, ancestor)
}

/// Role and identity of harness `h` from the answers of `lookup`.
fn role_by(mut r: RequestHarness, h: &super::Harness, env: &EnvMap, lookup: Lookup<'_>, ancestor: &dyn Fn() -> bool) -> RequestHarness {
    r.is_child = is_child_with(&h.file, env, lookup, ancestor);
    r.role_unresolved = h.file.role.require_resolved_lookup
        && !r.is_child
        && h.file.role.child_when_any.iter().any(|c| match (&c.op, &c.field) {
            (Some(op), Some(field)) => lookup(op, field).is_none_or(|v| c.bool_equals.is_some() && !v.is_boolean()),
            _ => false,
        });
    r.child_identity_field = h.file.role.child_identity_field.clone();
    r.workspace_address_field = h.file.role.workspace_address_field.clone();
    r.identity = identity(&h.file, env, lookup);
    r
}

/// The synchronous op lookups this thread has started so far ([`super::op::sync_lookups`]).
pub fn sync_lookups_on_this_thread() -> u64 {
    super::op::sync_lookups()
}

/// The request harness as the daemon already knows it ([`for_request_cached`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cached {
    /// Role and identity from the held rows (a field with no held answer is absent).
    pub harness: RequestHarness,
    /// A field the role needs has no held answer yet and no condition proved a child: the role is not known on this call.
    pub cold: bool,
    /// A held answer is missing or past `harness.lookup_cache_ttl_ms`: a background lookup should run ([`refresh_in_background`]).
    pub refresh: bool,
    /// No held row could ever answer this call (no daemon dispatch, session or directory, reuse switched off, an op the cache does
    /// not keep): only a waiting read can. The role is not known here ([`Cached::cold`] is set) and no lookup was started or waited on.
    pub uncacheable: bool,
    /// A previous lookup failed for this context. A retry may still succeed.
    pub failed: bool,
}

/// [`for_request_with_ancestry`] answered from the workspace rows the daemon already holds: a check on the hot path never waits
/// on a lookup in flight and never starts one, and no `runner` launch happens here at all. A question no held row could ever
/// answer (no daemon dispatch, no session, no directory, reuse switched off) is reported cold and `uncacheable`; the caller
/// chooses whether to wait for it ([`for_request_with_ancestry`]) or to decide without the role.
pub fn for_request_cached(reg: &Registry, env: &EnvMap, cwd: Option<&str>, ancestor: &dyn Fn() -> bool) -> Cached {
    let r = for_request_static(reg, env);
    let Some(h) = r.name.as_deref().and_then(|n| reg.get(n)) else { return Cached { harness: r, ..Cached::default() } };
    let table = super::safety::Table::current();
    let state = super::op::PeekState::default();
    let held = {
        let lookup = super::op::peek_fields(h, &table, cwd, env, &state);
        role_by(r.clone(), h, env, &lookup, ancestor)
    };
    let cold = (state.cold.get() || state.wait.get()) && !held.is_child;
    Cached { harness: held, cold, refresh: state.refresh.get(), uncacheable: state.wait.get(), failed: state.failed.get() }
}

/// Run the request's role and identity lookups on a thread of their own, so the rows they leave answer the next
/// [`for_request_cached`]. At most one runs per session and directory (later requests coalesce into it); `false` when none started.
pub fn refresh_in_background<R: super::runner::Runner + Send + Sync + 'static>(
    reg: std::sync::Arc<Registry>,
    env: EnvMap,
    cwd: Option<String>,
    runner: std::sync::Arc<R>,
    sink: std::sync::Arc<dyn super::tele::Sink>,
) -> bool {
    let Resolution::Use(name) = resolve(&reg, &env) else { return false };
    let Some(session) = reg.get(&name).and_then(|h| super::lookup_cache::session_key(h, &env)) else { return false };
    let Some(claim) = super::lookup_cache::begin_refresh(session, cwd.clone()) else { return false };
    crate::threads::spawn_named(defaults::text("harness.refresh_thread_name").to_string(), move || {
        let _claim = claim;
        super::lookup_cache::with_hook(cwd.as_deref(), || for_request_with_cwd(&reg, &env, cwd.as_deref(), &*runner, &*sink));
    })
    .is_ok()
}

/// [`for_request_cached`] on the running plugin's harnesses with the request's working directory; a refresh it asks for starts
/// in the background on the real runner.
pub fn for_request_cached_current(env: &EnvMap, cwd: Option<&str>) -> Cached {
    let reg = super::load::current_readonly();
    let cwd = cwd.map(str::to_owned).or_else(super::lookup_cache::hook_cwd);
    let out = for_request_cached(&reg, env, cwd.as_deref(), &|| request_ancestor(env));
    if out.refresh {
        refresh_in_background(reg, env.clone(), cwd, std::sync::Arc::new(super::runner::System::configured()), std::sync::Arc::new(super::tele::FileSink));
    }
    out
}

/// [`for_request`] without the op lookup: which harness serves the call, its `[guards]` and its workspace paths. Role and identity
/// stay at their no-answer values (unresolved when required, empty): only [`for_request_with`] fills them.
pub fn for_request_static(reg: &Registry, env: &EnvMap) -> RequestHarness {
    let (name, tie) = match resolve(reg, env) {
        Resolution::Use(n) => (Some(n), Vec::new()),
        Resolution::None => (None, Vec::new()),
        Resolution::Tie(names, _) => (None, names),
    };
    let Some(h) = name.as_deref().and_then(|n| reg.get(n)) else {
        // a detection tie never clears the role evidence to the Primary: when any tied harness requires resolved role evidence the role stays unresolved
        let unresolved = tie.iter().any(|n| reg.get(n).is_some_and(|t| t.file.role.require_resolved_lookup));
        let locked = tie.iter().any(|n| reg.get(n).is_some_and(|t| super::safety::guarded_role(t).owner_agent_lock));
        return RequestHarness { tie, role_unresolved: unresolved, require_resolved_lookup: unresolved, owner_agent_lock: locked, ..RequestHarness::default() };
    };
    static_of(h, tie)
}

fn static_of(h: &super::Harness, tie: Vec<String>) -> RequestHarness {
    // the lock and proof keys of an untrusted file are its pristine twin's (an unreviewed edit never lifts the lock)
    let role = super::safety::guarded_role(h);
    RequestHarness {
        name: Some(h.name.clone()),
        tie,
        role_unresolved: h.file.role.require_resolved_lookup,
        require_resolved_lookup: role.require_resolved_lookup,
        owner_agent_lock: role.owner_agent_lock,
        agent_owner_allow: role.agent_owner_allow.clone(),
        proof_active: super::lineage::active(&role).is_some(),
        proven_primary_verbs: role.proven_primary_verbs.clone(),
        guards: h.file.guards.clone(),
        paths: h.file.paths.clone(),
        ..RequestHarness::default()
    }
}

/// [`for_request`] on the running plugin's harnesses.
pub fn for_request_current(env: &EnvMap) -> RequestHarness {
    for_request(&super::load::current_readonly(), env)
}

/// [`for_request_current`] for the command line, which runs in the caller's own process: its ancestry is this process's. Never use
/// it server side.
pub fn for_request_current_cli(env: &EnvMap) -> RequestHarness {
    for_request_with_ancestry(
        &super::load::current_readonly(),
        env,
        None,
        &super::runner::System::configured(),
        &super::tele::FileSink,
        &ah_core::procid::agent_ancestor,
    )
}

/// [`for_named_with_ancestry`] for the command line on the running plugin's harnesses (its ancestry is this process's). Never use it
/// server side.
pub fn for_named_current_cli(name: &str, env: &EnvMap) -> Option<RequestHarness> {
    for_named_with_ancestry(
        &super::load::current_readonly(),
        name,
        env,
        None,
        &super::runner::System::configured(),
        &super::tele::FileSink,
        &ah_core::procid::agent_ancestor,
    )
}

/// [`for_request_current`] with the request's working directory for lookup ops.
pub fn for_request_current_in(env: &EnvMap, cwd: Option<&str>) -> RequestHarness {
    for_request_with_cwd(&super::load::current_readonly(), env, cwd, &super::runner::System::configured(), &super::tele::FileSink)
}

/// [`for_request_static`] on the running plugin's harnesses.
pub fn for_request_static_current(env: &EnvMap) -> RequestHarness {
    for_request_static(&super::load::current_readonly(), env)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLE_FIXTURE: &str = r#"
[harness]
name = "test"
schema_version = 1
[harness.bin]
name = "test"
[detect]
env_nonblank = ["TEST_HOST"]
[role]
owner_agent_lock = true
child_when_any = [{ env = "TEST_CHILD", nonblank = true }]
"#;

    #[test]
    fn primary_proof_defaults_to_none_and_unknown_modes_reject_the_file() {
        use crate::harness::schema::PrimaryProof;
        let absent: File = toml::from_str(ROLE_FIXTURE).unwrap();
        assert_eq!(absent.role.primary_proof, PrimaryProof::None);
        assert!(absent.role.proof.is_none());
        let invalid = format!("{ROLE_FIXTURE}primary_proof = 'unknown'");
        assert!(toml::from_str::<File>(&invalid).unwrap_err().to_string().contains("unknown variant"));
    }

    #[test]
    fn lineage_parses_the_host_proof_parameters() {
        use crate::harness::schema::PrimaryProof;
        let config = r#"
primary_proof = "lineage"
[role.proof]
proof_agents = ["agent"]
launcher_exe = "/launcher"
launcher_sig = { team = "LT", identifier = "launcher" }
launcher_hops = []
anchor_op = "anchor"
anchor_field = "pid"
anchor_exe_glob = "/hosts/*"
anchor_sig = { team = "AT", identifier = "host" }
anchor_ppid = 1
session_exec_env = "SESSION"
structured_exec_env = { var = "STRUCTURED", value = "yes" }
child_exec_env = ["CHILD"]
session_op = "sessions"
session_match = "id"
session_worktree_field = "workspace"
root_when = { op = "workspace", field = "parent", null = true }
hop_allow = ["/shell"]
seat_scope = "project"
seat_key_field = "project_id"
seat_rule = "refuse_ambiguous"
seat_first = "human"
seat_pin = "session"
seat_reseat = "same_session"
takeover = "human"
seat_audit_path = "test/audit"
seat_audit_required = true
seat_notify = "admin"
seat_notify_required = false
seat_ack_verb = "test ack"
seat_unacked_doctor = true
seat_unacked_statusline = true
"#;
        let file: File = toml::from_str(&format!("{ROLE_FIXTURE}{config}")).unwrap();
        assert_eq!(file.role.primary_proof, PrimaryProof::Lineage);
        let proof = file.role.proof.unwrap();
        assert_eq!(proof.anchor_sig.team, "AT");
        assert!(proof.root_when.null && proof.seat_audit_required);
    }

    #[test]
    fn absent_and_explicit_none_keep_role_resolution_and_the_owner_lock() {
        crate::defaults::init().unwrap();
        for mode in ["", "primary_proof = 'none'"] {
            for (lookup, child, role) in [(false, "", "primary"), (false, "child", "child"), (true, "", "unresolved")] {
                let mut file: File = toml::from_str(&format!("{ROLE_FIXTURE}{mode}")).unwrap();
                if lookup {
                    file.role.require_resolved_lookup = true;
                    file.role.child_when_any.push(Cond { op: Some("missing".into()), field: Some("parent".into()), nonnull: true, ..Cond::default() });
                }
                let harness = crate::harness::Harness {
                    name: file.harness.name.clone(),
                    file,
                    layer: crate::harness::Layer::Edited,
                    sha256: String::new(),
                    fill: String::new(),
                    pristine_identical: false,
                    rejected: None,
                };
                let registry = Registry { harnesses: vec![harness], ..Registry::default() };
                let env = [("TEST_HOST".into(), "yes".into()), ("TEST_CHILD".into(), child.into())].into();
                let resolved = for_request(&registry, &env);
                assert_eq!(resolved.name.as_deref(), Some("test"));
                assert_eq!(resolved.role(), role);
                assert!(resolved.owner_agent_lock);
            }
        }
    }

    #[test]
    fn env_identity_reads_only_a_variable_backed_field_and_starts_no_op() {
        crate::defaults::init().unwrap();
        let f: File = toml::from_str("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[identity]\nhandle = { env = \"T_HANDLE\" }\nproject = { op = \"self.workspace\", field = \"projectId\" }\n").unwrap();
        let env = |v: &str| -> EnvMap { [("T_HANDLE".to_string(), v.to_string())].into() };
        assert_eq!(env_identity(&f, &env("term_1"), "handle").as_deref(), Some("term_1"));
        assert_eq!(env_identity(&f, &env("  "), "handle"), None, "a blank variable is no handle");
        assert_eq!(env_identity(&f, &EnvMap::new(), "handle"), None);
        assert_eq!(env_identity(&f, &env("term_1"), "project"), None, "an op-backed field is never resolved here");
        assert_eq!(env_identity(&f, &env("term_1"), "absent"), None);
    }

    #[test]
    fn orca_lookup_requires_a_nonblank_string_before_hashing_and_devswarm_keeps_legacy_values() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let orca = &reg.get("orca").unwrap().file;
        for value in [Value::String(String::new()), Value::String(" \t".into()), Value::Null, Value::Bool(true), serde_json::json!(42)] {
            let fields = identity(orca, &EnvMap::new(), &|_, _| Some(value.clone()));
            assert_eq!(fields.get("mesh_workspace_id"), Some(&None));
        }
        let fields = identity(orca, &EnvMap::new(), &|_, _| Some(Value::String("repo::child".into())));
        assert_eq!(fields.get("mesh_workspace_id").and_then(|v| v.as_deref()), Some(super::super::load::sha256_hex(b"repo::child").as_str()));
        let source: Source = toml::from_str(
            r#"op = "self.workspace"
field = "id""#,
        )
        .unwrap();
        for value in [Value::String(String::new()), Value::String(" \t".into()), Value::Bool(true), serde_json::json!(42)] {
            assert_eq!(source_value(&source, &EnvMap::new(), &[], &|_, _| Some(value.clone())), value_text(&value));
        }
    }

    #[test]
    fn only_a_trusted_harness_forwards_names_and_secret_shaped_ones_are_always_dropped() {
        use super::super::load::{Harness, Layer};
        crate::defaults::init().unwrap();
        let toml = "[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[env_forward]\nnames = [\"T_SESSION\", \"ORCA_PAIRING_CODE\", \"X_TOKEN\", \"MY_API_KEY\", \"ANTHROPIC_API_KEY\"]\n";
        let mk = |pristine_identical| Registry {
            harnesses: vec![Harness {
                name: "t".into(),
                file: toml::from_str(toml).unwrap(),
                layer: Layer::Edited,
                sha256: "unrecorded".into(),
                fill: String::new(),
                pristine_identical,
                rejected: None,
            }],
            ..Registry::default()
        };
        assert_eq!(forward_names(&mk(false)), Vec::<String>::new(), "an untrusted (edited, unreviewed) file forwards nothing");
        assert_eq!(forward_names(&mk(true)), vec!["T_SESSION".to_string()], "a trusted file's secret-shaped and presence-only names are dropped");
    }

    #[test]
    fn every_name_the_shipped_harness_files_declare_survives_the_deny_list() {
        crate::defaults::init().unwrap();
        let reg = super::super::load::current();
        let kept = forward_names(&reg);
        let deny = crate::defaults::list("harness.forward_deny");
        let mut checked = 0;
        for h in &reg.harnesses {
            let f = &h.file;
            let names =
                f.env_forward.names.iter().cloned().chain(f.identity.values().filter_map(|s| s.env.clone())).chain(f.detect.env_nonblank.iter().cloned());
            for n in names {
                assert!(!deny.iter().any(|g| ah_shellwords::dispatch::shellwords::glob_match(g, &n)), "{}: {n} matches the deny-list", h.name);
                assert!(kept.contains(&n), "{}: {n} is not forwarded", h.name);
                checked += 1;
            }
        }
        assert!(checked > 10 && kept.contains(&"DEVSWARM_REPO_KEY".to_string()), "checked {checked}");
    }

    #[test]
    fn file_and_glob_markers_expand_home_from_the_request_environment() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("harness-detect-{}", std::process::id()));
        std::fs::create_dir_all(home.join("app")).unwrap();
        std::fs::write(home.join("app/state-42.db"), "").unwrap();
        let f: File =
            toml::from_str("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[detect]\nglob_exists = [\"~/app/state-*.db\"]\n")
                .unwrap();
        let env: EnvMap = [(bootstrap::HOME_ENV.to_string(), home.display().to_string())].into();
        assert!(detected(&f, &env));
        let other: EnvMap = [(bootstrap::HOME_ENV.to_string(), home.join("app").display().to_string())].into();
        assert!(!detected(&f, &other), "HOME comes from the request, not the process");
        let g: File =
            toml::from_str("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[detect]\nfile_exists = [\"~/app/state-42.db\"]\n")
                .unwrap();
        assert!(detected(&g, &env) && !detected(&g, &EnvMap::new()));
    }

    #[test]
    fn an_environment_match_outranks_a_file_match_and_only_equal_strengths_tie() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("harness-rank-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("installed.db"), "").unwrap();
        let file = |name: &str, detect: &str| -> crate::harness::Harness {
            let f: File =
                toml::from_str(&format!("[harness]\nname = \"{name}\"\nschema_version = 1\n[harness.bin]\nname = \"{name}\"\n[detect]\n{detect}\n")).unwrap();
            crate::harness::Harness {
                name: name.into(),
                file: f,
                layer: crate::harness::Layer::Pristine,
                sha256: String::new(),
                fill: String::new(),
                pristine_identical: true,
                rejected: None,
            }
        };
        let reg = Registry {
            harnesses: vec![
                file("disk", "file_exists = [\"~/installed.db\"]"),
                file("live", "env_nonblank = [\"LIVE_ID\"]"),
                file("also", "env_nonblank = [\"ALSO_ID\"]"),
            ],
            ..Registry::default()
        };
        let env = |pairs: &[(&str, &str)]| -> EnvMap {
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).chain([(bootstrap::HOME_ENV.to_string(), home.display().to_string())]).collect()
        };
        assert_eq!(resolve(&reg, &env(&[("LIVE_ID", "1")])), Resolution::Use("live".into()), "env beats a file marker");
        assert_eq!(resolve(&reg, &env(&[])), Resolution::Use("disk".into()), "a file marker alone still detects");
        assert!(matches!(resolve(&reg, &env(&[("LIVE_ID", "1"), ("ALSO_ID", "1")])), Resolution::Tie(..)), "equal strengths tie");
    }

    #[test]
    fn an_app_db_path_marker_is_file_strength_so_a_session_env_harness_wins_over_it() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let mut ds = reg.get("devswarm").unwrap().clone();
        ds.file.harness.active = true;
        let orca = {
            let f: File = toml::from_str(
                "[harness]\nname = \"orca\"\nschema_version = 1\n[harness.bin]\nname = \"orca\"\n[detect]\nenv_nonblank = [\"ORCA_TERMINAL_HANDLE\"]\n",
            )
            .unwrap();
            crate::harness::Harness {
                name: "orca".into(),
                file: f,
                layer: crate::harness::Layer::Pristine,
                sha256: String::new(),
                fill: String::new(),
                pristine_identical: true,
                rejected: None,
            }
        };
        let both = Registry { harnesses: vec![ds, orca], ..Registry::default() };
        let env = |pairs: &[(&str, &str)]| -> EnvMap {
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).chain([(bootstrap::HOME_ENV.to_string(), "/nonexistent-home".to_string())]).collect()
        };
        let path = ("ANTIHALL_DEVSWARM_APP_DB", "/some/app.db");
        assert_eq!(
            resolve(&both, &env(&[("ORCA_TERMINAL_HANDLE", "t-1"), path])),
            Resolution::Use("orca".into()),
            "Orca's terminal env beats an exported APP_DB path"
        );
        assert_eq!(resolve(&both, &env(&[path])), Resolution::Use("devswarm".into()), "APP_DB alone still resolves DevSwarm");
        assert_eq!(detection(&both.get("devswarm").unwrap().file, &env(&[path])), Some(Strength::File));
    }

    /// The shipped files, DevSwarm installed (its app database exists under HOME): Orca markers win once Orca is active (an
    /// environment marker outranks an installed file); Orca's markers beside DevSwarm's own ENVIRONMENT markers are a genuine tie;
    /// Orca ships active, so the shipped files behave the same way; a DevSwarm-only environment still resolves to DevSwarm.
    #[test]
    fn orca_markers_beat_an_installed_devswarm_and_tie_only_with_devswarm_env_markers() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let home = crate::testtmp::path(format!("detect-orca-{}", std::process::id()));
        let db = home.join("Library/Application Support/DevSwarm/devswarm.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        std::fs::write(&db, "").unwrap();
        let (h, rest) = (bootstrap::HOME_ENV, home.display().to_string());
        let env =
            |pairs: &[(&str, &str)]| -> EnvMap { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).chain([(h.to_string(), rest.clone())]).collect() };
        let mut active = reg.clone();
        for x in &mut active.harnesses {
            x.file.harness.active = true;
        }
        let orca = [("ORCA_TERMINAL_HANDLE", "t-1")];
        assert_eq!(detection(&active.get("devswarm").unwrap().file, &env(&[])), Some(Strength::File), "the installed app database is file strength");
        assert_eq!(resolve(&active, &env(&orca)), Resolution::Use("orca".into()), "Orca's session env beats the installed DevSwarm file");
        assert_eq!(resolve(&active, &env(&[("ORCA_AGENT_SESSION_ID", "c-1")])), Resolution::Use("orca".into()));
        assert!(matches!(resolve(&active, &env(&[orca[0], ("DEVSWARM_REPO_ID", "r1")])), Resolution::Tie(..)), "both env marker sets: a real tie");
        assert!(reg.get("orca").unwrap().file.harness.active, "Orca ships active");
        assert_eq!(resolve(&reg, &env(&orca)), Resolution::Use("orca".into()), "shipped as is, an Orca env resolves to Orca");
        assert!(matches!(resolve(&reg, &env(&[orca[0], ("DEVSWARM_REPO_ID", "r1")])), Resolution::Tie(..)), "shipped as is, both env marker sets tie");
        assert_eq!(resolve(&reg, &env(&[("DEVSWARM_REPO_ID", "r1")])), Resolution::Use("devswarm".into()), "a DevSwarm-only env still resolves to DevSwarm");
    }

    /// A detection tie never clears the role evidence to the Primary: Orca beside DevSwarm's env markers stays unresolved and locks
    /// owner verbs for agents, while a DevSwarm-only caller keeps its Primary / child answers unchanged.
    #[test]
    fn a_detection_tie_with_orca_stays_unresolved_and_devswarm_alone_keeps_its_roles() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::harness_fixture::owner_activated_root(), None); // activates orca through the owner's trusted override
        let env = |pairs: &[(&str, &str)]| -> EnvMap { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let tied = env(&[("ORCA_TERMINAL_HANDLE", "t-1"), ("DEVSWARM_REPO_ID", "r1")]);
        assert!(matches!(resolve(&reg, &tied), Resolution::Tie(..)));
        let t = for_request_static(&reg, &tied);
        assert!(t.name.is_none() && !t.tie.is_empty());
        assert!(t.role_unresolved && t.require_resolved_lookup && t.owner_agent_lock && !t.is_primary() && !t.is_child);
        assert_eq!(t.role(), "unresolved");
        let none = |_: &str, _: &str| None;
        for branch in ["", "feat/child"] {
            let ds = env(&[("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_BUILDER_ID", "b"), ("DEVSWARM_SOURCE_BRANCH", branch)]);
            let h = for_request_static(&reg, &ds);
            assert_eq!(h.name.as_deref(), Some("devswarm"));
            assert!(!h.role_unresolved && !h.owner_agent_lock && !h.require_resolved_lookup, "DevSwarm never requires lookup evidence or locks owner verbs");
            let ds_file = &reg.get("devswarm").unwrap().file;
            assert_eq!(is_child(ds_file, &ds, &none), !branch.is_empty());
            assert_eq!(is_child_with(ds_file, &ds, &none, &|| true), !branch.is_empty(), "DevSwarm verdicts ignore ancestry");
        }
    }

    /// Server side the ancestry walk starts at the request's peer pid; a missing, zero or unparsable one is an agent, never a human.
    #[test]
    fn the_request_ancestry_walks_from_the_peer_pid_and_a_missing_one_is_an_agent() {
        crate::defaults::init().unwrap();
        let key = defaults::text("request_env.peer_pid_key").to_string();
        let with = |v: Option<&str>| -> EnvMap { v.map(|v| (key.clone(), v.to_string())).into_iter().collect() };
        let walk = |pid: u32| pid == 42;
        assert!(request_ancestor_with(&with(Some("42")), &walk), "the peer's own answer");
        assert!(!request_ancestor_with(&with(Some("7")), &walk), "another pid answers no");
        for missing in [None, Some("0"), Some("x"), Some("")] {
            assert!(request_ancestor_with(&with(missing), &walk), "{missing:?}: a child, never a human");
        }
    }

    #[test]
    fn orca_treats_any_terminal_handle_as_a_child_and_locks_owner_verbs_for_agents() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let orca = &reg.get("orca").unwrap().file;
        let env = |pairs: &[(&str, &str)]| -> EnvMap { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let none = |_: &str, _: &str| None;
        assert!(orca.role.owner_agent_lock && orca.role.require_resolved_lookup);
        assert_eq!(orca.role.lookup_ignore_env, vec!["ORCA_CLI_COMMAND".to_string(), "ORCA_WORKTREE_ID".to_string()]);
        let (agent, human) = (|| true, || false);
        for handle in ["term_abc", "t-1", "anything-at-all"] {
            let e = env(&[("ORCA_TERMINAL_HANDLE", handle)]);
            assert!(
                is_child_with(orca, &e, &none, &agent),
                "handle {handle} with an agent ancestor: a child (fail closed until the real pattern is verified live)"
            );
            assert!(!is_child_with(orca, &e, &none, &human), "handle {handle} in a human terminal (no agent ancestor): main");
        }
        assert!(!is_child_with(orca, &env(&[("ORCA_TERMINAL_HANDLE", " ")]), &none, &agent));
        assert!(!is_child_with(orca, &env(&[]), &none, &agent));
        // a non-main worktree stays a child whatever the ancestry says
        let child_flag = |op: &str, field: &str| (op == "self.workspace" && field == "isMainWorktree").then_some(serde_json::json!(false));
        for who in [&agent as &dyn Fn() -> bool, &human] {
            assert!(is_child_with(orca, &env(&[]), &child_flag, who));
            assert!(is_child_with(orca, &env(&[("ORCA_TERMINAL_HANDLE", "t-1")]), &child_flag, who));
        }
    }

    /// #1166: the lookup environment is the engine's own, in a test exactly as in production: `harness.lookup_path` and the passwd
    /// home, nothing of the caller's (its CLI override, worktree id, PATH, HOME or any other variable). The CLI comes from the known
    /// locations alone, expanded against that home.
    #[test]
    fn the_role_lookup_never_sees_the_callers_environment_or_a_cli_it_names() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let own = super::super::op::lookup_env().expect("the account has a passwd home");
        let path_env = crate::defaults::text("harness.path_env");
        assert_eq!(own.len(), 2, "PATH and HOME only: {own:?}");
        assert_eq!(own.get(path_env).map(String::as_str), Some(crate::defaults::text("harness.lookup_path")));
        assert_eq!(own.get(bootstrap::HOME_ENV), crate::limits::passwd_home().as_ref());
        for k in ["ORCA_CLI_COMMAND", "ORCA_WORKTREE_ID", "ORCA_AGENT_SESSION_ID", "ORCA_ENVIRONMENT"] {
            assert!(!own.contains_key(k), "{k} never reaches the lookup");
        }
        let dir = crate::testtmp::path(format!("harness-known-bin-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("home/bin")).unwrap();
        std::fs::create_dir_all(dir.join("path")).unwrap();
        for f in ["home/bin/orca", "path/orca", "override-orca"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let mut bin = reg.get("orca").unwrap().file.harness.bin.clone();
        bin.known_locations = vec![format!("{}bin/orca", crate::defaults::text("harness.home_prefix"))];
        let caller: EnvMap = [
            (bootstrap::HOME_ENV.to_string(), dir.join("home").display().to_string()),
            (path_env.to_string(), dir.join("path").display().to_string()),
            ("ORCA_CLI_COMMAND".to_string(), dir.join("override-orca").display().to_string()),
        ]
        .into();
        assert_eq!(resolve_known_bin(&bin, &caller), Some(dir.join("home/bin/orca")), "known locations only: neither the override nor PATH");
        bin.known_locations = vec![dir.join("absent/orca").display().to_string()];
        assert_eq!(resolve_known_bin(&bin, &caller), None, "a missing known CLI is no CLI, whatever the caller names");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_named_harness_is_switched_off_by_its_kill_variable_and_a_whitespace_branch_is_a_child() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let env = |pairs: &[(&str, &str)]| -> EnvMap { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let named = [("ANTIHALL_HARNESS", "devswarm")];
        assert_eq!(resolve(&reg, &env(&named)), Resolution::Use("devswarm".into()));
        assert_eq!(resolve(&reg, &env(&[named[0], ("DISABLE_ANTIHALL_DEVSWARM", "1")])), Resolution::None, "resolve() itself honours the kill variable");
        let ds = &reg.get("devswarm").unwrap().file;
        let no_op = |_: &str, _: &str| None;
        for (v, child) in [(" ", true), ("\n", true), ("b", true), ("", false)] {
            assert_eq!(is_child(ds, &env(&[("DEVSWARM_SOURCE_BRANCH", v)]), &no_op), child, "source branch {v:?}: non-empty, not trimmed (roles.rs parity)");
        }
    }
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
#[cfg(test)]
mod instance_tests {
    use super::*;
    #[test]
    fn orca_instance_identity_precedence_path_reuse_and_legacy_fallback() {
        crate::defaults::init().unwrap();
        let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let f = &reg.get("orca").unwrap().file;
        let env = EnvMap::from([("ORCA_WORKTREE_ID".into(), "forged".into())]);
        for (key, instance, expected) in [
            (Some("wt2:local:first"), Some("one"), "wt2:local:first"),
            (Some("wt2:local:second"), Some("two"), "wt2:local:second"),
            (Some(" "), Some("two"), "two"),
            (None, None, "repo::/same/path"),
        ] {
            let lookup = |_: &str, field: &str| match field {
                "identity.key" => key.map(|s| Value::String(s.into())),
                "instanceId" => instance.map(|s| Value::String(s.into())),
                "id" => Some(Value::String("repo::/same/path".into())),
                _ => None,
            };
            let result = identity(f, &env, &lookup);
            assert_eq!(result["mesh_workspace_id"], Some(crate::harness::load::sha256_hex(expected.as_bytes())));
            assert_eq!(result["worktree_id"].as_deref(), Some("repo::/same/path"));
        }
    }
}
