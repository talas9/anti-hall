// check = "push-cadence" (PreToolUse on Bash; warns, and holds only a push to a denylisted branch). GH #1297 part B.
//   1. a push to a branch whose PR is open is counted from local state; past push_cadence.max_pushes_per_pr, or within
//      push_cadence.min_gap_s of the previous push to that branch, one warning asks the agent to batch commits locally;
//   2. `gh pr create` / `gh pr ready` warn when the branch diff against its base has more than push_cadence.pr_size_max_lines
//      changed non-test lines (push_cadence.test_globs);
//   3. push_cadence.branch_rules: a list of "<glob> <max> <window_s>" strings, a push that exceeds one warns (default empty);
//   4. push_cadence.deny_branches: globs of branches agents never push to (default empty): such a push is held;
//   5. counters (push_cadence_push, _warned, _denied, _pr_pushes, _pr_size): pushes by kind, warnings by rule, the n-th push of a PR, PR size at create.
// A push to a branch with no open PR is never PR churn (it only feeds rule 3). A PR is open when the GitHub realtime poller's local
// state says so, or when this check saw `gh pr create` for the branch and no merge/close since (push_cadence.pr_flag_ttl_ms); no
// network is used. Pushes made while a marker listed in push_cadence.exempt_markers is fresh are neither warned nor counted.
// Every threshold is read with `ah.cfgProject`, so a repo may tighten it in <root>/.anti-hall/engine.toml (layers.project_settings).
// Commands are read with laneWaste.commands after heredoc bodies are blanked (quotes removed, wrappers and `sh -c` scripts followed;
// xargs and find -exec are unwrapped too), so a quoted branch, `/usr/bin/git` and `bash -c 'git push'` are seen. A push is judged on
// its own directory (`cd X`, `git -C X`) AND on every directory it might run in: the union of the original directory and everything any cd/pushd/-C could reach (no cd semantics are modelled, a `cd X && git push origin HEAD` from a denied-branch checkout is held), and
// with a denylist set a command left with an unclosed quote is held.
// Known limits: a git alias (`git p`) and a push made through `gh api` or a script file are not detected. The HEAD-parsing and
// branch-name keys are the merge_side_pick.* ones. Every pattern, limit and text is in engine/defaults/push_cadence.toml.
'use strict';

function isObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }
var PCK = 'push_cadence.', MSP = 'merge_side_pick.';
function pcCfg(k) { return ah.cfg(PCK + k); }
function pcLive(k) { return ah.cfgLive(PCK + k); }
function pcProj(k, cwd) { return ah.cfgProject(PCK + k, cwd); }
function mspCfg(k) { return ah.cfg(MSP + k); }

// ---- command words -----------------------------------------------------------------------------------------------------------
function pcBase(w) { return shellScan.basename(w); }
// { dirs, rest } for a `git [-C d]... push ...` command (dirs = the -C values in order, rest = the words after push), else null.
function pcGitPush(words) {
  if (pcCfg('git_words').indexOf(pcBase(words[0])) < 0) return null;
  var withVal = pcCfg('git_opts_with_value'), flag = pcCfg('git_dir_flag'), dirs = [];
  for (var i = 1; i < words.length; i++) {
    var w = words[i];
    if (withVal.indexOf(w) >= 0) { if (w === flag) dirs.push(i + 1 < words.length ? words[i + 1] : ''); i += 1; continue; }
    if (w.charAt(0) === '-') continue;
    return w === pcCfg('push_word') ? { dirs: dirs, rest: words.slice(i + 1) } : null;
  }
  return null;
}
// 'create', 'ready' or 'end' (merge/close) for a `gh pr` command, else ''.
function pcGhKind(words) {
  if (pcCfg('gh_words').indexOf(pcBase(words[0])) < 0) return '';
  var t = pcCfg('gh_words')[0] + ' ' + words.slice(1).join(' ');
  var kinds = [['create', pcCfg('gh_pr_create')], ['ready', pcCfg('gh_pr_ready')], ['end', pcCfg('gh_pr_end')]], pre = pcCfg('gh_pr_prefix');
  for (var i = 0; i < kinds.length; i++) if (ah.re.test(pre + kinds[i][1], '', t)) return kinds[i][0];
  return '';
}
// `cur` moved by `d` (a cd or -C operand): '' when either is not a plain path this can follow.
function pcMoveDir(cur, d) {
  if (typeof d !== 'string' || d === '' || cur === '' || ah.re.test(pcCfg('dynamic_path_re'), '', d)) return '';
  return ah.path.isAbsolute(d) ? d : ah.path.join(cur, d);
}
// The operand of a cd-like command, or '' when it names none.
function pcMoveOperand(words) {
  for (var i = 1; i < words.length; i++) if (words[i].charAt(0) !== '-') return words[i];
  return '';
}

