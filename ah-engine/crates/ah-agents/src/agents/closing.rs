//! The close of a finished workspace, on a host whose close removes the checkout (its `workspace.archive` op has a `retire` policy): what is
//! still at work in a checkout ([`at_work`]), and the order to the Primary to close a finished one ([`run_cmd`], the job `workspace_orders`).
//! The order is the DevSwarm "done but open" nag (`dsact::nag`: one decision script, one cadence, one hourly cap, advice and then an order)
//! over this host's facts, one state folder per project. A workspace is ordered closed only when every check the close itself makes passes
//! now, so the ordered command works.
use super::sinks::{OwnerNotices, Reminder, SessionQueue, Sink, WakeFeed, wake_armed};
use super::{Env, State, kind_name, load_state, signals};
use crate::defaults;
use crate::dsact::exec::Act;
use crate::dsact::live::LiveState;
use crate::dsact::nag::Notifier;
use crate::harness::detect::{self, EnvMap};
use crate::harness::runner::System;
use crate::harness::safety::{Caller, Table};
use crate::harness::schema::Retire;
use crate::harness::tele::FileSink;
use crate::harness::{Harness, load, op, parse, retire};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// A silent running process still owns its checkout. An unreadable tracker cannot establish inactivity.
pub fn at_work(path: &str) -> Result<Option<String>, &'static str> {
    let unknown = || "harness.retire_what_tracker";
    let env = Env::current().ok_or_else(unknown)?;
    let file = env.dir().join(super::pth("state"));
    let meta = std::fs::metadata(&file).map_err(|_| unknown())?;
    if !meta.is_file() || meta.len() > super::lim("state_max_bytes") {
        return Err(unknown());
    }
    let state = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(unknown)?;
    Ok(working_in(&state, path))
}

fn working_in(st: &State, path: &str) -> Option<String> {
    st.agents
        .values()
        .find(|a| !a.cwd.is_empty() && Path::new(&a.cwd).starts_with(path) && (signals::running(a) || codex_unfinished(a)))
        .map(|a| format!("{} {}", a.kind, if a.name.is_empty() { &a.id } else { &a.name }))
}

/// A Codex run that left no terminal record and whose process is not proven gone: a long silent build looks the same as a dead run, so for
/// the close decision (never for general liveness) it counts as still at work. Proof of an end: a terminal record, the host calling it
/// gone, or a known process that no longer exists.
fn codex_unfinished(a: &crate::agents::Agent) -> bool {
    a.kind == kind_name("codex") && !a.codex_terminal && !a.gone && !a.dead && !(a.pid != 0 && !crate::health::pid_alive(a.pid))
}

/// The hosts of this machine whose close removes a checkout, and how.
fn hosts(env: &EnvMap) -> Vec<(Harness, Retire)> {
    let reg = load::current_readonly();
    let op_name = defaults::text("workspace.orders_op");
    reg.harnesses
        .iter()
        .filter(|h| h.file.harness.active && detect::resolve_known_bin(&h.file.harness.bin, env).is_some())
        .filter_map(|h| Some((h.clone(), h.file.ops.get(op_name)?.retire.clone()?)))
        .collect()
}

/// Whether the job has anything to look at.
pub fn has_work() -> bool {
    !hosts(&ah_core::envsnap::process_vars().collect()).is_empty()
}

/// One project on one host: its main checkout and its other workspaces (raw host rows).
struct Project<'a> {
    h: &'a Harness,
    policy: &'a Retire,
    env: &'a EnvMap,
    main: String,
    rows: BTreeMap<String, Value>,
    now_ms: i64,
}

fn text(row: &Value, field: &str) -> Option<String> {
    parse::first(row, field).and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
}

impl LiveState for Project<'_> {
    fn present(&self) -> bool {
        true
    }
    fn now_ms(&self) -> i64 {
        self.now_ms
    }
    fn candidates(&self) -> Vec<String> {
        self.rows.keys().cloned().collect()
    }
    fn stale(&self) -> Vec<String> {
        Vec::new()
    }
    fn facts(&self, _kind: &str, id: &str) -> Option<Value> {
        let row = self.rows.get(id)?;
        let path = text(row, &self.policy.path_field)?;
        let runner = System::configured();
        let (head, via) = retire::finished(self.env, &runner, &path)?;
        let refused = retire::closable(self.h, defaults::text("workspace.orders_op"), id, &self.main, self.env, &runner).err();
        Some(json!({
            "id": id, "label": text(row, &self.policy.title_field), "lifecycle": "active", "isPrimary": false, "head": head,
            "merged": {"merged": true, "via": via}, "clean": refused.is_none(),
            "cleanReason": refused.map(|_| defaults::text("workspace.orders_unclosable")),
            "unread": {"toChild": 0, "fromChild": 0}, "idle": {"ts": parse::first(row, &self.policy.activity_field)?.as_i64()?}, "removesCheckout": true,
        }))
    }
    fn archived(&self, _id: &str) -> Option<bool> {
        None
    }
    fn prune_rows(&self, _days: u64) -> Vec<Value> {
        Vec::new()
    }
}

