// check = "precompact-snapshot" (PreCompact, Claude and Codex). An auto-compact never runs (GH #1442): with autoHandover.refuseAutoCompact on it is
// refused, for a main session, a workspace lead and a subagent alike, and counted. Claude then goes on uncompacted; at the end of its
// window the request fails instead, so a chat the engine can clear is asked to be cleared right here (the last resort), from its saved
// handover or else the snapshot. Codex is told to stop before compacting. A /compact the user types is never refused. A failure of this script allows.
// Either way it writes a mechanical snapshot of the session's continuation
// state to <repo>/.anti-hall/handovers/<date>/<session>/PRECOMPACT-<n>.md: git state, the task list read back from the transcript, the
// last user messages verbatim, and the newest handover. On any error it just
// writes no snapshot. The home is Node's os.homedir() (hookProc.nodeHome: HOME unset adopts the passwd home); a relative transcript
// path is opened from the absolute payload cwd. What the engine cannot reproduce exactly writes no
// snapshot (counted, native_unable): no home, the real home under a test marker, no local date, a sequence number too long to be exact;
// a relative HOME or working directory resolves against the stand-in directory and a checkout the resolver cannot classify is read as
// the directory itself (counted).
// Mirrors hooks/precompact-snapshot.js and hooks/lib/handover-find.js (lib/73-state.js (73-handover)). Keys and texts: codex_handover.toml.
'use strict';

function psIsObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }

function psGit(cwd, args) {
  var r = ah.exec(ah.cfg('codex_handover.git_binary'), args, { cwd: cwd, timeoutMs: ah.cfgNum('codex_handover.precompact_git_timeout_ms') });
  return r === null || r.status !== 0 || r.truncated ? null : r.stdout;
}

function psGitState(cwd) {
  var status = psGit(cwd, ah.cfg('codex_handover.argv_status'));
  if (status === null) return null;
  var lines = status.split('\n').filter(Boolean), pre = ah.cfg('codex_handover.branch_prefix');
  var branchLine = lines[0] && lines[0].startsWith(pre) ? lines[0].slice(pre.length) : ah.cfg('codex_handover.branch_unknown');
  var dirty = lines.filter(function (l) { return !l.startsWith(pre); });
  var head = (psGit(cwd, ah.cfg('codex_handover.argv_log')) || '').trim() || ah.cfg('codex_handover.head_none');
  return { branchLine: branchLine, head: head, dirty: dirty };
}

function psTextOf(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  if (content.some(function (c) { return c && c.type === 'tool_result'; })) return '';
  return content.filter(function (c) { return c && c.type === 'text' && typeof c.text === 'string'; }).map(function (c) { return c.text; }).join('\n');
}

function psUserMessages(lines) {
  var out = [], notTyped = new RegExp(ah.cfg('codex_handover.not_typed_re'));
  (lines || []).forEach(function (line) {
    if (!line || (line.indexOf('"user"') === -1 && line.indexOf('user_message') === -1)) return;
    var e;
    try { e = JSON.parse(line); } catch (x) { return; }
    if (!e || typeof e !== 'object') return;
    var t = '';
    if (e.type === 'user' && !e.isMeta && !e.isSidechain && !e.isCompactSummary && e.message) t = psTextOf(e.message.content);
    else if (e.type === 'event_msg' && e.payload && e.payload.type === 'user_message' && typeof e.payload.message === 'string') t = e.payload.message;
    t = String(t || '').trim();
    if (!t || notTyped.test(t)) return;
    out.push({ ts: typeof e.timestamp === 'string' ? e.timestamp : '', text: t });
  });
  return out.slice(-ah.cfgNum('codex_handover.max_user_messages'));
}

