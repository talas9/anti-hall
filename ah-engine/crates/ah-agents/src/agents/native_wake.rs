//! The native wake of an idle DevSwarm workspace. A mailbox row, a reminder in the session queue or a wake row only reach a session
//! that takes another turn by itself; a workspace that finished its turn and waits for a human (no Monitor or cron armed, or one the host
//! does not deliver to a pane waiting on a prompt) read none of them for hours. The one verb DevSwarm offers that starts a turn in an
//! idle pane is `workspace reactivate-child`: it queues a durable pane-addressed prompt and nudges the runtime to pull it. It is not a
//! message verb (the mesh stays the only message channel), and the prompt it carries only tells the workspace to read its mesh inbox.
//!
//! [`wake`] is called after a mesh `send` to a workspace and by `agents send`. It acts only when the tracker already knows the workspace
//! and reads it as idle; it never kills or archives anything, and a workspace is woken at most once per `cooldown_ms`.
use super::{Env, load_state, signals, state_name};
use crate::defaults::{self, V};
use crate::harness::safety::Caller;
use crate::meshw::hivecontrol;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

fn num(k: &str) -> u64 {
    defaults::raw("agent_tracker.native_wake").get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}

fn stamp_file(env: &Env, id: &str) -> PathBuf {
    let cfg = defaults::raw("agent_tracker.native_wake");
    env.base().join(cfg.str_field("dir")).join(format!("{id}{}", super::pth("json_ext")))
}

fn last_wake(env: &Env, id: &str) -> u64 {
    std::fs::read_to_string(stamp_file(env, id)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["ts"].as_u64()).unwrap_or(0)
}

/// The text a failed call reports: the CLI's own stderr, else its stdout, else the spawn error.
fn why(f: &hivecontrol::Full) -> String {
    let e = f.stderr.trim();
    let e = if e.is_empty() { f.call.raw.trim() } else { e };
    let e = if e.is_empty() { f.call.error.as_str() } else { e };
    super::cap(e, num("text_cap"))
}

/// Resolve the mesh digest back to the host id. Only a registered mailbox also present in
/// that workspace's agent view may receive the prompt.
fn orca_wake(mesh_id: &str, mailbox: Option<&str>, prompt: &str, call: &impl Fn(&str, &[(&str, &str)]) -> hivecontrol::Full) -> Option<hivecontrol::Full> {
    let cfg = defaults::raw("agent_tracker.chat_wake");
    let target = |row: &Value| row["id"].as_str().is_some_and(|id| crate::harness::load::sha256_hex(id.as_bytes()) == mesh_id);
    let prefix = cfg.str_field("chat_prefix");
    let mailbox = mailbox.map(|m| m.strip_prefix(prefix).unwrap_or(m)).filter(|m| !m.is_empty());
    let matches = |agents: &[Value], field: &str| mailbox.filter(|m| agents.iter().any(|a| a[field].as_str() == Some(*m)));
    let view = call(cfg.str_field("view"), &[]);
    let row = view.rows.iter().find(|r| view.call.ok && target(r));
    let id = if let Some(row) = row {
        row["id"].as_str()?.to_owned()
    } else {
        let workspaces = call(cfg.str_field("workspaces"), &[]);
        workspaces.rows.iter().find(|r| workspaces.call.ok && target(r))?["id"].as_str()?.to_owned()
    };
    let selector = format!("{}{id}", cfg.str_field("workspace_prefix"));
    let chat = mailbox.and_then(|_| {
        row.and_then(|r| r["agents"].as_array()).and_then(|agents| matches(agents, cfg.str_field("ps_session"))).or_else(|| {
            let agents = call(cfg.str_field("agents"), &[("worktree", &selector)]);
            agents.call.ok.then(|| matches(&agents.rows, cfg.str_field("session"))).flatten()
        })
    });
    if let Some(chat) = chat {
        let sent = call(cfg.str_field("poke"), &[("id", &format!("{prefix}{chat}")), ("prompt", prompt)]);
        if sent.call.ok {
            // An accepted send is never repeated. Only agent wait's successful exit proves turn end.
            let receipt = sent.rows.first().and_then(|r| r[cfg.str_field("request")].as_str()).unwrap_or_default();
            return Some(call(cfg.str_field("wait"), &[("request_id", receipt)]));
        }
    }
    Some(call(defaults::text("agent_tracker.native_wake_op_wake"), &[("id", &selector)]))
}

