//! `Harness::op` (plan §2.4): admit (safety table, trust gate) -> render -> version gate -> run through the [`Runner`] ->
//! parse -> map errors -> one telemetry event. Every refusal happens before a process starts. Nothing here retries: a
//! transient or in-doubt outcome goes back to the caller, whose ledger decides (a writing op is never re-run blindly).
use super::detect::{self, EnvMap};
use super::load::Harness;
use super::lookup_cache::{self, Session};
use super::parse::{self, Parsed};
use super::render;
use super::runner::{RunSpec, Runner, at_least, parse_version};
use super::safety::{self, Caller, Class, Table};
use super::schema::{ErrorKind, Format};
use super::tele::Sink;
use super::{errors, probe, sql};
use crate::defaults;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// One op call.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    /// The uniform op (`workspace.archive`, `msg.send`, ...).
    pub op: &'a str,
    /// Placeholder values (and `body`).
    pub args: BTreeMap<String, String>,
    /// The caller's own trailing arguments (only where the safety table allows them).
    pub passthrough: Vec<String>,
    /// Who started it.
    pub caller: Caller,
    /// The request environment (identity, PATH, HOME, overrides).
    pub env: &'a EnvMap,
    /// The working directory of the call.
    pub cwd: Option<String>,
    /// Run the runner's OWN configured binary (`RunSpec::bin` = `None`): no CLI resolution and no `min_version` gate here, because
    /// the caller keeps its own capability gate in front of the op (the DevSwarm action layer and the mesh verbs, whose refusal
    /// lines are user-visible). Everything else (safety table, trust, rendering, deny-list, parsing, error kinds) still applies.
    pub own_bin: bool,
    /// Resolve the CLI from the harness file's known locations only ([`detect::resolve_known_bin`]), never from the override
    /// variable, the saved path or `PATH`: set by the role / identity lookup alone (#1166), whose answer a caller must not pick.
    pub known_bin_only: bool,
}

/// What an op answered.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    /// It succeeded (possibly `held`).
    pub ok: bool,
    /// The error kind when it did not.
    pub kind: Option<ErrorKind>,
    /// The rows, on uniform fields.
    pub rows: Vec<Value>,
    /// The host accepted but held delivery (ok).
    pub held: bool,
    /// Warning codes.
    pub warnings: Vec<String>,
    /// The host truncated a list.
    pub truncated: bool,
    /// A wait ended without data (ok, empty).
    pub timed_out: bool,
    /// Why, when not ok.
    pub detail: String,
    /// The argv run (empty when refused before rendering).
    pub argv: Vec<String>,
    /// The host's stdout as printed (kept on a non-zero exit and on a kill: a destructive read cannot be repeated, so a caller
    /// that must log the raw bytes before parsing them reads them here).
    pub raw: String,
    /// The host's stderr.
    pub stderr: String,
    /// The exit code of a host process that exited.
    pub status: Option<i32>,
    /// The signal that ended the host process (none: it exited, or never ran).
    pub signal: Option<i32>,
    /// The host printed more than the output cap on stdout: `raw` holds only the start.
    pub capped: bool,
    /// The host printed more than the output cap on stderr: `stderr` holds only the start (`raw` is whole unless `capped`).
    pub stderr_capped: bool,
    /// The engine killed the host process at the call's timeout (`raw` still holds what it printed before; the parse of `wait` ops
    /// reports an empty wait in [`Outcome::timed_out`], which is not a kill).
    pub killed: bool,
    /// The bound the call ran with (0: refused before a process started).
    pub timeout_ms: u64,
}

fn err(kind: ErrorKind, detail: String) -> Outcome {
    Outcome { kind: Some(kind), detail, ..Outcome::default() }
}

fn action_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{t:x}-{:x}", N.fetch_add(1, Ordering::Relaxed))
}

fn event_hash(bytes: &[u8]) -> String {
    let mut hash = crate::hex::sha256_hex(bytes);
    hash.truncate(defaults::num("harness.event_hash_chars") as usize);
    hash
}

