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
// matches the checkout's HEAD and branch. Allowed: an agent there in a waiting state (workspace_reuse.allow_states), a question it asked,
// a short question or a message that starts with the answer prefix (judged per send, body first), a moved HEAD or branch or an open pull
// request (the poller drops the record), a main checkout (its .git is a directory) or the sender's own checkout, a send with no text or
// with --interrupt, a superproject whose submodule on a branch has no finished record at its own HEAD, and every unknown (counted). The
// record is read first: an empty one ends the check before any lookup. A lookup that fails is not repeated in the same call.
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

// One send read from its words: the workspace ids it names (the value of each target flag, `--to X` or `--to=X`, and for the positional
// verbs, workspace_reuse.positional_sets, the first positional word; a selector prefix, workspace_reuse.target_prefixes, is dropped; safe ids
// only), whether it may carry no new work (`exempt`: an exempt flag, or a send of an empty_ok verb with no message at all) and whether it
// is a reply (`reply`: judged on the BODY first; the subject only when the send has no body and no body file).
function wrScan(words, cwd) {
  var flags = wrCfg('target_flags'), eq = wrCfg('flag_eq'), dash = wrCfg('flag_prefix'), extra = wrCfg('id_extra_chars'), out = [], body = [], subj = [], fileTexts = [];
  var vflags = wrCfg('value_flags'), bflags = wrCfg('body_flags'), sflags = wrCfg('subject_flags'), fflags = wrCfg('work_flags'), xflags = wrCfg('exempt_flags');
  var pre = wrCfg('target_prefixes'), notTarget = wrCfg('non_target_values'), pflags = wrCfg('path_flags'), hasFile = false, exempt = false;
  var safe = function (v) {
    return typeof v === 'string' && v !== '' && v.indexOf('..') < 0 && v.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; });
  };
  var strip = function (v) {
    for (var q = 0; q < pre.length; q++) if (v.indexOf(pre[q]) === 0) return v.slice(pre[q].length);
    return v;
  };
  var add = function (v) { v = strip(v); if (notTarget.indexOf(v) < 0 && safe(v) && out.indexOf(v) < 0) out.push(v); };
  for (var i = 0; i < words.length; i++) {
    var w = words[i], at = w.indexOf(eq), name = at > 0 ? w.slice(0, at) : w;
    var v = at > 0 ? w.slice(at + eq.length) : (i + 1 < words.length ? words[i + 1] : '');
    if (xflags.indexOf(name) >= 0) exempt = true;
    if (fflags.indexOf(name) >= 0) {
      hasFile = true; // whatever its value: `-` is stdin
      var txt = pflags.indexOf(name) >= 0 && v !== '' && v.charAt(0) !== dash ? ah.fs.readText(ah.path.isAbsolute(v) ? v : ah.path.join(cwd, v), ah.cfgNum('workspace_reuse.git_read_max')) : null;
      fileTexts.push(txt); // null: not readable, so never a reply
    }
    if (v.charAt(0) !== dash) {
      if (bflags.indexOf(name) >= 0) body.push(v);
      if (sflags.indexOf(name) >= 0) subj.push(v);
      if (flags.indexOf(name) >= 0) add(v);
    }
  }
  var have = words.map(wrWord);
  wrCfg('positional_sets').forEach(function (set) {
    if (!set.every(function (x) { return have.indexOf(String(x).toLowerCase()) >= 0; })) return;
    var verb = have.indexOf(String(set[set.length - 1]).toLowerCase()), pos = [];
    for (var j = verb + 1; j < words.length; j++) {
      if (words[j].charAt(0) === dash) { if (words[j].indexOf(eq) < 0 && vflags.indexOf(words[j]) >= 0) j++; continue; }
      pos.push(words[j]);
    }
    if (pos.length > 0) add(pos[0]);
    if (pos.length > 1) body.push(pos[1]);
  });
  var empty = body.length === 0 && subj.length === 0 && !hasFile;
  if (empty && wrCfg('empty_ok_sets').some(function (set) { return set.every(function (x) { return have.indexOf(String(x).toLowerCase()) >= 0; }); })) exempt = true;
  var texts = body.length > 0 || hasFile ? body.concat(fileTexts) : subj;
  return { ids: out, exempt: exempt, reply: texts.length > 0 && texts.every(wrAnswers) };
}

