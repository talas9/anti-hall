// check = "chain-of-command-guard" (PreToolUse on Bash and on the file-edit tools). GH #1449 (T-388).
// Part 1: a Primary starts a new workspace only for a fresh task. When the new brief is part of the SAME unfinished job as a live
//   lane, the start is refused and the order names that lane's lead with the exact mail command. "Same job" is a plain rule, never a
//   reading of wording: the new brief and the live lane's working_on line share an issue, task or PR number (workspace chain_of_command.ref_re),
//   or the new brief names the lane's branch, or the new branch is the lane's branch. Anything else (a fresh task, no brief, an unreadable
//   brief) goes through; shared file paths only warn. `--override "<reason>"` lets a start through and is recorded (metric + log line);
//   `--override` with no reason is refused.
// Part 2: the Primary's own edit (Edit, Write, MultiEdit, NotebookEdit, apply_patch) of a path inside a live lane's checkout is held with
//   one order: hand it to that lead. Reading, reviewing, merging and releasing are not edits. The hold lifts, recorded, when the lead's
//   session is gone or its oldest unread direct mail has waited chain_of_command.lead_silent_ms, so the Primary is never locked out.
// "Live and unfinished" = a summary row that is not archived and whose done gate is not set. That is the exact complement of the
// finished test of workspace-reuse-guard (archived, or done and merged), so the two guards can never refuse the same request.
// Resolve the caller's checkout separately from the summary key. A registered worker retains its own checkout across cd.
// A broader lane cannot claim the Primary's files. A distinct nested lane retains its own files, even when it becomes cwd.
// When the Primary's current turn was started by the owner's own typed message, both parts let the action through (recorded; T-388,
// chain_of_command.sw_owner_lift); a subagent never inherits it.
// Orca has no done signal: its starts only warn. A child session is never touched. It fails OPEN, counting
// chain_of_command_unknown{why}, on every doubt. Known limits: a brief built from a variable or a file is not read; a write made through a
// Bash command (sed -i, a redirect) is not read as an edit here. Every word, pattern, name, limit and text is in
// engine/defaults/chain_of_command.toml.
'use strict';

function coCfg(k) { return ah.cfg('chain_of_command.' + k); }
function coIsObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }
function coUnknown(why) { ah.metric('chain_of_command_unknown', ['why', why]); }
function coWord(w) { return shellScan.basename(w).toLowerCase().replace(new RegExp(coCfg('script_ext_re')), ''); }
function coHas(words, sets) {
  var have = words.map(coWord);
  for (var i = 0; i < sets.length; i++) {
    var ok = sets[i].every(function (s) { return have.indexOf(String(s).toLowerCase()) >= 0; });
    if (ok) return sets[i];
  }
  return null;
}
function coJson(p) {
  var r = jx.read(p);
  if (r.big || r.text === undefined) return null;
  var j = jx.parse(r.text);
  return j.unsure || j.invalid ? null : j.v;
}
function coCut(s) { var m = ah.cfgNum('chain_of_command.text_max'); s = typeof s === 'string' ? s : ''; return s.length > m ? s.slice(0, m) : s; }

// The value of one flag of a command (`-p text`, `--prompt=text`), or null.
function coFlag(words, flags) {
  var eq = coCfg('flag_eq'), dash = coCfg('flag_prefix');
  for (var i = 0; i < words.length; i++) {
    var w = words[i], at = w.indexOf(eq), name = at > 0 && w.charAt(0) === dash ? w.slice(0, at) : w;
    if (flags.indexOf(name) < 0) continue;
    if (at > 0 && w.charAt(0) === dash) return w.slice(at + eq.length);
    return i + 1 < words.length ? words[i + 1] : '';
  }
  return null;
}

// The issue, task and PR numbers a text names (digits only, long enough to mean something).
function coRefs(t) {
  var re = new RegExp(coCfg('ref_re'), 'gi'), min = ah.cfgNum('chain_of_command.min_ref_len'), out = [], m;
  t = coCut(t);
  while ((m = re.exec(t)) !== null) {
    if (m[1] && m[1].length >= min && out.indexOf(m[1]) < 0) out.push(m[1]);
    if (m[0] === '') re.lastIndex++;
  }
  return out;
}
function coPaths(t) { return (coCut(t).match(new RegExp(coCfg('path_re'), 'g')) || []); }

