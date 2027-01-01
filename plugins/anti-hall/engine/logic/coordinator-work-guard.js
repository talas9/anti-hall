// check = "coordinator-work-guard". For a proven lead of an Orca chat (UserPromptSubmit records the proof): every file or shell call is judged, see lwMain.
// Everywhere else (PreToolUse and PostToolUse on Bash): the main-thread WORK window. Pre blocks a blockable WORK
// call when the session's window already holds blockAt - 1 WORK calls; Post records the call in the window, says one COORDINATOR
// DRIFT note per crossing of nudgeAt and folds stale window files into the metrics. WORK is the command classifier of command-guard
// (`classifyBashWork`, in command.js, which this script builds on: script.includes). Mirrors hooks/coordinator-work-guard.js and
// hooks/lib/coordinator-work.js; the window file, its lock, the metrics and the trips log are the files and the lock protocol the
// Node hook uses, byte for byte, so the engine and a Node hook answering for the same session in turn see one record. Every name,
// limit, pattern and text is in small_guards.toml (coordinator_work.*).
//
// Never weaker than Node: a case the script cannot model exactly is decided natively and counted (native_unable): a command the
// classifier cannot read counts as blockable work, a window lock another process holds leaves the count untouched (a due block still
// blocks); a script failure reaches the engine's own failure policy.
'use strict';

// ---------------------------------------------------------------------------------------------------------------------
// window state (hooks/lib/coordinator-work.js)

function cwInt(v, dflt, min) {
  var n = Number(v);
  return isFinite(n) && n >= min ? Math.floor(n) : dflt;
}
// `config(env)`: the window length (minutes to ms), the nudge and block thresholds and the stored-timestamp cap
function cwConfig() {
  return {
    tMs: cwInt(ah.settings.numStrict('coordinator_work.window_setting'), ah.cfg('coordinator_work.window_default'), 0) * 60000,
    nudgeAt: cwInt(ah.settings.numStrict('coordinator_work.nudge_setting'), ah.cfg('coordinator_work.nudge_default'), 0),
    blockAt: cwInt(ah.settings.numStrict('coordinator_work.block_setting'), ah.cfg('coordinator_work.block_default'), 0),
    cap: cwInt(ah.settings.numStrict('coordinator_work.cap_setting'), ah.cfg('coordinator_work.cap_default'), 1),
  };
}
function cwEmptyState(version) {
  return { v: 1, version: version, firstTs: 0, ts: [], armed: true, calls: 0, work: 0, blocks: 0, lastBlockAt: 0, skippedWouldBlock: 0, pre: [] };
}
function cwVersion(pluginRoot) {
  var unknown = ah.cfg('coordinator_work.unknown_version');
  if (!pluginRoot) return unknown;
  var t = ah.fs.readText(pluginRoot + '/' + ah.cfg('coordinator_work.plugin_json'));
  if (t === null) return unknown;
  try { var v = JSON.parse(t).version; return typeof v === 'string' && v ? v : unknown; } catch (e) { return unknown; }
}
function cwRememberPre(state, id, v) {
  state.pre = (state.pre || []).filter(function (e) { return e.id !== id; });
  state.pre.push({ id: id, work: !!v.work, blockable: !!v.blockable });
  var cap = ah.cfg('coordinator_work.pre_cap');
  if (state.pre.length > cap) state.pre = state.pre.slice(-cap);
  return state;
}
function cwTakePre(state, id) {
  var list = state && Array.isArray(state.pre) ? state.pre : [];
  var k = -1;
  for (var i = 0; i < list.length; i++) if (list[i].id === id) { k = i; break; }
  if (k === -1) return null;
  var e = list.splice(k, 1)[0];
  return { work: e.work, blockable: e.blockable };
}
function cwNormalize(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  var s = cwEmptyState(typeof raw.version === 'string' && raw.version ? raw.version : ah.cfg('coordinator_work.unknown_version'));
  if (isFinite(raw.firstTs) && typeof raw.firstTs === 'number' && raw.firstTs > 0) s.firstTs = raw.firstTs;
  if (Array.isArray(raw.ts)) s.ts = raw.ts.filter(function (t) { return typeof t === 'number' && isFinite(t); });
  s.armed = raw.armed !== false;
  if (Array.isArray(raw.pre)) {
    s.pre = raw.pre.filter(function (e) { return e && typeof e.id === 'string' && e.id && typeof e.work === 'boolean' && typeof e.blockable === 'boolean'; })
      .map(function (e) { return { id: e.id, work: e.work, blockable: e.blockable }; }).slice(-ah.cfg('coordinator_work.pre_cap'));
  }
  ah.cfg('coordinator_work.counters').concat(['lastBlockAt']).forEach(function (k) { if (typeof raw[k] === 'number' && isFinite(raw[k]) && raw[k] >= 0) s[k] = raw[k]; });
  return s;
}
function cwSessionStart(state, now) { return state && state.firstTs ? state.firstTs : now - ah.cfg('coordinator_work.session_start_ms'); }
function cwPrune(state, now, cfg) {
  state.ts = state.ts.filter(function (t) { return now - t < cfg.tMs; });
  if (state.ts.length > cfg.cap) state.ts = state.ts.slice(-cfg.cap);
  return state;
}
function cwCheckPre(state, p, cfg) {
  var live = state && Array.isArray(state.ts) ? state.ts.filter(function (t) { return p.now - t < cfg.tMs; }).sort(function (a, b) { return a - b; }) : [];
  var count = live.length, wouldBlock = cfg.tMs > 0 && cfg.blockAt > 0 && !!p.work && !!p.blockable && count >= cfg.blockAt - 1;
  // the window lets this call through once count - k < blockAt - 1, i.e. when the k-th oldest entry has aged out
  var k = count - (cfg.blockAt - 1) + 1, clearMs = wouldBlock && k >= 1 && k <= count ? live[k - 1] + cfg.tMs - p.now : cfg.tMs;
  return { wouldBlock: wouldBlock, count: count, clearMin: Math.max(1, Math.ceil(clearMs / 60000)) };
}
function cwStepPost(state, p, cfg) {
  if (!state.firstTs) state.firstTs = p.now;
  cwPrune(state, p.now, cfg);
  if (state.ts.length < cfg.nudgeAt) state.armed = true;
  state.calls++;
  if (p.work) {
    state.work++;
    state.ts.push(p.now);
    if (state.ts.length > cfg.cap) state.ts = state.ts.slice(-cfg.cap);
  }
  var crossing = null;
  if (cfg.nudgeAt > 0 && state.ts.length >= cfg.nudgeAt && state.armed) {
    state.armed = false;
    crossing = { count: state.ts.length };
  }
  return { state: state, crossing: crossing };
}

