//! Code Mode workers (T-325): `agents spawn --code-mode` starts a real Claude Code session in Code Mode in its own Orca
//! worktree and a visible Orca terminal, `agents send` delivers mesh mail, and `agents stop` asks it to stop.
//!
//! The record of a worker ([`crate::meshw::cm`]) is written only for a checkout the spawn itself made, and its id is the
//! workspace's own mesh id, so Orca, the guards and the mesh all name the worker the same way and treat it as a child.
//! Every Orca call is a harness op (`engine/defaults/harness/orca.toml`) admitted by the safety table
//! (`harness_ops.toml`): closing a terminal is owner-only there, so an agent's `stop` only asks the worker to finish.
//! Nothing here signals a process. Every text, limit, list and command template is in `engine/defaults/cm_workers.toml`.
use super::Env;
use crate::clidata::Parsed;
use crate::defaults;
use crate::harness::detect::EnvMap;
use crate::harness::runner::{RunSpec, Runner as _, System};
use crate::harness::safety::{Caller, Table};
use crate::harness::{Harness, op, tele::FileSink};
use crate::meshw::{cm, ident};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Why a command did not do its work: refused before anything happened, or failed part way.
type Failed = (bool, String);

fn refuse(key: &str, fill: &[(&str, &dyn std::fmt::Display)]) -> Failed {
    (true, defaults::render(key, fill))
}

fn fail(key: &str, fill: &[(&str, &dyn std::fmt::Display)]) -> Failed {
    (false, defaults::render(key, fill))
}

/// What the request sees: its environment, its directory and the account.
struct Ctx {
    env: Env,
    map: EnvMap,
    cwd: String,
    recorded: Option<String>,
}

impl Ctx {
    fn current() -> Result<Self, Failed> {
        // Shipped values are trusted only when the loaded defaults belong to this account's pinned installation.
        match crate::bootstrap::owner_installed() {
            crate::bootstrap::Installed::Trusted(root) if defaults::root().is_some_and(|loaded| crate::bootstrap::same_root(&loaded, &root)) => {}
            #[cfg(any(test, feature = "test-hooks"))]
            crate::bootstrap::Installed::NoRecord => {}
            _ => return Err(refuse("cm.msg_untrusted_root", &[])),
        }
        let mut env = Env::current().ok_or_else(|| refuse("act.msg_no_env", &[]))?;
        env.home = crate::bootstrap::owner_home().ok_or_else(|| refuse("act.msg_no_env", &[]))?;
        env.settings.home = env.home.to_string_lossy().into_owned();
        let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).map_err(|e| fail("cm.msg_io", &[("error", &e)]))?;
        let mut map = crate::reqenv::RequestEnv::capture().to_map();
        map.insert(crate::bootstrap::HOME_ENV.to_string(), env.settings.home.clone());
        Ok(Self { env, map, cwd, recorded: None })
    }

    fn home(&self) -> &Path {
        &self.env.home
    }

    /// The Orca harness file, or why this call is not served by Orca.
    fn orca(&self) -> Result<Harness, Failed> {
        let h = match self.recorded.as_deref() {
            Some(name) => crate::harness::load::current_readonly().get(name).cloned(),
            None => crate::meshw::hivecontrol::harness_for(&self.map),
        }
        .filter(|h| Some(h.name.as_str()) == defaults::shipped("cm.adapter").as_str())
        .ok_or_else(|| refuse("cm.msg_not_in_host", &[]))?;
        if cfg!(any(test, feature = "test-hooks")) {
            // Integration fixtures keep their fake CLI beside their isolated HOME. Refuse shipped/live locations in a test build.
            let base = self.home().parent().and_then(|p| p.canonicalize().ok()).ok_or_else(|| refuse("cm.msg_not_in_host", &[]))?;
            if h.file.harness.bin.known_locations.is_empty()
                || !h.file.harness.bin.known_locations.iter().all(|p| Path::new(p).canonicalize().is_ok_and(|p| p.starts_with(&base)))
            {
                return Err(refuse("cm.msg_not_in_host", &[]));
            }
            return Ok(h);
        }
        crate::harness::safety::proof_harness(&h).map(std::borrow::Cow::into_owned).ok_or_else(|| refuse("cm.msg_not_in_host", &[]))
    }

    /// One Orca op. `lookup` asks an identity question (never served from the session cache).
    fn op(&self, op: &str, args: &[(&str, &str)], passthrough: &[&str], caller: Caller, cwd: &str) -> Result<Vec<Value>, (bool, String)> {
        let out = self.op_outcome(op, args, passthrough, caller, cwd)?;
        Self::op_rows(op, out)
    }

    fn op_outcome(&self, op: &str, args: &[(&str, &str)], passthrough: &[&str], caller: Caller, cwd: &str) -> Result<op::Outcome, Failed> {
        let h = self.orca()?;
        let req = op::Request {
            op,
            args: args.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
            passthrough: passthrough.iter().map(|s| (*s).to_string()).collect(),
            caller,
            env: &self.map,
            cwd: Some(cwd.to_string()),
            own_bin: false,
            known_bin_only: true,
        };
        Ok(op::run(&h, &Table::current(), &req, &System::configured(), &FileSink))
    }

    fn op_rows(op: &str, out: op::Outcome) -> Result<Vec<Value>, Failed> {
        if out.ok {
            return Ok(out.rows);
        }
        // refused by the safety table or the harness file: no process started
        let refused = out.status.is_none() && out.signal.is_none() && !out.detail.is_empty();
        Err((refused, defaults::render("cm.msg_host_error", &[("op", &op), ("error", &first_line(&out.detail, &out.stderr))])))
    }

    /// Host agent mail carries the body on stdin, including a leading slash.
    fn mail(&self, handle: &str, text: &str) -> Result<Value, Failed> {
        let h = self.orca()?;
        let mail_op = defaults::shipped("cm.mail_op").as_str().unwrap_or_default();
        let req = op::Request {
            op: mail_op,
            args: [
                ("to", handle),
                ("type", defaults::shipped("cm.mail_type").as_str().unwrap_or_default()),
                ("subject", defaults::text("cm.mail_subject")),
                ("body", text),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
            passthrough: Vec::new(),
            caller: Caller::Agent,
            env: &self.map,
            cwd: Some(self.cwd.clone()),
            own_bin: false,
            known_bin_only: true,
        };
        let out = op::run(&h, &Table::current(), &req, &System::configured(), &FileSink);
        if !out.ok {
            return Err(fail("cm.msg_host_error", &[("op", &mail_op), ("error", &first_line(&out.detail, &out.stderr))]));
        }
        let id = field(&out.rows, "message_id").filter(|s| !s.is_empty());
        Ok(json!({"accepted": id.is_some(), "messageId":id, "held":out.held || !out.warnings.is_empty(), "warnings":out.warnings}))
    }
}

fn first_line(detail: &str, stderr: &str) -> String {
    let text = if detail.trim().is_empty() { stderr } else { detail };
    text.trim().chars().take(defaults::num("cm.error_chars") as usize).collect()
}

/// The first row's string at the dotted `path`.
fn field(rows: &[Value], path: &str) -> Option<String> {
    path.split('.').try_fold(rows.first()?, |v, k| v.get(k))?.as_str().map(str::to_string)
}

fn own_engine() -> Result<PathBuf, Failed> {
    std::env::current_exe().map_err(|e| fail("cm.msg_io", &[("error", &e)]))
}

/// Run the engine's own command with `stdin`; `(exit code, stdout, stderr)`.
fn engine(ctx: &Ctx, args: &[&str], stdin: &str) -> Result<(i32, String, String), Failed> {
    let spec = RunSpec {
        bin: Some(own_engine()?.to_string_lossy().into_owned()),
        args: args.iter().map(|a| (*a).to_string()).collect(),
        cwd: Some(ctx.cwd.clone()),
        timeout_ms: defaults::num("cm.engine_timeout_ms"),
        cap_bytes: 0,
        scrub_env: vec![],
        stdin: Some(stdin.to_string()),
        lookup: false,
    };
    let o = System::configured().run_env(&spec, &ctx.map);
    Ok((o.status.unwrap_or(-1), o.stdout, o.stderr))
}