fn worktree_hash(cwd: Option<&str>) -> Option<String> {
    let cwd = std::path::Path::new(cwd?);
    if !cwd.is_absolute() {
        return None;
    }
    let cwd = cwd.canonicalize().ok()?;
    let marker = defaults::text("gitcache.dot_git");
    let root = cwd.ancestors().find(|dir| dir.join(marker).exists())?;
    Some(event_hash(root.as_os_str().as_encoded_bytes()))
}

/// Run `req` against harness `h`.
pub fn run(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, sink: &dyn Sink) -> Outcome {
    let session = lookup_cache::session_key(h, req.env);
    let cache = (req.caller == Caller::Lookup).then_some("bypass");
    run_attributed(h, table, req, runner, sink, session.as_ref(), cache)
}

fn run_attributed(
    h: &Harness,
    table: &Table,
    req: &Request<'_>,
    runner: &dyn Runner,
    sink: &dyn Sink,
    session: Option<&Session>,
    cache: Option<&str>,
) -> Outcome {
    let started = Instant::now();
    let out = run_inner(h, table, req, runner, 0);
    let outcome = out.kind.map_or_else(|| defaults::text("harness.word_ok").to_string(), |k| json!(k).as_str().unwrap_or_default().to_string());
    let mut event = json!({
        "ts": crate::isotime::iso(crate::health::now_ms() as i64),
        "harness": h.name,
        "op": req.op,
        "caller": req.caller.word(),
        "outcome": outcome,
        "held": out.held,
        "warnings": out.warnings,
        "latency_ms": started.elapsed().as_millis() as u64,
        "argv_len": out.argv.len(),
        "action_id": action_id(),
        "session_key": session.map(|key| event_hash(json!(key).to_string().as_bytes())),
        "worktree_hash": worktree_hash(req.cwd.as_deref()),
        "pid": std::process::id(),
    });
    if !out.ok {
        let stderr = out.stderr.trim();
        let error = if stderr.is_empty() { &out.detail } else { stderr };
        if let Some(fields) = event.as_object_mut() {
            fields.insert(
                "error".into(),
                json!(crate::health::scrub(error).chars().take(defaults::num("harness.event_error_chars") as usize).collect::<String>()),
            );
        }
    }
    if let Some(cache) = cache {
        event["cache"] = json!(cache);
    }
    sink.emit(&event);
    out
}