// ---- files (the state directory under the home directory; the scoped host primitives)

function cwDirRel() { return ah.cfg('script.write_root'); }
function cwSafeId(sid) { return String(sid || 'unknown').replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfg('coordinator_work.session_id_max')); }
function cwSessionRel(sid) { return cwDirRel() + '/' + ah.cfg('coordinator_work.session_file_prefix') + cwSafeId(sid) + ah.cfg('guardkit.state_ext'); }
function cwMetricsRel() { return cwDirRel() + '/' + ah.cfg('coordinator_work.metrics_file'); }
function cwStampRel() { return cwDirRel() + '/' + ah.cfg('coordinator_work.fold_stamp_file'); }
function cwTripsRel() { return cwDirRel() + '/' + ah.cfg('coordinator_work.trips_file'); }
function cwReadJson(rel) {
  var t = ah.state.readText(rel);
  if (t === null) return null;
  try { return JSON.parse(t); } catch (e) { return null; }
}
function cwWrite(rel, obj) { return ah.state.writeAtomic(rel, JSON.stringify(obj)); }
function cwLockWait() {
  if (ah.env.get(ah.cfg('coordinator_work.lock_isolation_env'))) {
    var n = Number(ah.env.get(ah.cfg('coordinator_work.lock_wait_env')));
    if (isFinite(n) && n >= 0 && ah.env.get(ah.cfg('coordinator_work.lock_wait_env')) !== null) return n;
  }
  return ah.cfg('coordinator_work.lock_wait_ms');
}
function cwLock(rel) { return ah.state.lock(rel + ah.cfg('coordinator_work.lock_suffix'), 'coordinator_work', cwLockWait()); }

// `update(home, sid, fn)` under the window lock; null when the lock was not taken (the call is then not counted). The first change to
// shared state lifts the call's time limit.
function cwUpdate(sid, fn) {
  ah.commit();
  var rel = cwSessionRel(sid), h = cwLock(rel);
  if (h === null) return null;
  try {
    var s = cwNormalize(cwReadJson(rel)) || cwEmptyState(cwVersion(S.pluginRoot));
    fn(s);
    cwWrite(rel, s);
    return s;
  } finally { ah.state.unlock(h); }
}

function cwNormalizeMetrics(raw) {
  var m = { v: 1, nudges: 0, blocks: 0, byVersion: {} };
  if (raw && typeof raw === 'object') {
    ['nudges', 'blocks', 'maxSessionBlocks'].forEach(function (k) { if (typeof raw[k] === 'number' && isFinite(raw[k]) && raw[k] >= 0) m[k] = raw[k]; });
    if (raw.byVersion && typeof raw.byVersion === 'object') {
      Object.keys(raw.byVersion).forEach(function (v) {
        var e = raw.byVersion[v];
        if (!e || typeof e !== 'object') return;
        var o = {};
        ah.cfg('coordinator_work.version_keys').forEach(function (k) { o[k] = 0; });
        Object.keys(o).forEach(function (k) { if (typeof e[k] === 'number' && isFinite(e[k]) && e[k] >= 0) o[k] = e[k]; });
        m.byVersion[v] = o;
      });
    }
  }
  return m;
}
// `bumpMetrics(home, fn)` under the metrics lock; false when the lock was not taken. `fn` may decline (false) a change.
function cwBumpMetrics(fn) {
  var rel = cwMetricsRel(), h = cwLock(rel);
  if (h === null) return false;
  try {
    var m = cwNormalizeMetrics(cwReadJson(rel));
    if (fn(m) === false) return false;
    return cwWrite(rel, m);
  } finally { ah.state.unlock(h); }
}
function cwLogTrip(obj) {
  var rel = cwTripsRel(), st = ah.fs.lstat(ah.home() + '/' + rel);
  if (st && st.kind === 'file' && st.size >= ah.cfg('coordinator_work.trips_max_bytes')) ah.state.op(ah.home(), 'rename', rel, rel + '.1');
  ah.state.appendFile(rel, JSON.stringify(Object.assign({ ts: new Date(ah.clock.now()).toISOString() }, obj)) + '\n');
}
// `foldStale(home, now)`: at most once per throttle window, fold window files older than the pruning TTL into the metrics.
function cwFoldStale(now) {
  var stamp = cwReadJson(cwStampRel());
  if (stamp && typeof stamp.ts === 'number' && isFinite(stamp.ts) && now - stamp.ts < ah.cfg('coordinator_work.fold_throttle_ms')) return 0;
  var ttl = ah.cfgNum('guardkit.prune_ttl_ms'), dir = ah.home() + '/' + cwDirRel(), folded = 0;
  var re = new RegExp('^' + cmdEsc(ah.cfg('coordinator_work.session_file_prefix')) + '.+' + cmdEsc(ah.cfg('guardkit.state_ext')) + '$');
  var names = (ah.fs.readdir(dir) || []).filter(function (f) { return re.test(f); });
  names.forEach(function (name) {
    var rel = cwDirRel() + '/' + name, p = dir + '/' + name, st = ah.fs.lstat(p);
    if (!st || st.kind === 'error' || now - st.mtimeMs <= ttl) return;
    var h = cwLock(rel);
    if (h === null) return;
    try {
      st = ah.fs.lstat(p);
      if (!st || st.kind === 'error' || now - st.mtimeMs <= ttl) return;
      cwBumpMetrics(function (m) {
        var s = cwNormalize(cwReadJson(rel)) || cwEmptyState(ah.cfg('coordinator_work.unknown_version'));
        var v = s.version || ah.cfg('coordinator_work.unknown_version');
        var e = m.byVersion[v];
        if (!e) { e = {}; ah.cfg('coordinator_work.version_keys').forEach(function (k) { e[k] = 0; }); }
        e.sessions += 1;
        ah.cfg('coordinator_work.counters').forEach(function (k) { e[k] += s[k]; });
        m.byVersion[v] = e;
        m.maxSessionBlocks = Math.max(m.maxSessionBlocks || 0, s.blocks);
        if (!ah.state.remove(rel)) return false;
        folded++;
        return true;
      });
    } finally { ah.state.unlock(h); }
  });
  cwWrite(cwStampRel(), { ts: now });
  return folded;
}

// ---- classification that needs no classifier: a closed vocabulary of read-only commands (`provablyNotWork`)