// True when one message is a reply: it starts with the answer prefix, or it is a short question (it asks, carries no new work).
function wrAnswers(t) {
  if (typeof t !== 'string') return false;
  if (t.trim().indexOf(wrCfg('answer_prefix')) === 0) return true;
  return t.length <= ah.cfgNum('workspace_reuse.question_max_chars') && ah.re.test(wrCfg('question_re'), '', t);
}

function wrJson(p) {
  var r = jx.read(p);
  if (r.big || r.text === undefined) return null;
  var j = jx.parse(r.text);
  return j.unsure || j.invalid ? null : j.v;
}

// The git directory of a checkout, from its git files: null when it cannot be told (no checkout, an odd layout, a big file).
function wrGitDir(wt) {
  if (typeof wt !== 'string' || wt === '' || !ah.path.isAbsolute(wt)) return null;
  var max = ah.cfgNum('workspace_reuse.git_read_max'), dot = wt + '/' + wrCfg('git_file');
  var st = ah.fs.lstat(dot);
  if (st === null) return null;
  if (st.kind === 'dir') return dot;
  var line = ah.fs.readText(dot, max), pre = wrCfg('git_gitdir_prefix');
  if (line === null || line.trim().indexOf(pre) !== 0) return null;
  var g = line.trim().slice(pre.length).trim();
  return ah.path.isAbsolute(g) ? g : ah.path.join(wt, g);
}

// True when the checkout is a main checkout (its .git is a directory, not the file of a linked worktree).
function wrIsMain(wt) {
  if (typeof wt !== 'string' || wt === '' || !ah.path.isAbsolute(wt)) return false;
  var st = ah.fs.lstat(wt + '/' + wrCfg('git_file'));
  return st !== null && st.kind === 'dir';
}

// The branch a checkout is on (the name without refs/heads/), the detached word when HEAD names a commit, null when it cannot be told.
function wrBranch(wt) {
  var gitdir = wrGitDir(wt);
  if (gitdir === null) return null;
  var head = ah.fs.readText(gitdir + '/' + wrCfg('git_head_file'), ah.cfgNum('workspace_reuse.git_read_max'));
  if (head === null) return null;
  head = head.trim();
  if (ah.re.test(wrCfg('git_sha_re'), '', head)) return wrCfg('git_detached_name');
  var rp = wrCfg('git_ref_prefix'), bp = wrCfg('git_branch_prefix');
  if (head.indexOf(rp) !== 0) return null;
  var ref = head.slice(rp.length).trim();
  return ref.indexOf(bp) === 0 ? ref.slice(bp.length) : null;
}