/// `depth` counts the derive hops taken so far: a chain longer than the file has ops is a cycle the validator missed, refused
/// instead of recursing until the stack overflows.
pub(super) fn run_inner(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize) -> Outcome {
    let name = req.op;
    let f = &h.file;
    if !f.harness.active {
        return err(ErrorKind::Unavailable, defaults::render("harness.err_inactive", &[("name", &h.name)]));
    }
    let Some(op) = f.ops.get(name) else { return err(ErrorKind::Unavailable, defaults::render("harness.err_undeclared", &[("op", &name), ("name", &h.name)])) };
    if op.unavailable {
        return err(ErrorKind::Unavailable, defaults::render("harness.err_unavailable", &[("op", &name), ("name", &h.name)]));
    }
    if let Err((kind, why)) = safety::admit(table, h, name, &req.caller) {
        return err(kind, why);
    }
    if let Some(d) = &op.derive {
        if depth >= f.ops.len() {
            return err(ErrorKind::Refused, defaults::render("harness.err_derive_depth", &[("op", &name), ("name", &h.name)]));
        }
        let base = run_inner(h, table, &Request { op: &d.op, ..req.clone() }, runner, depth + 1);
        if d.count_rows && base.ok {
            let n = base.rows.len();
            return Outcome { rows: vec![json!({ defaults::text("harness.count_field"): n })], ..base };
        }
        return base;
    }
    let class = table.row(name).map_or(Class::Read, |r| r.class_for(&h.name));
    if let Some(p) = op.parse.as_ref().filter(|p| p.format == Format::Sqlite) {
        let src = p.source.clone().unwrap_or_default();
        return match f.sources.get(&src).map(|s| sql::read(&src, s, req.env)) {
            Some(Ok(rows)) => Outcome {
                ok: true,
                rows: rows.iter().map(|r| parse::map_row(r, &p.map.as_ref().map(|m| parse::map_of(f, m)).unwrap_or_default())).collect(),
                ..Outcome::default()
            },
            Some(Err(e)) => err(ErrorKind::Unavailable, e),
            None => err(ErrorKind::Parse, src),
        };
    }
    let mut args = req.args.clone();
    for (arg, source) in &op.resolve {
        if depth >= f.ops.len() {
            return err(ErrorKind::Refused, defaults::render("harness.err_derive_depth", &[("op", &name), ("name", &h.name)]));
        }
        let value = |v: &str| match super::validate::placeholder(v) {
            Some((key, _)) => req.args.get(key).cloned(),
            None => Some(v.to_string()),
        };
        let Some(read_args) = source.args.iter().map(|(k, v)| value(v).map(|v| (k.clone(), v))).collect::<Option<BTreeMap<_, _>>>() else {
            return err(ErrorKind::Refused, defaults::render("harness.err_resolve", &[("op", &name), ("arg", &arg)]));
        };
        let read = run_inner(
            h,
            table,
            &Request { op: &source.op, args: read_args, passthrough: Vec::new(), caller: Caller::Lookup, ..req.clone() },
            runner,
            depth + 1,
        );
        if !read.ok || read.truncated || read.capped {
            return err(ErrorKind::Refused, defaults::render("harness.err_resolve", &[("op", &name), ("arg", &arg)]));
        }
        let rows: Vec<_> = read
            .rows
            .iter()
            .filter(|row| {
                source.matches.iter().all(|(field, wanted)| {
                    value(wanted).is_some_and(|wanted| parse::first(row, field).and_then(|v| v.as_str().map(str::to_owned)).as_deref() == Some(wanted.as_str()))
                })
            })
            .collect();
        let resolved = match rows.as_slice() {
            [row] => parse::first(row, &source.field).and_then(|v| v.as_str().filter(|v| !v.trim().is_empty()).map(str::to_owned)),
            _ => None,
        };
        let Some(resolved) = resolved else {
            return err(ErrorKind::Refused, defaults::render("harness.err_resolve", &[("op", &name), ("arg", &arg)]));
        };
        args.insert(arg.clone(), resolved);
    }
    let mut retirement = match op.retire.as_ref().map(|policy| super::retire::prepare(h, table, req, runner, depth, policy)) {
        Some(Ok(retirement)) => {
            args.insert(defaults::text("harness.retire_id_arg").into(), retirement.selector.clone());
            Some(retirement)
        }
        Some(Err(why)) => return err(ErrorKind::Refused, why),
        None => None,
    };
    let rendered = match render::render(table, name, op, &args, &req.passthrough) {
        Ok(r) => r,
        Err((kind, why)) => return err(kind, why),
    };
    let bin = if req.own_bin {
        None
    } else {
        let found = if req.known_bin_only { detect::resolve_known_bin(&f.harness.bin, req.env) } else { detect::resolve_bin(f, req.env) };
        let Some(bin) = found else {
            return Outcome { argv: rendered.argv, ..err(ErrorKind::Unavailable, defaults::render("harness.err_no_bin", &[("name", &f.harness.bin.name)])) };
        };
        Some(bin)
    };
    if let Some(bin) = &bin
        && let Some(want) = op.min_version.as_deref().and_then(parse_version)
    {
        let have = probe::probe(h, bin, runner).and_then(|p| p.version);
        if let Some(have) = have.filter(|v| !at_least(v, &want)) {
            let (w, hv) = (op.min_version.clone().unwrap_or_default(), have.iter().map(u64::to_string).collect::<Vec<_>>().join("."));
            return Outcome {
                argv: rendered.argv,
                ..err(ErrorKind::Unsupported, defaults::render("harness.err_version_low", &[("op", &name), ("want", &w), ("have", &hv)]))
            };
        }
    }
    if let Some(retirement) = &mut retirement
        && let Err(why) = retirement.record(defaults::text("harness.retire_pending")).and_then(|()| retirement.set_aside(runner, req.env))
    {
        return err(ErrorKind::Refused, why);
    }
    let res = runner.run_env(
        &RunSpec {
            bin: bin.map(|b| b.display().to_string()),
            args: rendered.argv.clone(),
            cwd: req.cwd.clone(),
            timeout_ms: rendered.timeout_ms,
            stdin: rendered.stdin.clone(),
            cap_bytes: op.cap_bytes.unwrap_or(0),
            scrub_env: op.scrub_env.clone(),
            lookup: matches!(req.caller, Caller::Lookup),
        },
        req.env,
    );
    // a killed child's output is parsed too (a destructive read cannot be repeated: what it printed is all there is); the kind
    // stays the kill's (`timeout` / `in_doubt`), so a parsed partial answer never reads as a success
    let parsed: Option<Result<Parsed, String>> =
        op.parse.as_ref().filter(|_| !res.missing && !res.stdout.trim().is_empty()).map(|p| parse::parse(f, p, &res.stdout));
    let doc = parsed.as_ref().and_then(|p| p.as_ref().ok()).and_then(|p| p.doc.clone());
    let mut kind = errors::classify(class, &op.errors, &f.errors, &res, doc.as_ref());
    let mut out = Outcome {
        argv: rendered.argv,
        raw: res.stdout.clone(),
        stderr: res.stderr.clone(),
        status: res.status,
        signal: res.signal,
        capped: res.truncated,
        stderr_capped: res.stderr_truncated,
        killed: res.timed_out,
        timeout_ms: rendered.timeout_ms,
        ..Outcome::default()
    };
    match parsed {
        Some(Ok(p)) => {
            if kind.is_none() && !p.ok {
                kind = Some(ErrorKind::Failed);
            }
            out = Outcome { rows: p.rows, held: p.held, warnings: p.warnings, truncated: p.truncated, timed_out: p.timed_out, ..out };
        }
        Some(Err(e)) if kind.is_none() => {
            let cap = defaults::num("harness.parse_sample_chars") as usize;
            let sample: String = res.stdout.chars().take(cap).collect();
            let format = op.parse.as_ref().map(|p| json!(p.format).as_str().unwrap_or_default().to_string()).unwrap_or_default();
            kind = Some(ErrorKind::Parse);
            out.detail = defaults::render("harness.err_output", &[("op", &name), ("format", &format), ("detail", &e), ("sample", &sample)]);
        }
        _ => {}
    }
    if kind.is_some() && out.detail.is_empty() {
        out.detail = res.error.clone().unwrap_or_else(|| {
            let detail = op.parse.as_ref().and_then(|p| p.error_text.as_deref()).and_then(|paths| {
                let doc = doc.as_ref()?;
                paths.split('|').find_map(|p| parse::first(doc, p).and_then(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)))
            });
            defaults::render(
                "harness.err_failed",
                &[("status", &res.status.map_or_else(String::new, |s| s.to_string())), ("stderr", &detail.as_deref().unwrap_or(res.stderr.trim()))],
            )
        });
    }
    if let Some(retirement) = retirement {
        let state = if kind.is_none() { defaults::text("harness.retire_removed") } else { defaults::text("harness.retire_in_doubt") };
        let recorded = retirement.record(state);
        let notes = retirement.finish(kind.is_none(), kind.is_some() && (res.timed_out || res.signal.is_some()));
        if kind.is_some() {
            out.detail = std::iter::once(std::mem::take(&mut out.detail)).chain(notes).collect::<Vec<_>>().join("\n");
        } else {
            out.warnings.extend(notes);
        }
        if let Err(why) = recorded {
            let detail = std::iter::once(why).chain([out.detail]).chain(out.warnings.iter().cloned()).collect::<Vec<_>>().join("\n");
            return Outcome { ok: false, kind: Some(ErrorKind::InDoubt), detail, ..out };
        }
    }
    Outcome { ok: kind.is_none(), kind, ..out }
}

