//! Code Mode workers (T-325): `agents spawn --code-mode` starts a real Claude Code session in Code Mode in its own Orca
//! worktree and a visible Orca terminal, `agents send` types a message into it, and `agents stop` asks it to stop.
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
}

impl Ctx {
    fn current() -> Result<Self, Failed> {
        let env = Env::current().ok_or_else(|| refuse("act.msg_no_env", &[]))?;
        let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).map_err(|e| fail("cm.msg_io", &[("error", &e)]))?;
        Ok(Self { env, map: crate::reqenv::RequestEnv::capture().to_map(), cwd })
    }

    fn home(&self) -> &Path {
        &self.env.home
    }

    /// The Orca harness file, or why this call is not served by Orca.
    fn orca(&self) -> Result<Harness, Failed> {
        crate::meshw::hivecontrol::harness_for(&self.map).filter(|h| h.name == defaults::text("cm.adapter")).ok_or_else(|| refuse("cm.msg_not_in_host", &[]))
    }

    /// One Orca op. `lookup` asks an identity question (never served from the session cache).
    fn op(&self, op: &str, args: &[(&str, &str)], passthrough: &[&str], caller: Caller, cwd: &str) -> Result<Vec<Value>, (bool, String)> {
        let h = self.orca()?;
        let req = op::Request {
            op,
            args: args.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
            passthrough: passthrough.iter().map(|s| (*s).to_string()).collect(),
            caller,
            env: &self.map,
            cwd: Some(cwd.to_string()),
            own_bin: false,
            known_bin_only: false,
        };
        let out = op::run(&h, &Table::current(), &req, &System::configured(), &FileSink);
        if out.ok {
            return Ok(out.rows);
        }
        // refused by the safety table or the harness file: no process started
        let refused = out.status.is_none() && out.signal.is_none() && !out.detail.is_empty();
        Err((refused, defaults::render("cm.msg_host_error", &[("op", &op), ("error", &first_line(&out.detail, &out.stderr))])))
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
    let ok = regex::Regex::new(defaults::text("cm.word_re")).is_ok_and(|re| re.is_match(value));
    if ok { Ok(value) } else { Err(refuse("cm.msg_bad_word", &[("what", &key), ("value", &value)])) }
}

/// The permission mode of new workers: the owner's setting only, never a flag of the command or an environment variable.
fn permission_mode(ctx: &Ctx) -> String {
    let entry = defaults::raw("cm.permission_mode_setting");
    // matched without case, answered in the host CLI's own spelling (the shared enum reader lowercases)
    let set = crate::checks::guardkit::settings::get_string(&ctx.env.settings, entry);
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

/// `SessionStart` of a Code Mode worker: its instructions, again after every compaction.
pub struct CmWorkerRole;

impl crate::checks::verdict::Check for CmWorkerRole {
    fn name(&self) -> &'static str {
        "cm-worker-role"
    }

    fn summary(&self) -> &'static str {
        defaults::text("cm.check_summary")
    }

    fn run(&self, _s: &crate::rules::Subject<'_>, _opts: &Value) -> Option<crate::checks::verdict::Verdict> {
        Some(crate::checks::verdict::Verdict::Allow)
    }

    fn run_env(
        &self,
        s: &crate::rules::Subject<'_>,
        payload: &Value,
        _opts: &Value,
        request: &crate::reqenv::RequestEnv,
    ) -> Option<crate::checks::verdict::Verdict> {
        use crate::checks::verdict::Verdict;
        let env = request.to_map();
        let home = env.get(defaults::text("env.home")).filter(|h| h.starts_with('/')).map(PathBuf::from);
        let cwd = payload.get("cwd").and_then(Value::as_str).or(s.cwd);
        let text = match (home, cwd) {
            (Some(home), Some(cwd)) => role_at(&env, cwd, &home),
            _ => None,
        };
        Some(match text {
            Some(t) => Verdict::Advisory(crate::checks::guardkit::msg::advisory_json(s.event, &t)),
            None => Verdict::Allow,
        })
    }
}

/// What `spawn` was asked for.
struct Ask {
    name: Option<String>,
    model: Option<String>,
    base: Option<String>,
    task: Option<String>,
}

