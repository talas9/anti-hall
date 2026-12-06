// check = "uncommitted-guard" (PreToolUse on Edit, Write, MultiEdit, NotebookEdit and apply_patch; engine-only, no Node twin). GH #270:
// a SUBAGENT's worktree may hold only git.max_uncommitted_lines uncommitted lines (insertions plus deletions against HEAD, plus the lines
// of untracked files). Past git.soft_uncommitted_lines it is warned; past the hard line its edit is blocked with "commit first". The
// main session (no agent_id in the payload) is never judged. GH #1297: on PostToolUse of a task update that completes a task, a subagent
// whose edited files hold uncommitted lines is told once per task to commit (never blocked). The count is cached per directory for uncommitted.cache_ttl_ms, but only
// while it is under the soft line: a count at or over a line is re-read before it blocks or warns, so a commit lifts the block at once.
// Every name, number, argument and text is in uncommitted_guard.toml. A failure of this script allows (script.failure_mode_by_check).
'use strict';

function ugGit(dir, argv, paths) {
  var args = [];
  argv.forEach(function (a) { if (a === '{paths}') args = args.concat(paths); else args.push(a.replace('{dir}', dir)); });
  var r = ah.exec(ah.cfg('git.git_binary'), args, { timeoutMs: ah.cfgNum('uncommitted.git_timeout_ms') });
  return r === null || r.status !== 0 || r.truncated ? null : r.stdout;
}

function ugNum(re, text) {
  var m = new RegExp(re).exec(text);
  return m === null ? 0 : parseInt(m[1], 10);
}

// The uncommitted lines of `paths` (the files THIS agent edited) in the checkout around `dir` (counted from its top level), or null when git cannot say (not a repository,
// no commit yet). Other agents' lines in the same shared tree are never counted.
function ugCount(dir, paths) {
  if (paths.length === 0) return 0;
  // the paths are relative to the repository top level (ugInside), so git runs from the top: from a subdirectory the pathspecs would miss
  var top = ugTop(dir);
  if (top === '') return null;
  dir = top;
  var stat = ugGit(dir, ah.cfg('uncommitted.argv_diff'), paths);
  if (stat === null) return null;
  var lines = ugNum(ah.cfg('uncommitted.insertions_re'), stat) + ugNum(ah.cfg('uncommitted.deletions_re'), stat);
  var list = ugGit(dir, ah.cfg('uncommitted.argv_untracked'), paths);
  if (list === null) return lines;
  var files = list.split('\n').filter(function (f) { return f !== ''; }), maxFiles = ah.cfgNum('uncommitted.max_untracked_files');
  var maxRead = ah.cfgNum('uncommitted.untracked_read_max'), unread = ah.cfgNum('uncommitted.lines_per_unread_file');
  for (var i = 0; i < files.length; i++) {
    var abs = ah.path.join(dir, files[i]), size = i < maxFiles ? ah.fs.size(abs) : null, body = size !== null && size <= maxRead ? ah.fs.readText(abs) : null;
    lines += body === null ? unread : body.split('\n').length - (body.slice(-1) === '\n' ? 1 : 0);
  }
  return lines;
}

// The absolute path `f` names (resolved against `dir`), with symlinks followed: for a file that does not exist yet its directory is
// resolved instead, so a new file under a symlinked directory is judged by where it really lands.
function ugResolve(f, dir) {
  var abs = f.charAt(0) === '/' ? ah.path.resolveAbs(f) : ah.path.resolve(dir, f), real = ah.fs.realpath(abs);
  if (real !== null) return real;
  var cut = abs.lastIndexOf('/'), parent = ah.fs.realpath(cut > 0 ? abs.slice(0, cut) : '/');
  return parent === null ? abs : (parent === '/' ? '' : parent) + abs.slice(cut);
}

// `abs` made relative to the repository top level `top`, or '' when it lies outside it: a file outside the repository (a scratchpad, a
// memory file, a sibling checkout) is not part of this worktree's count and would make `git diff -- <path>` fail for every path.
function ugInside(abs, top) {
  return top !== '' && abs.indexOf(top + '/') === 0 ? abs.slice(top.length + 1) : '';
}