/// The gates an Agent spawn passes (memory, usage, rate): the same check, on the payload a background Agent call would have.
fn spawn_gates(ctx: &Ctx, name: &str) -> Result<(), Failed> {
    let session = crate::ownerforce::session_from(&|n| ctx.map.get(n).cloned());
    let payload = json!({
        "hook_event_name": "PreToolUse", "tool_name": defaults::text("cm.gate_tool"), "session_id": session, "cwd": ctx.cwd,
        "tool_input": {"subagent_type": defaults::text("cm.gate_agent_type"), "run_in_background": true, "description": name},
    });
    let (code, out, err) = engine(ctx, &defaults::list("cm.gate_argv"), &payload.to_string())?;
    if code == 0 {
        return Ok(());
    }
    let why: String = format!("{}{}", out.trim(), err.trim()).chars().take(defaults::num("cm.error_chars") as usize).collect();
    Err(refuse("cm.msg_gate", &[("why", &why)]))
}

/// Eight random bytes as hex, or a version 4 UUID.
fn random_hex<const N: usize>() -> Result<[u8; N], Failed> {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).map_err(|e| fail("cm.msg_io", &[("error", &e)]))?;
    Ok(b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn uuid4() -> Result<String, Failed> {
    let mut n = u128::from_be_bytes(random_hex::<16>()?);
    n = (n & !(0xf << 76)) | (0x4 << 76);
    n = (n & !(0x3 << 62)) | (0x2 << 62);
    Ok(format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", n >> 96, (n >> 80) & 0xffff, (n >> 64) & 0xffff, (n >> 48) & 0xffff, n & 0xffff_ffff_ffff))
}

/// A word safe to put in the worker's command line: the configured shape only, so no flag and no shell text gets through.
fn safe_word<'a>(key: &str, value: &'a str) -> Result<&'a str, Failed> {
    let ok = defaults::shipped("cm.word_re").as_str().and_then(|s| regex::Regex::new(s).ok()).is_some_and(|re| re.is_match(value));
    if ok { Ok(value) } else { Err(refuse("cm.msg_bad_word", &[("what", &key), ("value", &value)])) }
}

/// The permission mode of new workers: the owner's setting only, never a flag of the command or an environment variable.
fn permission_mode(ctx: &Ctx) -> String {
    let entry = defaults::shipped("cm.permission_mode_setting");
    // matched without case, answered in the host CLI's own spelling (the shared enum reader lowercases)
    let set = defaults::shipped("guardkit.settings_file")
        .as_str()
        .and_then(|path| crate::checks::guardkit::settings::read_object(&ctx.env.settings, path))
        .and_then(|settings| settings.get(entry.str_field("section"))?.get(entry.str_field("key"))?.as_str().map(str::to_string))
        .unwrap_or_default();
    let values = entry.get("values").map(crate::defaults::V::strings).unwrap_or_default();
    values.iter().find(|v| v.eq_ignore_ascii_case(&set)).map_or_else(|| entry.str_field("default").to_string(), |v| (*v).to_string())
}

/// Who spawns: `None` for a Primary (the worker replies with `--to-primary`), else the spawner's workspace mesh id.
fn spawner(ctx: &Ctx) -> Option<String> {
    let h = crate::harness::detect::for_request_current_cli(&ctx.map);
    if h.is_primary() {
        return None;
    }
    h.workspace_id().map(str::to_string).filter(|s| !s.is_empty())
}

fn role_text(rec: &cm::Record) -> String {
    let reply = match &rec.parent {
        Some(p) => defaults::render("cm.reply_to_id", &[("parent", p)]),
        None => defaults::text("cm.reply_to_primary").to_string(),
    };
    defaults::render("cm.msg_role", &[("id", &rec.id), ("reply", &reply)])
}

/// The role text of the Code Mode worker standing at `cwd`, if one is.
pub fn role_at(env: &ident::Env, cwd: &str, home: &Path) -> Option<String> {
    let id = ident::cm_worker_id(env, cwd, home).ok().flatten()?;
    cm::read(home, &id).map(|r| role_text(&r))
}

/// What `spawn` was asked for.
struct Ask {
    name: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    base: Option<String>,
    task: Option<String>,
}

fn parse_spawn(rest: &[String]) -> Result<Ask, Failed> {
    let mut a = Ask { name: None, model: None, effort: None, base: None, task: None };
    let mut code_mode = false;
    let mut it = rest.iter().skip(1);
    while let Some(flag) = it.next() {
        let value = |it: &mut dyn Iterator<Item = &String>| it.next().cloned().ok_or_else(|| refuse("cm.msg_spawn_usage", &[]));
        match flag.as_str() {
            f if f == defaults::text("cm.flag_code_mode") => code_mode = true,
            f if f == defaults::text("cm.flag_name") => a.name = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_model") => a.model = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_effort") => a.effort = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_base") => a.base = Some(value(&mut it)?),
            f if f == defaults::text("act.flag_text") => a.task = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_task_file") => {
                let path = value(&mut it)?;
                a.task = Some(crate::fsgate::read_to_string(std::path::Path::new(&path)).map_err(|e| refuse("cm.msg_io", &[("error", &e)]))?);
            }
            f if f == defaults::text("cm.flag_json") => {}
            other => return Err(refuse("cm.msg_unknown_flag", &[("flag", &other)])),
        }
    }
    if code_mode { Ok(a) } else { Err(refuse("cm.msg_spawn_usage", &[])) }
}

/// Orca's own answer that its app runs and its runtime answers.
fn orca_ready(ctx: &Ctx) -> Result<(), Failed> {
    let rows = ctx.op("host.status", &[], &[], Caller::Agent, &ctx.cwd)?;
    let up = defaults::list("cm.status_true_fields")
        .iter()
        .all(|path| path.split('.').try_fold(rows.first().unwrap_or(&Value::Null), |v, k| v.get(k)).and_then(Value::as_bool) == Some(true));
    if up { Ok(()) } else { Err(refuse("cm.msg_host_down", &[])) }
}

fn save(ctx: &Ctx, rec: &cm::Record) -> Result<(), Failed> {
    cm::update(ctx.home(), rec).map_err(|e| fail("cm.msg_io", &[("error", &e)]))
}

/// Deliver a direct engine notice to this worker's recorded parent, or to its project's Primary.
/// The event timestamp is stable across retries so the store's message hash suppresses replay.
pub fn notify_parent(home: &Path, rec: &cm::Record, body: &str, at: i64) {
    let write = || -> Result<(), String> {
        let common = ident::resolve_context(&rec.cwd, false)
            .map_err(|e| e.0)?
            .common_dir
            .ok_or_else(|| defaults::text("devswarm_cli.msg_send_no_primary_worktree").to_owned())?;
        let key = ident::repo_key_for_common_dir(&common);
        let db = crate::meshw::union::store_dir(home, &key).join(defaults::text("mesh_write.store_file"));
        let st = crate::meshw::store::MeshStore::open(&db).map_err(|e| e.to_string())?;
        let target = match &rec.parent {
            Some(parent) => parent.clone(),
            None => ident::primary_workspace_id(&ident::dirname(&common)).map_err(|e| e.0)?,
        };
        crate::meshw::senders::append_as_engine(&st, Some(&target), body, defaults::text("mesh_write.urgency_default"), at)?;
        Ok(())
    };
    if let Err(why) = write() {
        crate::health::log_event("cm", "notify_parent", &why);
    }
}

/// Resolve the workspace through the same uncached, known-binary lookup used by role checks.
/// Return both the instance digest used by mesh and Orca's address for that instance.
fn workspace(h: &Harness, path: &str) -> Option<(String, String)> {
    let table = Table::current();
    let runner = System::configured();
    let lookup = op::lookup_in(h, &table, Some(path), &runner, &FileSink);
    let value = |f: &str| lookup("self.workspace", f).and_then(|v| v.as_str().map(str::to_owned)).filter(|s| !s.trim().is_empty());
    let id = value("id")?;
    if let Some(actual) = value("path")
        && ident::realpath(&actual).as_deref() != Some(path)
    {
        return None;
    }
    let key = defaults::list("cm.identity_fields").iter().find_map(|f| value(f))?;
    Some((crate::harness::load::sha256_hex(key.as_bytes()), id))
}

