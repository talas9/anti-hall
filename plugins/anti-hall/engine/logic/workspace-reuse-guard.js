// check = "workspace-reuse-guard" (PreToolUse on Bash; holds a send of new work to a finished workspace). GH #1129.
// A Primary never reuses a workspace after its task is done: it closes it and starts a fresh one. Related tasks are consolidated into
// one workspace BEFORE it is done, never after. This check reads the Bash command for a send (workspace_reuse.send_sets: the mesh and
// devswarm sends, and the Orca orchestration send and dispatch verbs), takes the target the send names (workspace_reuse.target_flags) and
// looks it up in the Primary's mesh summary (summaries/<project key>.json). It holds the send only on evidence that the workspace is
// finished:
//   - the target is an archived workspace (summary.archivedRegistryRows), or
//   - the target's row has the done gate set AND the merge verified, both bound to the same commit, AND the checkout's HEAD (read from
//     its git files, never by running git) is still that commit. A done report goes stale when HEAD moves (the child resumed, for
//     example to fix review comments), so a send to a resumed workspace is never held.
// It fails OPEN, counting workspace_reuse_unknown{why}, on every doubt: no summary, no row for the target, an unreadable HEAD, a done
// report whose merge is not verified, a child session, a target with no workspace id. A send that answers a question the workspace asked
// (a pending question from it in the summary) is allowed too (workspace_reuse_reply_allowed). Nothing is started and nothing is deleted
// here; closing the finished workspace is the Primary's order (or the supervisor's auto-archive, devswarm.autoArchive.onDone).
// Orca sends (`orca agent send <chat id>`, `orca terminal send --terminal <handle>`, `orca orchestration send --to <id>`, a worktree id) have
// no mesh row. For those a target that no summary row names is mapped to its checkout (a worktree id carries the path after `::`; a chat
// through the harness op agent.list; a handle through terminal.list, both with a short timeout) and held when the poller's
// finished-checkout record (<state dir>/ghrt/finished.json: a merged pull request whose head commit is the checkout's own) still
// matches the checkout's HEAD. Allowed: an agent there in waiting or blocked, a question it asked, a short message ending in `?`, a
// moved HEAD or an open pull request (the poller drops the record), and every unknown (counted).
// Known limits: a send hidden in a script file or built from a variable is not read; the done state is only as fresh as the last mesh
// summary. Every word, pattern, name and text is in engine/defaults/workspace_reuse.toml.
'use strict';

function wrCfg(k) { return ah.cfg('workspace_reuse.' + k); }
function wrIsObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }
function wrUnknown(why) { ah.metric('workspace_reuse_unknown', ['why', why]); }

// A word of a command, lower-cased with a script-extension tail (workspace_reuse.script_ext_re) dropped from its base name (`devswarm.js` is `devswarm`).
function wrWord(w) { return shellScan.basename(w).toLowerCase().replace(new RegExp(wrCfg('script_ext_re')), ''); }

// True when `words` hold every word of one of the send sets.
function wrIsSend(words) {
  var have = words.map(wrWord);
  return wrCfg('send_sets').some(function (set) { return set.every(function (s) { return have.indexOf(String(s).toLowerCase()) >= 0; }); });
}