/// Wake workspace `who` (its id or its session id) when the tracker reads it as idle. `env` and `cwd` are the caller's: DevSwarm
/// answers `reactivate-child` only for the parent of the workspace, and the CLI finds the caller from its environment. `None`: nothing to
/// do (not a workspace the tracker knows, still working, woken lately, or the switch is off). `Some`: what was attempted.
pub fn wake(home: &std::path::Path, who: &str, preview: &str, env: &HashMap<String, String>, cwd: Option<&str>) -> Option<Value> {
    // A Primary seat is the parent session itself, not a hivecontrol workspace: `workspace info` answers "Workspace not found for branch"
    // for its label every time, and a sender read that error as a failed delivery although the mail was stored and verified (#900). It
    // is not woken here (nothing to reactivate), so no `nativeWake` answer is made up for it.
    if crate::meshw::heartbeat::is_primary_label(who) {
        crate::metrics::bump("native_wake_skipped", &[("reason", defaults::text("agent_tracker.native_wake_skip_primary"))]);
        return None;
    }
    let mut tr = Env::current()?;
    tr.home = home.to_path_buf();
    if !tr.switch("agent_tracker.wake_setting") {
        return None;
    }
    let desc = crate::dswire::facts::descriptors(&tr.home).into_iter().find(|d| d.id == who || d.session == who)?;
    let st = load_state(&tr);
    let a = st.agents.get(&desc.session)?;
    let idle_ms = tr.now_ms.saturating_sub(a.last_output_ms);
    if a.dead || a.gone || a.finished || (signals::state_of(a) == state_name("running") && idle_ms < num("idle_ms")) {
        return None;
    }
    if tr.now_ms.saturating_sub(last_wake(&tr, &desc.id)) < num("cooldown_ms") {
        return None;
    }
    // wake only for a real pending delivery: unread mesh mail (wake rows are not counted) or a reminder still queued for the session
    // (an unreadable mail store is not "none": the wake goes ahead)
    let no_mail = crate::devswarm_rt::sources::Probe::unread(&crate::devswarm_rt::sources::FsProbe::new(home, tr.now_ms as i64), &desc.id) == Some(0);
    if no_mail && super::sinks::Sink::backlog(&super::sinks::SessionQueue, &tr, &desc.session) == 0 {
        return None;
    }
    // GH #845 phase 0: the subprocesses are timed as their own send stage (nothing is recorded outside a timed mesh send). Both
    // steps are uniform harness ops (T-119 #1106): the harness file of the caller's host gives the argv and the bound.
    let call = |op: &str, a: &[(&str, &str)]| crate::meshw::stages::time("hivecontrol", || hivecontrol::op_full(op, a, env, cwd, Caller::Agent));
    let prompt = defaults::render(
        "msg.native_wake_prompt",
        &[("prefix", &defaults::text("agent_tracker.wake_prefix")), ("id", &desc.id), ("text", &super::cap(preview, num("text_cap")))],
    );
    let (branch, done) = if hivecontrol::harness_for(env).is_some_and(|h| h.name == defaults::text("mesh_write.native_harness")) {
        let descriptor = crate::meshw::ident::read_descriptor(home, &desc.id);
        let handle = descriptor.as_ref().and_then(|d| d.get(defaults::text("mesh_write.field_mailbox_handle"))).and_then(|v| match v {
            crate::checks::guardkit::ojson::OVal::Str(s) => Some(s.as_str()),
            _ => None,
        });
        (None, orca_wake(&desc.id, handle, &prompt, &call)?)
    } else {
        let info = call(defaults::text("agent_tracker.native_wake_op_info"), &[("id", desc.id.as_str())]);
        // the uniform workspace record (plan §4): the harness file's `[record]` maps the host's own field names onto `branch`
        let field = defaults::text("agent_tracker.native_wake_branch_field");
        let branch = info.rows.first().and_then(|r| r.get(field)).and_then(Value::as_str).map(str::to_string).filter(|b| !b.is_empty());
        let Some(branch) = branch else {
            return Some(json!({"workspace": desc.id, "woken": false, "step": "info", "error": why(&info)}));
        };
        let done = call(defaults::text("agent_tracker.native_wake_op_wake"), &[("branch", branch.as_str()), ("prompt", prompt.as_str())]);
        (Some(branch), done)
    };
    let woken = done.call.ok;
    if woken {
        let stamp = json!({"ts": tr.now_ms}).to_string();
        let path = stamp_file(&tr, &desc.id);
        if let Some(d) = path.parent() {
            crate::discard::harmless(std::fs::create_dir_all(d)); // keep: the write below reports a missing directory
        }
        crate::discard::harmless(crate::atomic::write(path, stamp)); // keep: a missed stamp only allows an earlier second wake
    }
    let mut out = json!({"workspace": desc.id, "branch": branch, "woken": woken, "idle_ms": idle_ms});
    if woken {
        out["result"] = serde_json::from_str(&done.call.raw).unwrap_or(Value::Null);
    } else {
        out["error"] = json!(why(&done));
    }
    Some(out)
}