/// Start one worker. The order matters: every refusal comes before anything is created.
fn spawn(ctx: &Ctx, ask: &Ask) -> Result<Value, Failed> {
    let h = ctx.orca()?;
    orca_ready(ctx)?;
    if cm::restricted(&ctx.map) || !matches!(ident::cm_worker_id(&ctx.map, &ctx.cwd, ctx.home()), Ok(None)) {
        return Err(refuse("cm.msg_no_nesting", &[]));
    }
    let name = match &ask.name {
        Some(n) => safe_word("name", n)?.to_string(),
        None => format!("{}{}", defaults::text("cm.name_prefix"), hex(&random_hex::<4>()?)),
    };
    safe_word("name", &name)?;
    let model = safe_word("model", ask.model.as_deref().unwrap_or_else(|| defaults::text("cm.default_model")))?.to_string();
    let effort = safe_word("effort", ask.effort.as_deref().unwrap_or_else(|| defaults::text("cm.default_effort")))?;
    let mode = permission_mode(ctx);
    spawn_gates(ctx, &name)?;
    // one spawn at a time: the count and the record it leads to are one step
    let _lock = cm::spawn_lock(ctx.home()).ok_or_else(|| refuse("cm.msg_busy", &[]))?;
    super::closing::reconcile_workers(ctx.home());
    reconcile(ctx)?;
    let max = defaults::num("cm.max_workers");
    let live = cm::read_all(ctx.home()).into_iter().filter(|r| r.state != defaults::text("cm.state_closed")).count() as u64;
    if live >= max {
        return Err(refuse("cm.msg_cap", &[("n", &live), ("max", &max)]));
    }
    let since = crate::health::now_ms();
    let mut args: Vec<(&str, &str)> = vec![("name", name.as_str())];
    if let Some(base) = &ask.base {
        args.push(("base", base.as_str()));
    }
    let made = ctx.op("workspace.create", &args, &defaults::list("cm.create_args"), Caller::Agent, &ctx.cwd)?;
    let path = field(&made, "path").ok_or_else(|| fail("cm.msg_no_field", &[("op", &"workspace.create"), ("field", &"path")]))?;
    let path = ident::realpath(&path).unwrap_or(path);
    // the workspace's own mesh id, asked of the host for that directory: the one identity Orca, the guards and the mesh share
    let (id, _) = workspace(&h, &path)
        .filter(|(digest, address)| {
            field(&made, "id").as_ref() == Some(address)
                && defaults::list("cm.identity_fields")
                    .iter()
                    .filter(|f| **f != "id")
                    .find_map(|f| field(&made, f).filter(|s| !s.trim().is_empty()))
                    .is_none_or(|key| crate::harness::load::sha256_hex(key.as_bytes()) == *digest)
        })
        .ok_or_else(|| fail("cm.msg_left_behind", &[("path", &path), ("error", &defaults::text("cm.msg_no_identity"))]))?;
    let mut rec = cm::Record {
        id,
        host: defaults::text("cm.host").to_string(),
        cwd: path.clone(),
        handle: None,
        adapter: h.name.clone(),
        created: crate::health::now_ms(),
        state: defaults::text("cm.state_spawning").to_string(),
        code_mode: Some(defaults::text("cm.mode_unknown").to_owned()),
        task_sha: ask.task.as_deref().map(|task| crate::harness::load::sha256_hex(task.as_bytes())),
        caps: vec![],
        session_uuid: uuid4()?,
        process: None,
        parent: spawner(ctx),
        seq: 0,
        pending_task: ask.task.clone().filter(|t| !t.trim().is_empty()),
        task_seq: None,
        task_message_id: None,
        launch_stage: Some(defaults::text("cm.stage_reserved").to_string()),
    };
    cm::create(ctx.home(), &ctx.map, &rec, &cm::Created { path: path.clone(), since_ms: since })
        .map_err(|e| fail("cm.msg_left_behind", &[("path", &path), ("error", &e)]))?;
    let _worker_lock = cm::lock(ctx.home(), &rec.id).ok_or_else(|| refuse("cm.msg_busy", &[]))?;
    drop(_lock);
    let command = defaults::fill(
        defaults::shipped("cm.command").as_str().unwrap_or_default(),
        &[
            ("env_worker", &defaults::shipped("cm.env_worker").as_str().unwrap_or_default()),
            ("id", &rec.id),
            ("model", &model),
            ("effort", &effort),
            ("uuid", &rec.session_uuid),
            ("name", &name),
            ("mode", &mode),
        ],
    );
    let selector = format!("{}{path}", defaults::text("cm.path_selector"));
    rec.launch_stage = Some(defaults::text("cm.stage_terminal_requested").to_string());
    save(ctx, &rec)?;
    let term = ctx.op("terminal.create", &[("id", &selector), ("title", &name), ("command", &command)], &[], Caller::Agent, &ctx.cwd);
    let term = term.and_then(|rows| field(&rows, "handle").ok_or_else(|| fail("cm.msg_no_field", &[("op", &"terminal.create"), ("field", &"handle")])));
    let handle = match term {
        Ok(h) => h,
        Err((refused, why)) => {
            if refused {
                rec.state = defaults::text("cm.state_closed").to_string();
            }
            save(ctx, &rec)?;
            return Err(fail("cm.msg_left_behind", &[("path", &path), ("error", &why)]));
        }
    };
    rec.handle = Some(handle.clone());
    rec.launch_stage = Some(defaults::text("cm.stage_terminal_created").to_string());
    save(ctx, &rec)?;
    let mut out = start(ctx, &mut rec, &handle)?;
    if rec.code_mode.as_deref() == Some(defaults::text("cm.mode_unknown")) {
        out.1 = format!("{} {}", out.1, defaults::text("cm.msg_no_banner"));
    } else if rec.code_mode.as_deref() == Some(defaults::text("cm.mode_off")) {
        out.1 = format!("{} {}", out.1, defaults::render("cm.msg_mode_off", &[("id", &rec.id)]));
    }
    Ok(
        json!({"id": rec.id, "name": name, "path": path, "handle": handle, "session": rec.session_uuid, "permission_mode": mode, "code_mode": rec.code_mode, "state": rec.state, "acknowledged": out.0, "detail": out.1, "task_seq": out.2}),
    )
}

fn live_screen(rows: &[Value]) -> Option<&Value> {
    let source = defaults::shipped("auto_rotate.terminal_live_source").as_str()?;
    rows.first().filter(|row| row.get("source").and_then(Value::as_str) == Some(source))
}

/// A screen tail as plain text: the host sends either one string or a list of lines.
fn tail_text(tail: &Value) -> Option<String> {
    match tail {
        Value::Array(lines) => lines.iter().map(Value::as_str).collect::<Option<Vec<_>>>().map(|l| l.join("\n")),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// The live screen tail of the worker's terminal, when the host answers.
fn screen_tail(ctx: &Ctx, handle: &str) -> Option<String> {
    let screen = ctx.op("terminal.read", &[("id", handle)], &[], Caller::Agent, &ctx.cwd).ok()?;
    tail_text(&live_screen(&screen)?["tail"])
}

/// The first configured startup prompt still waiting for an answer on the worker's screen.
fn pending_prompt(tail: &str) -> Option<&'static str> {
    defaults::list("cm.startup_prompts").into_iter().find(|p| !p.is_empty() && tail.contains(*p))
}

/// The environment requests Code Mode. Only Claude's own startup output establishes the result.
fn mode_evidence(ctx: &Ctx, handle: &str) -> &'static str {
    let unknown = defaults::text("cm.mode_unknown");
    let Some(tail) = screen_tail(ctx, handle) else { return unknown };
    mode_of_tail(&tail)
}

fn mode_of_tail(tail: &str) -> &'static str {
    let unknown = defaults::text("cm.mode_unknown");
    if tail.contains(defaults::text("cm.banner_off")) {
        defaults::text("cm.mode_off")
    } else if tail.contains(defaults::text("cm.banner")) {
        defaults::text("cm.mode_on")
    } else {
        unknown
    }
}

