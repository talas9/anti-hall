//! The Primary-seat verdict (`seatVerdict` of `companion/lib/primary-seat.js`) and the session listing it reads (#848): who holds the
//! seat of a Primary checkout, from the seat descriptor, the worktree's transcripts and its newest handover. It lives in the mesh
//! layer because the mesh verbs (`meshw/actverbs`, `meshw/dsbverbs`) and the script host (`script/host_seat`, `host_parentinbox`)
//! all need it; the host files re-export the items they used to define. Moved down from `script/host_seat.rs`,
//! `script/host_parentinbox.rs` and `script/host_childturn.rs` with their code unchanged.
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;
use crate::dssup::liveness;
use crate::meshw::common::Inv;
use crate::meshw::ident::{self, R};
use crate::meshw::idlock;
use serde_json::{Value, json};
use std::path::Path;

fn set(v: &mut Value, k: &str, x: Value) {
    if let Some(o) = v.as_object_mut() {
        o.insert(k.to_string(), x);
    }
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// A pattern of the shipped settings; one that does not compile (a broken override) matches nothing, and says so.
pub fn pattern(key: &'static str) -> Option<regex::Regex> {
    match regex::Regex::new(defaults::text(key)) {
        Ok(re) => Some(re),
        Err(e) => {
            crate::discard::note("parentinbox.pattern", &format!("{key}: {e}"));
            None
        }
    }
}

/// `String(v)` of a parsed value: an array joins its elements with commas (null as nothing), an object reads as the shipped object text.
pub fn js_text(v: &OVal) -> String {
    match v {
        OVal::Null => String::new(),
        OVal::Str(t) => t.clone(),
        OVal::Num(x) => crate::checks::jsport::num::to_js_string(*x),
        OVal::Bool(b) => b.to_string(),
        OVal::Arr(items) => items.iter().map(js_text).collect::<Vec<_>>().join(","),
        OVal::Obj(_) => defaults::text("devswarm_parent.js_object_text").to_string(),
    }
}

/// A session of the worktree: its id and the last time its transcript was written.
#[derive(Clone)]
pub struct Session {
    /// Session id.
    pub id: String,
    /// Last activity, epoch milliseconds.
    pub last_ms: f64,
}

/// `projectDirFor(worktree, home)`.
pub fn project_dir(home: &Path, worktree: &str) -> std::path::PathBuf {
    let from = defaults::text("devswarm_sup.lv_encode_chars");
    let enc: String =
        worktree.chars().map(|c| if from.contains(c) { defaults::text("devswarm_sup.lv_encode_to").to_string() } else { c.to_string() }).collect();
    home.join(defaults::text("mesh_write.claude_dir")).join(defaults::text("devswarm_sup.lv_projects_dir")).join(enc)
}

/// The `cwd` a transcript starts with: the first `"cwd"` of its head, read as a JSON string (`transcriptInfo`).
pub fn head_cwd(file: &Path) -> R<Option<String>> {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(file) else { return Ok(None) };
    let mut buf = vec![0u8; defaults::num("devswarm_parent.drift_head_bytes") as usize];
    let mut n = 0;
    loop {
        match f.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => {
                n += k;
                if n == buf.len() {
                    break;
                }
            }
        }
    }
    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
    let Some(re) = pattern("devswarm_parent.drift_cwd_re") else { return Ok(None) };
    let Some(m) = re.captures(&head) else { return Ok(None) };
    let quoted = format!("\"{}\"", &m[1]);
    match serde_json::from_str::<String>(&quoted) {
        Ok(c) => Ok(Some(c)),
        // JSON.parse reads a lone-surrogate escape that serde rejects; the lone surrogate matches no character of a real path, so U+FFFD stands for it
        Err(_) => Ok(without_lone_surrogates(&quoted).and_then(|q| serde_json::from_str::<String>(&q).ok())),
    }
}

