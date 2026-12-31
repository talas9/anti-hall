//! The idle recheck of auto-rotate (GH #1442): one missed Stop check must not leave an idle chat past its limit stuck.
//!
//! Every Stop that finds a chat at or past its point writes the chat's recheck record (`auto_rotate.recheck_prefix`: chat id, session id,
//! working directory, transcript, time of the order, why it did or did not ask). This module, called by the `auto_rotate` job, looks at
//! each record every `auto_rotate.recheck_interval_ms`. It decides only what concerns the chat: has the record ended (the chat was cleared
//! for the order, the session ran a turn, the chat row changed, the clear was given up, the record is too old), is a request or a send
//! already under way, is the chat idle and quiet. For a chat that passes, the plugin script (`handovers recheck`, the same finder,
//! freshness and agent hold as the Stop check) finds the session's own handover and, when it is current, writes the normal request;
//! the existing path of the job does the rest. A record is never edited here: the job's notes (looked at, ended and why) are in
//! one file per chat (`auto_rotate.recheck_note_prefix`). Nothing is deleted.
use super::*;

/// `(chat id, record path)` of every recheck record.
fn record_files(dir: &Path) -> Vec<(String, PathBuf)> {
    files_with(dir, "auto_rotate.recheck_prefix")
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(defaults::text("auto_rotate.recheck_state_file"))
}

/// The word of an end reason (`auto_rotate.recheck_ends`).
fn why(key: &str) -> String {
    defaults::raw("auto_rotate.recheck_ends").str_field(key).to_string()
}

fn num_of(m: &Map<String, Value>, key: &str) -> Option<f64> {
    m.get(key).and_then(Value::as_f64).filter(|v| v.is_finite())
}

/// What the job's notes say of one chat: `(last looked at, write time of the record that ended)`.
fn noted(dir: &Path, state: &Map<String, Value>, id: &str) -> (Option<f64>, Option<f64>) {
    let note = read_object(&dir.join(file_name("auto_rotate.recheck_note_prefix", id)));
    let n = note.as_ref().or_else(|| state.get(id).and_then(Value::as_object));
    (n.and_then(|n| num_of(n, "checkedAt")), n.and_then(|n| num_of(n, "endedFor")))
}

fn note(dir: &Path, id: &str, checked: u64, ended: Option<(f64, String)>) {
    let mut n = Map::new();
    n.insert("checkedAt".into(), json!(checked));
    if let Some((written, reason)) = ended {
        n.insert("endedFor".into(), json!(written));
        n.insert("endedWhy".into(), json!(reason));
    }
    let path = dir.join(file_name("auto_rotate.recheck_note_prefix", id));
    crate::discard::harmless(write_file(&path, &Value::Object(n).to_string())); // keep: unwritten notes only repeat a look
}

/// `(written, ordered)`: the two times a usable record holds.
fn times(path: &Path) -> Option<(f64, f64)> {
    let r = read_object(path)?;
    Some((num_of(&r, "writtenAt")?, num_of(&r, "orderedAt")?))
}

/// Whether some record is still to be looked at (the scheduler starts the job only then): not ended, past its interval, not aged out.
pub(super) fn due(dir: &Path, now_ms: u64) -> bool {
    let state = read_object(&state_path(dir)).unwrap_or_default();
    record_files(dir).into_iter().any(|(id, path)| {
        // a record needs both times (the pass below skips one that lacks either) and ends once aged: neither is ever due
        let Some((written, _)) = times(&path) else { return false };
        if (now_ms as f64) - written > defaults::num("auto_rotate.recheck_max_age_ms") as f64 {
            return false;
        }
        let (checked, ended) = noted(dir, &state, &id);
        ended != Some(written) && checked.is_none_or(|c| (now_ms as f64) - c >= defaults::num("auto_rotate.recheck_interval_ms") as f64)
    })
}