/// Whether the worker's own session transcript records Code Mode (its repl-mode event). The transcript is looked up under the
/// configuration directory of the bound process, for its current session (after `/clear`) and its launch session.
fn transcript_code_mode(rec: &cm::Record) -> bool {
    let Some(p) = rec.process.as_ref() else { return false };
    let Some(config) = crate::meshw::cm_proof::config_dir(p.pid) else { return false };
    let t = defaults::shipped("cm.transcript");
    let binding = crate::meshw::cm_proof::Binding { pid: p.pid, start: p.start, session_uuid: rec.session_uuid.clone() };
    let mut sessions = vec![rec.session_uuid.clone()];
    sessions.extend(crate::meshw::cm_proof::current_session(&binding, rec).filter(|s| *s != rec.session_uuid));
    let projects = config.join(t.str_field("projects"));
    let Ok(dirs) = std::fs::read_dir(&projects) else { return false };
    let dirs: Vec<PathBuf> = dirs.filter_map(|d| d.ok().map(|d| d.path())).collect();
    sessions.iter().any(|session| {
        let name = format!("{session}{}", t.str_field("ext"));
        dirs.iter().map(|d| d.join(&name)).filter(|f| f.is_file()).any(|f| {
            use std::io::Read as _;
            let mut head = Vec::new();
            let cap = t.get("head_bytes").and_then(defaults::V::as_integer).and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
            if std::fs::File::open(&f).and_then(|h| h.take(cap).read_to_end(&mut head)).is_err() {
                return false;
            }
            String::from_utf8_lossy(&head).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|v| {
                v[t.str_field("type_field")].as_str() == Some(t.str_field("type_value"))
                    && v[t.str_field("mode_field")] == Value::Bool(true)
                    && v[t.str_field("session_field")].as_str() == Some(session.as_str())
            })
        })
    })
}

/// Refresh the record's Code Mode evidence and capabilities. Positive evidence is kept: an inconclusive look never turns a seen
/// `on` or `off` back to `unknown`. The screen banner decides first, the session transcript can only establish `on`.
fn refresh_evidence(ctx: &Ctx, rec: &mut cm::Record, tail: Option<&str>) -> Result<(), Failed> {
    let unknown = defaults::text("cm.mode_unknown");
    let before = (rec.code_mode.clone(), rec.caps.clone());
    if rec.code_mode.as_deref().is_none_or(|m| m == unknown) {
        let seen = match tail {
            Some(t) => mode_of_tail(t),
            None => rec.handle.as_deref().map_or(unknown, |h| mode_evidence(ctx, h)),
        };
        if seen != unknown {
            rec.code_mode = Some(seen.to_owned());
        } else if transcript_code_mode(rec) {
            rec.code_mode = Some(defaults::text("cm.mode_on").to_owned());
        }
    }
    let labels = defaults::shipped("cm.cap_labels");
    let evidence = [
        ("code_mode", rec.code_mode.as_deref() == Some(defaults::text("cm.mode_on"))),
        ("mailbox", mailbox_matches(ctx, rec)),
        ("heartbeat", acknowledged(ctx, rec)),
    ];
    for (key, held) in evidence {
        let label = labels.str_field(key);
        if held && !label.is_empty() && !rec.caps.iter().any(|c| c == label) {
            rec.caps.push(label.to_string());
        }
    }
    if (rec.code_mode.clone(), rec.caps.clone()) != before { save(ctx, rec) } else { Ok(()) }
}

/// Trust is a host prompt, never a reason to send a key. A busy or bannerless bound session can still receive mail.
/// A terminal that never went idle (a startup prompt still open) does not undo a verified launch: the process is bound and
/// registered all the same, so its heartbeat and its pending task reach it, and the prompt is reported instead of a bare timeout.
fn prepare(ctx: &Ctx, rec: &mut cm::Record, handle: &str, timeout_ms: u64) -> Result<Option<String>, Failed> {
    let timeout = timeout_ms.to_string();
    let waited = ctx.op("terminal.wait", &[("id", handle), ("timeout_ms", &timeout)], &[], Caller::Agent, &ctx.cwd);
    let binding = bind_launch(ctx, rec);
    let idle = waited.as_ref().is_ok_and(|rows| {
        rows.first().and_then(|w| w.get("satisfied")).and_then(Value::as_bool) != Some(false) || field(rows, "blockedReason").is_some_and(|b| !b.is_empty())
    });
    if !idle {
        let tail = screen_tail(ctx, handle).unwrap_or_default();
        let detail = match pending_prompt(&tail) {
            Some(prompt) => defaults::render("cm.msg_startup_prompt", &[("handle", &handle), ("prompt", &prompt)]),
            None => defaults::render("cm.msg_not_idle", &[("handle", &handle)]),
        };
        if binding.is_err() || rec.process.is_none() {
            let why = waited.err().map_or_else(String::new, |e| e.1);
            return Err(fail("cm.msg_host_error", &[("op", &"terminal.wait"), ("error", &format!("{why} {detail}").trim())]));
        }
        register(ctx, rec)?;
        rec.state = defaults::text("cm.state_running").to_string();
        rec.launch_stage = Some(defaults::text("cm.stage_awaiting_ack").to_string());
        save(ctx, rec)?;
        refresh_evidence(ctx, rec, Some(&tail))?;
        return Ok(Some(detail));
    }
    let rows = waited?;
    let blocked = field(&rows, "blockedReason").unwrap_or_default();
    if blocked == defaults::text("cm.blocked_trust") {
        rec.state = defaults::text("cm.state_waiting_trust").to_string();
        save(ctx, rec)?;
        if rec.process.is_some() {
            binding?;
            register(ctx, rec)?;
        }
        return Ok(Some(defaults::render("cm.msg_waiting_trust", &[("handle", &handle)])));
    }
    binding?;
    register(ctx, rec)?;
    rec.state = defaults::text("cm.state_running").to_string();
    rec.launch_stage = Some(defaults::text("cm.stage_awaiting_ack").to_string());
    save(ctx, rec)?;
    refresh_evidence(ctx, rec, None)?;
    if rec.code_mode.as_deref() == Some(defaults::text("cm.mode_off")) {
        notify_parent(ctx.home(), rec, &defaults::render("cm.msg_mode_off", &[("id", &rec.id)]), rec.created as i64);
    }
    Ok(None)
}

fn acknowledged(ctx: &Ctx, rec: &cm::Record) -> bool {
    cm::heartbeat_ms(ctx.home(), &rec.id).is_some_and(|t| t >= rec.created)
}

fn queue_initial_task(ctx: &Ctx, rec: &mut cm::Record) -> Result<(), Failed> {
    if let Some(task) = rec.pending_task.clone()
        && rec.task_seq.is_none()
    {
        let mail = match deliver_pending(ctx, rec, &task) {
            Ok(mail) => mail,
            Err(error) => {
                // A stored mesh sequence survives an unknown native delivery result without another send attempt.
                if let Ok(mail) = serde_json::from_str::<Value>(&error.1)
                    && mail["toId"].as_str() == Some(rec.id.as_str())
                    && let Some(seq) = mail["seq"].as_u64()
                {
                    rec.task_seq = Some(seq);
                    save(ctx, rec)?;
                }
                return Err(error);
            }
        };
        rec.task_seq = mail["seq"].as_u64();
        rec.task_message_id = mail["agent_mail"]["messageId"].as_str().map(str::to_owned);
        save(ctx, rec)?;
    }
    Ok(())
}

// A receipt must name this exact handoff in this worker's own mailbox. Neither a missing
// message nor an empty inbox proves consumption. The mesh reader's cursor is independent evidence.
fn read_by_worker(ctx: &Ctx, rec: &cm::Record, seq: u64, message: Option<&str>) -> bool {
    if !mailbox_matches(ctx, rec) {
        return false;
    }
    if let Some(id) = message
        && let Some(handle) = rec.handle.as_deref()
        && let Ok(rows) =
            ctx.op(defaults::shipped("devswarm_gates.cg_inbox_op").as_str().unwrap_or_default(), &[("mailbox", handle)], &[], Caller::Agent, &rec.cwd)
        && rows.iter().any(|row| row["id"].as_str() == Some(id) && row["read"] == true)
    {
        return true;
    }
    let Ok(Some(key)) = ident::repo_key_for_worktree(&rec.cwd) else { return false };
    let db = crate::meshw::union::store_dir(ctx.home(), &key).join(defaults::text("mesh_write.store_file"));
    seq > 0
        && crate::meshw::store::MeshStore::open_read_only(&db).ok().and_then(|store| store.reader().cursor(&rec.id).ok()).is_some_and(|cursor| cursor >= seq)
}

