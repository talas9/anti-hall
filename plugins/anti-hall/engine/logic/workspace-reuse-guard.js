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

// The workspace ids a send names: the value of each target flag (`--to X` or `--to=X`), safe ids only.
function wrTargets(words) {
  var flags = wrCfg('target_flags'), eq = wrCfg('flag_eq'), dash = wrCfg('flag_prefix'), extra = wrCfg('id_extra_chars'), out = [];
  var safe = function (v) {
    return typeof v === 'string' && v !== '' && v.indexOf('..') < 0 && v.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; });
  };
  for (var i = 0; i < words.length; i++) {
    var w = words[i], at = w.indexOf(eq), name = at > 0 ? w.slice(0, at) : w;
    if (flags.indexOf(name) < 0) continue;
    var v = at > 0 ? w.slice(at + eq.length) : (i + 1 < words.length ? words[i + 1] : '');
    if (v.charAt(0) === dash) continue;
    if (safe(v) && out.indexOf(v) < 0) out.push(v);
  }
  return out;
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
// provably finished (the unknowns are counted here).
function wrVerdict(sum, target) {
  var ws = wrIsObj(sum.workspaces) ? sum.workspaces : {};
  var found = wrRow(ws, target);
  var archived = Array.isArray(sum.archivedRegistryRows) && sum.archivedRegistryRows.some(function (a) { return wrIsObj(a) && (a.id === target || a.sessionId === target); });
  if (found === null && !archived) { wrUnknown('no_row'); return ''; }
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

function decide(p) {
  if (!wrIsObj(p) || p.tool_name !== 'Bash') return null;
  var ti = p.tool_input, cmd = wrIsObj(ti) && typeof ti.command === 'string' ? ti.command : '';
  if (cmd === '' || ah.settings.skipped(wrCfg('guard_name')) || !ah.settings.bool('workspace_reuse.sw_main')) return 'allow';
  var childEnv = ah.env.get(wrCfg('child_env'));
  if (childEnv !== null && childEnv.trim() !== '') return 'allow'; // a child workspace never sends work to another workspace
  var home = hookProc.home(p), cwd = typeof p.cwd === 'string' ? p.cwd : '';
  if (home === null || cwd === '' || !ah.path.isAbsolute(cwd)) return 'allow';
  var targets = [], seen = 0, max = ah.cfgNum('workspace_reuse.max_commands');
  var readings = shellScan.readings(cmd);
  for (var ri = 0; ri < readings.length && seen < max; ri++) {
    var cmds = laneWaste.commandsAll(roles.heredocSplit(readings[ri]).text, 0);
    for (var ci = 0; ci < cmds.length && seen < max; ci++, seen++) {
      var w = cmds[ci].words;
      if (w.length === 0 || !wrIsSend(w)) continue;
      wrTargets(w).forEach(function (t) { if (targets.indexOf(t) < 0) targets.push(t); });
    }
  }
  if (targets.length === 0) return 'allow';
  var key = ah.mesh.contextKey(cwd);
  if (!key) { wrUnknown('no_summary'); return 'allow'; }
  var sum = wrJson(home + '/' + ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + wrCfg('summary_ext'));
  if (!wrIsObj(sum)) { wrUnknown('no_summary'); return 'allow'; }
  for (var ti2 = 0; ti2 < targets.length; ti2++) {
    var v = wrVerdict(sum, targets[ti2]);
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