function psTaskSnapshot(lines) {
  var todos = null, tasks = new Map(), pending = new Map(), words = ah.cfg('codex_handover.task_line_words');
  (lines || []).forEach(function (line) {
    if (!line) return;
    if (!words.some(function (w) { return line.indexOf(w) !== -1; })) return;
    var e;
    try { e = JSON.parse(line); } catch (x) { return; }
    if (!e || e.isSidechain === true || !e.message || !Array.isArray(e.message.content)) return;
    e.message.content.forEach(function (item) {
      if (!item) return;
      if (e.type === 'assistant' && item.type === 'tool_use') {
        var inp = item.input || {};
        if (item.name === 'TodoWrite' && Array.isArray(inp.todos)) {
          todos = inp.todos.map(function (t, i) { return { id: String(i + 1), subject: String((t && (t.content || t.subject)) || ''), status: (t && t.status) || ah.cfg('codex_handover.status_pending') }; });
        } else if (item.name === 'TaskCreate' && item.id) {
          pending.set(item.id, String(inp.subject || ''));
        } else if (item.name === 'TaskUpdate') {
          var id = inp.taskId != null ? String(inp.taskId) : inp.id != null ? String(inp.id) : null;
          if (id !== null) {
            var t = tasks.get(id) || { id: id, subject: '', status: ah.cfg('codex_handover.status_pending') };
            if (inp.status) t.status = inp.status;
            if (inp.subject) t.subject = String(inp.subject);
            tasks.set(id, t);
          }
        }
      } else if (e.type === 'user' && item.type === 'tool_result' && pending.has(item.tool_use_id)) {
        var txt = typeof item.content === 'string' ? item.content : psTextOf(item.content);
        var m = new RegExp(ah.cfg('codex_handover.task_created_re')).exec(txt || '');
        if (m) {
          var prior = tasks.get(m[1]);
          tasks.set(m[1], { id: m[1], subject: pending.get(item.tool_use_id), status: (prior && prior.status) || ah.cfg('codex_handover.status_pending') });
        }
        pending.delete(item.tool_use_id);
      }
    });
  });
  var list = (todos || []).concat(Array.from(tasks.values()).filter(function (t) { return t.status !== ah.cfg('codex_handover.status_deleted'); }));
  return (todos || tasks.size) ? list : null;
}

function psCell(s) { return String(s || '').replace(/\\/g, '\\\\').replace(/\|/g, '\\|').replace(/\s+/g, ' ').slice(0, ah.cfgNum('codex_handover.cell_max')); }

function psBuild(c) {
  var r = function (k, a) { return text.render(ah.cfg(k), a); }, L = [];
  L.push(r('codex_handover.snap_title', { session: c.sessionId, n: c.n, now: c.nowIso }), '', r('codex_handover.snap_intro', { trigger: c.trigger }), '', ah.cfg('codex_handover.snap_h_handover'));
  L.push(c.handover ? r('codex_handover.snap_handover_found', { path: c.handover.filePath, modified: new Date(c.handover.mtimeMs).toISOString() }) : ah.cfg('codex_handover.snap_handover_none'));
  L.push('', ah.cfg('codex_handover.snap_h_repo'), r('codex_handover.snap_pwd', { cwd: c.cwd }));
  if (!c.git) {
    L.push(ah.cfg('codex_handover.snap_not_git'));
  } else {
    var max = ah.cfgNum('codex_handover.max_dirty_listed');
    L.push(r('codex_handover.snap_branch', { branch: c.git.branchLine }), r('codex_handover.snap_head', { head: c.git.head }),
      r('codex_handover.snap_dirty', { count: c.git.dirty.length, clean: c.git.dirty.length ? '' : ah.cfg('codex_handover.snap_clean') }));
    c.git.dirty.slice(0, max).forEach(function (d) { L.push(ah.cfg('codex_handover.snap_indent') + d); });
    if (c.git.dirty.length > max) L.push(r('codex_handover.snap_more', { count: c.git.dirty.length - max }));
  }
  if (c.customInstructions) L.push('', ah.cfg('codex_handover.snap_h_custom'), c.customInstructions);
  L.push('', ah.cfg('codex_handover.snap_h_tasks'));
  if (!c.tasks) L.push(ah.cfg('codex_handover.snap_tasks_none'));
  else if (c.tasks.length === 0) L.push(ah.cfg('codex_handover.snap_tasks_empty'));
  else {
    L.push(ah.cfg('codex_handover.snap_table_head'), ah.cfg('codex_handover.snap_table_rule'));
    c.tasks.forEach(function (t) { L.push(r('codex_handover.snap_table_row', { id: psCell(t.id), subject: psCell(t.subject), status: psCell(t.status) })); });
  }
  L.push('', r('codex_handover.snap_h_messages', { count: c.messages.length }));
  if (c.messages.length === 0) L.push(ah.cfg('codex_handover.snap_messages_none'));
  var cap = ah.cfgNum('codex_handover.max_message_chars');
  c.messages.forEach(function (m, i) {
    L.push('', r('codex_handover.snap_msg_head', { i: i + 1, ts: m.ts ? ah.cfg('codex_handover.snap_ts_sep') + m.ts : '' }), ah.cfg('codex_handover.snap_fence_open'));
    L.push(m.text.length > cap ? r('codex_handover.snap_truncated', { head: m.text.slice(0, cap), count: m.text.length - cap }) : m.text);
    L.push(ah.cfg('codex_handover.snap_fence_close'));
  });
  L.push('');
  return L.join('\n');
}