// ---- which checkout and branch -----------------------------------------------------------------------------------------------
function pcCut(t, key) { var m = ah.re.find(mspCfg(key), '', t); return m === null ? t : t.slice(m[1]); }
// {gitdir, root, branch} of the checkout around `dir` ('' for each when unknown).
function pcScope(dir) {
  var none = { gitdir: '', common: '', root: '', branch: '' };
  if (typeof dir !== 'string' || dir === '' || !ah.path.isAbsolute(dir)) return none;
  var d = ah.path.resolveAbs(dir), gitdir = '', root = '';
  for (var i = 0, n = ah.cfgNum(MSP + 'git_dir_levels'); i < n && d !== ''; i++) {
    var kind = ah.fs.kind(ah.path.join(d, ah.cfg('taskkit.git_entry')));
    if (kind === 'dir') { gitdir = ah.path.join(d, ah.cfg('taskkit.git_entry')); root = d; break; }
    if (kind === 'file') {
      var t = ah.fs.readText(ah.path.join(d, ah.cfg('taskkit.git_entry')), ah.cfgNum(MSP + 'git_file_max'));
      var m = t === null ? null : ah.re.find(mspCfg('gitdir_line_re'), 'm', t);
      if (m === null) return none;
      var g = pcCut(t.slice(m[0], m[1]), 'gitdir_prefix').trim();
      gitdir = ah.path.isAbsolute(g) ? g : ah.path.join(d, g); root = d;
      break;
    }
    if (kind !== null) return none;
    var up = d.lastIndexOf('/');
    d = up <= 0 ? (d === '/' ? '' : '/') : d.slice(0, up);
  }
  if (gitdir === '') return none;
  var head = ah.fs.readText(ah.path.join(gitdir, 'HEAD'), ah.cfgNum(MSP + 'git_file_max'));
  var r = head === null ? null : ah.re.find(mspCfg('head_ref_re'), '', head);
  // a linked worktree names the shared git directory in <gitdir>/commondir: its branches' push records are one, not one per worktree
  var cd = ah.fs.readText(ah.path.join(gitdir, pcCfg('commondir_file')), ah.cfgNum(MSP + 'git_file_max')), common = gitdir;
  if (cd !== null && cd.trim() !== '') common = ah.path.resolveAbs(ah.path.join(gitdir, cd.trim()));
  var real = ah.fs.realpath(common);
  return { gitdir: gitdir, common: real === null ? common : real, root: root,
    branch: r === null ? '' : pcCut(head.slice(r[0], r[1]), 'head_ref_prefix') };
}
// The branches a push names (rest = the words after `push`): {names, unknown, unscoped}. unknown = an argument this cannot read (a ref that is not a plain
// branch, an option with a separate value): nothing is counted. unscoped = --all/--mirror style (push_cadence.deny_unscoped_re).
function pcPushInfo(rest, current) {
  var args = [], out = { names: [], unknown: false, unscoped: false }, withVal = pcCfg('push_opts_with_value');
  for (var j = 0; j < rest.length; j++) {
    var a = rest[j];
    if (ah.re.test(pcCfg('deny_unscoped_re'), '', a)) out.unscoped = true;
    if (ah.re.test(pcCfg('push_unknown_opts_re'), '', a)) { out.unknown = true; continue; }
    if (withVal.indexOf(a) >= 0) { j += 1; continue; }
    if (a.charAt(0) === '-') continue;
    args.push(a);
  }
  if (args.length <= 1) { if (current === '') out.unknown = true; else out.names.push(current); return out; }
  for (var k = 1; k < args.length; k++) {
    var spec = args[k].replace(/^\+/, ''), c = spec.indexOf(':'), dst = c >= 0 ? spec.slice(c + 1) : spec;
    if (dst === mspCfg('head_word')) dst = current;
    else if (dst.indexOf(mspCfg('heads_prefix')) === 0) dst = dst.slice(mspCfg('heads_prefix').length);
    if (dst === '') { out.unknown = true; continue; }
    if (!ah.re.test(mspCfg('plain_branch_re'), '', dst)) { out.unknown = true; continue; }
    out.names.push(dst);
  }
  return out;
}

