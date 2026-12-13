//! An outstanding wait in the lead's own rollout. The ordinary lead_wait signal needs an ended turn and finished Claude teammates.
use super::{Agent, Env};
use crate::defaults::{self, V};
use crate::harness::safety::Caller;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wait {
    since: u64,
    call: String,
    accepted: Option<bool>,
}

fn cfg() -> &'static V {
    defaults::raw("agent_tracker.codex_wait")
}

// Keep the beginning across timed-out polls. A result for a different call cannot release the wait.
pub(super) fn observe(a: &mut Agent, text: &str) {
    if !a.codex_orca || a.codex_terminal || text.is_empty() {
        a.codex_wait = None;
        return;
    }
    let c = defaults::raw("agent_nudge.codex_turn");
    let names = cfg().get("calls").map(V::strings).unwrap_or_default();
    let mut wait: Option<Wait> = None;
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let p = &row[c.str_field("payload")];
        let kind = p[c.str_field("ptype")].as_str().unwrap_or_default();
        if row[c.str_field("type_key")] != c.str_field("item") {
            if defaults::raw("agent_tracker.codex").get("start_types").is_some_and(|s| s.strings().contains(&kind)) {
                wait = None;
            }
            continue;
        }
        let id = p["call_id"].as_str().unwrap_or_default();
        if kind == c.str_field("call") && !id.is_empty() && p[c.str_field("name")].as_str().is_some_and(|n| names.contains(&n)) {
            let Some(ts) = row[c.str_field("ts")].as_str().and_then(|s| crate::checks::agent_scan::date_parse(s).ok()).filter(|t| t.is_finite() && *t > 0.0)
            else {
                continue;
            };
            let w = wait.get_or_insert_with(|| Wait { since: ts as u64, call: String::new(), accepted: None });
            w.call = id.into();
        } else if kind == cfg().str_field("output") && wait.as_ref().is_some_and(|w| w.call == id) {
            let timeout = p["output"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).is_some_and(|v| v["timed_out"] == true);
            if timeout {
                if let Some(w) = &mut wait {
                    w.call.clear();
                }
            } else {
                wait = None;
            }
        } else if kind == c.str_field("call") || kind == cfg().str_field("patch") {
            wait = None;
        }
    }
    if let (Some(old), Some(new)) = (&a.codex_wait, &mut wait)
        && (new.since == old.since || new.call == old.call)
    {
        new.since = old.since;
        new.accepted = old.accepted;
    }
    a.codex_wait = wait;
}

fn due(a: &Agent, now: u64) -> Option<&Wait> {
    let w = a.codex_wait.as_ref()?;
    let min = cfg().get("min_ms")?.as_integer()?;
    (min > 0 && !w.call.is_empty() && a.codex_orca && !a.codex_terminal && !a.dead && !a.gone && !a.finished && now.saturating_sub(w.since) >= min as u64)
        .then_some(w)
}

fn order(a: &Agent, now: u64, w: &Wait) -> String {
    defaults::render("msg.codex_helper_wait", &[("lead", &a.id), ("age", &super::sinks::age(now.saturating_sub(w.since)))])
}

pub(super) fn flag(a: &Agent, now: u64) -> Option<Value> {
    let w = due(a, now)?;
    Some(json!({"signal":cfg().str_field("signal"), "since":w.since, "text":order(a,now,w), "mail_accepted":w.accepted, "evidence":w.call}))
}

fn chat(env: &Env, thread: &str) -> Option<String> {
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
    deliver(env, a, mail);
}

fn deliver(env: &Env, a: &mut Agent, send: impl FnOnce(&Env, &str, &str) -> bool) {
    let Some(w) = due(a, env.now_ms).filter(|w| w.accepted.is_none()) else { return };
    let Some(id) = chat(env, &a.id) else { return };
    let to = format!("{}{id}", defaults::raw("agent_tracker.chat_wake").str_field("chat_prefix"));
    let root = env.dir().join(cfg().str_field("receipt_dir"));
    let key = crate::harness::load::sha256_hex(format!("{}:{}", a.id, w.since).as_bytes());
    // Claim before sending. A crash or an uncertain delivery must not replay the same order.
    if std::fs::create_dir_all(&root).is_err() || std::fs::File::create_new(root.join(key)).is_err() {
        return;
    }
    let accepted = send(env, &to, &order(a, env.now_ms, w));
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
        deliver(&env, &mut a, |_, _, _| panic!("ambiguous target"));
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