fn finish_initial_task(ctx: &Ctx, rec: &mut cm::Record) -> Result<bool, Failed> {
    if !acknowledged(ctx, rec) || rec.pending_task.is_some() && !rec.task_seq.is_some_and(|seq| read_by_worker(ctx, rec, seq, rec.task_message_id.as_deref())) {
        return Ok(false);
    }
    rec.pending_task = None;
    rec.launch_stage = Some(defaults::text("cm.stage_ready").to_string());
    save(ctx, rec)?;
    refresh_evidence(ctx, rec, None)?;
    Ok(true)
}

fn start(ctx: &Ctx, rec: &mut cm::Record, handle: &str) -> Result<(bool, String, Option<u64>), Failed> {
    if let Some(detail) = prepare(ctx, rec, handle, defaults::num("cm.start_timeout_ms"))? {
        if (rec.state == defaults::text("cm.state_waiting_trust") || rec.state == defaults::text("cm.state_running"))
            && rec.process.is_some()
            && rec.pending_task.is_some()
        {
            queue_initial_task(ctx, rec)?;
        }
        return Ok((false, detail, rec.task_seq));
    }
    queue_initial_task(ctx, rec)?;
    let deadline = crate::health::now_ms().saturating_add(defaults::num("cm.ack_timeout_ms"));
    let mut acked = acknowledged(ctx, rec);
    while !acked && crate::health::now_ms() < deadline {
        std::thread::sleep(Duration::from_millis(defaults::num("cm.poll_ms")));
        acked = acknowledged(ctx, rec);
    }
    if !finish_initial_task(ctx, rec)? {
        let key = if acked { "cm.msg_unread" } else { "cm.msg_no_ack" };
        return Ok((false, defaults::text(key).to_string(), rec.task_seq));
    }
    Ok((true, defaults::text("cm.msg_started").to_string(), rec.task_seq))
}

/// A partial terminal list cannot prove absence or a unique binding.
fn terminals(h: &Harness) -> Option<Vec<Value>> {
    let env = op::lookup_env()?;
    let req = op::Request {
        op: "terminal.list",
        args: Default::default(),
        passthrough: vec![],
        caller: Caller::Lookup,
        env: &env,
        cwd: None,
        own_bin: false,
        known_bin_only: true,
    };
    let out = op::run(h, &Table::current(), &req, &System::configured(), &FileSink);
    (out.ok && !out.truncated && !out.capped).then_some(out.rows)
}

/// Record the initial process generation once. Later checks must match this same generation.
fn bind_launch(ctx: &Ctx, rec: &mut cm::Record) -> Result<(), Failed> {
    let h = ctx.orca()?;
    let rows = terminals(&h).ok_or_else(|| refuse("cm.msg_binding", &[("id", &rec.id)]))?;
    let binding = crate::meshw::cm_proof::inspect(rec, &rows).ok_or_else(|| refuse("cm.msg_binding", &[("id", &rec.id)]))?;
    rec.process = Some(cm::Process { pid: binding.pid, start: binding.start });
    save(ctx, rec)
}

/// Reconcile a launch without replaying a terminal-create request. Unknown host outcomes retain their reservation.
fn reconcile_one(ctx: &Ctx, rec: &mut cm::Record, rows: &[Value]) -> Result<(), Failed> {
    if rec.handle.is_none() {
        let mut recovered = None;
        for row in rows {
            let Some(handle) = row.get("handle").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue };
            let mut candidate = rec.clone();
            candidate.handle = Some(handle.to_string());
            if let Some(binding) = crate::meshw::cm_proof::inspect(&candidate, rows) {
                if recovered.is_some() {
                    return Err(refuse("cm.msg_binding", &[("id", &rec.id)]));
                }
                candidate.process = Some(cm::Process { pid: binding.pid, start: binding.start });
                verify_target(ctx, &candidate)?;
                recovered = Some(candidate);
            }
        }
        if let Some(candidate) = recovered {
            *rec = candidate;
            rec.launch_stage = Some(defaults::text("cm.stage_terminal_created").to_string());
            save(ctx, rec)?;
        } else if rec.launch_stage.as_deref() == Some(defaults::text("cm.stage_reserved")) {
            // The intent to invoke terminal.create was never published, so this reservation started no terminal.
            rec.state = defaults::text("cm.state_closed").to_string();
            return save(ctx, rec);
        } else if crate::health::now_ms().saturating_sub(rec.created) >= defaults::num("cm.reconcile_grace_ms")
            && crate::dssup::kill::try_session_pids(&System::configured(), &rec.session_uuid).is_some_and(|pids| pids.is_empty())
        {
            rec.state = defaults::text("cm.state_closed").to_string();
            return save(ctx, rec);
        } else {
            return Ok(());
        }
    }
    let present = rows.iter().any(|r| r.get("handle").and_then(Value::as_str) == rec.handle.as_deref());
    let generation_gone = rec.process.as_ref().is_some_and(|p| {
        crate::procid::start(p.pid).is_some_and(|start| start != p.start) || crate::dssup::liveness::pid_is_alive(f64::from(p.pid), None) == Some(false)
    });
    if (!present || generation_gone) && crate::dssup::kill::try_session_pids(&System::configured(), &rec.session_uuid).is_some_and(|pids| pids.is_empty()) {
        rec.state = defaults::text("cm.state_closed").to_string();
        return save(ctx, rec);
    }
    if present && rec.state != defaults::text("cm.state_stopping") {
        // Failure leaves the persisted stage and task available for a later request.
        if let Err(error) = resume_pending(ctx, rec) {
            crate::health::log_event("cm", "resume_pending", &error.1);
        }
    }
    Ok(())
}

fn reconcile(ctx: &Ctx) -> Result<(), Failed> {
    let records: Vec<_> = cm::read_all(ctx.home()).into_iter().filter(|r| r.state != defaults::text("cm.state_closed")).collect();
    if records.is_empty() {
        return Ok(());
    }
    let h = ctx.orca()?;
    let rows = terminals(&h).ok_or_else(|| refuse("cm.msg_host_down", &[]))?;
    for old in records {
        let Some(_lock) = cm::lock(ctx.home(), &old.id) else { continue };
        let Some(mut rec) = cm::read(ctx.home(), &old.id).filter(|r| r.state != defaults::text("cm.state_closed")) else { continue };
        reconcile_one(ctx, &mut rec, &rows)?;
    }
    Ok(())
}

/// The existing agent tracker tick also resumes recorded launches after an engine restart.
pub(super) fn reconcile_tick(env: &Env) {
    if !env.act || !cm::read_all(&env.home).iter().any(|r| r.state != defaults::text("cm.state_closed")) {
        return;
    }
    static REFUSAL: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let mut ctx = match Ctx::current() {
        Ok(ctx) => ctx,
        Err((_, detail)) => {
            REFUSAL.get_or_init(|| crate::health::log_event("cm", "reconcile_refused", &detail));
            return;
        }
    };
    if ctx.home() != env.home.as_path() {
        return;
    }
    ctx.recorded = Some(defaults::text("cm.adapter").to_string());
    if let Err(error) = reconcile(&ctx) {
        crate::health::log_event("cm", "reconcile", &error.1);
    }
}

/// Resume a persisted initial launch under the caller's worker lock. No acknowledgment polling occurs here.
fn resume_pending(ctx: &Ctx, rec: &mut cm::Record) -> Result<(), Failed> {
    if rec.state == defaults::text("cm.state_closed") || rec.state == defaults::text("cm.state_stopping") {
        return Err(refuse("cm.msg_not_a_worker", &[("id", &rec.id)]));
    }
    if rec.launch_stage.as_deref() == Some(defaults::text("cm.stage_ready")) && rec.pending_task.is_none() {
        // A ready worker still gathers the evidence it lacked at startup (its banner scrolled away, its transcript is written later).
        if rec.process.is_some() && (rec.code_mode.as_deref() == Some(defaults::text("cm.mode_unknown")) || rec.caps.is_empty()) {
            refresh_evidence(ctx, rec, None)?;
        }
        return Ok(());
    }
    let handle = rec.handle.clone().ok_or_else(|| refuse("cm.msg_no_terminal", &[("id", &rec.id)]))?;
    // Both branches register only after fresh process and workspace verification.
    if rec.state == defaults::text("cm.state_running") {
        register(ctx, rec)?;
    } else if let Some(detail) = prepare(ctx, rec, &handle, defaults::num("cm.resume_timeout_ms"))?
        && rec.process.is_none()
    {
        return Err((true, detail));
    }
    queue_initial_task(ctx, rec)?;
    if rec.state == defaults::text("cm.state_running") {
        finish_initial_task(ctx, rec)?;
    }
    Ok(())
}