// ---- globs -------------------------------------------------------------------------------------------------------------------
var PC_GLOBS = Object.create(null);
function pcGlobRe(g) {
  var r = PC_GLOBS[g];
  if (r) return r;
  var parts = [], i = 0;
  while (i < g.length) {
    var ch = g.charAt(i);
    if (ch === '*' && g.charAt(i + 1) === '*') {
      if (g.charAt(i + 2) === '/') { parts.push('(?:.*/)?'); i += 3; } else { parts.push('.*'); i += 2; }
    } else if (ch === '*') { parts.push('[^/]*'); i += 1; }
    else if (ch === '?') { parts.push('[^/]'); i += 1; }
    else { parts.push(ch.replace(/[.+^${}()|[\]\\\/]/g, '\\$&')); i += 1; }
  }
  return (PC_GLOBS[g] = new RegExp('^' + parts.join('') + '$'));
}
function pcGlobAny(globs, s) { return Array.isArray(globs) && globs.some(function (g) { return typeof g === 'string' && pcGlobRe(g).test(s); }); }

// ---- per-branch state --------------------------------------------------------------------------------------------------------
function pcLoad(raw) {
  var o = null;
  if (raw !== null) { try { o = JSON.parse(raw); } catch (e) { o = null; } }
  if (!isObj(o)) o = {};
  return { pr: +o.pr > 0 ? +o.pr : 0, count: o.count | 0, lastOpen: +o.lastOpen > 0 ? +o.lastOpen : 0,
    pushes: Array.isArray(o.pushes) ? o.pushes.filter(function (t) { return typeof t === 'number'; }) : [] };
}
function pcKey(common, branch) { return ah.sessionState.key('b-' + String(ah.fnv(common + '\n' + branch))); }
function pcSave(key, st) {
  var max = +pcCfg('push_log_max');
  ah.sessionState.update(pcCfg('state_ns'), key, function () {
    return JSON.stringify({ pr: st.pr, count: st.count, lastOpen: st.lastOpen, pushes: st.pushes.slice(-max) });
  });
}

// The poller's local view of the PR of (root, branch): {open, at} or null (no poller, no row, unreadable). Local file read only.
function pcPoller(root, branch) {
  var f = ah.cfg('github_rt.files');
  var rel = ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + f.dir + '/' + f.state;
  var t = ah.fs.readText(ah.path.join(ah.home(), rel), +pcCfg('poller_state_max_bytes'));
  if (t === null) return null;
  var o = null;
  try { o = JSON.parse(t); } catch (e) { return null; }
  var repos = isObj(o) && isObj(o.repos) ? o.repos : null;
  if (repos === null) return null;
  var keys = Object.keys(repos);
  for (var i = 0; i < keys.length; i++) {
    var r = repos[keys[i]];
    if (!isObj(r) || r.root !== root || r.branch !== branch || !isObj(r.pr) || typeof r.pr.state !== 'string') continue;
    return { open: r.pr.state === pcCfg('poller_open_word'), at: +r.last_poll_ms > 0 ? +r.last_poll_ms : 0 };
  }
  return null;
}
// Whether the PR of this branch is open now; updates `st` (flag set or cleared) for the caller to save.
function pcPrOpen(scope, branch, st, now) {
  var po = pcPoller(scope.root, branch), ttl = +pcCfg('pr_flag_ttl_ms');
  if (po !== null && po.open) { if (st.pr === 0) st.pr = now; return true; }
  if (po !== null && !po.open && po.at > st.pr) { st.pr = 0; st.count = 0; st.lastOpen = 0; return false; }
  if (st.pr > 0 && now - st.pr > ttl) { st.pr = 0; st.count = 0; st.lastOpen = 0; }
  return st.pr > 0;
}