// The branch a checkout has out, from its git files (never by running git); '' when it cannot be told.
function coBranch(wt) {
  if (typeof wt !== 'string' || wt === '' || !ah.path.isAbsolute(wt)) return '';
  var max = ah.cfgNum('chain_of_command.git_read_max'), dot = wt + '/' + coCfg('git_file'), st = ah.fs.lstat(dot), gitdir;
  if (st === null) return '';
  if (st.kind === 'dir') gitdir = dot;
  else {
    var line = ah.fs.readText(dot, max), pre = coCfg('git_gitdir_prefix');
    if (line === null || line.trim().indexOf(pre) !== 0) return '';
    var g = line.trim().slice(pre.length).trim();
    gitdir = ah.path.isAbsolute(g) ? g : ah.path.join(wt, g);
  }
  var head = ah.fs.readText(gitdir + '/' + coCfg('git_head_file'), max), rp = coCfg('git_ref_prefix');
  if (head === null || head.trim().indexOf(rp) !== 0) return '';
  return head.trim().slice(rp.length).trim();
}

// The checkout a directory is in (its own work tree, real path), '' when it cannot be told.
function coTop(dir) {
  if (typeof dir !== 'string' || dir === '' || !ah.path.isAbsolute(dir)) return '';
  var c = ah.repo.context(dir);
  var t = c && !c.unsure && typeof c.toplevel === 'string' && c.toplevel !== '' ? c.toplevel : dir;
  var r = ah.fs.realpath(t);
  return (r === null ? t : r).replace(/\/+$/, '');
}

// The common Git directory selects the summary. It does not identify the caller:
// a registered worker can share that directory with the Primary.
function coSummaryRoot(p, idn, cwd) {
  if (!idn || !idn.main) return cwd;
  // A nested repo may itself be inside a lane clone. Walk strictly outward
  // through Git roots until a linked worktree or a registered clone identifies the project.
  var inner = idn;
  while (inner.top && inner.top === inner.main) {
    var parent = inner.top.slice(0, inner.top.lastIndexOf('/'));
    var outer = parent && ah.mesh.ident(parent);
    if (!outer || !outer.main || !outer.top || !coUnder(parent, outer.top)) break;
    if (outer.top !== outer.main) return outer.main;
    var sum = coSummary(p, outer.main, true);
    if (sum && coIsObj(sum.workspaces) && Object.keys(sum.workspaces).some(function (id) {
      var row = sum.workspaces[id];
      return coIsObj(row) && coTop(row.worktreePath) === inner.top;
    })) return outer.main;
    inner = outer;
  }
  return idn.main;
}
// A served workspace, stable project directory or matching session survives a cd.
// Without one, an external linked checkout with its own registration is a worker.
// A nested lane with no caller signal retains the enclosing project's anchor (#1490).
function coCaller(rows, sessions, project, here, root) {
  var workspace = spawn.selfIdServed(ah.cfg('devswarm_role.builder_env'));
  if (workspace) {
    for (var i = 0; i < rows.length; i++) if (rows[i].id === workspace) return coTop(rows[i].wt);
  }
  if (project && project.top) return project.top;
  if (sessions.length > 1) {
    // Cwd can disambiguate external checkouts, but a shared session is not a
    // positive signal for a nested lane. Apply the same enclosing-root rule below.
    if (!here || !here.top || !sessions.some(function (lane) { return coTop(lane.wt) === here.top; })) return null;
    return coUnder(here.top, root) ? root : here.top;
  }
  if (sessions.length === 1) {
    var registered = ah.mesh.ident(sessions[0].wt);
    if (registered && registered.top) return registered.top;
  }
  if (!here || !here.top) return root;
  var local = rows.filter(function (lane) { return coTop(lane.wt) === here.top; });
  if (!local.length) return root;
  // A UUID and a null session describe a registration, not the caller. A cd into a
  // nested worktree cannot change the enclosing identity without a positive signal above.
  if (here.top !== root) return coUnder(here.top, root) ? root : here.top;
  // An external clone owns a distinct Git key. Its own summary may still
  // register the main checkout. Require a unique, path-verified partition,
  // not a guessed row name or the first entry in the summary.
  if (!local.some(function (lane) { return lane.id === here.own; })) {
    var mains = rows.filter(function (lane) {
      if (lane.id.indexOf(ah.cfg('mesh_write.primary_prefix')) !== 0) return false;
      var idn = ah.mesh.ident(lane.wt);
      return idn && idn.top && idn.top === idn.main && !coUnder(idn.top, here.top) && lane.id === idn.own;
    });
    if (mains.length > 1) return null;
    // Like a linked worker, a registered clone with no session keeps its own checkout.
    if (mains.length === 1 && local.every(function (lane) { return !!lane.row.sessionId; })) return coTop(mains[0].wt);
  }
  return root;
}
function coContext(p) {
  var cwd = typeof p.cwd === 'string' ? p.cwd : '';
  if (!cwd || !ah.path.isAbsolute(cwd)) return null;
  var dir = ah.env.get(ah.cfg('mesh_write.env_project_dir'));
  var project = dir && ah.path.isAbsolute(dir) ? ah.mesh.ident(dir) : null;
  var here = project && project.top ? project : ah.mesh.ident(cwd);
  var root = coSummaryRoot(p, here, cwd), sum = coSummary(p, root);
  if (!sum) return null;
  var rows = coRows(sum), live = rows.filter(function (lane) { return lane.live; });
  if (!live.length) return null;
  var sid = typeof p.session_id === 'string' ? p.session_id : '';
  var sessions = rows.filter(function (lane) { return sid !== '' && lane.row.sessionId === sid; });
  var top = coCaller(rows, sessions, project, here, root);
  if (!top) { coUnknown('ambiguous_identity'); return null; }
  var idn = ah.mesh.ident(top);
  var self = { own: idn && idn.own, sid: sessions.length === 1 ? sid : '', top: coTop(top) };
  return { top: top, live: live.filter(function (lane) { return !coIsSelf(self, lane.id, lane.row); }) };
}
function coIsSelf(self, id, r) {
  if (self.own !== '' && id === self.own) return true;
  if (self.sid !== '' && r.sessionId === self.sid) return true;
  return self.top !== '' && coTop(r.worktreePath) === self.top;
}

