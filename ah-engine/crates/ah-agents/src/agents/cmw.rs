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
}

impl Ctx {
    fn current() -> Result<Self, Failed> {
        let mut env = Env::current().ok_or_else(|| refuse("act.msg_no_env", &[]))?;
        env.home = crate::bootstrap::owner_home().ok_or_else(|| refuse("act.msg_no_env", &[]))?;
        env.settings.home = env.home.to_string_lossy().into_owned();
        let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).map_err(|e| fail("cm.msg_io", &[("error", &e)]))?;
        Ok(Self { env, map: crate::reqenv::RequestEnv::capture().to_map(), cwd })
    }

    fn home(&self) -> &Path {
        &self.env.home
    }

    /// The Orca harness file, or why this call is not served by Orca.
    fn orca(&self) -> Result<Harness, Failed> {
        let h = crate::meshw::hivecontrol::harness_for(&self.map)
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
    safe_word("name", &name)?;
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
        process: None,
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
    let command = defaults::fill(
        defaults::shipped("cm.command").as_str().unwrap_or_default(),
        &[
            ("env_worker", &defaults::shipped("cm.env_worker").as_str().unwrap_or_default()),
            ("id", &rec.id),
            ("model", &model),
            ("uuid", &rec.session_uuid),
            ("name", &name),
            ("mode", &mode),
        ],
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
    let binding = bind_launch(ctx, rec);
    let blocked = field(&rows, "blockedReason").unwrap_or_default();
    if blocked == defaults::text("cm.blocked_trust") {
        rec.state = defaults::text("cm.state_waiting_trust").to_string();
        save(ctx, rec)?;
        return Ok((false, defaults::render("cm.msg_waiting_trust", &[("handle", &handle)]), None));
    }
    binding?;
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
    let asked = rec.created;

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
        Some(t) => Some(deliver(ctx, rec, t)?["seq"].as_u64().ok_or_else(|| fail("cm.msg_no_ack", &[]))?),
        None => None,
    };
    Ok((true, defaults::text("cm.msg_started").to_string(), seq))
}

/// Record the initial process generation once. Later checks must match this same generation.
fn bind_launch(ctx: &Ctx, rec: &mut cm::Record) -> Result<(), Failed> {
    let h = ctx.orca()?;
    let rows = op::lookup_rows(&h, &Table::current(), "terminal.list", None, &System::configured(), &FileSink)
        .ok_or_else(|| refuse("cm.msg_binding", &[("id", &rec.id)]))?;
    let binding = crate::meshw::cm_proof::inspect(rec, &rows).ok_or_else(|| refuse("cm.msg_binding", &[("id", &rec.id)]))?;
    rec.process = Some(cm::Process { pid: binding.pid, start: binding.start });
    save(ctx, rec)
}

/// Only an active worker can receive mail. Neither message bodies nor role text enter a shell or a TUI.
fn deliver(ctx: &Ctx, rec: &mut cm::Record, text: &str) -> Result<Value, Failed> {
    if rec.state != defaults::text("cm.state_running") || rec.handle.as_deref().is_none_or(str::is_empty) {
        return Err(refuse("cm.msg_not_a_worker", &[("id", &rec.id)]));
    }
    let argv: Vec<&str> = defaults::list("cm.mesh_send_argv").iter().map(|a| if *a == "{id}" { rec.id.as_str() } else { a }).collect();
    let (code, out, err) = engine(ctx, &argv, text)?;
    let mut mail = serde_json::from_str::<Value>(out.trim()).unwrap_or_default();
    let Some(seq) = mail.get("seq").and_then(Value::as_u64).filter(|_| code == 0) else {
        let why: String = format!("{}{}", out.trim(), err.trim()).chars().take(defaults::num("cm.error_chars") as usize).collect();
        return Err(fail("cm.msg_mesh", &[("error", &why)]));
    };
    rec.seq = seq;
    save(ctx, rec)?;
    mail["worker"] = json!(rec.id);
    mail["typed"] = json!(false);
    Ok(mail)
}

/// The live worker record named `id`.
pub fn worker(home: &Path, id: &str) -> Option<cm::Record> {
    cm::read(home, id).filter(|r| cm::live(home, r, crate::health::now_ms()))
}

/// `agents send <worker>`: deliver the message through agent mail.
pub fn send(id: &str, text: &str) -> Result<Value, String> {
    let why = |e: Failed| e.1;
    let ctx = Ctx::current().map_err(why)?;
    let mut rec = worker(ctx.home(), id).ok_or_else(|| defaults::render("cm.msg_not_a_worker", &[("id", &id)]))?;
    deliver(&ctx, &mut rec, text).map_err(why)
}

/// Require a current checkout instance, terminal and live Claude process. A recycled handle is insufficient.
fn verify_target(ctx: &Ctx, rec: &cm::Record) -> Result<(), Failed> {
    if rec.process.is_none() {
        return Err(refuse("cm.msg_binding", &[("id", &rec.id)]));
    }
    let h = ctx.orca()?;
    let table = Table::current();
    let runner = System::configured();
    let lookup = op::lookup_in(&h, &table, Some(&rec.cwd), &runner, &FileSink);
    let key = defaults::list("cm.identity_fields")
        .iter()
        .find_map(|f| lookup("self.workspace", f).and_then(|v| v.as_str().map(str::to_owned)).filter(|s| !s.trim().is_empty()));
    if key.is_none_or(|k| crate::harness::load::sha256_hex(k.as_bytes()) != rec.id)
        || !op::lookup_rows(&h, &table, "terminal.list", None, &runner, &FileSink).is_some_and(|rows| crate::meshw::cm_proof::bound(rec, &rows))
    {
        return Err(refuse("cm.msg_binding", &[("id", &rec.id)]));
    }
    Ok(())
}

/// The agent branch returns before the owner-only operation can be constructed.
fn stop(ctx: &Ctx, id: &str) -> Result<Value, Failed> {
    let mut rec = worker(ctx.home(), id).ok_or_else(|| refuse("cm.msg_not_a_worker", &[("id", &id)]))?;
    let owner = crate::bootstrap::owner_call();
    verify_target(ctx, &rec)?;
    if !owner {
        let mail = deliver(ctx, &mut rec, defaults::text("cm.msg_stop_request"))?;
        rec.state = defaults::text("cm.state_stopping").to_string();
        save(ctx, &rec)?;
        return Ok(json!({"id": id, "state": rec.state, "terminal_closed": false, "stop_request_seq": mail["seq"], "mail": mail,
                         "detail": defaults::render("cm.msg_needs_owner", &[("id", &id)])}));
    }
    let handle = rec.handle.as_deref().ok_or_else(|| refuse("cm.msg_no_terminal", &[("id", &id)]))?;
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
            return Ok(json!({"id": id, "state": rec.state, "terminal_closed": true, "still_running": left, "detail": defaults::text("cm.msg_unconfirmed")}));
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
    crate::obs::actproc::finish(p, "agent", "stop", id, false, Ctx::current().and_then(|ctx| stop(&ctx, id)))
}