// An exempt marker is fresh: a state-dir file named by push_cadence.exempt_markers ({session} filled in), younger than its max age.
function pcExempt(sid) {
  var marks = pcLive('exempt_markers'), now = ah.clock.now(), re = new RegExp(pcCfg('exempt_marker_re'));
  for (var i = 0; Array.isArray(marks) && i < marks.length; i++) {
    var f = typeof marks[i] === 'string' ? marks[i].trim().match(re) : null;
    if (f === null) continue;
    var at = ah.fs.mtimeMs(ah.path.join(ah.home(), f[1].split('{session}').join(sid)));
    if (at !== null && now - at <= (+f[2]) * 1000) return true;
  }
  return false;
}

// ---- counters ----------------------------------------------------------------------------------------------------------------
function pcMetric(name, labels) { if (ah.settings.bool('push_cadence.sw_metrics')) ah.metric(name, labels); }
function pcBucket(n, bounds) {
  for (var i = 0; i < bounds.length; i++) if (n <= bounds[i]) return pcCfg('bucket_le') + bounds[i];
  return pcCfg('bucket_gt') + bounds[bounds.length - 1];
}

// ---- the three rules ---------------------------------------------------------------------------------------------------------
function pcLimits(cwd) {
  return { maxPushes: +pcProj('max_pushes_per_pr', cwd), minGap: +pcProj('min_gap_s', cwd), sizeMax: +pcProj('pr_size_max_lines', cwd),
    rules: pcProj('branch_rules', cwd), deny: pcProj('deny_branches', cwd) };
}
function pcFill(k, vars) { return text.render(pcCfg(k), vars); }

// One counted push to `branch`: the warnings it earns (strings), state saved.
function pcOnPush(scope, branch, lim, sw, sid) {
  var notes = [], now = ah.clock.now(), key = pcKey(scope.common, branch);
  // an exempt session's push is neither warned nor counted
  if (pcExempt(sid)) { pcMetric('push_cadence_push', ['kind', 'exempt']); return notes; }
  var st = pcLoad(ah.sessionState.get(pcCfg('state_ns'), key));
  st.pushes.push(now);
  if (sw.rate && Array.isArray(lim.rules)) {
    lim.rules.forEach(function (raw) {
      var r = typeof raw === 'string' ? raw.trim().match(new RegExp(pcCfg('branch_rule_re'))) : null;
      if (r === null || !pcGlobRe(r[1]).test(branch)) return;
      var span = (+r[3]) * 1000, n = st.pushes.filter(function (t) { return now - t <= span; }).length;
      if (n > +r[2]) { notes.push(pcFill('fact_rate', { branch: branch, n: n - 1, max: +r[2], window: Math.round(span / 60000) })); pcMetric('push_cadence_warned', ['rule', 'branch_rate']); }
    });
  }
  var open = pcPrOpen(scope, branch, st, now);
  if (!open) { pcMetric('push_cadence_push', ['kind', 'no_pr']); pcSave(key, st); return notes; }
  st.count += 1;
  pcMetric('push_cadence_push', ['kind', 'counted']);
  pcMetric('push_cadence_pr_pushes', ['n', pcBucket(st.count, pcCfg('push_buckets'))]);
  if (sw.cadence) {
    if (st.count > lim.maxPushes) { notes.push(pcFill('msg_count_what', { n: st.count, branch: branch, max: lim.maxPushes })); pcMetric('push_cadence_warned', ['rule', 'per_pr']); }
    var last = st.lastOpen, gap = last > 0 ? Math.round((now - last) / 1000) : -1;
    if (gap >= 0 && gap < lim.minGap) { notes.push(pcFill('fact_gap', { gap: gap, min: lim.minGap })); pcMetric('push_cadence_warned', ['rule', 'gap']); }
  }
  st.lastOpen = now;
  pcSave(key, st);
  return notes;
}