function cwProvablyNotWork(command) {
  if (typeof command !== 'string' || !command.trim() || command.length > ah.cfg('coordinator_work.safe_max_len')) return false;
  if (!new RegExp(ah.cfg('coordinator_work.safe_command')).test(command)) return false;
  var arg = new RegExp(ah.cfg('coordinator_work.safe_arg')), verb = new RegExp(ah.cfg('coordinator_work.safe_verb')), flag = new RegExp(ah.cfg('coordinator_work.git_output_flag'));
  var segs = command.split(new RegExp(ah.cfg('coordinator_work.segment_split')));
  for (var i = 0; i < segs.length; i++) {
    if (/&/.test(segs[i])) return false;
    var t = segs[i].trim().split(/\s+/).filter(Boolean);
    if (!t.length) continue;
    if (!t.every(function (x, j) { return j === 0 ? verb.test(x) : arg.test(x); })) return false;
    if (ah.cfg('coordinator_work.readonly_verbs').indexOf(t[0]) >= 0) continue;
    if (t[0] === ah.cfg('coordinator_work.git_verb') && t.length >= 2 && ah.cfg('coordinator_work.readonly_git_subs').indexOf(t[1]) >= 0 && !t.slice(2).some(function (a) { return flag.test(a); })) continue;
    return false;
  }
  return true;
}

// DevSwarm mailbox/bookkeeping calls (heartbeat, pull, ack, read, send, ...) only talk to the mesh store: not work
// (mirrors hooks/lib/coordinator-work.js `isDevswarmBookkeeping`; verbs, filters and patterns: coordinator_work.bookkeeping_*).
function cwBookkeeping(command) {
  if (typeof command !== 'string' || !command.trim() || command.length > ah.cfg('coordinator_work.safe_max_len')) return false;
  // the body of a QUOTED heredoc is inert data (a mesh message): dropped with its opener before anything is judged
  var cmd = command.replace(new RegExp(ah.cfg('coordinator_work.bookkeeping_heredoc'), 'g'), ' ');
  // quoted text that expands nothing is data too: blanked (same length) before the safety checks and before cutting segments, so a `|`
  // or a `>` inside a message is not a pipe or a redirect; a double-quoted string with `$` or a backtick stays visible and is rejected
  var masked = cmd.replace(new RegExp(ah.cfg('coordinator_work.bookkeeping_quoted'), 'g'), function (q) { return new Array(q.length + 1).join('x'); });
  if (new RegExp(ah.cfg('coordinator_work.bookkeeping_reject')).test(masked)) return false;
  if (masked.split(ah.cfg('coordinator_work.bookkeeping_stderr_merge')).join('').replace(new RegExp(ah.cfg('coordinator_work.bookkeeping_devnull'), 'g'), '').indexOf('>') >= 0) return false;
  var cli = new RegExp(ah.cfg('coordinator_work.bookkeeping_cli').replace('{verbs}', ah.cfg('coordinator_work.bookkeeping_verbs').join('|')));
  var filt = new RegExp(ah.cfg('coordinator_work.bookkeeping_filter').replace('{filters}', ah.cfg('coordinator_work.bookkeeping_filters').join('|')));
  var inert = new RegExp(ah.cfg('coordinator_work.bookkeeping_inert')), lead = new RegExp(ah.cfg('coordinator_work.bookkeeping_loop_lead'));
  var splitter = new RegExp(ah.cfg('coordinator_work.segment_split'), 'g'), segs = [], at = 0, m;
  while ((m = splitter.exec(masked)) !== null) {
    segs.push(cmd.slice(at, m.index));
    at = m.index + m[0].length;
    if (m[0].length === 0) splitter.lastIndex++;
  }
  segs.push(cmd.slice(at));
  var sawCli = false;
  for (var i = 0; i < segs.length; i++) {
    var seg = segs[i].replace(lead, '');
    if (!seg.trim()) continue;
    if (cli.test(seg)) { sawCli = true; continue; }
    if (filt.test(seg) || inert.test(seg)) continue;
    return false;
  }
  return sawCli;
}

// A mesh send (`send` and the other verbs of coordinator_work.never_block_verbs) is never counted or blocked, whatever else the line holds
// (a message may carry a backtick or `$(`): escalating to the parent must always get through. Only the first line is read, and the call
// must open the command.
function cwMeshSend(command) {
  if (typeof command !== 'string' || !command.trim()) return false;
  var first = command.split('\n')[0];
  return new RegExp(ah.cfg('coordinator_work.bookkeeping_cli').replace('{verbs}', ah.cfg('coordinator_work.never_block_verbs').join('|'))).test(first);
}

// ---- the texts

function cwMinutes(cfg) { return Math.round(cfg.tMs / 60000); }
function cwBlock(count, cfg, clearMin) {
  var vars = { clear_min: clearMin };
  // R-inline (guards.inlineRule): the headline names the step count (the stopped step included) and the limit; off, the older text stays
  var inline = ah.settings.bool('inline_rule.sw');
  return text.message('block', ah.cfg('coordinator_work.guard_name'), {
    what: inline
      ? text.render(ah.cfg('inline_rule.window_what'), { count: count + 1, minutes: cwMinutes(cfg), block_at: cfg.blockAt })
      : text.render(ah.cfg('coordinator_work.block_what'), { count: count, minutes: cwMinutes(cfg) }),
    why: text.render(ah.cfg('coordinator_work.block_why'), vars), instead: text.render(ah.cfg('coordinator_work.block_instead'), vars), allowed: ah.cfg('coordinator_work.block_allowed'),
    override: text.render(ah.cfg('coordinator_work.block_override'), { skip: LIB['./lib/skip-cmd.js'].skipCommand(ah.cfg('coordinator_work.guard_name')) }),
  });
}
function cwNudge(count, cfg) {
  return text.message('warn', ah.cfg('coordinator_work.guard_name'), {
    what: text.render(ah.cfg('coordinator_work.nudge_what'), { count: count, minutes: cwMinutes(cfg) }),
    instead: cfg.blockAt > 0 ? text.render(ah.cfg('coordinator_work.nudge_instead_block'), { block_at: cfg.blockAt }) : ah.cfg('coordinator_work.nudge_instead'),
  });
}

// ---------------------------------------------------------------------------------------------------------------------
// a proven lead in an Orca chat (leadRole, T-1256): every call is judged by what it does, not by a count. Only a certain hit stops: a file that
// exists in a checkout, a named subcommand, a known runner. An unknown variable, a mail text or an unreadable command is never a hit.