/// `sessionsForWorktree(worktree, { home })`, newest activity first.
pub fn sessions_for(home: &Path, worktree: &str) -> R<Vec<Session>> {
    // the listing (a directory read, a stat of every transcript and the head of the newest ones) is reused for
    // `devswarm_parent.drift_cache_ms`: a notice about a newer session is no worse for being a few seconds old, and the walk ran on every
    // prompt of a parent session
    type Cache = std::collections::HashMap<(std::path::PathBuf, String), (std::time::Instant, Vec<Session>)>;
    static CACHE: std::sync::Mutex<Option<Cache>> = std::sync::Mutex::new(None);
    let key = (project_dir(home, worktree), worktree.to_string());
    let ttl = std::time::Duration::from_millis(defaults::num("devswarm_parent.drift_cache_ms"));
    if let Some((at, v)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|c| c.get(&key))
        && at.elapsed() < ttl
    {
        return Ok(v.clone());
    }
    let fresh = sessions_uncached(home, worktree)?;
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(Default::default);
    if c.len() >= defaults::num("devswarm_parent.drift_cache_keys_max") as usize {
        c.clear();
    }
    c.insert(key, (std::time::Instant::now(), fresh.clone()));
    Ok(fresh)
}

/// The first-line `cwd` of a transcript, read once per file (inode and length 0 excluded): the head of a transcript never changes.
fn head_cwd_cached(file: &Path) -> R<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    #[allow(clippy::type_complexity)] // (dev, inode) -> cwd cache
    static CWDS: std::sync::Mutex<Option<std::collections::HashMap<(u64, u64), Option<String>>>> = std::sync::Mutex::new(None);
    let id = std::fs::metadata(file).ok().filter(|m| m.len() > 0).map(|m| (m.dev(), m.ino()));
    if let Some(id) = id
        && let Some(hit) = CWDS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|c| c.get(&id))
    {
        return Ok(hit.clone());
    }
    let cwd = head_cwd(file)?;
    if let Some(id) = id {
        let mut g = CWDS.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.get_or_insert_with(Default::default);
        if c.len() >= defaults::num("devswarm_parent.drift_cache_keys_max") as usize * defaults::num("devswarm_parent.drift_cache_cwd_factor") as usize {
            c.clear();
        }
        c.insert(id, cwd.clone());
    }
    Ok(cwd)
}