/// Whether the chat's rotation marker shows a clear for this order (so the record has nothing left to do), or a give-up for it.
fn marker_end(dir: &Path, id: &str, ordered: f64) -> Option<String> {
    let m = read_marker(dir, id)?;
    let slack = defaults::num("auto_rotate.cancel_slack_ms") as f64;
    let this_order = num_of(&m, "writtenAt").is_some_and(|w| w + slack >= ordered);
    let cleared = defaults::list("auto_rotate.ended_marks").iter().any(|k| *k != "unverifiedAt" && m.contains_key(*k));
    if this_order && cleared {
        Some(why("cleared"))
    } else if num_of(&m, "gaveUpAt").is_some_and(|g| g >= ordered) {
        Some(why("given_up"))
    } else {
        None
    }
}

/// Whether a send for this chat is still under way (a written marker that nothing ended), or a request still waits for the job.
fn under_way(dir: &Path, id: &str, handled: &Map<String, Value>, now_ms: u64) -> bool {
    let sent_open = read_object(&dir.join(file_name("auto_rotate.marker_prefix", id))).is_some_and(|m| {
        let st = m.get("status").and_then(Value::as_str);
        (st == Some(status("pending").as_str()) || st == Some(status("sent").as_str()))
            && defaults::list("auto_rotate.ended_marks").iter().all(|k| !m.contains_key(*k))
            && num_of(&m, "writtenAt").is_some_and(|w| (now_ms as f64) - w < defaults::num("auto_rotate.marker_max_age_ms") as f64)
    });
    let waiting = read_object(&dir.join(file_name("auto_rotate.request_prefix", id))).is_some_and(|r| {
        num_of(&r, "requestedAt").is_some_and(|at| !r.contains_key("cancelledAt") && handled.get(id).and_then(Value::as_f64).is_none_or(|h| h < at))
    });
    sent_open || waiting
}

/// The plugin script's answer for one chat: it wrote the request (and names the handover), asks to be tried again at the next interval,
/// or says the record cannot be used.
enum Answer {
    Asked(String),
    Wait,
    End,
}

fn ask_script(id: &str, cwd: &str) -> Answer {
    // the marker field says the scheduler job calls it: the command line builds its own payload and never holds it
    let payload =
        json!({"cwd": cwd, "args": [defaults::text("auto_rotate.recheck_verb"), id], "json": true, defaults::text("auto_rotate.recheck_caller_field"): true});
    let event = defaults::text("handovers.cli_event");
    let got = crate::script::run_forced(defaults::text("handovers.guard_name"), &payload, &Value::Null, event, &crate::reqenv::RequestEnv::capture());
    let Some(Some(crate::checks::Verdict::Exact(x))) = got else { return Answer::Wait };
    let Ok(v) = serde_json::from_str::<Value>(x.out.trim()) else { return Answer::Wait };
    let words = defaults::raw("auto_rotate.recheck_answers");
    let word = v.get("decision").and_then(Value::as_str).unwrap_or_default();
    if word == words.str_field("asked") {
        Answer::Asked(v.get("handover").and_then(Value::as_str).unwrap_or_default().to_string())
    } else if word == words.str_field("end") {
        Answer::End
    } else {
        Answer::Wait
    }
}