// The workspace ids a send names: the value of each target flag (`--to X` or `--to=X`) and, for the positional verbs
// (workspace_reuse.positional_sets), the first positional word after the verb; safe ids only. `texts` collects the message words.
function wrScan(words) {
  var flags = wrCfg('target_flags'), eq = wrCfg('flag_eq'), dash = wrCfg('flag_prefix'), extra = wrCfg('id_extra_chars'), out = [], texts = [];
  var vflags = wrCfg('value_flags'), tflags = wrCfg('text_flags');
  var safe = function (v) {
    return typeof v === 'string' && v !== '' && v.indexOf('..') < 0 && v.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; });
  };
  for (var i = 0; i < words.length; i++) {
    var w = words[i], at = w.indexOf(eq), name = at > 0 ? w.slice(0, at) : w;
    var v = at > 0 ? w.slice(at + eq.length) : (i + 1 < words.length ? words[i + 1] : '');
    if (tflags.indexOf(name) >= 0 && v.charAt(0) !== dash) texts.push(v);
    if (flags.indexOf(name) < 0) continue;
    if (v.charAt(0) === dash) continue;
    if (safe(v) && out.indexOf(v) < 0) out.push(v);
  }
  var have = words.map(wrWord);
  wrCfg('positional_sets').forEach(function (set) {
    if (!set.every(function (x) { return have.indexOf(String(x).toLowerCase()) >= 0; })) return;
    var verb = have.indexOf(String(set[set.length - 1]).toLowerCase()), pos = [];
    for (var j = verb + 1; j < words.length; j++) {
      if (words[j].charAt(0) === dash) { if (words[j].indexOf(eq) < 0 && vflags.indexOf(words[j]) >= 0) j++; continue; }
      pos.push(words[j]);
    }
    if (pos.length > 0 && safe(pos[0]) && out.indexOf(pos[0]) < 0) out.push(pos[0]);
    if (pos.length > 1) texts.push(pos[1]);
  });
  return { ids: out, texts: texts };
}

function wrJson(p) {
  var r = jx.read(p);
  if (r.big || r.text === undefined) return null;
  var j = jx.parse(r.text);
  return j.unsure || j.invalid ? null : j.v;
}

// The commit a checkout has out, from its git files: a full id, or null when it cannot be told (no checkout, an odd layout, a big file).
function wrHead(wt) {
  if (typeof wt !== 'string' || wt === '' || !ah.path.isAbsolute(wt)) return null;
  var max = ah.cfgNum('workspace_reuse.git_read_max'), sha = wrCfg('git_sha_re'), dot = wt + '/' + wrCfg('git_file');
  var st = ah.fs.lstat(dot), gitdir = null;
  if (st === null) return null;
  if (st.kind === 'dir') gitdir = dot;
  else {
    var line = ah.fs.readText(dot, max);
    var pre = wrCfg('git_gitdir_prefix');
    if (line === null || line.trim().indexOf(pre) !== 0) return null;
    var g = line.trim().slice(pre.length).trim();
    gitdir = ah.path.isAbsolute(g) ? g : ah.path.join(wt, g);
  }
  var head = ah.fs.readText(gitdir + '/' + wrCfg('git_head_file'), max);
  if (head === null) return null;
  head = head.trim();
  if (ah.re.test(sha, '', head)) return head;
  var rp = wrCfg('git_ref_prefix');
  if (head.indexOf(rp) !== 0) return null;
  var ref = head.slice(rp.length).trim();
  if (ref === '' || ref.indexOf('..') >= 0) return null;
  var common = gitdir, cd = ah.fs.readText(gitdir + '/' + wrCfg('git_commondir_file'), max);
  if (cd !== null && cd.trim() !== '') common = ah.path.isAbsolute(cd.trim()) ? cd.trim() : ah.path.join(gitdir, cd.trim());
  var dirs = common === gitdir ? [gitdir] : [gitdir, common];
  for (var i = 0; i < dirs.length; i++) {
    var v = ah.fs.readText(dirs[i] + '/' + ref, max);
    if (v !== null && ah.re.test(sha, '', v.trim())) return v.trim();
  }
  var packed = ah.fs.readText(common + '/' + wrCfg('git_packed_refs_file'), max);
  if (packed !== null) {
    var lines = packed.split(/\r\n|\r|\n/);
    for (var k = 0; k < lines.length; k++) {
      var sp = lines[k].indexOf(' ');
      if (sp > 0 && lines[k].slice(sp + 1).trim() === ref && ah.re.test(sha, '', lines[k].slice(0, sp))) return lines[k].slice(0, sp);
    }
  }
  return null;
}

// The summary's row for `target`: { id, row } when a workspace row is named by it (its id, its session id or the last part of its checkout path).
function wrRow(ws, target) {
  var ids = Object.keys(ws);
  for (var i = 0; i < ids.length; i++) {
    var r = ws[ids[i]];
    if (!wrIsObj(r)) continue;
    var wt = typeof r.worktreePath === 'string' ? r.worktreePath : '';
    if (ids[i] === target || r.id === target || r.sessionId === target || (wt !== '' && wt.slice(wt.lastIndexOf('/') + 1) === target)) return { id: String(r.id === undefined ? ids[i] : r.id), row: r };
  }
  return null;
}