/// A [`detect::Lookup`] that answers a field of an op's first row by running the op as a [`Caller::Lookup`] (read ops only,
/// held on an untrusted harness file). One op runs at most once per lookup closure (its first row, or its failure, is kept), so
/// the several identity / role fields of one request that read the same op cost one host call.
pub fn lookup<'a>(h: &'a Harness, table: &'a Table, runner: &'a dyn Runner, sink: &'a dyn Sink) -> impl Fn(&str, &str) -> Option<Value> + 'a {
    lookup_in(h, table, None, runner, sink)
}

/// The environment role / identity lookup ops run with (#1166). PATH is `harness.lookup_path`, so a script CLI's
/// interpreter resolves there. HOME is the account's passwd home, also used for known-location `~/` expansion.
/// No request variable is forwarded to the process. Direct identity env sources separately honour `role.lookup_ignore_env`.
/// The caller still chooses the cwd, and the known-location binary's bundle seal and Team ID are not verified (#1173, #1174).
/// Without a passwd home the lookup does not run, and a role requiring lookup evidence stays unresolved.
pub fn lookup_env() -> Option<EnvMap> {
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(crate::limits::passwd_home).clone()?;
    Some(
        [(defaults::text("harness.path_env").to_string(), defaults::text("harness.lookup_path").to_string()), (crate::bootstrap::HOME_ENV.to_string(), home)]
            .into_iter()
            .collect(),
    )
}