#[cfg(test)]
mod argv_tests {
    /// The two steps are uniform harness ops named by the plugin (T-119 #1106); their argv is the harness file's, not the engine's.
    #[test]
    fn the_wake_steps_are_harness_ops_named_by_the_plugin() {
        let table = crate::harness::safety::Table::current();
        for k in ["agent_tracker.native_wake_op_info", "agent_tracker.native_wake_op_wake"] {
            let op = crate::defaults::text(k);
            assert!(table.row(op).is_some(), "{k} = {op} has a row in the engine's safety table");
        }
    }

    #[test]
    fn orca_wake_uses_the_scoped_chat_and_keeps_the_fallbacks() {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        let prompt = "check the mesh inbox";
        let ps = "worktree ps --json";
        let list = "worktree list --json";
        let agents = "agent list --worktree id:repo::child --json";
        let send = "agent send orca_session_id:chat check the mesh inbox --now --json";
        let wait = "agent wait receipt --timeout 60 --json";
        let wake = "worktree activate --worktree id:repo::child --json";
        for (mode, expected, ok) in [
            ("native", vec![ps, send, wait], true),
            ("no-ps", vec![ps, list, agents, send, wait], true),
            ("missing-chat", vec![ps, agents, wake], true),
            ("send-failed", vec![ps, send, wake], true),
            ("wait-failed", vec![ps, send, wait], false),
            ("activate-failed", vec![ps, agents, wake], false),
        ] {
            let dir = crate::tmpsweep::scratch("ah-orca-wake-", mode);
            let bin = dir.join("orca");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                &bin,
                r#"#!/bin/sh
echo "$*" >> calls
case "$1 $2" in
  'worktree ps')
    [ "$MODE" != no-ps ] || exit 1
    chat=chat
    case "$MODE" in missing-chat|activate-failed) chat=other;; esac
    printf '{"ok":true,"result":{"worktrees":[{"worktreeId":"repo::child","agents":[{"orcaSessionId":"%s"}]}]}}' "$chat";;
  'worktree list') echo '{"ok":true,"result":{"worktrees":[{"id":"repo::child"}]}}';;
  'agent list')
    case "$MODE" in missing-chat|activate-failed) echo '{"ok":true,"result":{"agents":[]}}';;
      *) echo '{"ok":true,"result":{"agents":[{"orcaSessionId":"chat"}]}}';; esac;;
  'agent send')
    [ "$#" = 6 ] && [ "$4" = 'check the mesh inbox' ] && [ "$MODE" != send-failed ] || exit 1
    echo '{"ok":true,"result":{"status":"accepted","receipt":{"requestId":"receipt"}}}';;
  'agent wait') [ "$MODE" != wait-failed ] || exit 2; echo '{"ok":true,"result":{}}';;
  'worktree activate') [ "$MODE" != activate-failed ] || exit 1; echo '{"ok":true,"result":{}}';;
  *) exit 3;;
esac
"#,
            )
            .unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let env = HashMap::from([
                ("ORCA_TERMINAL_HANDLE".into(), "terminal".into()),
                ("ORCA_CLI_COMMAND".into(), bin.display().to_string()),
                ("MODE".into(), mode.into()),
            ]);
            let digest = crate::harness::load::sha256_hex(b"repo::child");
            let result = orca_wake(&digest, Some("chat"), prompt, &|op, args| hivecontrol::op_full(op, args, &env, dir.to_str(), Caller::Agent));
            assert_eq!(std::fs::read_to_string(dir.join("calls")).unwrap().lines().collect::<Vec<_>>(), expected, "{mode}");
            assert_eq!(result.unwrap().call.ok, ok, "{mode}");
        }
    }

    /// #900: a send to a Primary seat never asks hivecontrol for a workspace the seat does not have (its `workspace info` error read as a
    /// failed delivery), and the skip is counted; a child workspace label is not skipped by this rule.
    #[test]
    fn a_primary_seat_is_not_woken_natively_and_the_skip_is_counted() {
        let home = crate::testtmp::path(format!("ah-native-wake-primary-900-{}", std::process::id()));
        let env = std::collections::HashMap::new();
        crate::metrics::reset_this_thread(); // this thread's own bumps: the process-wide table is shared by parallel tests
        // a Primary seat gets no nativeWake answer
        assert!(super::wake(&home, "primary-0123abcd", "", &env, None).is_none());
        let why = crate::defaults::text("agent_tracker.native_wake_skip_primary");
        assert_eq!(crate::metrics::bumped_on_this_thread("native_wake_skipped", &[("reason", why)]), 1); // the skip is counted
        crate::metrics::reset_this_thread();
        assert!(super::wake(&home, "child-1", "", &env, None).is_none());
        assert_eq!(crate::metrics::bumped_on_this_thread("native_wake_skipped", &[("reason", why)]), 0); // a child label is not skipped by the Primary rule
    }
}