// True when the summary holds a question this workspace asked: a send to it may be the answer.
function wrAsked(ws, id) {
  return Object.keys(ws).some(function (k) {
    var pq = wrIsObj(ws[k]) && Array.isArray(ws[k].pendingQuestions) ? ws[k].pendingQuestions : [];
    return pq.some(function (q) { return wrIsObj(q) && q.from !== null && q.from !== undefined && String(q.from) === id; });
  });
}

// The reason a target is finished ('archived', 'done_merged'), 'reply' when it is finished but asked a question, '' when it is not
// provably finished (the unknowns are counted here), null when the summary has no row for it.
function wrVerdict(sum, target) {
  var ws = wrIsObj(sum.workspaces) ? sum.workspaces : {};
  var found = wrRow(ws, target);
  var archived = Array.isArray(sum.archivedRegistryRows) && sum.archivedRegistryRows.some(function (a) { return wrIsObj(a) && (a.id === target || a.sessionId === target); });
  if (found === null && !archived) return null; // no mesh row: the caller asks the Orca lookups
  var id = found === null ? target : found.id, reason = '';
  if (archived) reason = 'archived';
  else {
    var r = found.row, g = wrIsObj(r.gates) ? r.gates : {};
    if (g.done !== true || typeof r.doneHead !== 'string' || r.doneHead === '') return ''; // not done: a live workspace, consolidation is allowed
    if (r.mergedVerified !== true || r.mergedVerifiedHead !== r.doneHead) { wrUnknown('not_merged'); return ''; }
    var head = wrHead(r.worktreePath);
    if (head === null) { wrUnknown('no_head'); return ''; }
    if (head !== r.doneHead) { wrUnknown('head_moved'); return ''; }
    reason = 'done_merged';
  }
  return wrAsked(ws, id) ? 'reply' : reason;
}

// The rows of a harness list op, or null when it did not answer (not served, failed, cut short, a harness that has no such op).
function wrList(op) {
  var r;
  try { r = ah.harness.run(wrCfg(op), {}, { timeoutMs: ah.cfgNum('workspace_reuse.op_timeout_ms') }); } catch (e) { return null; }
  return r && r.ok && !r.truncated && Array.isArray(r.rows) ? r.rows : null;
}

// The checkout path inside a worktree id (`<repo id>::<path>`), '' when it has none.
function wrIdPath(id) {
  var sep = wrCfg('worktree_id_sep'), at = typeof id === 'string' ? id.indexOf(sep) : -1;
  return at > 0 ? id.slice(at + sep.length) : '';
}

// The finished-checkout record of the poller for `path`: { head } or null.
function wrFinished(home, path) {
  var rec = wrJson(home + '/' + ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + wrCfg('finished_dir') + '/' + ah.cfg('github_rt.files').finished);
  var e = wrIsObj(rec) ? rec[path] : null;
  return wrIsObj(e) && typeof e.head === 'string' && e.head !== '' ? e : null;
}

// True when a message is a short question (it asks, it carries no new work: the finished workspace may answer it).
function wrQuestion(texts) {
  var re = wrCfg('question_re'), max = ah.cfgNum('workspace_reuse.question_max_chars');
  return texts.some(function (t) { return typeof t === 'string' && t.length <= max && ah.re.test(re, '', t); });
}