/// Puts the order in front of the project's Primary: the running main session in the main checkout that was active last.
struct ToPrimary<'a> {
    env: &'a Env,
    main: &'a str,
}

impl Notifier for ToPrimary<'_> {
    fn notify(&self, order: &str) -> Result<(), String> {
        self.send(order, defaults::text("workspace.orders_signal"))
    }
}

impl ToPrimary<'_> {
    fn send(&self, order: &str, signal: &str) -> Result<(), String> {
        let st = load_state(self.env);
        let primary = st
            .agents
            .values()
            .filter(|a| a.kind == kind_name("main") && a.cwd == self.main && super::sources::proc_live(a) && !a.dead)
            .max_by_key(|a| a.last_output_ms)
            .ok_or_else(|| defaults::text("workspace.orders_no_primary").to_string())?;
        let r = Reminder {
            id: format!("{signal}-{}", self.env.now_ms),
            ts: self.env.now_ms,
            signal: signal.into(),
            agent: primary.id.clone(),
            text: order.to_string(),
        };
        SessionQueue.deliver(self.env, &primary.id, &r)?;
        if wake_armed(self.env, &primary.id) { WakeFeed.deliver(self.env, &primary.id, &r) } else { Ok(()) }
    }
}

/// Use the project's main checkout and the same Primary queue and wake feed as a close order.
/// A stuck Primary also needs an owner notice, even when another main session is available.
pub fn notify_stalled(cwd: &str, message: &str, workspace: bool) -> bool {
    let Some(env) = Env::current() else { return false };
    let signal = defaults::text("auto_rotate.codex_stall_signal");
    let vars = ah_core::envsnap::process_vars().collect();
    if let Some(common) = retire::project_of(&vars, &System::configured(), cwd)
        && let Some(main) = Path::new(&common).parent().and_then(Path::to_str).filter(|p| Path::new(p).is_absolute())
        && (ToPrimary { env: &env, main }).send(message, signal).is_ok()
        && workspace
    {
        return true;
    }
    let notice = Reminder { id: format!("{signal}-{}", env.now_ms), ts: env.now_ms, signal: signal.into(), agent: String::new(), text: message.into() };
    OwnerNotices.deliver(&env, "", &notice).is_ok()
}

/// One pass over every project of `h`.
fn orders(env: &Env, vars: &EnvMap, h: &Harness, policy: &Retire) -> Vec<Value> {
    let req = op::Request {
        op: &policy.list_op,
        args: BTreeMap::new(),
        passthrough: Vec::new(),
        caller: Caller::Lookup,
        env: vars,
        cwd: None,
        own_bin: false,
        known_bin_only: true,
    };
    let runner = System::configured();
    let out = op::run(h, &Table::current(), &req, &runner, &FileSink);
    if !out.ok || out.truncated || out.capped {
        return vec![json!({"harness": h.name, "error": out.detail})];
    }
    let doc: Value = serde_json::from_str(&out.raw).unwrap_or(Value::Null); // keep: op::run parsed it already
    let mut projects: BTreeMap<String, (Option<String>, BTreeMap<String, Value>)> = BTreeMap::new();
    for row in parse::at(&doc, &policy.list_rows) {
        let (Some(id), Some(path)) = (text(&row, &policy.id_field), text(&row, &policy.path_field)) else { continue };
        let Some(project) = retire::project_of(vars, &runner, &path) else { continue };
        let entry = projects.entry(project).or_default();
        match parse::first(&row, &policy.main_field).and_then(|v| v.as_bool()) {
            Some(true) => entry.0 = Some(path),
            Some(false) => drop(entry.1.insert(id, row)),
            None => {}
        }
    }
    let Some(state) = crate::bootstrap::state_dir() else { return Vec::new() };
    let mut done = Vec::new();
    for (project, (main, rows)) in projects {
        let Some(main) = main else { continue };
        let key: String = load::sha256_hex(project.as_bytes()).chars().take(defaults::num("workspace.orders_state_key_chars") as usize).collect();
        let dir = state.join(h.file.harness.state_subdir.as_deref().unwrap_or(&h.name)).join(key);
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let live = Project { h, policy, env: vars, main: main.clone(), rows, now_ms: env.now_ms as i64 };
        let act = Act::new(&env.home, &dir, crate::reqenv::RequestEnv::capture(), &live, &runner);
        let mut r = act.nag_tick(&ToPrimary { env, main: &main });
        r["workspaces"] = json!(live.rows.len());
        done.push(r);
    }
    done
}