fn mailbox_matches(ctx: &Ctx, rec: &cm::Record) -> bool {
    use crate::checks::guardkit::ojson::OVal;
    let Some(desc) = ident::read_descriptor(ctx.home(), &rec.id) else { return false };
    let field = |key| match desc.get(defaults::text(key)) {
        Some(OVal::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    field("mesh_write.field_mailbox_handle") == rec.handle.as_deref()
        && field("mesh_write.field_session_id") == Some(rec.session_uuid.as_str())
        && field("mesh_write.field_worktree_path").and_then(ident::realpath) == ident::realpath(&rec.cwd)
}

/// Register only a freshly bound terminal, with its own mailbox and working directory.
fn register(ctx: &Ctx, rec: &cm::Record) -> Result<(), Failed> {
    verify_target(ctx, rec)?;
    if ident::read_descriptor(ctx.home(), &rec.id).is_some() {
        return if mailbox_matches(ctx, rec) { Ok(()) } else { Err(refuse("cm.msg_mailbox", &[("id", &rec.id)])) };
    }
    let mut worker = Ctx::current()?;
    worker.map = ctx.map.clone();
    for key in defaults::shipped("cm.worker_scrub_env").strings() {
        worker.map.remove(key);
    }
    let terminal_env = defaults::shipped("cm_proof.terminal_env").as_str().unwrap_or_default();
    let handle = rec.handle.as_deref().ok_or_else(|| refuse("cm.msg_mailbox", &[("id", &rec.id)]))?;
    worker.map.insert(terminal_env.to_string(), handle.to_string());
    worker.cwd = rec.cwd.clone();
    worker.recorded = Some(rec.adapter.clone());
    let inbox = crate::meshw::pull::inbox_default(ctx.home(), &rec.id);
    let cursor = crate::meshw::pull::cursor_default(ctx.home(), &rec.id);
    let argv: Vec<&str> = defaults::list("cm.mesh_register_argv")
        .iter()
        .map(|a| match *a {
            "{id}" => rec.id.as_str(),
            "{path}" => rec.cwd.as_str(),
            "{session}" => rec.session_uuid.as_str(),
            "{inbox}" => inbox.as_str(),
            "{cursor}" => cursor.as_str(),
            other => other,
        })
        .collect();
    let (code, out, err) = engine(&worker, &argv, "")?;
    if code != 0 || !mailbox_matches(ctx, rec) {
        let why = first_line(&out, &err);
        return Err(fail("cm.msg_mailbox", &[("id", &rec.id), ("error", &why)]));
    }
    Ok(())
}

/// Only an active worker can receive mail. Neither message bodies nor role text enter a shell or a TUI.
fn deliver(ctx: &Ctx, rec: &mut cm::Record, text: &str) -> Result<Value, Failed> {
    deliver_inner(ctx, rec, text, None, false)
}

fn deliver_stop(ctx: &Ctx, rec: &mut cm::Record) -> Result<Value, Failed> {
    let mail = deliver_inner(ctx, rec, defaults::text("cm.msg_stop_request"), None, true)?;
    if mail["agent_mail"]["accepted"] != true {
        return Err((false, mail.to_string()));
    }
    Ok(mail)
}

/// Recover a committed initial task after a caller restart before appending it again.
fn deliver_pending(ctx: &Ctx, rec: &mut cm::Record, text: &str) -> Result<Value, Failed> {
    let key = ident::repo_key_for_worktree(&rec.cwd)
        .map_err(|e| fail("cm.msg_mesh", &[("error", &e.0)]))?
        .ok_or_else(|| refuse("cm.msg_mailbox", &[("id", &rec.id)]))?;
    let db = crate::meshw::union::store_dir(ctx.home(), &key).join(defaults::text("mesh_write.store_file"));
    let mut found = None;
    if db.try_exists().map_err(|e| fail("cm.msg_io", &[("error", &e)]))? {
        let store = crate::meshw::store::MeshStore::open_read_only(&db).map_err(|e| fail("cm.msg_mesh", &[("error", &e)]))?;
        let sender = ident::caller_identity_for(&ctx.map, &ctx.cwd, ctx.home()).map_err(|e| fail("cm.msg_mesh", &[("error", &e.0)]))?.identity;
        store
            .reader()
            .for_each_message(&rec.id, 0, |row| {
                if row["body"].as_str() == Some(text)
                    && row["sender"].as_str() == Some(sender.as_str())
                    && row["recipient"].as_str() == Some(rec.id.as_str())
                    && row["ts"].as_u64().is_some_and(|ts| ts >= rec.created)
                {
                    found = Some(json!({"ok":true,"seq":row["storeSeq"],"toId":rec.id,"recovered":true}));
                    return false;
                }
                true
            })
            .map_err(|e| fail("cm.msg_mesh", &[("error", &e)]))?;
    }
    deliver_inner(ctx, rec, text, found, false)
}

fn deliver_inner(ctx: &Ctx, rec: &mut cm::Record, text: &str, existing: Option<Value>, stop: bool) -> Result<Value, Failed> {
    if (rec.state != defaults::text("cm.state_running") && rec.state != defaults::text("cm.state_waiting_trust"))
        || rec.handle.as_deref().is_none_or(str::is_empty)
    {
        return Err(refuse("cm.msg_not_a_worker", &[("id", &rec.id)]));
    }
    verify_target(ctx, rec)?;
    if !mailbox_matches(ctx, rec) {
        return Err(refuse("cm.msg_mailbox", &[("id", &rec.id)]));
    }
    if !stop && crate::harness::retire::finished(&ctx.map, &System::configured(), &rec.cwd).is_some() {
        return Err(refuse("cm.msg_finished", &[("id", &rec.id)]));
    }
    let (code, out, err) = if let Some(mail) = existing {
        (0, mail.to_string(), String::new())
    } else {
        let argv: Vec<&str> = defaults::list("cm.mesh_send_argv").iter().map(|a| if *a == "{id}" { rec.id.as_str() } else { a }).collect();
        engine(ctx, &argv, text)?
    };
    let mut mail = serde_json::from_str::<Value>(out.trim()).unwrap_or_default();
    let Some(seq) = mail.get("seq").and_then(Value::as_u64).filter(|_| code == 0) else {
        let why: String = format!("{}{}", out.trim(), err.trim()).chars().take(defaults::num("cm.error_chars") as usize).collect();
        return Err(fail("cm.msg_mesh", &[("error", &why)]));
    };
    mail["worker"] = json!(rec.id);
    mail["code_mode"] = json!(rec.code_mode.as_deref().unwrap_or(defaults::text("cm.mode_unknown")));
    mail["typed"] = json!(false);
    if mail.get("toId").and_then(Value::as_str) != Some(rec.id.as_str()) {
        mail["agent_mail"] = json!({"accepted": false, "error": defaults::text("cm.msg_mail_rerouted")});
        return Err((false, mail.to_string()));
    }
    // A stored sequence is attempted at most once, including an unknown host-send outcome.
    if seq > rec.seq {
        rec.seq = seq;
        save(ctx, rec)?;
        verify_target(ctx, rec)?;
        if !mailbox_matches(ctx, rec) {
            return Err(refuse("cm.msg_mailbox", &[("id", &rec.id)]));
        }
        let handoff = format!("{}{seq}\n{text}", defaults::shipped("cm.order_prefix").as_str().unwrap_or_default());
        match ctx.mail(rec.handle.as_deref().unwrap_or_default(), &handoff) {
            Ok(delivery) => mail["agent_mail"] = delivery,
            Err((refused, why)) => {
                mail["agent_mail"] = json!({"accepted": false, "error": why});
                return Err((refused, mail.to_string()));
            }
        }
    } else {
        mail["agent_mail"] = json!({"attempted": false, "duplicate": true});
        return Err((false, mail.to_string()));
    }
    mail["reached"] = json!(read_by_worker(ctx, rec, seq, mail["agent_mail"]["messageId"].as_str()));
    Ok(mail)
}

/// Retirement reconciliation takes the same lock. Finish it before locking and re-read the record under lock.
fn locked_worker(home: &Path, id: &str) -> Result<(crate::meshw::idlock::IdLock, cm::Record), Failed> {
    if !cm::valid_id(id) {
        return Err(refuse("cm.msg_not_a_worker", &[("id", &id)]));
    }
    super::closing::reconcile_workers(home);
    let lock = cm::lock(home, id).ok_or_else(|| refuse("cm.msg_busy", &[]))?;
    let rec = cm::read(home, id).filter(|r| cm::live(home, r, crate::health::now_ms())).ok_or_else(|| refuse("cm.msg_not_a_worker", &[("id", &id)]))?;
    Ok((lock, rec))
}

/// `agents send <worker>`: deliver the message through agent mail.
pub fn send(id: &str, text: &str) -> Result<Value, String> {
    let why = |e: Failed| e.1;
    let mut ctx = Ctx::current().map_err(why)?;
    let (_lock, mut rec) = locked_worker(ctx.home(), id).map_err(why)?;
    ctx.recorded = Some(rec.adapter.clone());
    resume_pending(&ctx, &mut rec).map_err(why)?;
    deliver(&ctx, &mut rec, text).map_err(why)
}

/// Require a current checkout instance, terminal and live Claude process. A recycled handle is insufficient.
fn verify_target(ctx: &Ctx, rec: &cm::Record) -> Result<(), Failed> {
    if rec.process.is_none() {
        return Err(refuse("cm.msg_binding", &[("id", &rec.id)]));
    }
    let h = ctx.orca()?;
    let mismatch = || refuse("cm.msg_binding", &[("id", &rec.id)]);
    let (_, address) = workspace(&h, &rec.cwd).filter(|(id, _)| *id == rec.id).ok_or_else(mismatch)?;
    let rows = terminals(&h).ok_or_else(mismatch)?;
    if !crate::meshw::cm_proof::bound(rec, &rows)
        || !rows.iter().any(|row| row["handle"].as_str() == rec.handle.as_deref() && row["worktree_id"].as_str() == Some(address.as_str()))
    {
        return Err(mismatch());
    }
    Ok(())
}

/// A blank prompt can still have a busy indicator. A stale screen, draft or
/// later cursor is inconclusive for both the send gate and the reply watch.
fn rotation_busy(rows: &[Value]) -> Option<bool> {
    let screen = live_screen(rows)?;
    if screen.get("draft").is_some_and(|draft| draft.as_str() != Some("")) {
        return None;
    }
    let lines = tail_text(screen.get("tail")?)?;
    let prompt = regex::Regex::new(defaults::shipped("auto_rotate.terminal_prompt_re").as_str()?).ok()?;
    let status = lines.get(prompt.find_iter(&lines).last()?.end()..)?;
    if status.contains(defaults::text("auto_rotate.terminal_cursor")) {
        return None;
    }
    Some(status.contains(defaults::text("auto_rotate.terminal_busy")))
}

/// A completed first turn may be idle by the time the scheduler runs. Look
/// under the bound process's profile, never the scheduler's. Metadata writes
/// and the continuation prompt itself are not evidence of an assistant turn.
fn worker_replied(pid: u32, session: &str, poked: u64) -> Option<bool> {
    use std::io::{Read as _, Seek as _};
    let t = defaults::shipped("cm.transcript");
    let projects = crate::meshw::cm_proof::config_dir(pid)?.join(t.str_field("projects"));
    let name = format!("{session}{}", t.str_field("ext"));
    let dirs = match std::fs::read_dir(projects) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(false),
        other => other.ok()?,
    };
    for dir in dirs {
        let dir = dir.ok()?;
        if !dir.file_type().ok()?.is_dir() {
            continue;
        }
        let path = dir.path().join(&name);
        let meta = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other.ok()?,
        };
        if !meta.is_file() {
            return None;
        }
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let cap = if defaults::has("auto_rotate.terminal_reply_tail_bytes") {
            defaults::num("auto_rotate.terminal_reply_tail_bytes")
        } else {
            u64::try_from(t.get("head_bytes")?.as_integer()?).ok()?
        };
        // Read one extra byte to distinguish a line boundary from a cut first row.
        let start = len.saturating_sub(cap);
        let offset = start.saturating_sub(1);
        file.seek(std::io::SeekFrom::Start(offset)).ok()?;
        let mut tail = Vec::new();
        (&mut file).take(len - offset).read_to_end(&mut tail).ok()?;
        if tail.len() as u64 != len - offset {
            return None;
        }
        let mut lines = tail.split(|b| *b == b'\n');
        if start > 0 {
            lines.next();
        }
        // A tail may prove activity, never its absence. Even an older timestamp
        // can be replayed after the reply that fell out of this window.
        let mut uncertain = start > 0;
        for line in lines.filter(|line| !line.is_empty()) {
            let Ok(row) = serde_json::from_slice::<Value>(line) else {
                uncertain = true; // including an append cut in the middle of the last row
                continue;
            };
            if row[t.str_field("session_field")].as_str() != Some(session) {
                continue;
            }
            if row[t.str_field("type_field")].as_str() == Some(defaults::text("transcript.ev_role_assistant")) && row["isApiErrorMessage"] != true {
                let ts = &row["timestamp"];
                match ts.as_f64().or_else(|| ah_core::isotime::iso_ms(ts.as_str()?)) {
                    Some(at) if at > poked as f64 => return Some(true),
                    None => uncertain = true,
                    _ => {}
                }
            }
        }
        return (!uncertain && file.metadata().ok()?.len() == len).then_some(false);
    }
    Some(false)
}