fn sessions_uncached(home: &Path, worktree: &str) -> R<Vec<Session>> {
    let dir = project_dir(home, worktree);
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
    let mut names: Vec<String> = rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    let ext = defaults::text("devswarm_sup.lv_transcript_ext");
    let sid_re = pattern("devswarm_parent.drift_sid_re");
    let mut files: Vec<Session> = Vec::new();
    for n in names {
        let Some(id) = n.strip_suffix(ext) else { continue };
        if !sid_re.as_ref().is_some_and(|re| re.is_match(id)) {
            continue;
        }
        let Ok(md) = std::fs::metadata(dir.join(&n)) else { continue };
        files.push(Session { id: id.to_string(), last_ms: liveness::mtime_ms(&md) });
    }
    files.sort_by(|a, b| b.last_ms.partial_cmp(&a.last_ms).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Session> = Vec::new();
    for s in files.into_iter().take(defaults::num("devswarm_parent.drift_max_scan") as usize) {
        let Some(cwd) = head_cwd_cached(&dir.join(format!("{}{ext}", s.id)))? else { continue };
        let sep_prefix = format!("{worktree}{}", std::path::MAIN_SEPARATOR);
        if !(cwd == worktree || cwd.starts_with(&sep_prefix)) {
            continue;
        }
        out.push(s);
    }
    out.sort_by(|a, b| b.last_ms.partial_cmp(&a.last_ms).unwrap_or(std::cmp::Ordering::Equal));
    Ok(out)
}

/// The text with every lone surrogate `\uXXXX` escape replaced by U+FFFD, `None` when it held none. JavaScript's `JSON.parse` takes such
/// an escape, a Rust string cannot hold it.
pub fn without_lone_surrogates(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let hex4 =
        |i: usize| b.get(i..i + 4).filter(|h| h.iter().all(u8::is_ascii_hexdigit)).and_then(|h| u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
    let (mut out, mut i, mut hit) = (String::with_capacity(text.len()), 0, false);
    while i < b.len() {
        if b[i] != b'\\' {
            let n = text[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[i..i + n]);
            i += n;
            continue;
        }
        if b.get(i + 1) == Some(&b'u')
            && let Some(c) = hex4(i + 2)
        {
            let low_next = b.get(i + 6) == Some(&b'\\') && b.get(i + 7) == Some(&b'u') && hex4(i + 8).is_some_and(|d| (0xDC00..0xE000).contains(&d));
            if (0xD800..0xDC00).contains(&c) && low_next {
                out.push_str(&text[i..i + 12]);
                i += 12;
                continue;
            }
            if (0xD800..0xE000).contains(&c) {
                out.push_str("\\uFFFD");
                hit = true;
                i += 6;
                continue;
            }
            out.push_str(&text[i..i + 6]);
            i += 6;
            continue;
        }
        let n = text[i + 1..].chars().next().map_or(0, char::len_utf8);
        out.push_str(&text[i..i + 1 + n]);
        i += 1 + n;
    }
    hit.then_some(out)
}

/// The newest `HANDOVER*.md` under `<worktree>/<handovers dir>/<date>/<session>/`, across sessions: `{path, sessionId, mtimeMs}`.
fn newest_handover(worktree: &str) -> Option<Value> {
    let root = Path::new(worktree).join(defaults::text("codex_handover.handovers_dir"));
    let re = regex::Regex::new(defaults::text("devswarm_role.seat_handover_re")).ok()?;
    let dirs = |p: &Path| -> Vec<String> {
        crate::fsgate::read_dir(p)
            .map(|rd| rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).filter_map(|e| e.file_name().into_string().ok()).collect())
            .unwrap_or_default()
    };
    let mut best: Option<(String, String, f64)> = None;
    for date in dirs(&root) {
        for sid in dirs(&root.join(&date)) {
            let dir = root.join(&date).join(&sid);
            let Ok(rd) = crate::fsgate::read_dir(&dir) else { continue };
            for f in rd.flatten().filter_map(|e| e.file_name().into_string().ok()) {
                if !re.is_match(&f) {
                    continue;
                }
                let p = dir.join(&f);
                let Ok(md) = std::fs::metadata(&p) else { continue };
                let m = liveness::mtime_ms(&md);
                if md.is_file() && best.as_ref().is_none_or(|b| m > b.2) {
                    best = Some((p.to_string_lossy().into_owned(), sid.clone(), m));
                }
            }
        }
    }
    best.map(|(path, sid, m)| json!({"path": path, "sessionId": sid, "mtimeMs": m}))
}

/// `staleResume`: another session of the worktree was active after the current session's own last activity.
fn stale_resume(home: &Path, worktree: &str, cur: &str, handover: Option<&Value>) -> R<Value> {
    if cur.is_empty() {
        return Ok(Value::Null);
    }
    let list = sessions_for(home, worktree)?;
    // a pattern that does not compile (a broken override) matches no id
    let sid_re = regex::Regex::new(defaults::text("devswarm_parent.drift_sid_re")).ok();
    let mine = match list.iter().find(|s| s.id == cur) {
        Some(s) => Some(s.last_ms),
        None if sid_re.as_ref().is_some_and(|re| re.is_match(cur)) => {
            let file = project_dir(home, worktree).join(format!("{cur}{}", defaults::text("devswarm_sup.lv_transcript_ext")));
            std::fs::metadata(file).ok().map(|m| liveness::mtime_ms(&m)).filter(|m| m.is_finite())
        }
        None => None,
    };
    let Some(mine) = mine else { return Ok(Value::Null) };
    let mut best: Option<(String, f64)> = None;
    for x in &list {
        if x.id == cur || x.last_ms.partial_cmp(&mine) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        if best.as_ref().is_none_or(|b| x.last_ms > b.1) {
            best = Some((x.id.clone(), x.last_ms));
        }
    }
    if let Some(h) = handover {
        let hsid = field(h, "sessionId");
        if hsid != cur {
            let mut until = h.get("mtimeMs").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(w) = list.iter().find(|s| s.id == hsid)
                && w.last_ms > until
            {
                until = w.last_ms;
            }
            if until > mine && best.as_ref().is_none_or(|b| until > b.1) {
                best = Some((hsid.to_string(), until));
            }
        }
    }
    Ok(best.map_or(Value::Null, |(sid, until)| json!({"sessionId": sid, "activeUntilMs": until})))
}

/// `holderLiveness`: `(live, evidence)` of the session the anchor records; `live` is `None` when it cannot be established. The
/// DevSwarm app's active terminals are consulted only when the sessions directory is unreadable, and are not read here (`appTerminals`
/// stays `null`: the script counts it).
fn holder_liveness(home: &Path, holder: &str, id: &str, now: f64) -> R<(Option<bool>, Value)> {
    let mut ev = json!({});
    let state = liveness::session_state(home, holder)?;
    set(&mut ev, "sessionFile", state.map_or(Value::Null, Value::Bool));
    if state.is_some() {
        return Ok((state, ev));
    }
    let dir = home.join(defaults::text("mesh_write.claude_dir")).join(defaults::text("mesh_write.sessions_dir"));
    let readable = std::fs::read_dir(dir).is_ok();
    set(&mut ev, "sessionsDir", json!(readable));
    if readable {
        return Ok((Some(false), ev));
    }
    set(&mut ev, "appTerminals", Value::Null);
    let age = liveness::heartbeat_ts(home, id).map(|ts| now - ts);
    set(&mut ev, "heartbeatAgeMs", age.map_or(Value::Null, |a| json!(a)));
    if age.is_some_and(|a| a > defaults::num("devswarm_role.seat_heartbeat_stale_ms") as f64) {
        return Ok((Some(false), ev));
    }
    Ok((None, ev))
}

fn na() -> Value {
    json!({"state": defaults::text("devswarm_cli.seat_state_na")})
}

/// The text of a JSON number or string field as JavaScript spells it; `None` for absent, null, `false`, `0` and `""`.
pub fn js_text_opt(v: Option<&OVal>) -> Option<String> {
    match v {
        None | Some(OVal::Null) | Some(OVal::Bool(false)) => None,
        Some(OVal::Str(s)) if s.is_empty() => None,
        Some(OVal::Str(s)) => Some(s.clone()),
        Some(OVal::Num(n)) if *n == 0.0 || n.is_nan() => None,
        Some(OVal::Num(n)) => Some(crate::checks::jsport::num::to_js_string(*n)),
        // a truthy boolean, array or object reads as its `String()`
        Some(x @ (OVal::Bool(true) | OVal::Arr(_) | OVal::Obj(_))) => Some(js_text(x)),
    }
}

/// `seatVerdict`.
pub fn seat_verdict(inv: &Inv, session: &str, now: f64) -> R<Value> {
    let home = &inv.home;
    let c = ident::resolve_context(&inv.cwd, true)?;
    let Some(wt) = c.worktree_root.clone() else { return Ok(na()) };
    if !ident::is_primary_checkout(&wt, c.main_worktree.as_deref(), home, &inv.env)? {
        return Ok(na());
    }
    let id = ident::primary_workspace_id(&wt)?;
    let desc_file =
        idlock::devswarm_root(home).join(defaults::text("mesh_write.dir_workspaces")).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
    let desc = match ident::read_bounded(&desc_file)? {
        Some(b) => OVal::parse(&String::from_utf8_lossy(&b)),
        None => None,
    };
    let desc = desc.filter(|d| matches!(d, OVal::Obj(_)));
    // a descriptor that exists but cannot be read is not "never registered": it is never registered over
    let corrupt = desc.is_none() && desc_file.exists();
    let holder = match desc.as_ref().map(|d| js_text_opt(d.get(defaults::text("mesh_write.field_session_id")))) {
        Some(r) => r.filter(|s| !s.starts_with(defaults::text("mesh_write.synthetic_session_prefix"))).unwrap_or_default(),
        None => String::new(),
    };
    let handover = newest_handover(&wt);
    let stale = stale_resume(home, &wt, session, handover.as_ref())?;
    let mut v = json!({
        "id": id, "worktree": wt, "holder": if holder.is_empty() { Value::Null } else { json!(holder) },
        "handover": handover.clone().unwrap_or(Value::Null), "stale": stale,
    });
    let state = |v: &mut Value, s: &str| set(v, "state", json!(s));
    if corrupt {
        state(&mut v, "unknown");
        set(&mut v, "reason", json!("corrupt-descriptor"));
        set(&mut v, "descriptorPath", json!(desc_file.to_string_lossy()));
        return Ok(v);
    }
    if desc.is_none() {
        state(&mut v, "none");
        return Ok(v);
    }
    if session.is_empty() {
        state(&mut v, "unknown");
        set(&mut v, "reason", json!("no-current-session"));
        return Ok(v);
    }
    if holder.is_empty() || holder == session {
        state(&mut v, if holder.is_empty() { "adopt" } else { "own" });
        return Ok(v);
    }
    let (live, evidence) = holder_liveness(home, &holder, &id, now)?;
    state(
        &mut v,
        match live {
            Some(true) => "conflict",
            Some(false) => "adopt",
            None => "unknown",
        },
    );
    set(&mut v, "evidence", evidence);
    Ok(v)
}