// Time left of the overall git budget of one hook run, at most one git call's own limit.
function pcLeft(until) { return Math.min(+pcCfg('git_timeout_ms'), until - ah.clock.now()); }
function pcBaseCandidates(words, dir, until) {
  var flags = pcCfg('base_flags'), eq = pcCfg('base_flag_eq'), base = '';
  for (var i = 0; i < words.length; i++) {
    if (flags.indexOf(words[i]) >= 0 && i + 1 < words.length) base = words[i + 1];
    else if (words[i].indexOf(eq) === 0) base = words[i].slice(eq.length);
  }
  var out = [];
  if (base !== '') { out.push(pcCfg('remote_prefix') + base); out.push(base); return out; }
  var left = pcLeft(until);
  if (left > 0) {
    var r = ah.exec('git', pcCfg('base_probe_args'), { cwd: dir, timeoutMs: left });
    if (r !== null && r.status === 0 && r.stdout.trim() !== '') out.push(r.stdout.trim());
  }
  return out.concat(pcCfg('base_fallbacks'));
}
// Changed non-test lines of HEAD against its base, or -1 when git cannot tell or the budget `until` (ms clock) is spent.
function pcSize(words, dir, until) {
  var cands = pcBaseCandidates(words, dir, until), globs = pcCfg('test_globs');
  for (var i = 0; i < cands.length; i++) {
    var left = pcLeft(until);
    if (left <= 0) return -1;
    var args = pcCfg('size_args').map(function (a) { return a.split('{base}').join(cands[i]); });
    var r = ah.exec('git', args, { cwd: dir, timeoutMs: left });
    if (r === null || r.status !== 0) continue;
    var total = 0;
    r.stdout.split('\n').forEach(function (l) {
      var f = l.split('\t');
      if (f.length < 3 || !/^\d+$/.test(f[0]) || !/^\d+$/.test(f[1])) return;
      if (!pcGlobAny(globs, f.slice(2).join('\t'))) total += (+f[0]) + (+f[1]);
    });
    return total;
  }
  return -1;
}

function pcHold(what) {
  pcMetric('push_cadence_denied', []);
  return { block: text.message('block', pcCfg('guard_name'), { what: what, why: '', instead: pcCfg('msg_deny_instead') }) };
}

// ---- reading the command -----------------------------------------------------------------------------------------------------
// True when a ' or " in `s` (heredoc bodies already blanked by roles.heredocSplit) is never closed: the shell reads the rest as one word, so what follows cannot be told.
function pcQuoteOpen(s) {
  for (var i = 0, n = s.length; i < n;) {
    var c = s.charAt(i);
    if (c === '\\') { i += 2; continue; }
    if (c === '#' && shellScan.commentAt(s, i)) { var nl = s.indexOf('\n', i); if (nl < 0) return false; i = nl; continue; }
    if (c === "'" || c === '"') {
      var k = i + 1;
      while (k < n && s.charAt(k) !== c) k += c === '"' && s.charAt(k) === '\\' ? 2 : 1;
      if (k >= n) return true;
      i = k + 1; continue;
    }
    i += 1;
  }
  return false;
}
// `words` and every command it runs for another: wrapper words (push_cadence.wrapper_words: xargs), `find -exec ...`, a shell's -c script.
function pcExpand(words, depth, out) {
  out.push(words);
  if (words.length === 0 || depth >= +pcCfg('expand_depth')) return;
  var sub = [], names = pcCfg('wrapper_words'), runners = pcCfg('exec_runners'), ends = pcCfg('exec_end_words');
  [laneWaste.commandAt(words, null).cands, wrapperCommands(words, 0, names, [], null).cands].forEach(function (cs) {
    for (var i = 0; i < cs.length; i++) if (cs[i].idx > 0 && cs[i].idx < words.length) sub.push(words.slice(cs[i].idx));
  });
  var base = pcBase(words[0]), flags = isObj(runners) && Array.isArray(runners[base]) ? runners[base] : null;
  for (var j = 1; flags !== null && j < words.length; j++) {
    if (flags.indexOf(words[j]) < 0) continue;
    var e = j + 1;
    while (e < words.length && ends.indexOf(words[e]) < 0) e++;
    if (e > j + 1) sub.push(words.slice(j + 1, e));
  }
  if (ah.cfg('lane_waste.shells').indexOf(base) >= 0) {
    for (var a = 1; a + 1 < words.length; a++) {
      if (!ah.re.test(ah.cfg('lane_waste.script_flag_re'), 'r', words[a])) continue;
      laneWaste.commandsAll(words[a + 1], 1).forEach(function (c) { sub.push(c.words); });
    }
  }
  sub.forEach(function (w) { pcExpand(w, depth + 1, out); });
}
// The hold for a push (rest = the words after push) judged against the denylist in `lim` at `scope`, or null.
function pcDenyHold(rest, lim, scope) {
  var info = pcPushInfo(rest, scope.branch);
  var hit = info.names.filter(function (b) { return pcGlobAny(lim.deny, b); })[0];
  if (hit !== undefined) return pcHold(pcFill('msg_deny_what', { branch: hit }));
  if (info.unscoped) return pcHold(pcCfg('fact_deny_unscoped'));
  if (info.unknown || info.names.length === 0) return pcHold(pcCfg('fact_deny_unknown'));
  return null;
}