/// Observe only the session confirmed before the continuation. Never send
/// input or use a workspace heartbeat (which can belong to another session).
pub fn rotation_reply(home: &Path, id: &str, cwd: &str, session: &str, poked: u64) -> Option<bool> {
    let rec = cm::read(home, id)?;
    if rec.cwd != cwd || rec.state != defaults::text("cm.state_running") {
        return None;
    }
    let p = rec.process.as_ref()?;
    let binding = crate::meshw::cm_proof::Binding { pid: p.pid, start: p.start, session_uuid: rec.session_uuid.clone() };
    let current = || crate::meshw::cm_proof::current_session(&binding, &rec).as_deref() == Some(session);
    if !current() {
        return None;
    }
    let replied = worker_replied(p.pid, session, poked);
    if replied == Some(true) {
        return replied;
    }
    let mut ctx = Ctx::current().ok()?;
    if ctx.home() != home {
        return None;
    }
    ctx.recorded = Some(rec.adapter.clone());
    verify_target(&ctx, &rec).ok()?;
    let rows = ctx.op("terminal.read", &[("id", rec.handle.as_deref()?)], &[], Caller::Agent, cwd).ok()?;
    let busy = rotation_busy(&rows)?;
    if !current() {
        return None;
    }
    if busy { Some(true) } else { replied }
}