/// [`lookup`] in the request's working directory, inherited by every identity and role op. The request environment is never
/// an input: the op runs the known-location CLI ([`Request::known_bin_only`]) under [`lookup_env`].
pub fn lookup_in<'a>(
    h: &'a Harness,
    table: &'a Table,
    cwd: Option<&str>,
    runner: &'a dyn Runner,
    sink: &'a dyn Sink,
) -> impl Fn(&str, &str) -> Option<Value> + 'a {
    lookup_fields(h, table, cwd, None, runner, sink)
}

/// Every row of read op `op` (target `{id}` = `target` when given), run as a [`Caller::Lookup`] on the known-location CLI under
/// [`lookup_env`] with no working directory: the daemon's own question (the lineage Primary proof's session -> checkout check), never
/// answered from a cache or the caller's environment. `None` when the op is unavailable, held or fails.
pub fn lookup_rows(h: &Harness, table: &Table, op: &str, target: Option<&str>, runner: &dyn Runner, sink: &dyn Sink) -> Option<Vec<Value>> {
    let env = lookup_env()?;
    let args = target.map(|t| (defaults::text("harness.proof_target_arg").to_string(), t.to_string())).into_iter().collect();
    let req = Request { op, args, passthrough: Vec::new(), caller: Caller::Lookup, env: &env, cwd: None, own_bin: false, known_bin_only: true };
    let out = run_attributed(h, table, &req, runner, sink, None, Some("bypass"));
    out.ok.then_some(out.rows)
}

thread_local! {
    static SYNC_LOOKUPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::default();
}

/// How many synchronous op lookups (a role or identity question the CALLING thread had to ask the CLI) this thread started: what a hot
/// path that must never wait asserts stays still. Background refreshes run on their own thread and are not counted here.
pub(super) fn sync_lookups() -> u64 {
    SYNC_LOOKUPS.with(|n| n.load(std::sync::atomic::Ordering::Relaxed))
}