// Completion changes which work is protected, never who is making the call.
function coRows(sum) {
  var ws = coIsObj(sum.workspaces) ? sum.workspaces : {}, arch = Array.isArray(sum.archivedRegistryRows) ? sum.archivedRegistryRows : [], out = [];
  Object.keys(ws).forEach(function (k) {
    var r = ws[k];
    if (!coIsObj(r) || typeof r.worktreePath !== 'string' || r.worktreePath === '') return;
    var id = String(r.id === undefined ? k : r.id);
    var archived = arch.some(function (a) { return coIsObj(a) && (a.id === id || (r.sessionId && a.sessionId === r.sessionId)); });
    var done = coIsObj(r.gates) && r.gates.done === true;
    out.push({ id: id, row: r, wt: r.worktreePath, live: !archived && !done });
  });
  return out;
}

function coSummary(p, cwd, probe) {
  var home = hookProc.home(p);
  if (home === null || cwd === '' || !ah.path.isAbsolute(cwd)) return null;
  var key = ah.mesh.contextKey(cwd);
  if (!key) { if (!probe) coUnknown('no_summary'); return null; }
  var sum = coJson(home + '/' + ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + coCfg('summary_ext'));
  if (!coIsObj(sum)) { if (!probe) coUnknown('no_summary'); return null; }
  return sum;
}

// The owner lift (T-388): the Primary's CURRENT turn was started by the owner's own typed message (ahHost.ownerTurn: the owner-force
// consent record, still the session's latest turn). Asked only when the guard is about to hold; counted and logged when it lifts.
function coOwnerLift(p, what) {
  if (!ah.settings.bool('chain_of_command.sw_owner_lift') || coordinator.subagentByPayload(p)) return false;
  var sid = typeof p.session_id === 'string' ? p.session_id : '', t = null;
  if (sid === '') return false;
  try { t = JSON.parse(ahHost.ownerTurn(sid)); } catch (e) { t = null; }
  if (typeof t !== 'string') return false;
  ah.metric('chain_of_command_passed', ['why', 'owner']);
  ah.log(coCfg('log_kind'), 'owner ' + what);
  return true;
}

function coMail(lead) { return text.render(coCfg('mail_cmd'), { lead: lead }); }
function coBlock(what, instead) { return { block: text.message('block', coCfg('guard_name'), { what: what, why: '', instead: instead }) }; }

// The lead is not answering: its session is gone, or its oldest unread direct mail has waited past the limit. '' when it is answering.
function coSilent(lane) {
  var r = lane.row, sid = typeof r.sessionId === 'string' ? r.sessionId : '';
  if (sid !== '' && ah.mesh.sessionAlive(sid) === false) return 'lead_dead';
  var ts = Number(r.oldestDirectUnreadTs), lim = ah.cfgNum('chain_of_command.lead_silent_ms');
  if (Number(r.directUnread) > 0 && isFinite(ts) && ts > 0 && ah.clock.now() - ts >= lim) return 'lead_silent';
  return '';
}

