//! An outstanding wait in the lead's own rollout. The ordinary lead_wait signal needs an ended turn and finished Claude teammates.
use super::{Agent, Env};
use crate::defaults::{self, V};
use crate::harness::safety::Caller;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Wait {
    since: u64,
    call: String,
    accepted: Option<bool>,
}

fn cfg() -> &'static V {
    defaults::raw("agent_tracker.codex_wait")
}

// Consume each completed line once. The history of a wait is not limited to a single tail.
pub(super) fn refresh(a: &mut Agent, size: u64) {
    use std::io::{Read, Seek, SeekFrom};
    if a.codex_wait_offset > size || !(a.codex_orca || a.codex_parented) || a.codex_terminal {
        a.codex_wait = None;
        a.codex_wait_offset = 0;
        if a.codex_terminal || !(a.codex_orca || a.codex_parented) {
            return;
        }
    }
    let first = a.codex_wait_offset == 0;
    let start = if first { size.saturating_sub(super::lim("first_read_bytes")) } else { a.codex_wait_offset };
    let Ok(mut file) = std::fs::File::open(&a.path) else { return };
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.take(size - start).read_to_end(&mut bytes).is_err() {
        return;
    }
    let Some(last) = bytes.iter().rposition(|b| *b == b'\n') else { return };
    a.codex_wait_offset = start + last as u64 + 1;
    observe(a, &String::from_utf8_lossy(&bytes[..=last]));
}

fn observe(a: &mut Agent, text: &str) {
    if !(a.codex_orca || a.codex_parented) || a.codex_terminal {
        a.codex_wait = None;
        return;
    }
    let c = defaults::raw("agent_nudge.codex_turn");
    let r = defaults::raw("agent_nudge.rollout");
    let names = cfg().get("calls").map(V::strings).unwrap_or_default();
    let keep = cfg().get("keep").map(V::strings).unwrap_or_default();
    let cx = defaults::raw("agent_tracker.codex");
    let mut wait = a.codex_wait.take();
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let Some(p) = row.get(c.str_field("payload")) else { continue };
        let kind = p.get(c.str_field("ptype")).and_then(Value::as_str).unwrap_or_default();
        if row.get(c.str_field("type_key")).and_then(Value::as_str) != Some(c.str_field("item")) {
            let item = p.get(r.str_field("item")).and_then(|i| i.get(c.str_field("type_key"))).and_then(Value::as_str);
            if cx.get("start_types").is_some_and(|s| s.strings().contains(&kind))
                || cx.get("terminal_types").is_some_and(|s| s.strings().contains(&kind))
                || (kind == r.str_field("completed") && (item == Some(r.str_field("change")) || item == Some(r.str_field("command"))))
            {
                wait = None;
            }
            continue;
        }
        let id = p.get(r.str_field("call_id")).and_then(Value::as_str).unwrap_or_default();
        let name = p.get(c.str_field("name")).and_then(Value::as_str).unwrap_or_default();
        if kind == c.str_field("call") && !id.is_empty() && names.contains(&name) {
            let Some(ts) = row
                .get(c.str_field("ts"))
                .and_then(Value::as_str)
                .and_then(|s| crate::checks::agent_scan::date_parse(s).ok())
                .filter(|t| t.is_finite() && *t > 0.0)
            else {
                continue;
            };
            let w = wait.get_or_insert_with(|| Wait { since: ts as u64, call: String::new(), accepted: None });
            w.call = id.into();
        } else if kind == r.str_field("output") && !id.is_empty() && wait.as_ref().is_some_and(|w| w.call == id) {
            let timeout = p
                .get(r.str_field("result"))
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .is_some_and(|v| v.get(r.str_field("timeout")).and_then(Value::as_bool) == Some(true));
            if !timeout {
                wait = None;
            }
        } else if (kind == c.str_field("call") || kind == r.str_field("custom")) && !keep.contains(&name) {
            wait = None;
        }
    }
    a.codex_wait = wait;
}