/// Look at every due recheck record once; the ledger line `rechecked` for each request the script wrote.
pub(super) fn recheck(dir: &Path, now_ms: u64, base_env: &HashMap<String, String>, handled: &Map<String, Value>, done_on: bool) -> Vec<Done> {
    let mut out = vec![];
    // the owner ends the context themselves: nothing is asked for, whatever a record says
    if method().is_none_or(|m| m.str_field("via").is_empty()) {
        return out;
    }
    let state_file = state_path(dir);
    let mut state = read_object(&state_file).unwrap_or_default();
    let (interval, slack) = (defaults::num("auto_rotate.recheck_interval_ms") as f64, defaults::num("auto_rotate.cancel_slack_ms") as f64);
    let mut rows: Option<Option<(Vec<Value>, bool)>> = None; // the live list (and whether the host cut it short), asked for once and only when a record gets that far
    for (id, path) in record_files(dir) {
        let Some(rec) = read_object(&path) else { continue };
        let (Some(written), Some(ordered)) = (num_of(&rec, "writtenAt"), num_of(&rec, "orderedAt")) else { continue };
        let (checked, ended) = noted(dir, &state, &id);
        if ended == Some(written) || checked.is_some_and(|c| (now_ms as f64) - c < interval) {
            continue;
        }
        let transcript = rec.get("transcript").and_then(Value::as_str).unwrap_or_default();
        let codex = rec.get("codex") == Some(&Value::Bool(true));
        let end = if (now_ms as f64) - written > defaults::num("auto_rotate.recheck_max_age_ms") as f64 {
            Some(why("aged"))
        } else if ran_since(transcript, codex, written + slack) == Some(true) {
            Some(why("turn"))
        } else {
            marker_end(dir, &id, ordered)
        };
        if let Some(reason) = end {
            note(dir, &id, now_ms, Some((written, reason)));
            continue;
        }
        note(dir, &id, now_ms, None); // looked at: the next look is one interval away, whatever follows
        if under_way(dir, &id, handled, now_ms) {
            continue;
        }
        let list = rows.get_or_insert_with(|| {
            let l = op_full(defaults::text("auto_rotate.op_list"), &[], &op_env(&id, base_env), None, Caller::Agent);
            l.call.ok.then_some((l.rows, l.truncated))
        });
        let Some((list, cut)) = list.as_ref() else { continue };
        let Some(row) = list.iter().find(|r| r.get("session_id").and_then(Value::as_str) == Some(id.as_str())) else {
            if *cut {
                continue; // a list the host cut short proves no absence: the next interval looks again
            }
            note(dir, &id, now_ms, Some((written, why("gone"))));
            continue;
        };
        if row.get("kind").and_then(Value::as_str) != Some(defaults::text("auto_rotate.chat_kind")) {
            note(dir, &id, now_ms, Some((written, why("gone"))));
            continue;
        }
        let updated = method().filter(|way| row_proves_a_turn(way, codex)).and_then(|_| row.get("updated_at").and_then(time_ms));
        if updated.is_some_and(|u| u > written + slack) {
            note(dir, &id, now_ms, Some((written, why("moved"))));
            continue;
        }
        let idle = defaults::list("auto_rotate.idle_states").contains(&row.get("state").and_then(Value::as_str).unwrap_or_default());
        let quiet_for = defaults::num("auto_rotate.recheck_idle_ms") as f64;
        // no turn since the record was written (checked above): for Claude that write is the last change, whatever the transcript grew by
        let spoke = if codex { mtime_ms(transcript) } else { mtime_ms(transcript).map(|m| m.min(written)) };
        let last_change = [spoke, updated, done_on.then(|| done_handover_mtime(dir, &rec)).flatten()].into_iter().flatten().fold(0.0_f64, f64::max);
        if !idle || (now_ms as f64) - last_change < quiet_for {
            continue; // busy or not yet quiet: the next interval looks again
        }
        let cwd = rec.get("cwd").and_then(Value::as_str).unwrap_or_default();
        match ask_script(&id, cwd) {
            Answer::Asked(handover) => {
                let d = Done { id: id.clone(), outcome: outcome("rechecked"), detail: handover };
                record(dir, &d, written, now_ms);
                out.push(d);
            }
            Answer::End => note(dir, &id, now_ms, Some((written, why("invalid")))),
            Answer::Wait => {}
        }
    }
    // Only older installations have shared notes. Never add new entries to that bounded fallback.
    if !state_file.exists() {
        return out;
    }
    let live: std::collections::HashSet<String> = record_files(dir)
        .into_iter()
        .filter(|(_, path)| times(path).is_some_and(|(w, _)| (now_ms as f64) - w <= defaults::num("auto_rotate.recheck_max_age_ms") as f64))
        .map(|(id, _)| id)
        .collect();
    state.retain(|id, _| live.contains(id));
    crate::discard::harmless(write_file(&state_file, &Value::Object(state).to_string())); // keep: unwritten notes only repeat a look
    out
}

/// The modification time of the handover the session's done record names (the one place the job can read without the script).
fn done_handover_mtime(dir: &Path, rec: &Map<String, Value>) -> Option<f64> {
    let sid = rec.get("sessionId").and_then(Value::as_str)?;
    let name = format!("{}{sid}{}", defaults::text("auto_rotate.done_prefix"), defaults::text("auto_rotate.file_ext"));
    let done = read_object(&dir.join(name))?;
    mtime_ms(done.get("handover").and_then(Value::as_str)?)
}