function decide(p, opts, event) {
  if (!isObj(p) || p.tool_name !== 'Bash') return null;
  var ti = p.tool_input, cmd = isObj(ti) && typeof ti.command === 'string' ? ti.command : '';
  if (cmd === '' || ah.settings.skipped(pcCfg('guard_name'))) return 'allow';
  var sw = { cadence: ah.settings.bool('push_cadence.sw_cadence'), size: ah.settings.bool('push_cadence.sw_pr_size'),
    rate: ah.settings.bool('push_cadence.sw_branch_rate'), deny: ah.settings.bool('push_cadence.sw_deny') };
  if (!sw.cadence && !sw.size && !sw.rate && !sw.deny) return 'allow';
  if (!ah.sessionState.homeOk()) return 'allow';
  var cwd = typeof p.cwd === 'string' ? p.cwd : '', sid = typeof p.session_id === 'string' ? ah.sessionState.key(p.session_id.trim()) : '';
  // Every reading of the command (shellScan.readings) is judged; a hold on any one holds. Only the first counts pushes and PRs: the others
  // are probes that can only add a hold (`probe`), so a push is never counted twice.
  var probe = false;
  var limsBy = Object.create(null), until = ah.clock.now() + (+pcCfg('size_budget_ms')), notes = [], sizeNotes = [];
  var limFor = function (d) { var k = d === '' ? cwd : d; return limsBy[k] || (limsBy[k] = pcLimits(k)); };
  var hasDeny = function (l) { return sw.deny && Array.isArray(l.deny) && l.deny.length > 0; };
  // Scans one command text (heredoc bodies already blanked) from the directories `from`; returns { hold, dirs } (dirs: where it may end).
  var scan = function (masked, from) {
    var grouped = ah.re.test(pcCfg('group_re'), '', masked), dirs = from.slice(), dir = dirs[0], maxDirs = +pcCfg('max_dirs');
    var addDir = function (d) { var t = dirs.length < maxDirs ? d : ''; if (dirs.indexOf(t) < 0) dirs.push(t); };
    if (hasDeny(limFor('')) && masked.indexOf(pcCfg('push_word')) >= 0 && pcQuoteOpen(masked)) return { hold: pcHold(pcCfg('fact_deny_unclosed')), dirs: dirs };
    var cmds = laneWaste.commandsAll(masked, 0), ownWords = cmds.map(function (x) { return JSON.stringify(x.words); });
    for (var i = 0; i < cmds.length; i++) {
      var c = cmds[i], units = [];
      if (c.words.length === 0) continue;
      if (pcCfg('move_words').indexOf(pcBase(c.words[0])) >= 0) {
        var operand = pcMoveOperand(c.words), seen = dirs.slice();
        dir = grouped ? '' : pcMoveDir(dir, operand);
        // the move may fail, or run in a subshell or a pipeline, or sit before a push in a chain: every directory it might leave us in stays a
        // candidate, the directories seen so far included (no cd-semantics model: a cd && chain keeps the old directory too)
        seen.forEach(function (d0) { addDir(grouped ? '' : pcMoveDir(d0, operand)); });
        if (dirs.indexOf(dir) < 0) addDir('');
        continue;
      }
      pcExpand(c.words, 0, units);
      for (var ui = 0; ui < units.length; ui++) {
        // an expanded unit that is also a command of its own (`bash -c 'git push'` is read again as the inner command) is judged and counted there only
        if (ui > 0 && ownWords.indexOf(JSON.stringify(units[ui])) >= 0) continue;
        var r = unit(units[ui], c, dir, dirs);
        if (r !== null) return { hold: r, dirs: dirs };
      }
    }
    return { hold: null, dirs: dirs };
  };
  // One command unit (w): the hold for it, or null; pushes and PR commands also feed the counters.
  var unit = function (w0, c, dir, dirs) {
    var w = w0, gp = pcGitPush(w), gh = gp === null ? pcGhKind(w) : '';
    if (gp === null && gh === '') return null;
    var unk = ah.re.test(pcCfg('scope_unknown_re'), '', c.pre.concat(c.words).join(' '));
    var atOf = function (d) { var a = d; if (gp !== null) for (var x = 0; x < gp.dirs.length; x++) a = pcMoveDir(a, gp.dirs[x]); return unk ? '' : a; };
    var at = atOf(dir), lim = limFor(at), scope = pcScope(at);
    if (gp !== null) {
      if (ah.re.test(mspCfg('dry_run'), '', ' ' + gp.rest.join(' '))) return null;
      // the denylist of every directory the push might run in applies, not only the one the moves above landed on
      var checked = [];
      for (var di = 0; di < dirs.length; di++) {
        var a2 = atOf(dirs[di]);
        if (checked.indexOf(a2) >= 0) continue;
        checked.push(a2);
        var l2 = limFor(a2);
        if (!hasDeny(l2)) continue;
        var hold = pcDenyHold(gp.rest, l2, pcScope(a2));
        if (hold !== null) return hold;
      }
      var info = pcPushInfo(gp.rest, scope.branch);
      if (scope.gitdir !== '' && !info.unknown && (sw.cadence || sw.rate) && !probe) {
        info.names.forEach(function (b) { pcOnPush(scope, b, lim, sw, sid).forEach(function (n) { notes.push(n); }); });
      }
    } else if (scope.gitdir !== '' && scope.branch !== '' && !probe) {
      var key = pcKey(scope.common, scope.branch), st = pcLoad(ah.sessionState.get(pcCfg('state_ns'), key)), now = ah.clock.now();
      if (gh === 'end') { st.pr = 0; st.count = 0; st.lastOpen = 0; pcSave(key, st); }
      else {
        if (gh === 'create') { st.pr = now; st.count = 0; st.lastOpen = 0; } else if (st.pr === 0) st.pr = now;
        pcSave(key, st);
        if (sw.size) {
          var n = pcSize(w, at, until);
          if (gh === 'create' && n >= 0) pcMetric('push_cadence_pr_size', ['bucket', pcBucket(n, pcCfg('size_buckets'))]);
          if (n > lim.sizeMax) { sizeNotes.push(pcFill('fact_size', { n: n, max: lim.sizeMax })); pcMetric('push_cadence_warned', ['rule', 'pr_size']); }
        }
      }
    }

    return null;
  };
  var readingsOf = shellScan.readings(cmd);
  for (var ri = 0; ri < readingsOf.length; ri++) {
    probe = ri > 0;
    var main = roles.heredocSplit(readingsOf[ri]), res = scan(main.text, [cwd]);
    if (res.hold !== null) return res.hold;
    // a heredoc fed to a shell and every `$(...)`/backtick substitution is code: scanned as commands too (nested ones likewise, each under every one of its readings),
    // from every directory the text may have ended in
    var todo = main.runs.concat(ahHost.shellSubstitutions(main.text)), depthCap = +pcCfg('expand_depth'), guard = 0;
    while (todo.length > 0 && guard++ < depthCap * +pcCfg('todo_factor')) {
      var body = todo.shift(), bodyReadings = shellScan.readings(body);
      for (var bi = 0; bi < bodyReadings.length; bi++) {
        var run = roles.heredocSplit(bodyReadings[bi]);
        res = scan(run.text, res.dirs);
        if (res.hold !== null) return res.hold;
        run.runs.forEach(function (r) { todo.push(r); });
        ahHost.shellSubstitutions(run.text).forEach(function (r) { todo.push(r); });
      }
    }
  }
  if (notes.length === 0 && sizeNotes.length === 0) return 'allow';
  var action = notes.length > 0 ? pcCfg('msg_count_instead') : pcCfg('msg_size_instead');
  var t = text.render(pcCfg('msg_form'), { what: notes.concat(sizeNotes).join(' '), action: action });
  return { advisory: text.advisoryJson('PreToolUse', t) };
}