function ugTop(dir) {
  var out = ugGit(dir, ah.cfg('uncommitted.argv_toplevel'), []);
  if (out === null) return '';
  var t = out.split('\n')[0];
  return t === '' ? '' : (ah.fs.realpath(t) || t);
}

// The repository-relative files the call writes that are not known yet: the first of uncommitted.path_keys that holds a string for an
// edit tool, the files a Bash command writes by name (wd.bashWrites; one it cannot name counts nothing) for Bash.
function ugTargets(p, dir) {
  var raw = [];
  var inp = p.tool_input !== null && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (p.tool_name === ah.cfg('uncommitted.bash_tool')) {
    var cmd = typeof inp.command === 'string' ? inp.command : '';
    if (cmd !== '') wd.bashWrites(cmd, { cwd: dir }, 0).forEach(function (w) { if (w.abs) raw.push(w.abs); });
  } else {
    var keys = ah.cfg('uncommitted.path_keys');
    for (var i = 0; i < keys.length; i++) { var f = inp[keys[i]]; if (typeof f === 'string' && f !== '') { raw.push(f); break; } }
  }
  if (raw.length === 0) return [];
  var top = ugTop(dir), out = [];
  raw.forEach(function (f) { var rel = ugInside(ugResolve(f, dir), top); if (rel !== '' && out.indexOf(rel) < 0) out.push(rel); });
  return out;
}

// Writes one agent's state file and drops the state files nobody has written for uncommitted.state_ttl_ms (agents that ended).
function ugSave(rel, obj) {
  ah.state.writeAtomic(rel, JSON.stringify(obj));
  ah.state.sweep(ah.cfg('uncommitted.state_dir'), ah.cfg('uncommitted.state_prefix'), ah.cfgNum('uncommitted.state_ttl_ms'), ah.cfgNum('uncommitted.state_sweep_max'));
}

// The task ids the agent's state file records as already nudged (GH #1297).
function ugNudged(c) {
  return c !== null && typeof c === 'object' && Array.isArray(c.nudged) ? c.nudged.filter(function (x) { return typeof x === 'string'; }) : [];
}