/// Submit only the two rotation inputs. The scheduler durably records intent in before_send.
/// A successful /clear alone never authorizes the continuation. A different live session is required.
pub fn rotate_terminal(home: &Path, id: &str, cwd: &str, previous: &str, handover: Option<&str>, before_send: impl FnOnce(&str) -> bool) -> Result<(), String> {
    let denied = || defaults::text("auto_rotate.terminal_refused").to_string();
    let mut ctx = Ctx::current().map_err(|e| e.1)?;
    if ctx.home() != home || !cm::valid_id(id) {
        return Err(denied());
    }
    let (_guard, rec) = locked_worker(home, id).map_err(|e| e.1)?;
    if rec.state != defaults::text("cm.state_running")
        || rec.launch_stage.as_deref() != Some(defaults::text("cm.stage_ready"))
        || rec.cwd != cwd
        || !mailbox_matches(&ctx, &rec)
    {
        return Err(denied());
    }
    ctx.recorded = Some(rec.adapter.clone());
    let handle = rec.handle.as_deref().ok_or_else(denied)?;
    let method = defaults::shipped("auto_rotate.methods").get(defaults::text("auto_rotate.terminal_method")).ok_or_else(denied)?;
    let text = match handover {
        None => defaults::text("auto_rotate.terminal_clear").to_string(),
        Some(path) => {
            if path.chars().any(char::is_control) || !Path::new(path).starts_with(cwd) {
                return Err(denied());
            }
            let role = role_text(&rec).split_whitespace().collect::<Vec<_>>().join(" ");
            defaults::render("auto_rotate.terminal_resume", &[("path", &path), ("role", &role)])
        }
    };
    if text.chars().any(char::is_control) {
        return Err(denied());
    }
    verify_target(&ctx, &rec).map_err(|e| e.1)?;
    let timeout = defaults::num("cm.resume_timeout_ms").to_string();
    let wait = ctx.op("terminal.wait", &[("id", handle), ("timeout_ms", &timeout)], &[], Caller::Agent, cwd).map_err(|e| e.1)?;
    if wait.first().and_then(|w| w.get("satisfied")).and_then(Value::as_bool) != Some(true) || field(&wait, "blockedReason").is_some_and(|why| !why.is_empty())
    {
        return Err(denied());
    }
    let screen = ctx.op("terminal.read", &[("id", handle)], &[], Caller::Agent, cwd).map_err(|e| e.1)?;
    if rotation_busy(&screen) != Some(false) {
        return Err(denied());
    }
    let generation = rec.process.as_ref().ok_or_else(denied)?;
    let binding = crate::meshw::cm_proof::Binding { pid: generation.pid, start: generation.start, session_uuid: rec.session_uuid.clone() };
    let current = crate::meshw::cm_proof::current_session(&binding, &rec).ok_or_else(denied)?;
    if (current == previous) != handover.is_none() || !before_send(&current) {
        return Err(denied());
    }
    let op = method.str_field("op");
    let sent = ctx.op_outcome(op, &[("id", handle), ("text", &text)], &[], Caller::Automatic(method.str_field("kind").to_string()), cwd).map_err(|e| e.1)?;
    // As for chat prompts, an ambiguous acknowledgement leaves the watcher
    // responsible for the result. Never repeat a possibly delivered prompt.
    if handover.is_some() && (sent.killed || sent.signal.is_some() || sent.status == Some(0) || sent.capped) {
        return Ok(());
    }
    Ctx::op_rows(op, sent).map(|_| ()).map_err(|e| e.1)
}

/// Whether the daemon's lineage proof names this process as the Primary of the worker's host (the same proof that lifts
/// `[role] proven_primary_verbs` at the role gate), or, with `worktree`, as the live agent of that host workspace. No daemon, no proof;
/// never read from the environment.
fn proven(ctx: &Ctx, worktree: Option<&str>) -> bool {
    let Ok(h) = ctx.orca() else { return false };
    let ask = match worktree {
        None => crate::primproof::ctl_request(&h.name),
        Some(w) => crate::primproof::ctl_request_for(&h.name, w),
    };
    crate::client::ctl_owner_within(&ask, defaults::millis("primary_proof.ctl_timeout_ms"))
        .is_some_and(|r| r.trim() == defaults::text("primary_proof.reply_ok"))
}

/// The host workspace id of the worker's recorded parent: its mesh descriptor names a checkout, and the host must say that checkout IS
/// the parent (the sha256 of its identity equals the recorded id), so an edited descriptor names nothing.
fn parent_address(ctx: &Ctx, h: &Harness, parent: &str) -> Option<String> {
    use crate::checks::guardkit::ojson::OVal;
    let desc = ident::read_descriptor(ctx.home(), parent)?;
    let Some(OVal::Str(path)) = desc.get(defaults::text("mesh_write.field_worktree_path")) else { return None };
    let path = ident::realpath(path)?;
    workspace(h, &path).filter(|(id, _)| id == parent).map(|(_, address)| address)
}

/// Whether the caller is proven to be one who may close this worker without the owner: the Primary of its host, or the agent of the
/// workspace that spawned it (its recorded parent).
fn proven_closer(ctx: &Ctx, rec: &cm::Record) -> bool {
    if proven(ctx, None) {
        return true;
    }
    let Some(parent) = rec.parent.as_deref() else { return false };
    let Ok(h) = ctx.orca() else { return false };
    parent_address(ctx, &h, parent).is_some_and(|address| proven(ctx, Some(&address)))
}

/// The agent branch returns before the owner-only operation can be constructed. The proven Primary, or the proven agent of the
/// worker's recorded parent, stopping an idle worker takes the owner's path (as `workspace archive` does for a proven Primary): its
/// terminal is closed and the record marked closed.
fn stop(mut ctx: Ctx, id: &str) -> Result<Value, Failed> {
    let (_lock, mut rec) = locked_worker(ctx.home(), id)?;
    let owner = crate::bootstrap::owner_call();
    ctx.recorded = Some(rec.adapter.clone());
    let ctx = &ctx;
    let primary = !owner && proven_closer(ctx, &rec);
    if primary {
        let h = ctx.orca()?;
        let busy = |why: String| refuse("cm.msg_stop_busy", &[("id", &id), ("why", &why)]);
        let (_, address) = workspace(&h, &rec.cwd).filter(|(wid, _)| *wid == rec.id).ok_or_else(|| refuse("cm.msg_binding", &[("id", &id)]))?;
        crate::harness::retire::idle_now(&h, defaults::text("workspace.orders_op"), &address, &ctx.map, &System::configured()).map_err(busy)?;
    }
    // A worker already asked to finish is not mailed again (mail goes to running workers only): say what closes it.
    if !owner && !primary && rec.state == defaults::text("cm.state_stopping") {
        return Ok(json!({"id": id, "state": rec.state, "terminal_closed": false, "detail": defaults::render("cm.msg_needs_owner", &[("id", &id)])}));
    }
    if !owner && !primary {
        // Older waiting-trust records may not have a mailbox yet.
        register(ctx, &rec)?;
        let mail = deliver_stop(ctx, &mut rec)?;
        rec.state = defaults::text("cm.state_stopping").to_string();
        save(ctx, &rec)?;
        return Ok(json!({"id": id, "state": rec.state, "terminal_closed": false, "stop_request_seq": mail["seq"], "mail": mail,
                         "detail": defaults::render("cm.msg_needs_owner", &[("id", &id)])}));
    }
    let handle = rec.handle.as_deref().ok_or_else(|| refuse("cm.msg_no_terminal", &[("id", &id)]))?;
    verify_target(ctx, &rec)?;
    ctx.op("terminal.close", &[("id", handle)], &[], Caller::Owner, &ctx.cwd)?;
    rec.state = defaults::text("cm.state_stopping").to_string();
    save(ctx, &rec)?;
    let deadline = crate::health::now_ms().saturating_add(defaults::num("cm.stop_confirm_ms"));
    let runner = System::configured();
    loop {
        let left = crate::dssup::kill::try_session_pids(&runner, &rec.session_uuid);
        if left.as_ref().is_some_and(Vec::is_empty) {
            rec.state = defaults::text("cm.state_closed").to_string();
            save(ctx, &rec)?;
            return Ok(
                json!({"id": id, "state": rec.state, "terminal_closed": true, "still_running": [], "detail": defaults::render("cm.msg_stopped", &[("path", &rec.cwd)])}),
            );
        }
        if crate::health::now_ms() >= deadline {
            return Err(fail("cm.msg_unconfirmed", &[]));
        }
        std::thread::sleep(Duration::from_millis(defaults::num("cm.poll_ms")));
    }
}

/// `ah-engine agents spawn --code-mode ...`.
pub fn run_spawn(p: &Parsed) -> i32 {
    let done = parse_spawn(&p.rest).and_then(|ask| spawn(&Ctx::current()?, &ask));
    let target = done.as_ref().ok().and_then(|v| v.get("id").and_then(Value::as_str)).unwrap_or_default().to_string();
    crate::obs::actproc::finish(p, "agent", "spawn", &target, false, done)
}

/// `ah-engine agents stop <id>`.
pub fn run_stop(p: &Parsed) -> i32 {
    let Some(id) = p.rest.iter().skip(1).find(|a| !a.starts_with("--")) else {
        println!("{}", defaults::text("cm.msg_stop_usage"));
        return 64;
    };
    crate::obs::actproc::finish(p, "agent", "stop", id, false, Ctx::current().and_then(|ctx| stop(ctx, id)))
}