/// A hook supplies its payload cwd to checks that omit one so the CLI resolves the caller's workspace.
pub(super) fn lookup_fields<'a>(
    h: &'a Harness,
    table: &'a Table,
    cwd: Option<&str>,
    caller: Option<&'a EnvMap>,
    runner: &'a dyn Runner,
    sink: &'a dyn Sink,
) -> impl Fn(&str, &str) -> Option<Value> + 'a {
    let cwd = cwd.map(str::to_string).or_else(super::lookup_cache::hook_cwd);
    let own = lookup_env();
    let rows: RefCell<BTreeMap<String, Option<Value>>> = RefCell::new(BTreeMap::new());
    move |op: &str, field: &str| {
        let env = own.as_ref()?;
        let row = rows
            .borrow_mut()
            .entry(op.to_string())
            .or_insert_with(|| {
                SYNC_LOOKUPS.with(|n| n.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                let session = caller.and_then(|env| lookup_cache::session_key(h, env));
                let read = |cache: &str| {
                    let req = Request {
                        op,
                        args: BTreeMap::new(),
                        passthrough: Vec::new(),
                        caller: Caller::Lookup,
                        env,
                        cwd: cwd.clone(),
                        own_bin: false,
                        known_bin_only: true,
                    };
                    let out = run_attributed(h, table, &req, runner, sink, session.as_ref(), Some(cache));
                    out.ok.then(|| out.rows.into_iter().next()).flatten()
                };
                match caller {
                    Some(caller) => super::lookup_cache::workspace_row(h, caller, cwd.as_deref(), table, op, session.as_ref(), read),
                    None => read("bypass"),
                }
            })
            .clone();
        row.and_then(|r| parse::first(&r, field))
    }
}

/// What [`peek_fields`] met while answering: an op that had no held answer (`cold`), one whose answer is due for a background
/// refresh (`refresh`), and one only the waiting path can answer (`wait`).
#[derive(Debug, Default)]
pub struct PeekState {
    /// An op had no held answer.
    pub cold: std::cell::Cell<bool>,
    /// A held answer is past its reuse window, or missing: a background lookup should run.
    pub refresh: std::cell::Cell<bool>,
    /// The last lookup completed without usable evidence.
    pub failed: std::cell::Cell<bool>,
    /// An op cannot be answered from held rows at all.
    pub wait: std::cell::Cell<bool>,
}

/// [`lookup_fields`] answered only from the rows the daemon already holds ([`lookup_cache::peek`]): never waits on a lookup in
/// flight and never starts one. What it met is noted in `state`.
pub(super) fn peek_fields<'a>(
    h: &'a Harness,
    table: &'a Table,
    cwd: Option<&str>,
    caller: &'a EnvMap,
    state: &'a PeekState,
) -> impl Fn(&str, &str) -> Option<Value> + 'a {
    let cwd = cwd.map(str::to_string).or_else(super::lookup_cache::hook_cwd);
    let session = lookup_cache::session_key(h, caller);
    let own = lookup_env();
    let rows: RefCell<BTreeMap<String, Option<Value>>> = RefCell::new(BTreeMap::new());
    move |op: &str, field: &str| {
        // no lookup environment: the waiting path answers nothing either
        own.as_ref()?;
        let row = rows
            .borrow_mut()
            .entry(op.to_string())
            .or_insert_with(|| match lookup_cache::peek(h, caller, cwd.as_deref(), table, op, session.as_ref()) {
                lookup_cache::Peek::Known { answer, refresh } => {
                    state.refresh.set(state.refresh.get() || refresh);
                    answer
                }
                lookup_cache::Peek::Retry { refresh } => {
                    state.failed.set(true);
                    state.refresh.set(state.refresh.get() || refresh);
                    state.cold.set(true);
                    None
                }
                lookup_cache::Peek::Cold { refresh } => {
                    state.cold.set(true);
                    if refresh {
                        state.refresh.set(true);
                    } else {
                        state.wait.set(true);
                    }
                    None
                }
            })
            .clone();
        row.and_then(|r| parse::first(&r, field))
    }
}

#[cfg(test)]
mod tests;