// Part 1: one start command (words), its target.
function coSpawn(p, words, verb, warnOnly) {
  var brief = coFlag(words, coCfg('prompt_flags'));
  var ov = coFlag(words, [coCfg('override_flag')]);
  var ctx = coContext(p);
  if (!ctx || !ctx.live.length) return null;
  var live = ctx.live;
  var last = verb[verb.length - 1].toLowerCase(), branch = '';
  for (var i = 0; i < words.length; i++) {
    if (coWord(words[i]) === last) { var n = words[i + 1]; if (typeof n === 'string' && n.charAt(0) !== coCfg('flag_prefix')) branch = n; break; }
  }
  var refs = coRefs(brief === null ? '' : brief), paths = coPaths(brief === null ? '' : brief), hit = null, shared = [];
  for (var j = 0; j < live.length; j++) {
    var lane = live[j], says = coCut(lane.row.working_on), lb = coBranch(lane.wt), why = '';
    var lr = coRefs(says), common = refs.filter(function (x) { return lr.indexOf(x) >= 0; });
    if (common.length > 0) why = text.render(coCfg('why_ref'), { ref: common[0] });
    else if (branch !== '' && lb === branch) why = text.render(coCfg('why_branch'), { branch: branch });
    else if (lb !== '' && brief !== null && brief.indexOf(lb) >= 0) why = text.render(coCfg('why_branch'), { branch: lb });
    if (why !== '' && hit === null) hit = { lane: lane, why: why };
    if (paths.some(function (x) { return says.indexOf(x) >= 0; })) shared.push(lane.id);
  }
  if (hit !== null && !warnOnly) {
    if (coOwnerLift(p, hit.lane.id)) return null;
    if (ov !== null) {
      if (String(ov).trim() === '' || String(ov).charAt(0) === coCfg('flag_prefix')) {
        ah.metric('chain_of_command_blocked', ['part', 'override_no_reason']);
        var flag = coCfg('override_flag');
        return coBlock(text.render(coCfg('msg_noreason_what'), { flag: flag }), text.render(coCfg('msg_noreason_instead'), { flag: flag }));
      }
      ah.metric('chain_of_command_passed', ['why', 'override']);
      ah.log(coCfg('log_kind'), 'override ' + hit.lane.id + ': ' + coCut(String(ov)).slice(0, 200));
      return null;
    }
    ah.metric('chain_of_command_blocked', ['part', 'spawn']);
    return coBlock(text.render(coCfg('msg_spawn_what'), { lead: hit.lane.id, why: hit.why }),
      text.render(coCfg('msg_spawn_instead'), { cmd: coMail(hit.lane.id), flag: coCfg('override_flag') }));
  }
  if (shared.length > 0) return { advisory: text.advisoryJson('PreToolUse', text.render(coCfg('msg_warn'), { list: shared.slice(0, 5).join(', ') })) };
  return null;
}

function coEditPaths(p) {
  var tool = p.tool_name, ti = coIsObj(p.tool_input) ? p.tool_input : {}, out = [];
  if (coCfg('edit_tools').indexOf(tool) >= 0) {
    var f = typeof ti.file_path === 'string' ? ti.file_path : (typeof ti.notebook_path === 'string' ? ti.notebook_path : '');
    if (f !== '') out.push(f);
  } else if (tool === coCfg('patch_tool')) {
    var body = coCut(typeof ti.command === 'string' ? ti.command : (typeof ti.input === 'string' ? ti.input : '')), re = new RegExp(coCfg('patch_path_re'), 'gm'), m;
    while ((m = re.exec(body)) !== null) { out.push(m[1].trim()); if (m[0] === '') re.lastIndex++; }
  }
  return out;
}

// New files often have no existing parent below the checkout. Resolve the
// longest existing prefix so aliases compare in the same space as git tops.
function coCanonical(f) {
  var path = ah.path.resolveAbs(f), dir = path;
  while (dir !== '') {
    var real = ah.fs.realpath(dir);
    if (real !== null) return real + path.slice(dir.length);
    dir = dir.slice(0, dir.lastIndexOf('/'));
  }
  return path;
}
function coUnder(f, root) { return f === root || f.indexOf(root + '/') === 0; }