// Node's os.homedir() for this call: false when there is none or it is the real home under a test marker (Node's own guard then writes nothing);
// a relative HOME is resolved against the stand-in directory (counted).
function psAdopt(p) {
  var why = hookProc.adoptHome();
  if (why === null) return true;
  ah.unable('precompact-snapshot:' + why);
  ah.log(ah.cfg('codex_handover.precompact_unsure_log_kind'), why);
  if (why !== 'relative_home') return false;
  var h = hookProc.home(p);
  if (h === null) return false;
  ah.useHome(h);
  return true;
}

// Whether this is an auto-compact to refuse.
function psRefuses(p) {
  return psIsObj(p) && p.trigger === ah.cfg('codex_handover.trigger_auto') && cb.refuses() && !ah.settings.skipped(ah.cfg('codex_handover.precompact_guard'));
}

// Whether the session stands at the end of its window, where a refused compaction means a failed request.
function psAtEnd(result) {
  var used = cb.usedOf(result);
  return used !== null && result.windowKnown !== false && result.max > 0 && used >= result.max - ah.cfgNum('ctxbudget.compact_reserve_tokens');
}

function decide(p) {
  if (!psAdopt(p)) return 'allow';
  if (!psRefuses(p)) { psSnapshot(p); return 'allow'; }
  var agent = ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; }), codex = cb.codexPayload(p);
  if (codex && !agent && cb.orcaChat(p) && cb.codexStalled(p, cb.ownChat(p))) {
    psSnapshot(p);
    return 'allow';
  }
  ah.metric('auto_compact_total', ['outcome', agent ? 'refused_agent' : 'refused']);
  if (!agent) {
    var tp = typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null, result = tp ? cb.estimate(tp, cb.sessionTag(p), {}) : null, end = result !== null && psAtEnd(result);
    // refused before every request once the host's threshold is passed: one snapshot per interval is enough, except at the end
    var snap = psSnapshot(p, end ? 0 : ah.cfgNum('codex_handover.precompact_min_gap_ms'));
    var id = end && cb.canClear(p) ? cb.ownChat(p) : null, tag = cb.sessionTag(p), saved = tag ? cb.savedHandover(p, cb.readLatch(tag)) : null, file = saved !== null ? saved.filePath : snap;
    if (end && file) cb.noteOwnerClear(p, file);
    if (id !== null && saved !== null && (!codex || result.source === 'codex-transcript')) {
      var proof = codex ? cb.rolloutProof(p, saved.mtimeMs) : null;
      cb.askClear(p, id, saved.filePath, result, Math.floor(ah.settings.num('auto_rotate.set_delay_ms')), codex && p[ah.cfg('stop_channel.pending_field')] || [], undefined, null, proof);
    }
  }
  var reason = ah.cfg(agent ? 'codex_handover.refuse_agent' : codex ? 'codex_handover.refuse_codex' : 'codex_handover.refuse_claude');
  return codex ? { exact: { code: 0, out: JSON.stringify({ 'continue': false, stopReason: reason }) + '\n', err: '' } } : { exact: { code: 2, out: '', err: reason + '\n' } };
}