function lwC(k) { return ah.cfg('lead_work.' + k); }
function lwAny(list, t) { return list.some(function (r) { return new RegExp(r).test(t); }); }
function lwHas(table, k) { return Object.prototype.hasOwnProperty.call(table, k); }

// The checkout around a folder, '' for none or a doubt. The home folder itself is no project.
function lwTop(cx, dir) {
  if (!lwHas(cx.tops, dir)) {
    var c = ah.repo.context(dir), t = c && !c.unsure && typeof c.toplevel === 'string' ? c.toplevel : '';
    cx.tops[dir] = t === ah.home() ? '' : t;
  }
  return cx.tops[dir];
}
// Whether `abs` is project content: inside a checkout and not one of the lead's own notes there. A checkout that sits inside a notes folder
// is a project too, because the notes are judged relative to the nearest checkout.
function lwProject(cx, abs) {
  if (lwAny(lwC('output_path_res'), abs)) return true;
  var top = lwTop(cx, ah.fs.isDir(abs) ? abs : abs.replace(/\/[^\/]*$/, '') || '/');
  if (top === '') return false;
  var rel = abs === top ? '' : abs.slice(top.length + 1);
  return !lwAny(lwC('free_path_res'), rel);
}
// The absolute path of a command word, null when it is not certain or names nothing that exists. A glob stands for the folder before it.
function lwPath(word, dir, vars) {
  var w = wd.expand(word, vars);
  if (w === null || w === '' || w.charAt(0) === '-') return null;
  var g = w.search(/[*?\[{]/);
  if (g >= 0) { if (w.indexOf('/') < 0 || w.lastIndexOf('/', g) < 0) return null; w = w.slice(0, w.lastIndexOf('/', g)) || '/'; }
  if (w.charAt(0) !== '/') { if (dir === null) return null; w = ah.path.resolve(dir, w); }
  w = ah.path.resolveAbs(w);
  return ah.fs.kind(w) === null ? null : w;
}
function lwProjectWord(cx, word, dir, vars) { var abs = lwPath(word, dir, vars); return abs !== null && lwProject(cx, abs); }

// Whether a simple command prints a few lines at most: a counter, `head -3`, `grep -m1`, `sed -n 2,4p`.
function lwShort(name, args) {
  var max = ah.cfgNum('lead_work.short_lines'), limit = lwC('line_limit_commands'), i, m;
  if (lwC('count_commands').indexOf(name) >= 0) return true;
  if (lwHas(limit, name)) {
    for (i = 0; i < args.length; i++) {
      m = new RegExp(limit[name]).exec(args[i] === '-n' || args[i] === '-m' ? args[i] + (args[i + 1] || '') : args[i]);
      if (m !== null && Number(m[1]) <= max) return true;
    }
  }
  if (lwC('search_commands').indexOf(name) >= 0) return args.some(function (a) { return new RegExp(lwC('quiet_search_flag_re')).test(a); });
  // without -n sed prints every line, whatever its program picks
  if (name === 'sed' && args.some(function (a) { return /^(?:-[A-Za-z]*n[A-Za-z]*|--quiet|--silent)$/.test(a); })) {
    var picks = args.map(function (a) { return /^(\d+)(?:,(\d+))?p$/.exec(a); }).filter(Boolean);
    return picks.length > 0 && picks.every(function (x) { return (x[2] === undefined ? 1 : x[2] - x[1] + 1) <= max; });
  }
  return false;
}

// 'diff' (content is printed), 'git_write' or null. The flags that make a call harmless are its own subcommand's: `commit -s` signs off and
// `push --quiet` still pushes.
function lwGit(cx, args, dir, vars) {
  var i = 0, at = dir;
  for (; i < args.length && args[i].charAt(0) === '-'; i++) {
    if (args[i] === '-C') { at = lwPath(args[i + 1] || '', dir, vars); i++; } else if (args[i] === '-c') i++;
  }
  var sub = args[i], rest = args.slice(i + 1), end = rest.indexOf('--'), flags = (end < 0 ? rest : rest.slice(0, end)).filter(function (a) { return a.charAt(0) === '-'; });
  var has = function (re) { return re !== '' && flags.some(function (a) { return new RegExp(re).test(a); }); };
  if (lwHas(lwC('git_write'), sub)) {
    flags = flags.filter(function (a) { return !new RegExp(lwC('git_text_flag_re')).test(rest[rest.indexOf(a) - 1] || ''); }); // a message is no flag
    if (has(lwC('git_write')[sub])) return null;
    var named = rest.map(function (a) { return lwPath(a, at, vars); }).filter(function (a) { return a !== null; });
    return named.length > 0 && named.every(function (a) { return !lwProject(cx, a); }) ? null : 'git_write';
  }
  if (!lwHas(lwC('git_read'), sub)) return null;
  var spec = lwC('git_read')[sub];
  if (spec.need !== '' && !has(spec.need) && !rest.some(function (a) { return a.charAt(0) !== '-' && new RegExp(spec.need).test(a); })) return null;
  return has(spec.free) && !has(spec.patch) && !(spec.blob && rest.some(function (a) { return new RegExp(spec.blob).test(a); })) ? null : 'diff';
}

// The absolute path of a file that code opens to write: the file may be new, a folder on the way to it must exist.
function lwNewPath(word, dir, vars) {
  var w = wd.expand(word, vars);
  if (w === null || w === '' || (w.charAt(0) !== '/' && dir === null)) return null;
  w = w.charAt(0) === '/' ? ah.path.resolveAbs(w) : ah.path.resolve(dir, w);
  return ah.fs.isDir(w.replace(/\/[^\/]*$/, '') || '/') ? w : null;
}
// The code text of an interpreter: a hit when it opens a live database, writes a project file, or names an existing one in quotes.
function lwCodeText(cx, code, dir, vars) {
  if (new RegExp(lwC('production_code_re')).test(code)) return 'production';
  var n = 0, m, re, max = ah.cfgNum('lead_work.code_paths_max'), opens = lwC('code_write_res');
  for (var i = 0; i < opens.length; i++) {
    re = new RegExp(opens[i], 'g');
    while ((m = re.exec(code)) !== null && n++ < max) { var abs = lwNewPath(m[2], dir, vars); if (abs !== null && lwProject(cx, abs)) return 'edit'; }
  }
  re = new RegExp(lwC('code_path_re'), 'g');
  for (n = 0; (m = re.exec(code)) !== null && n < max; n++) if (lwProjectWord(cx, m[2], dir, vars)) return 'script';
  return null;
}

// A script file outside the project (a lead's own notes, a temporary folder) is the lead's to run, unless it does production work: the hit, or null.
function lwScriptFile(cx, word, shell, dir, vars, depth) {
  var abs = lwPath(word, dir, vars), st = abs === null ? null : ah.fs.lstat(abs);
  if (st === null || st.kind !== 'file' || st.size > ah.cfgNum('lead_work.script_max_bytes')) return null;
  var code = ah.fs.readText(abs);
  if (typeof code !== 'string') return null;
  if (!shell) return new RegExp(lwC('production_code_re')).test(code) ? { kind: 'production', long: false } : null;
  var hit = lwSteps(cx, code, dir, depth + 1).filter(function (s) { return s.kind === 'production' || s.kind === 'deploy'; })[0];
  return hit ? { kind: hit.kind, long: false } : null;
}

// What one simple command does: {kind, long} or null. `long`: what it prints is the work, so a count, a few lines or a file free it.
// `code`: the heredoc texts on its input.
function lwCommand(cx, words, dir, vars, piped, code, depth) {
  // starting, asking and checking agents through a project's own script is the lead's job
  if (words.slice(0, 2).some(function (w) { return lwAny(lwC('agent_script_res'), w); })) return null;
  var name = shellScan.basename(words[0]), args = words.slice(1), runners = lwC('runners'), prod = lwC('production'), hit = null;
  var plain = args.filter(function (a) { return a.charAt(0) !== '-'; });
  if (name === 'git') { var g = lwGit(cx, args, dir, vars); return g === null ? null : { kind: g, long: g === 'diff' }; }
  if (name === 'gh') {
    var log = lwC('gh_read')[plain.slice(0, 2).join(' ')];
    return log === undefined || (log !== '' && !args.some(function (a) { return new RegExp(log).test(a); })) ? null : { kind: 'diff', long: true };
  }
  if (prod.indexOf(name) >= 0 || (lwC('web_clients').indexOf(name) >= 0 && args.some(function (a) { return new RegExp(lwC('production_url_re')).test(wd.expand(a, vars) || a); }))) {
    return { kind: plain.some(function (a) { return new RegExp(lwC('deploy_word_re')).test(a); }) ? 'deploy' : 'production', long: false };
  }
  if (lwHas(runners, name)) {
    if (args.length === 1 && new RegExp(lwC('runner_info_re')).test(args[0])) return null;
    return runners[name].length === 0 || runners[name].indexOf(plain[0]) >= 0 ? { kind: 'run', long: false } : null;
  }
  if (lwHas(lwC('interpreters'), name)) {
    var spec = lwC('interpreters')[name];
    for (var i = 0; i < args.length; i++) {
      if (spec.check !== '' && args[i] === spec.check) return null;
      if (spec.test !== '' && args[i] === spec.test) return { kind: 'run', long: false };
      if (spec.code !== '' && args[i] === spec.code) { hit = lwCodeText(cx, args[i + 1] || '', dir, vars); return hit === null ? null : { kind: hit, long: false }; }
      if (spec.module !== '' && args[i] === spec.module) return lwC('test_modules').indexOf(args[i + 1]) >= 0 ? { kind: 'run', long: false } : null;
      if (args[i] === '-') break;
      if (args[i].charAt(0) !== '-') return lwProjectWord(cx, args[i], dir, vars) ? { kind: 'script', long: false } : lwScriptFile(cx, args[i], ah.cfg('lane_waste.shells').indexOf(name) >= 0, dir, vars, depth);
    }
    for (i = 0; spec.code !== '' && i < code.length && hit === null; i++) hit = lwCodeText(cx, code[i], dir, vars);
    return hit === null ? null : { kind: hit, long: false };
  }
  if (lwC('readers').indexOf(name) >= 0) {
    if (lwShort(name, args) || (name === 'sed' && args.some(function (a) { return /^(?:-i|--in-place)/.test(a); }))) return null;
    // the first word of a search or a filter program is its pattern, never a file; a bare number belongs to a flag
    var script = lwC('pattern_first').indexOf(name) >= 0 && !args.some(function (a) { return new RegExp(lwC('pattern_flag_re')).test(a); });
    var files = (script ? plain.slice(1) : plain).filter(function (a) { return !/^[+]?\d+$/.test(a); });
    if (files.some(function (a) {
      var abs = lwPath(a, dir, vars), st = abs === null ? null : ah.fs.lstat(abs);
      return abs !== null && !(st !== null && st.kind === 'file' && st.size <= ah.cfgNum('lead_work.tiny_file_bytes')) && lwProject(cx, abs);
    })) return { kind: 'read', long: true };
    // a recursive search that names no path covers the folder it runs in
    var walks = lwC('walking_search');
    if (!piped && files.length === 0 && plain.length > 0 && lwHas(walks, name) && dir !== null && (walks[name] === '' || args.some(function (a) { return new RegExp(walks[name]).test(a); })) && lwProject(cx, dir)) return { kind: 'read', long: true };
    return null;
  }
  if (words[0].indexOf('/') < 0) return null;
  return lwProjectWord(cx, words[0], dir, vars) ? { kind: 'script', long: false } : lwScriptFile(cx, words[0], !/\.(?:py|m?js|cjs|rb|pl)$/.test(words[0]), dir, vars, depth);
}

// A command with each heredoc taken out and a marker word (LW_DOC plus its number) where its operator stood: {text, docs}. The quoting decides what is a
// heredoc (roles.quotedSpans), so one that is only written about, in a mail or inside another text, is never found.
var LW_DOC = '\u0001lwdoc';
function lwTakeDocs(cmd) {
  var docs = [], cuts = [];
  if (cmd.indexOf('<<') >= 0) roles.quotedSpans(cmd).forEach(function (q) {
    if (q.kind !== 'h') return;
    cuts.push({ from: q.s, to: q.o, put: ' ' + LW_DOC + docs.length + ' ' });
    if (q.e > q.b) cuts.push({ from: q.b, to: q.e, put: '\n' });
    docs.push(cmd.slice(q.b + 1, q.e).replace(/\n[^\n]*$/, '\n'));
  });
  cuts.sort(function (a, b) { return a.from - b.from || a.to - b.to; });
  var out = '', at = 0;
  cuts.forEach(function (c) { if (c.from >= at) out += cmd.slice(at, c.from) + c.put; at = Math.max(at, c.to); });
  // a line that ends in a backslash goes on in the next one, for every reader of this text
  return { text: shellScan.normalize(out + cmd.slice(at)), docs: docs };
}

// Every certain piece of hands-on work in a shell command, in order: [{kind, shown, pipe}]. One pipeline is one step; `pipe` starts with the number of
// its first command.
function lwSteps(cx, cmd, cwd, depth) {
  if (depth > ah.cfgNum('lane_waste.max_depth')) return [];
  var took = lwTakeDocs(cmd), segs = laneWaste.split(took.text), vars = {}, dir = cwd, i, j, steps = [], pipe = 0;
  if (cwd !== null) vars.PWD = cwd;
  var isDoc = function (w) { return w.indexOf(LW_DOC) === 0; };
  var read = segs.map(function (seg) { return wd.words(seg.raws.join(' ')); });
  var bare = function (k) { var c = laneWaste.commandAt(read[k].words, read[k].raws); return c.overflow || c.cands.length === 0 ? [] : read[k].words.slice(c.cands[0].idx).filter(function (w) { return !isDoc(w); }); };
  var docsOf = function (k) { return read[k].words.filter(isDoc).map(function (w) { return took.docs[Number(w.slice(LW_DOC.length))] || ''; }); };
  var raw = function (k) { return segs[k].raws.join(' '); };
  var piped = function (k) { return k > 0 && /^\|&?$/.test(segs[k - 1].next); };
  var add = function (kind, shown, at) { if (!steps.some(function (s) { return s.pipe === at; })) steps.push({ kind: kind, shown: shown, pipe: at }); };
  for (i = 0; i < segs.length; i++) {
    if (!piped(i)) pipe = i;
    var words = read[i].words, at = 0;
    // a live system asked inside $(...) is asked all the same
    if (/\$\(|`/.test(raw(i))) extractSubstitutions(raw(i)).forEach(function (t) { lwSteps(cx, t, dir, depth + 1).forEach(function (s) { if (s.kind === 'production' || s.kind === 'deploy') add(s.kind, s.shown, pipe); }); });
    for (; at < words.length && /^[A-Za-z_]\w*=/.test(words[at]); at++) {
      var eq = words[at].indexOf('='), val = wd.expand(words[at].slice(eq + 1), vars);
      if (val === null) delete vars[words[at].slice(0, eq)]; else vars[words[at].slice(0, eq)] = val;
    }
    var run = bare(i);
    if (run.length === 0) continue;
    var name = shellScan.basename(run[0]);
    if (lwC('loop_words').indexOf(words[0]) >= 0) { delete vars[words[1]]; continue; }
    if (name === 'cd') {
      var to = run.length < 2 ? null : wd.expand(run[1], vars);
      dir = to === null || to === '-' ? null : to.charAt(0) === '/' ? ah.path.resolveAbs(to) : dir === null ? null : ah.path.resolve(dir, to);
      if (dir === null) delete vars.PWD; else vars.PWD = dir;
      continue;
    }
    var input = docsOf(i).concat(piped(i) ? docsOf(i - 1) : []);
    if (ah.cfg('lane_waste.shells').indexOf(name) >= 0) {
      var scripts = [];
      for (j = 1; j + 1 < run.length; j++) if (ah.re.test(ah.cfg('lane_waste.script_flag_re'), 'r', run[j])) { scripts.push(run[j + 1]); break; }
      if (scripts.length === 0 && run.slice(1).every(function (a) { return a.charAt(0) === '-'; }) && run.indexOf('-n') < 0) scripts = input;
      if (scripts.length > 0) {
        scripts.forEach(function (t, n) { lwSteps(cx, t, dir, depth + 1).forEach(function (s, k) { steps.push({ kind: s.kind, shown: s.shown, pipe: pipe + ':' + n + ':' + k }); }); });
        continue;
      }
    }
    var hit = lwCommand(cx, run, dir, vars, piped(i), input, depth);
    if (hit === null) continue;
    if (hit.long) {
      // output that goes to a file, a counter or a few lines is not read here
      for (j = i; ; j++) {
        var stage = bare(j);
        if (j > i && stage.length > 0 && lwShort(shellScan.basename(stage[0]), stage.slice(1))) break;
        if (new RegExp(lwC('to_file_re')).test(wd.neutralize(raw(j)))) break;
        if (!/^\|&?$/.test(segs[j].next) || j + 1 >= segs.length) { j = -1; break; }
      }
      if (j >= 0) continue;
    }
    add(hit.kind, laneWaste.shown(run), pipe);
  }
  if (depth > 0) return steps;
  // the files the command writes; a write of a pipeline that is a step already belongs to it
  var squash = function (t) { return t.replace(/\s+/g, ' ').trim(); }, tidy = lwC('tidy_verbs'), lines = [];
  for (i = 0; i < segs.length; i++) { if (!piped(i)) pipe = i; lines.push({ text: squash(raw(i)), pipe: pipe }); }
  wd.bashWrites(took.text.replace(new RegExp(LW_DOC + '\\d+', 'g'), ' '), { cwd: cwd, vars: {} }).forEach(function (w) {
    if (w.abs === null || tidy.indexOf(wd.base(wd.words(w.seg).words[0] || '')) >= 0 || !lwProject(cx, w.abs)) return;
    var own = squash(w.seg), at = lines.filter(function (l) { return l.text !== '' && squash(l.text.replace(new RegExp(LW_DOC + '\\d+', 'g'), ' ')) === own; });
    // the same write twice is two steps
    (at.length > 0 ? at : [{ pipe: segs.length + ':' + own }]).forEach(function (l) { add('edit', w.abs, l.pipe); });
  });
  return steps.sort(function (a, b) { return parseInt(a.pipe, 10) - parseInt(b.pipe, 10); });
}

function lwTool(cx, p, cwd) {
  var ti = p.tool_input || {}, tool = p.tool_name, full = function (f) { return typeof f !== 'string' || f === '' ? null : f.charAt(0) === '/' ? ah.path.resolveAbs(f) : cwd === null ? null : ah.path.resolve(cwd, f); };
  if (tool === 'Bash') return typeof ti.command === 'string' ? lwSteps(cx, ti.command, cwd, 0) : [];
  if (tool === 'Read') {
    var f = full(ti.file_path);
    if (f === null || (typeof ti.limit === 'number' && ti.limit <= ah.cfgNum('lead_work.short_lines')) || lwAny(lwC('image_res'), f)) return [];
    if (lwProject(cx, f)) return [{ kind: 'read', shown: f }];
    // a saved output outside every checkout: only its size tells a note from a log
    var st = lwAny(lwC('own_file_res'), f) ? null : ah.fs.lstat(f);
    return st !== null && st.kind === 'file' && st.size > ah.cfgNum('lead_work.read_max_bytes') && lwTop(cx, f.replace(/\/[^\/]*$/, '') || '/') === '' ? [{ kind: 'read', shown: f }] : [];
  }
  if (tool === 'Grep') {
    var g = ti.path ? full(ti.path) : cwd;
    return g === null || ti.output_mode === 'count' || (ti.head_limit > 0 && ti.head_limit <= ah.cfgNum('lead_work.short_lines')) || !lwProject(cx, g) ? [] : [{ kind: 'read', shown: g }];
  }
  var paths = [];
  if (tool === ah.cfg('edit_guard.patch_tool')) {
    var patch = applyPatch.parse(ti.command);
    if (patch.ok) patch.files.forEach(function (x) { paths.push(x.path); if (x.moveTo) paths.push(x.moveTo); });
  } else if (ah.cfg('edit_guard.edit_tools').indexOf(tool) >= 0) paths.push(tool === ah.cfg('edit_guard.notebook_tool') ? ti.notebook_path : ti.file_path);
  // one patch is one step, however many files it holds
  for (var i = 0; i < paths.length; i++) { var abs = full(paths[i]); if (abs !== null && lwProject(cx, abs)) return [{ kind: 'edit', shown: abs }]; }
  return [];
}

// The reasons a lead gives for steps of its own, as `: "lead-work: <reason>"` commands: {said: [{at, reason}], alone}, `at` the command's number. In
// front of a step a reason covers that step, alone it covers the next Read or edit.
function lwReasons(p) {
  var cmd = p.tool_name === 'Bash' && p.tool_input && typeof p.tool_input.command === 'string' ? p.tool_input.command : '', said = [], other = 0;
  if (cmd.indexOf(lwC('reason_word')) < 0) return { said: said, alone: false };
  laneWaste.split(lwTakeDocs(cmd).text).forEach(function (seg, i) {
    var m = seg.words[0] === ':' ? new RegExp(lwC('reason_re')).exec(seg.words.slice(1).join(' ')) : null;
    if (m === null) other++; else said.push({ at: i, reason: m[1].slice(0, ah.cfgNum('lead_work.reason_max')) });
  });
  return { said: said, alone: said.length > 0 && other === 0 };
}

function lwSaved(rel) {
  var s = cwReadJson(rel), age = s && typeof s.at === 'number' ? ah.clock.now() - s.at : -1;
  return s && typeof s.reason === 'string' && s.reason !== '' && age >= 0 && age < ah.cfgNum('lead_work.pass_ms') ? s.reason : null;
}
// Takes the saved reason, once: {reason, claimed}, or null when there is none. Without the lock the step passes and the reason stays for one more:
// accepted, and the log says so (claimed: false).
function lwClaim(rel) {
  if (lwSaved(rel) === null) return null;
  var h = cwLock(rel);
  if (h === null) return { reason: lwSaved(rel) || '', claimed: false };
  try {
    var reason = lwSaved(rel);
    if (reason === null) return null; // another call took it
    return { reason: reason, claimed: !!(ah.state.remove(rel) || cwWrite(rel, { reason: '', at: 0 })) };
  } finally { ah.state.unlock(h); }
}

// A dispatched worker opening a long file whole: one note per chat, never a stop (it may be about to edit the file, which no hook can see).
function lwWorkerRead(p) {
  var ti = p.tool_input || {}, max = ah.cfgNum('lead_work.worker_read_bytes'), f = ti.file_path;
  if (max <= 0 || typeof f !== 'string' || f.charAt(0) !== '/' || ti.limit || ti.offset || ah.settings.enum('lead_work.mode') === 'off') return 'allow';
  if (leadRole.subagent(p) || !leadRole.worker() || lwAny(lwC('image_res'), f)) return 'allow';
  var st = ah.fs.lstat(f);
  if (st === null || st.kind !== 'file' || st.size < max) return 'allow';
  var msg = text.render(lwC('msg_worker_read'), { icon: ah.cfg('guardkit.icons').tip });
  ah.commit();
  return adv.gate(lwC('worker_note_kind'), p.session_id, msg) ? { advisory: text.advisoryJson('PreToolUse', msg) } : 'allow';
}

function lwMain(p) {
  var mode = ah.settings.enum('lead_work.mode');
  if (mode === 'off' || ah.settings.skipped(ah.cfg('coordinator_work.guard_name')) || sd.applies(p, ah.cfg('coordinator_work.guard_name')) !== null) return 'allow';
  var rel = cwDirRel() + '/' + lwC('pass_prefix') + cwSafeId(p.session_id) + ah.cfg('guardkit.state_ext'), given = lwReasons(p);
  if (given.alone) { cwWrite(rel, { reason: given.said[given.said.length - 1].reason, at: ah.clock.now() }); return 'allow'; }
  var cwd = typeof p.cwd === 'string' && p.cwd.charAt(0) === '/' ? p.cwd : null, steps = lwTool({ tops: {} }, p, cwd);
  if (steps.length === 0 || (p.tool_name === 'Bash' && matchedProjectCommandAllowPattern(p.tool_input.command, cwd || ''))) return 'allow';
  var note = function (event, step, reason, claimed) {
    cwLogTrip({ event: lwC(event), kind: step.kind, tool: p.tool_name, target: ownerRedact(step.shown), reason: reason === null ? undefined : ownerRedact(reason), claimed: claimed, mode: mode, session: p.session_id });
    ah.metric('lead_work', ['kind', step.kind, 'outcome', reason === null ? mode : 'reason']);
  };
  // a shell step needs its reason between the step before it and itself; the saved one is for the file tools, which cannot carry a line
  var before = -1, passes = p.tool_name !== 'Bash' ? [lwClaim(rel)] : steps.map(function (s) {
    var at = parseInt(s.pipe, 10), r = given.said.filter(function (x) { return x.at > before && x.at < at; }).pop();
    before = at;
    return r ? { reason: r.reason, claimed: true } : null;
  }), bare = passes.indexOf(null);
  if (bare < 0) {
    steps.forEach(function (s, i) { note('trip_pass', s, passes[i].reason, passes[i].claimed); });
    return 'allow';
  }
  var hit = steps[bare], codex = cb.codexPayload(p), hands = lwC('hand_to')[codex ? 'codex' : 'claude'];
  note('trip_stop', hit, null, undefined);
  var reading = ['read', 'diff', 'production'].indexOf(hit.kind) >= 0;
  var msg = text.render(lwC('msg'), { icon: ah.cfg('guardkit.icons')[mode === 'warn' ? 'warn' : 'block'], doing: lwC('doing')[hit.kind], shown: ownerRedact(hit.shown),
    hand: text.render(reading ? hands.read : hands.work, { agent: codex ? 'codex' : 'claude' }),
    more: steps.length > 1 ? text.render(lwC('msg_more'), { steps: steps.length, reasons: passes.filter(Boolean).length }) : '' });
  return mode === 'warn' ? { advisory: text.advisoryJson('PreToolUse', msg) } : { exact: { code: 2, out: text.blockJson(msg), err: msg + '\n' } };
}

// ---------------------------------------------------------------------------------------------------------------------
// the decision (hooks/coordinator-work-guard.js `main`)

function cwMain(payload, post) {
  if (!payload || typeof payload !== 'object') return 'allow';
  var sid = typeof payload.session_id === 'string' ? payload.session_id.trim() : '';
  if (!sid) return 'allow';
  if (!post) {
    if (leadRole.of(payload) === 'lead') return lwMain(payload);
    if (payload.tool_name === 'Read') return lwWorkerRead(payload);
  }
  if (payload.tool_name !== 'Bash') return 'allow';
  if (!coordinator.isCoordinator(payload)) return 'allow';
  // a DevSwarm child workspace is a worker on its own branch (as edit-guard and command-guard treat it): its commits, deploys and suite runs
  // are its task, so the window never counts or blocks them. Without this a child that must run its project's suite had no permitted path.
  if (cmdChildWorker(typeof payload.cwd === 'string' ? payload.cwd : '')) return 'allow';
  // while spawning is stopped there is nobody to delegate to: the window neither counts nor blocks, and one note says why
  var standStop = sd.applies(payload, ah.cfg('coordinator_work.guard_name'));
  if (standStop !== null) {
    var standNote = post ? '' : sd.note(payload, standStop);
    return standNote === '' ? 'allow' : { advisory: text.advisoryJson(ah.cfg('standdown.pre_event'), standNote) };
  }
  if (ah.settings.skipped(ah.cfg('coordinator_work.command_guard_name'))) return 'allow';
  if (!ah.settings.bool('coordinator_work.command_guard_setting')) return 'allow';
  var cfg = cwConfig();
  if (!cfg.tMs) return 'allow';
  var command = payload.tool_input && typeof payload.tool_input.command === 'string' ? payload.tool_input.command : '';
  var home = io.homeOf();
  if (!path.isAbsolute(home)) { ah.unable('coordinator-work-guard:no_home', 'abandoned'); return 'allow'; } // no absolute HOME: no window file to keep
  if (!S.pluginRoot) ah.unable('coordinator-work-guard:no_plugin_root'); // the window records no plugin version
  var now = ah.clock.now();
  var st = cwNormalize(cwReadJson(cwSessionRel(sid)));
  var id = typeof payload.tool_use_id === 'string' && payload.tool_use_id && command.trim() ? payload.tool_use_id : '';
  var classify = function () {
    return cwProvablyNotWork(command) || cwBookkeeping(command) || cwMeshSend(command) ? { work: false, blockable: false } : classifyBashWork(command, payload, { sessionStartTs: cwSessionStart(st, now) });
  };
  var skipped = function () { return ah.settings.skipped(ah.cfg('coordinator_work.guard_name')); };

  if (!post) {
    var r = classify();
    if (!r.work) { var mr = new RegExp(ah.cfg('coordinator_work.mesh_read_re')).exec(command); if (mr) ah.metric('coordinator_work_mesh_read_pass', ['verb', mr[1]]); } // #900: a mesh mailbox read/ack/peek is never a file-changing step
    if (S.unsure) { ah.unable('coordinator-work-guard:classify_unsure'); S.unsure = false; r = { work: true, blockable: true }; } // unreadable: counted as blockable work (the stricter side)
    var v = { work: r.work, blockable: r.blockable };
    var pre = cwCheckPre(st, { now: now, work: r.work, blockable: r.blockable }, cfg);
    if (!pre.wouldBlock) {
      if (id && cwUpdate(sid, function (s) { cwRememberPre(s, id, v); }) === null) ah.unable('coordinator-work-guard:lock_not_taken');
      return 'allow';
    }
    if (skipped()) {
      if (cwUpdate(sid, function (s) { s.skippedWouldBlock++; if (id) cwRememberPre(s, id, v); }) === null) ah.unable('coordinator-work-guard:lock_not_taken');
      cwLogTrip({ event: ah.cfg('coordinator_work.trip_skipped'), count: pre.count });
      return 'allow';
    }
    if (cwUpdate(sid, function (s) { s.blocks++; s.lastBlockAt = now; }) === null) ah.unable('coordinator-work-guard:lock_not_taken'); // the block still stands
    cwBumpMetrics(function (m) { m.blocks++; });
    cwLogTrip({ event: ah.cfg('coordinator_work.trip_block'), count: pre.count });
    if (ah.settings.bool('inline_rule.sw')) ah.metric('inline_rule_blocked', ['guard', ah.cfg('inline_rule.guard_cwork'), 'kind', ah.cfg('inline_rule.kind_window')]); // R-inline
    return { exact: { code: 2, out: JSON.stringify({ decision: 'block', reason: cwBlock(pre.count, cfg, pre.clearMin) }) + '\n', err: '' } };
  }

  var stored = id && st ? cwTakePre(st, id) : null;
  var work = stored ? stored.work : classify().work;
  if (S.unsure) { ah.unable('coordinator-work-guard:classify_unsure'); S.unsure = false; work = true; }
  var crossing = null;
  if (cwUpdate(sid, function (s) {
    if (id) cwTakePre(s, id);
    crossing = cwStepPost(s, { now: now, work: work }, cfg).crossing;
  }) === null) { ah.unable('coordinator-work-guard:lock_not_taken', 'abandoned'); return 'allow'; } // the call is not counted
  var out = 'allow';
  if (crossing && cfg.nudgeAt > 0 && !skipped()) {
    cwBumpMetrics(function (m) { m.nudges++; });
    cwLogTrip({ event: ah.cfg('coordinator_work.trip_nudge'), count: crossing.count });
    out = { advisory: text.advisoryJson(ah.cfg('coordinator_work.post_event'), cwNudge(crossing.count, cfg)) };
  }
  cwFoldStale(now);
  return out;
}

function decide(p, opts, event) {
  if (p && p.hook_event_name === 'UserPromptSubmit') { leadRole.note(p); return 'allow'; }
  cmdBegin(opts);
  var v;
  try { v = cwMain(p, event === ah.cfg('coordinator_work.post_event')); } finally { cmdEnd(); } // a fatal exception reaches the engine's own failure policy
  return v === null || v === undefined ? 'allow' : v;
}