// GH #1297: a task marked completed while the files this agent edited hold uncommitted lines gets one commit nudge per task (an
// advisory, never a block). The task ids already nudged are kept in the agent's state file beside its paths.
function ugTaskDone(p, dir, rel, c) {
  if (!ah.settings.bool('uncommitted.sw_task_done')) return 'allow';
  var inp = p.tool_input !== null && typeof p.tool_input === 'object' ? p.tool_input : {};
  var status = typeof inp[ah.cfg('uncommitted.task_status_key')] === 'string' ? jx.asciiLower(inp[ah.cfg('uncommitted.task_status_key')]) : '';
  if (ah.cfg('uncommitted.task_done_statuses').indexOf(status) < 0) return 'allow';
  var rawId = inp[ah.cfg('uncommitted.task_id_key')], taskId = rawId === undefined || rawId === null ? '' : String(rawId);
  if (taskId === '' || c === null || typeof c !== 'object') return 'allow';
  var nudged = ugNudged(c);
  if (nudged.indexOf(taskId) >= 0) return 'allow';
  var paths = Array.isArray(c.paths) ? c.paths.filter(function (x) { return typeof x === 'string' && x.charAt(0) !== '/'; }) : [];
  var lines = ugCount(dir, paths);
  if (lines === null || lines < ah.cfgNum('uncommitted.task_done_min_lines')) return 'allow';
  c.nudged = nudged.concat([taskId]).slice(-ah.cfgNum('uncommitted.task_nudged_max'));
  ugSave(rel, c);
  var event = typeof p.hook_event_name === 'string' && p.hook_event_name !== '' ? p.hook_event_name : ah.cfg('uncommitted.event');
  return { advisory: text.advisoryJson(event, text.render(ah.cfg('uncommitted.msg_task_done'), { task: taskId, lines: String(lines) })) };
}

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  var id = p[ah.cfg('uncommitted.agent_field')], dir = typeof p.cwd === 'string' ? p.cwd : '';
  if (typeof id !== 'string' || id === '' || dir === '' || !ah.path.isAbsolute(dir)) return 'allow';
  if (!ah.settings.bool('uncommitted.sw') || ah.settings.skipped(ah.cfg('uncommitted.guard_name'))) return 'allow';
  // the count is per agent: only the paths this agent edited, kept in its own state file (agent id and directory)
  var rel = ah.cfg('uncommitted.state_dir') + '/' + ah.cfg('uncommitted.state_prefix') + ah.fnv(dir + '\n' + id) + ah.cfg('uncommitted.state_ext'), now = ah.clock.now(), c = null, raw = ah.state.readText(rel);
  if (raw !== null) { try { c = JSON.parse(raw); } catch (e) { c = null; } }
  // GH #1297: a task update is judged only for the completion nudge; it leaves here and never reaches the block below
  if (p.tool_name === ah.cfg('uncommitted.task_tool')) return ugTaskDone(p, dir, rel, c);
  var hard = ah.cfgNum('git.max_uncommitted_lines'), soft = ah.cfgNum('git.soft_uncommitted_lines');
  if (hard === 0 && soft === 0) return 'allow';
  // an absolute entry is a path outside the repository (an earlier version stored those): it would fail git for the whole count
  var known = c !== null && typeof c === 'object' && Array.isArray(c.paths) ? c.paths.filter(function (x) { return typeof x === 'string' && x.charAt(0) !== '/'; }) : [];
  var added = ugTargets(p, dir).filter(function (t) { return known.indexOf(t) < 0; }), isNew = added.length > 0;
  var counted = known; // the files edited BEFORE this call: a file this call is about to touch is not blamed on the agent until it has edited it
  if (isNew) known = known.concat(added).slice(-ah.cfgNum('uncommitted.max_paths'));
  // a Bash call only records the files it writes: it is never warned or blocked (a commit must stay possible)
  if (p.tool_name === ah.cfg('uncommitted.bash_tool')) {
    if (isNew) ugSave(rel, { ts: 0, lines: c !== null && typeof c.lines === 'number' ? c.lines : 0, warned: c !== null && typeof c.warned === 'number' ? c.warned : 0, paths: known, nudged: ugNudged(c) });
    return 'allow';
  }
  if (!isNew && c !== null && typeof c === 'object' && typeof c.ts === 'number' && typeof c.lines === 'number' && now - c.ts <= ah.cfgNum('uncommitted.cache_ttl_ms')
      && c.lines < Math.min(soft || hard, hard || soft)) return 'allow';
  var lines = ugCount(dir, counted);
  if (lines === null) return 'allow';
  var warned = c !== null && typeof c === 'object' && typeof c.warned === 'number' ? c.warned : 0;
  var warnOnly = ah.cfg('uncommitted.warn_only_agent_types').indexOf(jx.asciiLower(String(p[ah.cfg('uncommitted.agent_type_field')] || ''))) >= 0;
  var over = !warnOnly && hard > 0 && lines >= hard, warn = !over && soft > 0 && lines >= soft && now - warned > ah.cfgNum('uncommitted.soft_warn_every_ms');
  ugSave(rel, { ts: isNew ? 0 : now, lines: lines, warned: warn ? now : warned, paths: known, nudged: ugNudged(c) });
  if (over) {
    var reason = text.message('block', ah.cfg('uncommitted.guard_name'), {
      what: text.render(ah.cfg('uncommitted.msg_what'), { lines: String(lines), max: String(hard) }),
      why: ah.cfg('uncommitted.msg_why'),
      instead: ah.cfg('uncommitted.msg_instead'),
      override: ah.cfg('uncommitted.msg_override'),
    });
    // exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
    return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
  }
  if (!warn) return 'allow';
  var event = typeof p.hook_event_name === 'string' && p.hook_event_name !== '' ? p.hook_event_name : ah.cfg('uncommitted.event');
  return { advisory: text.advisoryJson(event, text.message('warn', ah.cfg('uncommitted.guard_name'), { what: text.render(ah.cfg('uncommitted.msg_soft'), { lines: String(lines), soft: String(soft), max: String(hard) }) })) };
}