// Write the snapshot: its path, or null when none was written. Within `gap` ms of this session's last one it returns that one instead.
function psSnapshot(p, gap) {
  if (!ah.settings.bool('codex_handover.setting_precompact')) return null;
  if (!psIsObj(p)) return null;
  var present = function (k) { return p[k] !== undefined && p[k] !== null; };
  if (present('agent_id') || present('agent_type') || ah.settings.skipped(ah.cfg('codex_handover.precompact_guard'))) return null;
  var cwd = typeof p.cwd === 'string' && p.cwd ? p.cwd : null;
  if (cwd === null) return null;
  if (!ah.path.isAbsolute(cwd)) { ah.unable('precompact-snapshot:relative_cwd'); cwd = hookProc.cwd(p); } // resolved against the stand-in directory
  var sessionId = ho.sanitize(p.session_id === undefined || p.session_id === null ? '' : p.session_id);
  // handover-find repoRoot(cwd) against the call's home (ah.home(): HOME, or the passwd home adopted above), as Node's realHome()
  var ctx = ho.context(cwd), h = ah.home(), rh = ah.fs.realpath(h) || h;
  if (ctx.unsure) { ah.unable('precompact-snapshot:repo_root'); ctx = { unsure: false, toplevel: null, root: null }; } // a checkout the host cannot classify is read as the directory itself
  var repoRoot = ctx.toplevel && ctx.toplevel !== rh ? ctx.toplevel : cwd, today = ho.localDate();
  if (today === null) { ah.unable('precompact-snapshot:local_date', 'abandoned'); return null; } // no local date, no snapshot path
  var root = ah.path.join(repoRoot, ah.cfg('codex_handover.handovers_dir'));
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : null;
  if (tp) tp = hookProc.open(p, tp);
  var lines = null;
  if (tp) {
    var size = ah.fs.size(tp), tail = size === null || size === 0 ? null : ah.fs.readTail(tp, ah.cfgNum('codex_handover.transcript_tail_bytes'));
    if (tail !== null) lines = tail.split('\n');
  }
  var handover = ho.newestHandover(root, sessionId), dir = root + '/' + today + '/' + sessionId, n = 1, names = ah.fs.readdir(dir);
  // a folder that is there but does not list (T-1181) could hold snapshots: no new name, so none is ever written over
  if (names === null) {
    if (ah.fs.isDir(dir)) { ah.unable('precompact-snapshot:unlisted', 'abandoned'); return null; }
    names = [];
  }
  for (var i = 0; i < names.length; i++) {
    var m = ho.precompactRe.exec(names[i]);
    if (m) {
      if (m[1].length > ah.cfgNum('codex_handover.seq_max_digits')) { ah.unable('precompact-snapshot:seq_digits', 'abandoned'); return null; } // parseInt past 20 digits is implementation-defined: no new snapshot name
      n = Math.max(n, parseInt(m[1], 10) + 1);
    }
  }
  if (gap > 0) {
    var last = ho.collect(root, ho.precompactRe, sessionId).sort(function (a, b) { return b.mtimeMs - a.mtimeMs; })[0];
    if (last && ah.clock.now() - last.mtimeMs < gap) return last.filePath;
  }
  var triggers = ah.cfg('codex_handover.triggers');
  var body = psBuild({
    sessionId: sessionId, n: n, cwd: cwd, nowIso: new Date(ah.clock.now()).toISOString(),
    trigger: triggers.indexOf(p.trigger) >= 0 ? p.trigger : ah.cfg('codex_handover.trigger_unknown'),
    customInstructions: typeof p.custom_instructions === 'string' && p.custom_instructions.trim() ? p.custom_instructions.trim() : '',
    handover: handover, git: psGitState(cwd), tasks: lines === null ? null : psTaskSnapshot(lines), messages: lines === null ? [] : psUserMessages(lines),
  });
  // a cut through a surrogate pair leaves half of it; Node's file write turns a lone half into U+FFFD, and so does this
  body = body.replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, '\ufffd');
  var name = today + '/' + sessionId + '/' + ah.cfg('codex_handover.precompact_prefix') + n + ah.cfg('codex_handover.md_suffix');
  try { if (!ah.state.op(repoRoot, 'write', ah.cfg('codex_handover.handovers_dir') + '/' + name, body)) return null; } catch (e) { return null; }
  return root + '/' + name;
}