// The commit a checkout has out, from its git files: a full id, or null when it cannot be told (no checkout, an odd layout, a big file).
function wrHead(wt) {
  var max = ah.cfgNum('workspace_reuse.git_read_max'), sha = wrCfg('git_sha_re'), gitdir = wrGitDir(wt);
  if (gitdir === null) return null;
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

// A checkout of a previously merged commit is not work done here. The last branch update
// must be a commit action recorded in this checkout. A recreated checkout has its own HEAD log.
function wrOwnCommit(wt, head) {
  var dir = wrGitDir(wt), branch = wrBranch(wt), max = ah.cfgNum('workspace_reuse.git_read_max');
  if (dir === null || !branch || branch === wrCfg('git_detached_name') || branch.indexOf('..') >= 0) return false;
  var cd = ah.fs.readText(dir + '/' + wrCfg('git_commondir_file'), max);
  var common = cd === null ? dir : ah.path.isAbsolute(cd.trim()) ? cd.trim() : ah.path.join(dir, cd.trim());
  function entries(base, ref) {
    var path = base + '/' + wrCfg('git_logs_dir') + '/' + ref, st = ah.fs.lstat(path);
    if (st === null || st.size > max) return null;
    var log = ah.fs.readText(path, max);
    return log === null ? null : log.trimEnd().split('\n');
  }
  var updates = entries(common, wrCfg('git_branch_prefix') + branch), here = entries(dir, wrCfg('git_head_file'));
  var last = updates && updates.pop();
  if (!last || !here || here.indexOf(last) < 0 || last.split(' ')[1] !== head) return false;
  var action = last.split('\t')[1];
  return !!action && ah.cfg('harness.retire_commit_actions').some(function (prefix) { return action.indexOf(prefix) === 0; });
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
function wrVerdict(sum, target, reply, cwd) {
  var ws = wrIsObj(sum.workspaces) ? sum.workspaces : {};
  var found = wrRow(ws, target);
  var archived = Array.isArray(sum.archivedRegistryRows) && sum.archivedRegistryRows.some(function (a) { return wrIsObj(a) && (a.id === target || a.sessionId === target); });
  if (found === null && !archived) return null; // no mesh row: the caller asks the Orca lookups
  var id = found === null ? target : found.id, reason = '';
  if (archived) reason = 'archived';
  else {
    var r = found.row;
    // the Primary's own (main) checkout and the sender's own are never finished: a report to them always goes through
    if (wrIsMain(r.worktreePath) || (typeof r.worktreePath === 'string' && r.worktreePath !== '' && wrWithin(cwd, r.worktreePath))) { wrUnknown('main_checkout'); return ''; }
    var g = wrIsObj(r.gates) ? r.gates : {};
    if (g.done !== true || typeof r.doneHead !== 'string' || r.doneHead === '') return ''; // not done: a live workspace, consolidation is allowed
    if (r.mergedVerified !== true || r.mergedVerifiedHead !== r.doneHead) { wrUnknown('not_merged'); return ''; }
    var head = wrHead(r.worktreePath);
    if (head === null) { wrUnknown('no_head'); return ''; }
    if (head !== r.doneHead) { wrUnknown('head_moved'); return ''; }
    if (!wrOwnCommit(r.worktreePath, head)) { wrUnknown('branch_moved'); return ''; }
    reason = 'done_merged';
  }
  return reply || wrAsked(ws, id) ? 'reply' : reason;
}

// The rows of a harness list op, or null when it did not answer (not served, failed, cut short, a harness that has no such op). `lk` is
// the call's lookup state: after one lookup fails the others are not tried (the whole hook has a short clock; the send is allowed).
function wrList(op, lk) {
  if (lk.dead) return null;
  var r = null;
  try { r = ah.harness.run(op, {}, { timeoutMs: ah.cfgNum('workspace_reuse.op_timeout_ms') }); } catch (e) { r = null; }
  var rows = r && r.ok && !r.truncated && Array.isArray(r.rows) ? r.rows : null;
  if (rows === null) lk.dead = true;
  return rows;
}

// The checkout path inside a worktree id (`<repo id>::<path>`), '' when it has none.
function wrIdPath(id) {
  var sep = wrCfg('worktree_id_sep'), at = typeof id === 'string' ? id.indexOf(sep) : -1;
  return at > 0 ? id.slice(at + sep.length) : '';
}

// The poller's finished-checkout record (root -> { branch, head, ... }): an object, or null when it is missing or unreadable.
function wrFinishedAll(home) {
  var rec = wrJson(home + '/' + ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + wrCfg('finished_dir') + '/' + ah.cfg('github_rt.files').finished);
  return wrIsObj(rec) ? rec : null;
}

function wrEntry(fins, path) {
  var e = fins[path];
  return wrIsObj(e) && typeof e.head === 'string' && e.head !== '' ? e : null;
}

// True when `cwd` is the checkout `path` or inside it.
function wrWithin(cwd, path) { return cwd === path || cwd.indexOf(path + '/') === 0; }

// False when a submodule of the checkout that is on a branch has no finished record at its own HEAD (its pull request is still open or
// unseen: the superproject is not finished); true otherwise. A detached or unreadable submodule is not judged.
function wrSubsFinished(path, fins) {
  var text = ah.fs.readText(path + '/' + wrCfg('gitmodules_file'), ah.cfgNum('workspace_reuse.git_read_max'));
  if (text === null) return true;
  var key = wrCfg('gitmodules_path_key'), lines = text.split(/\r\n|\r|\n/);
  for (var i = 0; i < lines.length; i++) {
    var eqAt = lines[i].indexOf(wrCfg('flag_eq'));
    if (eqAt < 0 || lines[i].slice(0, eqAt).trim() !== key) continue;
    var rel = lines[i].slice(eqAt + 1).trim(), sub = path + '/' + rel;
    if (rel === '' || rel.indexOf('..') >= 0) continue;
    var br = wrBranch(sub);
    if (br === null || br === wrCfg('git_detached_name')) continue;
    var head = wrHead(sub), e = wrEntry(fins, sub);
    if (head === null || e === null || e.head !== head || e.branch !== br || !wrOwnCommit(sub, head)) return false;
  }
  return true;
}

// Orca targets (no mesh row): 'done_merged' when the target's checkout is a finished one, 'reply' when it is finished but may be
// answered, '' when it is not provably finished (the unknowns are counted). `reply`: every send to it is a question or an answer.
function wrOrcaVerdict(home, sum, target, reply, cwd, lk) {
  var fins = wrFinishedAll(home);
  if (fins === null) { wrUnknown('not_merged'); return ''; }
  // only a linked checkout other than the sender's own can be finished for this guard: a main checkout (dev after a merge) never is
  var cands = Object.keys(fins).filter(function (k) { return wrEntry(fins, k) !== null && !wrIsMain(k) && !wrWithin(cwd, k); });
  if (cands.length === 0) { wrUnknown('not_merged'); return ''; }
  var path = '', agents = null, rows;
  if (wrIdPath(target) !== '') path = wrIdPath(target);
  else if (ah.path.isAbsolute(target)) path = target;
  else {
    var pre = wrCfg('chat_id_prefix'), chat = target.indexOf(pre) === 0 ? target.slice(pre.length) : target;
    agents = wrList(wrCfg('op_agent_list'), lk);
    if (agents !== null) {
      var a = agents.filter(function (r) { return wrIsObj(r) && r.session_id === chat; })[0];
      if (a !== undefined) path = wrIdPath(a.worktree_id);
    }
    if (path === '') {
      rows = wrList(wrCfg('op_terminal_list'), lk);
      var t = rows === null ? undefined : rows.filter(function (r) { return wrIsObj(r) && r.handle === target; })[0];
      if (t !== undefined) path = typeof t.worktree_path === 'string' && t.worktree_path !== '' ? t.worktree_path : wrIdPath(t.worktree_id);
    }
  }
  if (path === '') { wrUnknown(lk.dead ? 'no_state' : 'no_row'); return ''; }
  if (cands.indexOf(path) < 0) { wrUnknown(wrEntry(fins, path) === null ? 'not_merged' : 'main_checkout'); return ''; }
  var fin = wrEntry(fins, path), head = wrHead(path);
  if (head === null) { wrUnknown('no_head'); return ''; }
  if (head !== fin.head) { wrUnknown('head_moved'); return ''; }
  var br = wrBranch(path);
  if (br === null || fin.branch !== br || !wrOwnCommit(path, head)) { wrUnknown('branch_moved'); return ''; }
  if (!wrSubsFinished(path, fins)) { wrUnknown('submodule_open'); return ''; }
  if (wrAsked(wrIsObj(sum.workspaces) ? sum.workspaces : {}, target) || reply) return 'reply';
  if (agents === null) agents = wrList(wrCfg('op_agent_list'), lk);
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
  var targets = [], carries = {}, seen = 0, max = ah.cfgNum('workspace_reuse.max_commands');
  var readings = shellScan.readings(cmd);
  for (var ri = 0; ri < readings.length && seen < max; ri++) {
    var cmds = laneWaste.commandsAll(roles.heredocSplit(readings[ri]).text, 0);
    for (var ci = 0; ci < cmds.length && seen < max; ci++, seen++) {
      var w = cmds[ci].words;
      if (w.length === 0 || !wrIsSend(w)) continue;
      var sc = wrScan(w, cwd);
      if (sc.exempt) continue;
      sc.ids.forEach(function (t) {
        if (targets.indexOf(t) < 0) targets.push(t);
        if (!sc.reply) carries[t] = true; // one send of new work to the target is enough to judge it
      });
    }
  }
  if (targets.length === 0) return 'allow';
  var key = ah.mesh.contextKey(cwd), sum = null, lk = { dead: false };
  if (key) sum = wrJson(home + '/' + ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + wrCfg('summary_ext'));
  if (!wrIsObj(sum)) { wrUnknown('no_summary'); sum = {}; }
  for (var ti2 = 0; ti2 < targets.length; ti2++) {
    var v = wrVerdict(sum, targets[ti2], carries[targets[ti2]] !== true, cwd);
    if (v === null) v = wrOrcaVerdict(home, sum, targets[ti2], carries[targets[ti2]] !== true, cwd, lk);
    if (v === 'reply') { ah.metric('workspace_reuse_reply_allowed', []); continue; }
    if (v === '') continue;
    var arch = v === 'archived';
    ah.metric('workspace_reuse_blocked', ['reason', arch ? wrCfg('metric_archived_reason') : wrCfg('metric_blocked_reason')]);
    var why = arch ? wrCfg('why_archived') : wrCfg('why_done_merged');
    var what = text.render(wrCfg('msg_block_what'), { target: targets[ti2], why: why });
    var instead = text.render(wrCfg('msg_block_instead'), { prefix: wrCfg('answer_prefix') });
    return { block: text.message('block', wrCfg('guard_name'), { what: what, why: '', instead: instead }) };
  }
  return 'allow';
}