/// `ah-engine workspace orders [--json]`.
pub fn run_cmd(json_out: bool) -> i32 {
    let Some(env) = Env::current() else { return 1 };
    reconcile_workers(&env.home);
    let vars: EnvMap = ah_core::envsnap::process_vars().collect();
    let done: Vec<Value> = hosts(&vars).iter().flat_map(|(h, policy)| orders(&env, &vars, h, policy)).collect();
    if json_out {
        println!("{}", json!({"ok": true, "projects": done}));
    } else {
        done.iter().for_each(|r| println!("{r}"));
    }
    0
}

/// A confirmed retirement of this exact instance closes its retained worker record.
pub(crate) fn reconcile_workers(home: &Path) {
    let removed = retire::removed_instances(home);
    for old in crate::meshw::cm::read_all(home) {
        let Some(_lock) = crate::meshw::cm::lock(home, &old.id) else { continue };
        let Some(mut rec) = crate::meshw::cm::read(home, &old.id) else { continue };
        if rec.state != defaults::text("cm.state_closed")
            && matches!(Path::new(&rec.cwd).try_exists(), Ok(false))
            && removed.iter().any(|(identity, path, at)| load::sha256_hex(identity.as_bytes()) == rec.id && path == &rec.cwd && *at >= rec.created)
        {
            rec.state = defaults::text("cm.state_closed").to_string();
            crate::discard::harmless(crate::meshw::cm::update(home, &rec)); // keep: a failed reconciliation retains capacity and refuses delivery
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn silent_running_agent_protects_checkout_until_finished() {
        crate::defaults::init().unwrap();
        let mut st = State::default();
        let agent = crate::agents::Agent {
            cwd: "/work/sub".into(),
            kind: "subagent".into(),
            id: "task".into(),
            running: true,
            last_output_ms: 1,
            ..Default::default()
        };
        st.agents.insert(agent.id.clone(), agent);
        assert_eq!(working_in(&st, "/work").as_deref(), Some("subagent task"));
        st.agents.values_mut().next().unwrap().finished = true;
        assert_eq!(working_in(&st, "/work"), None);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn silent_codex_run_without_terminal_record_keeps_checkout() {
        crate::defaults::init().unwrap();
        let run = |edit: &dyn Fn(&mut crate::agents::Agent)| {
            let mut st = State::default();
            // quiet past codex_running_ms and codex_done_after_ms: general liveness already calls it finished
            let mut a = crate::agents::Agent {
                cwd: "/work/sub".into(),
                kind: "codex".into(),
                id: "run".into(),
                finished: true,
                running: false,
                last_output_ms: 1,
                ..Default::default()
            };
            edit(&mut a);
            st.agents.insert(a.id.clone(), a);
            working_in(&st, "/work")
        };
        assert_eq!(run(&|_| {}).as_deref(), Some("codex run"), "no terminal record, process unknown: still at work");
        assert_eq!(run(&|a| a.pid = std::process::id()).as_deref(), Some("codex run"), "its process is alive");
        assert_eq!(run(&|a| a.codex_terminal = true), None, "a terminal record ends it");
        assert_eq!(run(&|a| a.gone = true), None, "the host calls it gone");
        assert_eq!(run(&|a| a.pid = u32::MAX - 1), None, "a known process that no longer exists");
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn codex_orca_turn_end_releases_checkout_and_allows_mail_wake() {
        crate::defaults::init().unwrap();
        let dir = crate::tmpsweep::scratch("ah-orca-wake-", "codex");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout.jsonl");
        let env = Env::current().unwrap();
        let mut st = State::default();
        let a = crate::agents::Agent { id: "lead".into(), path: path.display().to_string(), kind: "codex".into(), ..Default::default() };
        st.agents.insert(a.id.clone(), a);
        for (n, event) in ["task_started", "task_complete", "task_started"].iter().enumerate() {
            let meta = serde_json::json!({"type":"session_meta","payload":{"id":"lead","cwd":"/work","originator":"orca_desktop","source":"vscode"}});
            let turn = serde_json::json!({"type":"event_msg","payload":{"type":event}});
            std::fs::write(&path, format!("{meta}\n{turn}\n")).unwrap();
            let a = st.agents.get_mut("lead").unwrap();
            crate::agents::live::codex_state(&env, a, env.now_ms + n as u64);
            assert!(a.codex_orca && !a.finished);
            assert_eq!(signals::running(a), n != 1);
            assert_eq!(working_in(&st, "/work").is_some(), n != 1);
        }
    }
}