fn due(a: &Agent, now: u64) -> Option<&Wait> {
    let w = a.codex_wait.as_ref()?;
    let min = cfg().get("min_ms")?.as_integer()?;
    (min > 0
        && !w.call.is_empty()
        && (a.codex_orca || a.codex_parented)
        && !a.codex_terminal
        && !a.dead
        && !a.gone
        && !a.finished
        && now.saturating_sub(w.since) >= min as u64)
        .then_some(w)
}

fn order(a: &Agent, now: u64, w: &Wait) -> String {
    defaults::render(
        if a.codex_parented { "msg.codex_parent_wait" } else { "msg.codex_helper_wait" },
        &[("lead", &a.id), ("age", &super::sinks::age(now.saturating_sub(w.since)))],
    )
}

pub(super) fn flag(a: &Agent, now: u64) -> Option<Value> {
    let w = due(a, now)?;
    Some(json!({"signal":cfg().str_field("signal"), "since":w.since, "text":order(a,now,w), "mail_accepted":w.accepted, "evidence":w.call}))
}

/// Orca's session store, opened read only; None when there is none or it cannot be opened.
pub(super) fn store(env: &Env) -> Option<rusqlite::Connection> {
    let native = defaults::raw("auto_rotate.native");
    let dir = env
        .settings
        .env
        .get(native.str_field("dir_env"))
        .filter(|s| Path::new(s).is_absolute())
        .map(PathBuf::from)
        .or_else(|| defaults::list("auto_rotate.native_dirs").iter().map(|d| env.home.join(d)).find(|d| d.is_dir()))?;
    let db = rusqlite::Connection::open_with_flags(dir.join(native.str_field("db_file")), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(std::time::Duration::from_millis(defaults::num("auto_rotate.native_db_wait_ms"))).ok()?;
    Some(db)
}

fn chat(env: &Env, thread: &str) -> Option<String> {
    let db = store(env)?;
    let mut stmt = db.prepare(cfg().str_field("query")).ok()?;
    let mut rows = stmt.query([thread]).ok()?;
    let id: String = rows.next().ok()??.get(0).ok()?;
    (rows.next().ok()?.is_none() && regex::Regex::new(defaults::text("auto_rotate.id_re")).ok()?.is_match(&id)).then_some(id)
}

fn mail(env: &Env, to: &str, body: &str) -> bool {
    let keep = defaults::raw("auto_rotate.env_forward").get("keep").map(V::strings).unwrap_or_default();
    let mut vars: std::collections::HashMap<_, _> =
        env.settings.env.iter().filter(|(k, _)| keep.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    vars.insert(defaults::text("harness.active_env").into(), defaults::text("auto_rotate.harness").into());
    let args = [("to", to), ("subject", cfg().str_field("subject")), (defaults::text("harness.body_arg"), body)];
    crate::meshw::hivecontrol::op_full(cfg().str_field("op"), &args, &vars, None, Caller::Automatic(cfg().str_field("caller").into())).call.ok
}

pub(super) fn tick(env: &Env, a: &mut Agent) {
    if !env.act || a.codex_wait.is_none() || !env.switch("agent_tracker.remind_setting") {
        return;
    }
    deliver(env, a, mail, super::escalate::codex_parent);
}

fn deliver(env: &Env, a: &mut Agent, send: impl FnOnce(&Env, &str, &str) -> bool, parent: impl FnOnce(&Env, &Agent) -> Option<String>) {
    let Some(w) = due(a, env.now_ms).filter(|w| w.accepted.is_none()) else { return };
    let to = if a.codex_parented {
        let Some(parent) = parent(env, a).filter(|p| p != &a.id) else { return };
        parent
    } else {
        let Some(id) = chat(env, &a.id) else { return };
        format!("{}{id}", defaults::raw("agent_tracker.chat_wake").str_field("chat_prefix"))
    };
    let root = env.dir().join(cfg().str_field("receipt_dir"));
    let key = crate::harness::load::sha256_hex(format!("{}:{}", a.id, w.since).as_bytes());
    // Claim before sending. A crash or an uncertain delivery must not replay the same order.
    if std::fs::create_dir_all(&root).is_err() || std::fs::File::create_new(root.join(key)).is_err() {
        return;
    }
    let body = order(a, env.now_ms, w);
    let accepted = if a.codex_parented { super::nudge::helper_wait(env, a, &to, body) } else { send(env, &to, &body) };
    if let Some(w) = &mut a.codex_wait {
        w.accepted = Some(accepted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn consecutive_polls_keep_the_first_wait_and_delivery_across_sliding_tails() {
        defaults::init().unwrap();
        let mut env = Env::current().unwrap();
        let min = cfg().get("min_ms").unwrap().as_integer().unwrap() as u64;
        assert!(min < 1_044_000);
        for (origin, interval) in [("orca_desktop", 10_000_u64), ("Claude Code", 300_000)] {
            let root = crate::tmpsweep::scratch("ah-orca-wake-", "sliding");
            std::fs::create_dir_all(&root).unwrap();
            env.home.clone_from(&root);
            let path = root.join("lead.jsonl");
            env.now_ms = crate::health::now_ms();
            let mut a = Agent { id: "lead".into(), path: path.display().to_string(), ..Default::default() };
            let start = env.now_ms - 18_000_000;
            let row = |ts, payload: Value| {
                let kind = if payload["type"] == "task_started" { "event_msg" } else { "response_item" };
                json!({"type":kind,"timestamp":crate::checks::agent_scan::iso_utc(ts as f64),"payload":payload}).to_string() + "\n"
            };
            let meta = json!({"type":"session_meta","payload":{"id":"lead","source":"vscode","originator":origin}});
            std::fs::write(&path, format!("{meta}\n")).unwrap();
            let mut attempts = 0;
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            use std::io::Write;
            for n in 0..=18_000_000 / interval {
                let ts = start + n * interval;
                if n > 0 {
                    let reply = json!({"message":"","timed_out":true});
                    let output = json!({"type":"function_call_output","call_id":(n-1).to_string(),"output":reply.to_string()});
                    f.write_all(row(ts, output).as_bytes()).unwrap();
                }
                for name in ["list_agents", "send_message", "wait_agent"] {
                    let input = json!({"type":"function_call","name":name,"arguments":"{}","call_id":n.to_string()});
                    f.write_all(row(ts, input).as_bytes()).unwrap();
                }
                if n != 0 && n % 20 == 0 {
                    let filler = " ".repeat(super::super::lim("codex_tail_bytes") as usize);
                    f.write_all(row(ts, json!({"type":"message","content":filler})).as_bytes()).unwrap();
                }
                env.now_ms = ts;
                super::super::live::codex_state(&env, &mut a, ts);
                assert_eq!(a.codex_parented, origin == "Claude Code");
                assert_eq!(a.codex_wait.as_ref().unwrap().since, start);
                if origin == "Claude Code" {
                    deliver(
                        &env,
                        &mut a,
                        |_, _, _| panic!("worker used chat mail"),
                        |_, _| {
                            attempts += 1;
                            Some("parent".into())
                        },
                    );
                } else if let Some(w) = due(&a, ts).filter(|w| w.accepted.is_none()) {
                    assert!(order(&a, ts, w).contains("lead"));
                    a.codex_wait.as_mut().unwrap().accepted = Some(true);
                    attempts += 1;
                }
                if n == 30 {
                    a = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
                }
            }
            assert_eq!(attempts, 1);
            if a.codex_parented {
                let file = super::super::sinks::SessionQueue::file(&env, "parent");
                let body = std::fs::read_to_string(file).unwrap();
                assert_eq!(body.lines().count(), 1);
                assert!(body.contains("lead"));
            }
            observe(&mut a, &row(env.now_ms, json!({"type":"task_started"})));
            assert!(a.codex_wait.is_none());
            observe(&mut a, &row(env.now_ms, json!({"type":"function_call","name":"wait","call_id":"cell"})));
            assert!(a.codex_wait.is_none());
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn helper_wait_routes_once_to_the_adopted_lead_and_never_borrows_a_sender() {
        defaults::init().unwrap();
        let mut env = Env::current().unwrap();
        env.home = crate::tmpsweep::scratch("ah-orca-wake-", "lead-wait");
        std::fs::create_dir_all(&env.home).unwrap();
        let dir = env.home.display().to_string();
        let cli = env.home.join("orca");
        std::fs::write(
            &cli,
            r#"#!/bin/sh
[ -z "$ORCA_AGENT_SESSION_ID$ORCA_TERMINAL_HANDLE" ] || exit 2
printf '%s\n' "$*" >> "$HOME/mail"
cat >> "$HOME/mail"
echo '{"ok":true}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        env.settings.env.extend([
            ("HOME".into(), dir.clone()),
            ("ORCA_USER_DATA_PATH".into(), dir),
            ("ORCA_CLI_COMMAND".into(), cli.display().to_string()),
            ("ORCA_AGENT_SESSION_ID".into(), "primary".into()),
            ("ORCA_TERMINAL_HANDLE".into(), "parent".into()),
        ]);
        let db = rusqlite::Connection::open(env.home.join("agent-session-domain.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE agent_session_records (session_id TEXT, adopted_native_id TEXT);
        INSERT INTO agent_session_records VALUES ('lead-chat','lead-thread'),('other-chat','lead-thread');",
        )
        .unwrap();
        let mut a = Agent { id: "lead-thread".into(), kind: "codex".into(), codex_orca: true, ..Default::default() };
        let min = cfg().get("min_ms").unwrap().as_integer().unwrap() as u64;
        let start = env.now_ms - min;
        let item = |ts, p: Value| json!({"type":"response_item","timestamp":crate::checks::agent_scan::iso_utc(ts as f64),"payload":p}).to_string();
        let call = |ts, id| item(ts, json!({"type":"function_call","name":"wait_agent","call_id":id}));
        let result = |id, timeout| item(start + 1, json!({"type":"function_call_output","call_id":id,"output":json!({"timed_out":timeout}).to_string()}));
        let text = [call(start, "a"), result("a", true), call(start + 2, "b"), result("other", false)].join("\n");
        observe(&mut a, &text);
        assert!(flag(&a, env.now_ms - 1).is_none());
        assert!(flag(&a, env.now_ms).unwrap()["text"].as_str().unwrap().contains("lead-thread"));
        deliver(&env, &mut a, |_, _, _| panic!("ambiguous target"), |_, _| panic!("not a worker"));
        db.execute("UPDATE agent_session_records SET adopted_native_id='different' WHERE session_id='other-chat'", []).unwrap();
        let mut stale = a.clone();
        env.act = false;
        tick(&env, &mut a);
        assert!(!env.home.join("mail").exists());
        env.act = true;
        tick(&env, &mut a);
        assert_eq!(flag(&a, env.now_ms).unwrap()["mail_accepted"], true);
        observe(&mut a, &text);
        tick(&env, &mut a);
        tick(&env, &mut stale);
        let sent = std::fs::read_to_string(env.home.join("mail")).unwrap();
        assert_eq!(sent.matches("orchestration send --to orca_session_id:lead-chat").count(), 1, "{sent}");
        assert!(sent.contains("lead-thread") && !sent.contains("--from"));
        observe(&mut a, &format!("{text}\n{}", result("b", false)));
        assert!(flag(&a, env.now_ms).is_none());
        observe(&mut a, &format!("{text}\n{}", item(start + 3, json!({"type":"function_call","name":"exec_command","call_id":"work"}))));
        assert!(flag(&a, env.now_ms).is_none());
        a.codex_orca = false;
        observe(&mut a, &text);
        assert!(a.codex_wait.is_none());
    }
}