// The caller's own checkout as its git top and as a real path (both, so a path given either way is matched).
function coOwnRoots(cwd) {
  if (typeof cwd !== 'string' || cwd === '' || !ah.path.isAbsolute(cwd)) return [];
  var c = ah.repo.context(cwd), out = [];
  if (!c || c.unsure || typeof c.toplevel !== 'string' || c.toplevel === '') return out;
  [c.toplevel, ah.fs.realpath(c.toplevel)].forEach(function (r) {
    if (typeof r === 'string' && r !== '') { r = r.replace(/\/+$/, ''); if (out.indexOf(r) < 0) out.push(r); }
  });
  return out;
}
// Whether an absolute path is under one of the exempt folders (chain_of_command.exempt_rel) of the caller's own checkout.
function coExempt(f, roots) {
  var rels = coCfg('exempt_rel');
  for (var i = 0; i < roots.length; i++) {
    if (f.indexOf(roots[i] + '/') !== 0) continue;
    var rel = f.slice(roots[i].length + 1);
    for (var j = 0; j < rels.length; j++) if (rel.indexOf(String(rels[j])) === 0) return true;
  }
  return false;
}

function coEdit(p) {
  var edits = coEditPaths(p);
  if (!edits.length) return null;
  var ctx = coContext(p);
  if (!ctx || !ctx.live.length) return null;
  var live = ctx.live, roots = coOwnRoots(ctx.top), cwd0 = p.cwd;
  var paths = edits.map(function (x) {
    var f = ah.path.isAbsolute(x) ? x : (cwd0 !== '' && ah.path.isAbsolute(cwd0) ? ah.path.join(cwd0, x) : x);
    if (!ah.path.isAbsolute(f) || f.indexOf('..') >= 0) return '';
    f = coCanonical(f);
    if (!coExempt(f, roots)) return f;
    ah.metric('chain_of_command_passed', ['why', 'own_state']);
    return null;
  }).filter(function (f) { return f !== null; });
  if (paths.length === 0) return null;
  // The nearest checkout wins. An enclosing summary row cannot own the
  // Primary's files. A real lane nested inside the Primary stays protected.
  live.forEach(function (l) { if (ah.path.isAbsolute(l.wt)) l.wt = coCanonical(l.wt); });
  live.sort(function (a, b) { return b.wt.length - a.wt.length; });
  for (var i = 0; i < paths.length; i++) {
    var f = paths[i];
    if (!f) { coUnknown('odd_path'); continue; }
    for (var j = 0; j < live.length; j++) {
      var wt = live[j].wt;
      if (!coUnder(f, wt)) continue;
      if (roots.some(function (root) { return coUnder(f, root) && coUnder(root, wt); })) continue;
      var why = coSilent(live[j]);
      if (why !== '') {
        ah.metric('chain_of_command_passed', ['why', why]);
        ah.log(coCfg('log_kind'), why + ' ' + live[j].id);
        return null;
      }
      if (coOwnerLift(p, live[j].id)) return null;
      ah.metric('chain_of_command_blocked', ['part', 'edit']);
      return coBlock(text.render(coCfg('msg_edit_what'), { path: f, lead: live[j].id }), text.render(coCfg('msg_edit_instead'), { cmd: coMail(live[j].id) }));
    }
  }
  return null;
}

function decide(p) {
  if (!coIsObj(p) || typeof p.tool_name !== 'string') return null;
  if (ah.settings.skipped(coCfg('guard_name')) || !ah.settings.bool('chain_of_command.sw_main')) return 'allow';
  var childEnv = ah.env.get(coCfg('child_env'));
  if (childEnv !== null && childEnv.trim() !== '') return 'allow'; // a child workspace is not a Primary
  var r;
  if (p.tool_name === 'Bash') {
    var ti = p.tool_input, cmd = coIsObj(ti) && typeof ti.command === 'string' ? ti.command : '';
    if (cmd === '') return 'allow';
    var readings = shellScan.readings(cmd), seen = 0, max = ah.cfgNum('chain_of_command.max_commands'), adv = null;
    for (var ri = 0; ri < readings.length && seen < max; ri++) {
      var cmds = laneWaste.commandsAll(roles.heredocSplit(readings[ri]).text, 0);
      for (var ci = 0; ci < cmds.length && seen < max; ci++, seen++) {
        var w = cmds[ci].words, set = w.length === 0 ? null : coHas(w, coCfg('spawn_sets')), warn = false;
        if (set === null && w.length > 0) { set = coHas(w, coCfg('warn_sets')); warn = set !== null; }
        if (set === null) continue;
        r = coSpawn(p, w, set, warn);
        if (r !== null && r.block !== undefined) return r;
        if (r !== null && adv === null) adv = r;
      }
    }
    return adv === null ? 'allow' : adv;
  }
  r = coEdit(p);
  return r === null ? 'allow' : r;
}