// Orca targets (no mesh row): 'done_merged' when the target's checkout is a finished one, 'reply' when it is finished but may be
// answered, '' when it is not provably finished (the unknowns are counted).
function wrOrcaVerdict(home, sum, target, texts) {
  var path = '', agents = null, rows;
  if (wrIdPath(target) !== '') path = wrIdPath(target);
  else if (ah.path.isAbsolute(target)) path = target;
  else {
    var pre = wrCfg('chat_id_prefix'), chat = target.indexOf(pre) === 0 ? target.slice(pre.length) : target;
    agents = wrList('op_agent_list');
    if (agents !== null) {
      var a = agents.filter(function (r) { return wrIsObj(r) && r.session_id === chat; })[0];
      if (a !== undefined) path = wrIdPath(a.worktree_id);
    }
    if (path === '') {
      rows = wrList('op_terminal_list');
      var t = rows === null ? undefined : rows.filter(function (r) { return wrIsObj(r) && r.handle === target; })[0];
      if (t !== undefined) path = typeof t.worktree_path === 'string' && t.worktree_path !== '' ? t.worktree_path : wrIdPath(t.worktree_id);
    }
  }
  if (path === '') { wrUnknown('no_row'); return ''; }
  var fin = wrFinished(home, path);
  if (fin === null) { wrUnknown('not_merged'); return ''; }
  var head = wrHead(path);
  if (head === null) { wrUnknown('no_head'); return ''; }
  if (head !== fin.head) { wrUnknown('head_moved'); return ''; }
  if (wrAsked(wrIsObj(sum.workspaces) ? sum.workspaces : {}, target) || wrQuestion(texts)) return 'reply';
  if (agents === null) agents = wrList('op_agent_list');
  if (agents === null) { wrUnknown('no_state'); return ''; }
  var states = wrCfg('allow_states');
  var waiting = agents.some(function (r) { return wrIsObj(r) && wrIdPath(r.worktree_id) === path && states.indexOf(r.state) >= 0; });
  return waiting ? 'reply' : 'done_merged';
}

function decide(p) {
  if (!wrIsObj(p) || p.tool_name !== 'Bash') return null;
  var ti = p.tool_input, cmd = wrIsObj(ti) && typeof ti.command === 'string' ? ti.command : '';
  if (cmd === '' || ah.settings.skipped(wrCfg('guard_name')) || !ah.settings.bool('workspace_reuse.sw_main')) return 'allow';
  var childEnv = ah.env.get(wrCfg('child_env'));
  if (childEnv !== null && childEnv.trim() !== '') return 'allow'; // a child workspace never sends work to another workspace
  var home = hookProc.home(p), cwd = typeof p.cwd === 'string' ? p.cwd : '';
  if (home === null || cwd === '' || !ah.path.isAbsolute(cwd)) return 'allow';
  var targets = [], texts = [], seen = 0, max = ah.cfgNum('workspace_reuse.max_commands');
  var readings = shellScan.readings(cmd);
  for (var ri = 0; ri < readings.length && seen < max; ri++) {
    var cmds = laneWaste.commandsAll(roles.heredocSplit(readings[ri]).text, 0);
    for (var ci = 0; ci < cmds.length && seen < max; ci++, seen++) {
      var w = cmds[ci].words;
      if (w.length === 0 || !wrIsSend(w)) continue;
      var sc = wrScan(w);
      sc.ids.forEach(function (t) { if (targets.indexOf(t) < 0) targets.push(t); });
      texts = texts.concat(sc.texts);
    }
  }
  if (targets.length === 0) return 'allow';
  var key = ah.mesh.contextKey(cwd), sum = null;
  if (key) sum = wrJson(home + '/' + ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + wrCfg('summary_ext'));
  if (!wrIsObj(sum)) { wrUnknown('no_summary'); sum = {}; }
  for (var ti2 = 0; ti2 < targets.length; ti2++) {
    var v = wrVerdict(sum, targets[ti2]);
    if (v === null) v = wrOrcaVerdict(home, sum, targets[ti2], texts);
    if (v === 'reply') { ah.metric('workspace_reuse_reply_allowed', []); continue; }
    if (v === '') continue;
    var arch = v === 'archived';
    ah.metric('workspace_reuse_blocked', ['reason', arch ? wrCfg('metric_archived_reason') : wrCfg('metric_blocked_reason')]);
    var why = arch ? wrCfg('why_archived') : wrCfg('why_done_merged');
    var what = text.render(wrCfg('msg_block_what'), { target: targets[ti2], why: why });
    return { block: text.message('block', wrCfg('guard_name'), { what: what, why: '', instead: wrCfg('msg_block_instead') }) };
  }
  return 'allow';
}