fn parse_spawn(rest: &[String]) -> Result<Ask, Failed> {
    let mut a = Ask { name: None, model: None, base: None, task: None };
    let mut code_mode = false;
    let mut it = rest.iter().skip(1);
    while let Some(flag) = it.next() {
        let value = |it: &mut dyn Iterator<Item = &String>| it.next().cloned().ok_or_else(|| refuse("cm.msg_spawn_usage", &[]));
        match flag.as_str() {
            f if f == defaults::text("cm.flag_code_mode") => code_mode = true,
            f if f == defaults::text("cm.flag_name") => a.name = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_model") => a.model = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_base") => a.base = Some(value(&mut it)?),
            f if f == defaults::text("act.flag_text") => a.task = Some(value(&mut it)?),
            f if f == defaults::text("cm.flag_task_file") => {
                let path = value(&mut it)?;
                a.task = Some(std::fs::read_to_string(&path).map_err(|e| refuse("cm.msg_io", &[("error", &e)]))?);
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

/// Start one worker. The order matters: every refusal comes before anything is created.
fn spawn(ctx: &Ctx, ask: &Ask) -> Result<Value, Failed> {
    let h = ctx.orca()?;
    orca_ready(ctx)?;
    if ident::cm_worker_id(&ctx.map, &ctx.cwd, ctx.home()).ok().flatten().is_some() {
        return Err(refuse("cm.msg_no_nesting", &[]));
    }
    let name = match &ask.name {
        Some(n) => safe_word("name", n)?.to_string(),
        None => format!("{}{}", defaults::text("cm.name_prefix"), hex(&random_hex::<4>()?)),
    };
    let model = safe_word("model", ask.model.as_deref().unwrap_or_else(|| defaults::text("cm.default_model")))?.to_string();
    let mode = permission_mode(ctx);
    spawn_gates(ctx, &name)?;
    // one spawn at a time: the count and the record it leads to are one step
    let _lock = crate::meshw::idlock::acquire(ctx.home(), defaults::text("cm.spawn_lock")).ok_or_else(|| refuse("cm.msg_busy", &[]))?;
    let max = defaults::num("cm.max_workers");
    let live = cm::read_live(ctx.home()).len() as u64;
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
    let rows = ctx.op("self.workspace", &[], &[], Caller::Lookup, &path)?;
    let key = defaults::list("cm.identity_fields")
        .iter()
        .find_map(|f| field(&rows, f))
        .ok_or_else(|| fail("cm.msg_left_behind", &[("path", &path), ("error", &defaults::text("cm.msg_no_identity"))]))?;
    let mut rec = cm::Record {
        id: crate::harness::load::sha256_hex(key.as_bytes()),
        host: defaults::text("cm.host").to_string(),
        cwd: path.clone(),
        handle: None,
        adapter: h.name.clone(),
        created: crate::health::now_ms(),
        state: defaults::text("cm.state_spawning").to_string(),
        task_sha: None,
        caps: vec![],
        session_uuid: uuid4()?,
        parent: spawner(ctx),
        seq: 0,
    };
    cm::create(ctx.home(), &ctx.map, &rec, &cm::Created { path: path.clone(), since_ms: since })
        .map_err(|e| fail("cm.msg_left_behind", &[("path", &path), ("error", &e)]))?;
    let argv: Vec<&str> = defaults::list("cm.mesh_register_argv")
        .iter()
        .map(|a| match *a {
            "{id}" => rec.id.as_str(),
            "{path}" => path.as_str(),
            "{session}" => rec.session_uuid.as_str(),
            other => other,
        })
        .collect();
    let (code, out, err) = engine(ctx, &argv, "")?;
    if code != 0 {
        let why: String = format!("{}{}", out.trim(), err.trim()).chars().take(defaults::num("cm.error_chars") as usize).collect();
        return Err(fail("cm.msg_left_behind", &[("path", &path), ("error", &why)]));
    }
    let command = defaults::render(
        "cm.command",
        &[("env_worker", &defaults::text("cm.env_worker")), ("id", &rec.id), ("model", &model), ("uuid", &rec.session_uuid), ("name", &name), ("mode", &mode)],
    );
    let selector = format!("{}{path}", defaults::text("cm.path_selector"));
    let term = ctx.op("terminal.create", &[("id", &selector), ("title", &name), ("command", &command)], &[], Caller::Agent, &ctx.cwd);
    let term = term.and_then(|rows| field(&rows, "handle").ok_or_else(|| fail("cm.msg_no_field", &[("op", &"terminal.create"), ("field", &"handle")])));
    let handle = match term {
        Ok(h) => h,
        Err((_, why)) => {
            rec.state = defaults::text("cm.state_closed").to_string();
            save(ctx, &rec)?;
            return Err(fail("cm.msg_left_behind", &[("path", &path), ("error", &why)]));
        }
    };
    rec.handle = Some(handle.clone());
    save(ctx, &rec)?;
    let out = start(ctx, &mut rec, &handle, ask.task.as_deref())?;
    Ok(
        json!({"id": rec.id, "name": name, "path": path, "handle": handle, "session": rec.session_uuid, "permission_mode": mode, "state": rec.state, "acknowledged": out.0, "detail": out.1, "task_seq": out.2}),
    )
}

/// Wait for the started terminal, check Code Mode, give the worker its instructions and wait for its first heartbeat.
/// Returns `(acknowledged, detail, sequence number of the task message)`.
fn start(ctx: &Ctx, rec: &mut cm::Record, handle: &str, task: Option<&str>) -> Result<(bool, String, Option<u64>), Failed> {
    let timeout = defaults::num("cm.start_timeout_ms").to_string();
    let rows = ctx.op("terminal.wait", &[("id", handle), ("timeout_ms", &timeout)], &[], Caller::Agent, &ctx.cwd)?;
    let blocked = field(&rows, "blockedReason").unwrap_or_default();
    if blocked == defaults::text("cm.blocked_trust") {
        rec.state = defaults::text("cm.state_waiting_trust").to_string();
        save(ctx, rec)?;
        return Ok((false, defaults::render("cm.msg_waiting_trust", &[("handle", &handle)]), None));
    }
    if rows.first().and_then(|r| r.get("satisfied")).and_then(Value::as_bool) != Some(true) {
        return Ok((false, defaults::render("cm.msg_not_ready", &[("reason", &blocked)]), None));
    }
    let screen = ctx.op("terminal.read", &[("id", handle)], &[], Caller::Agent, &ctx.cwd)?;
    let screen = screen.first().and_then(|r| r.get("tail")).map(Value::to_string).unwrap_or_default();
    if !screen.contains(defaults::text("cm.banner")) {
        return Ok((false, defaults::text("cm.msg_no_banner").to_string(), None));
    }
    rec.state = defaults::text("cm.state_running").to_string();
    save(ctx, rec)?;
    let asked = crate::health::now_ms();
    type_text(ctx, handle, &role_text(rec))?;
    let deadline = asked.saturating_add(defaults::num("cm.ack_timeout_ms"));
    let mut acked = false;
    while !acked && crate::health::now_ms() < deadline {
        std::thread::sleep(Duration::from_millis(defaults::num("cm.poll_ms")));
        acked = cm::heartbeat_ms(ctx.home(), &rec.id).is_some_and(|t| t >= asked);
    }
    if !acked {
        return Ok((false, defaults::text("cm.msg_no_ack").to_string(), None));
    }
    let seq = match task.filter(|t| !t.trim().is_empty()) {
        Some(t) => Some(deliver(ctx, rec, t)?.0),
        None => None,
    };
    Ok((true, defaults::text("cm.msg_started").to_string(), seq))
}

fn type_text(ctx: &Ctx, handle: &str, text: &str) -> Result<(), Failed> {
    ctx.op("terminal.send", &[("id", handle), ("text", text)], &[], Caller::Agent, &ctx.cwd).map(|_| ())
}

/// Record `text` as a mesh message to the worker, then type it into the worker's terminal as its prompt, under a header
/// naming the sender and the sequence number. A long message is typed as its first part and the path of the whole.
/// Returns the sequence number and the file, when one was written.
fn deliver(ctx: &Ctx, rec: &mut cm::Record, text: &str) -> Result<(u64, Option<String>), Failed> {
    let handle = rec.handle.clone().ok_or_else(|| refuse("cm.msg_no_terminal", &[("id", &rec.id)]))?;
    let argv: Vec<&str> = defaults::list("cm.mesh_send_argv").iter().map(|a| if *a == "{id}" { rec.id.as_str() } else { a }).collect();
    let (code, out, err) = engine(ctx, &argv, text)?;
    let seq = serde_json::from_str::<Value>(out.trim()).ok().and_then(|v| v.get("seq").and_then(Value::as_u64));
    let Some(seq) = seq.filter(|_| code == 0) else {
        let why: String = format!("{}{}", out.trim(), err.trim()).chars().take(defaults::num("cm.error_chars") as usize).collect();
        return Err(fail("cm.msg_mesh", &[("error", &why)]));
    };
    let max = defaults::num("cm.message_max_chars") as usize;
    let mut file = None;
    let body = if text.chars().count() > max {
        let dir = cm::records_dir(ctx.home()).join(&rec.id);
        let path = dir.join(defaults::render("cm.message_file", &[("seq", &seq)]));
        std::fs::create_dir_all(&dir).and_then(|()| crate::atomic::write(&path, text)).map_err(|e| fail("cm.msg_io", &[("error", &e)]))?;
        file = Some(path.to_string_lossy().into_owned());
        let head: String = text.chars().take(defaults::num("cm.summary_chars") as usize).collect();
        defaults::render("cm.msg_long", &[("head", &head), ("chars", &text.chars().count()), ("path", &path.display())])
    } else {
        text.to_string()
    };
    let from = spawner(ctx).unwrap_or_else(|| defaults::text("cm.from_primary").to_string());
    type_text(ctx, &handle, &defaults::render("cm.msg_header", &[("seq", &seq), ("from", &from), ("body", &body)]))?;
    rec.seq = seq;
    save(ctx, rec)?;
    Ok((seq, file))
}

/// The live worker record named `id`.
pub fn worker(home: &Path, id: &str) -> Option<cm::Record> {
    cm::read(home, id).filter(|r| cm::live(home, r, crate::health::now_ms()))
}

/// `agents send <worker>`: the message typed into the worker's terminal.
pub fn send(id: &str, text: &str) -> Result<Value, String> {
    let why = |e: Failed| e.1;
    let ctx = Ctx::current().map_err(why)?;
    let mut rec = worker(ctx.home(), id).ok_or_else(|| defaults::render("cm.msg_not_a_worker", &[("id", &id)]))?;
    let (seq, file) = deliver(&ctx, &mut rec, text).map_err(why)?;
    Ok(json!({"worker": id, "seq": seq, "typed": true, "file": file}))
}

/// The pids of the processes still running the worker's session.
fn session_pids(session_uuid: &str) -> Vec<i64> {
    let runner = System::configured();
    crate::dssup::kill::session_pids(&runner, session_uuid)
}

/// `agents stop <id>`: explicit only. The owner's run closes the terminal and confirms the process is gone; an agent's run
/// asks the worker to finish, because closing a terminal is the owner's action (the safety table decides that, not this).
fn stop(ctx: &Ctx, id: &str) -> Result<Value, Failed> {
    let mut rec =
        cm::read(ctx.home(), id).filter(|r| r.state != defaults::text("cm.state_closed")).ok_or_else(|| refuse("cm.msg_not_a_worker", &[("id", &id)]))?;
    let owner = crate::bootstrap::owner_call();
    rec.state = defaults::text("cm.state_stopping").to_string();
    save(ctx, &rec)?;
    let caller = if owner { Caller::Owner } else { Caller::Agent };
    let handle = rec.handle.clone().unwrap_or_default();
    let closed = if handle.is_empty() {
        Err((true, defaults::render("cm.msg_no_terminal", &[("id", &id)])))
    } else {
        ctx.op("terminal.close", &[("id", &handle)], &[], caller, &ctx.cwd)
    };
    match closed {
        Ok(_) => {
            let deadline = crate::health::now_ms().saturating_add(defaults::num("cm.stop_confirm_ms"));
            let mut left = session_pids(&rec.session_uuid);
            while !left.is_empty() && crate::health::now_ms() < deadline {
                std::thread::sleep(Duration::from_millis(defaults::num("cm.poll_ms")));
                left = session_pids(&rec.session_uuid);
            }
            if !left.is_empty() {
                return Ok(
                    json!({"id": id, "state": rec.state, "terminal_closed": true, "still_running": left, "detail": defaults::text("cm.msg_still_running")}),
                );
            }
            rec.state = defaults::text("cm.state_closed").to_string();
            save(ctx, &rec)?;
            Ok(
                json!({"id": id, "state": rec.state, "terminal_closed": true, "still_running": [], "detail": defaults::render("cm.msg_stopped", &[("path", &rec.cwd)])}),
            )
        }
        // the owner's own close failed: that error is the answer, not a request to the owner
        Err(failed) if owner => Err(failed),
        // not the owner: the worker is asked to finish, and the caller is told what only the owner can do
        Err((_, why)) => {
            let asked = deliver(ctx, &mut rec, defaults::text("cm.msg_stop_request"));
            let (seq, detail) = match asked {
                Ok((seq, _)) => (Some(seq), defaults::render("cm.msg_needs_owner", &[("id", &id), ("why", &why)])),
                Err((_, e)) => (None, defaults::render("cm.msg_needs_owner", &[("id", &id), ("why", &format!("{why}; {e}"))])),
            };
            Ok(
                json!({"id": id, "state": rec.state, "terminal_closed": false, "still_running": session_pids(&rec.session_uuid), "stop_request_seq": seq, "detail": detail}),
            )
        }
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
    crate::obs::actproc::finish(p, "agent", "stop", id, false, Ctx::current().and_then(|ctx| stop(&ctx, id)))
}
