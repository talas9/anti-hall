// check = "procwatch-advisory" (SessionStart, UserPromptSubmit, PreToolUse; engine-only, no Node twin). Turns the process watch's
// report (the scheduled `procwatch` job writes it: orphans, stops, resource warnings, free disk space) into ONE advisory per event,
// with cooldowns kept in a small state file. It reads facts and warns; it never signals a process and never deletes anything.
// At critical disk space a PreToolUse command that writes a lot of data is warned about, or blocked when the owner opted into
// diskWatch.blockAtCritical. It also registers the session's project for the `.anti-hall` folder measurement (the `folder_size` job),
// warns when that folder is too big and refuses copies into it (diskWatch.folder*). A script failure defers to the no-op fallback hook: a broken script is silence, never a block.
// Every pattern, number and text is a setting (procwatch.toml, resource_watch.toml, disk_watch.toml).
'use strict';

// A file under the home directory (the state directory), read whole (capped by script.read_max_bytes); null when absent.
function pwRead(rel) { return ah.fs.readText(ah.home() + '/' + rel); }

function pwReport() {
  var rel = ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + ah.cfg('procwatch.report_file');
  var raw = pwRead(rel);
  if (raw === null) return null;
  try { return JSON.parse(raw); } catch (e) { return null; }
}

function pwStateRel() { return ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + ah.cfg('procwatch.state_rel'); }

function pwObj(v) { return v && typeof v === 'object' && !Array.isArray(v) ? v : {}; }

function pwLoad() {
  var raw = pwRead(pwStateRel());
  if (raw === null) return { last: {}, disk: {}, dirty: false };
  try {
    var o = JSON.parse(raw);
    return { last: pwObj(o && o.last), disk: pwObj(o && o.disk), dirty: false };
  } catch (e) { return { last: {}, disk: {}, dirty: false }; }
}

// True (and remembered) when `key` has not fired within `cooldown` seconds.
function pwFire(st, key, nowS, cooldown) {
  var t = st.last[key];
  if (typeof t === 'number' && nowS - t < cooldown) return false;
  st.last[key] = nowS;
  st.dirty = true;
  return true;
}

function pwSave(st, nowS) {
  if (!st.dirty) return;
  var keep = ah.cfgNum('procwatch.state_keep_s'), folderKeep = Math.max(keep, ah.settings.num('disk_watch.num_folder_repeat_s'));
  Object.keys(st.last).forEach(function (k) { if (nowS - st.last[k] > (k.indexOf('folder:') === 0 ? folderKeep : keep)) delete st.last[k]; });
  Object.keys(st.disk).forEach(function (k) { var e = st.disk[k]; if (!e || typeof e.at !== 'number' || nowS - e.at > keep) delete st.disk[k]; });
  try { ah.state.writeAtomic(pwStateRel(), JSON.stringify({ last: st.last, disk: st.disk })); } catch (e) { /* a lost cooldown record repeats one warning */ }
}

function pwMore(n, shown) { return n > shown ? text.render(ah.cfg('procwatch.msg_more'), { m: n - shown }) : ''; }

function pwMsg(kind, what, why, instead, details) {
  return text.message(kind, ah.cfg('procwatch.guard_name'), { what: what, why: why, instead: instead, details: details === true });
}

function pwProcLine(f) { return 'pid ' + f.pid + ' ' + String(f.cmd || '') + ' [' + String(f.class || '') + ']'; }

// Whether the process runs in another project's checkout: nothing this session may act on.
function pwForeign(f, root) {
  if (!root || typeof f.cwd !== 'string' || f.cwd === '') return false;
  var project = pwProjectRoot(f.cwd);
  return project.checkout && project.root !== root;
}

// The directory a process runs in, appended when the report knows it (which project owns the process).
function pwProjectRoot(cwd) {
  if (typeof cwd !== 'string' || cwd === '') return { root: '', checkout: false };
  var real = ah.fs.realpath(cwd) || cwd;
  try {
    var context = ah.repo.context(real);
    if (!context.unsure && context.toplevel) return { root: context.toplevel, checkout: true };
  } catch (e) { /* the session directory is the fallback */ }
  return { root: real.replace(/\/+$/, '') || '/', checkout: false };
}

function pwProcOwned(f, root) {
  var cwd = typeof f.cwd === 'string' ? f.cwd : '';
  var line = pwProcLine(f) + (cwd !== '' ? text.render(ah.cfg('procwatch.msg_proc_cwd'), { cwd: cwd }) : '');
  if (!root || !cwd) return line;
  var project = pwProjectRoot(cwd);
  if (project.root && project.root !== root && (project.checkout || project.root.indexOf(root === '/' ? root : root + '/') !== 0)) {
    line += text.render(ah.cfg('procwatch.msg_other_project'), { folder: project.root.slice(project.root.lastIndexOf('/') + 1) || project.root });
  }
  return line;
}

function pwOrphans(r, sid, nowS, st, parts, root) {
  var o = r.orphans || {}, count = typeof o.count === 'number' ? o.count : 0;
  var cooldown = ah.cfgNum('procwatch.orphan_cooldown_s');
  // a given process is reported once per session (acknowledged in the state file): a process of another project that this session
  // cannot act on is not repeated every cooldown
  var others = ah.settings.bool('procwatch.sw_other_projects');
  var listed = (Array.isArray(o.listed) ? o.listed : []).filter(function (f) { return st.last['orphan-ack:' + sid + ':' + f.pid + ':' + f.cmd] === undefined && (others || !pwForeign(f, root)); });
  var unlisted = Math.max(0, count - (Array.isArray(o.listed) ? o.listed.length : 0));
  if (listed.length > 0 && pwFire(st, 'orphans:' + sid, nowS, cooldown)) {
    var max = ah.cfgNum('procwatch.orphan_max_named'), shown = listed.slice(0, max);
    listed.forEach(function (f) { st.last['orphan-ack:' + sid + ':' + f.pid + ':' + f.cmd] = nowS; });
    var modes = r.modes && typeof r.modes === 'object' ? Object.keys(r.modes).map(function (k) { return k + '=' + r.modes[k]; }).join(', ') : '';
    var n = listed.length + unlisted;
    parts.push(pwMsg('warn',
      text.render(ah.cfg('procwatch.msg_orphans_what'), { n: n, list: shown.map(function (f) { return pwProcOwned(f, root); }).join('; '), more: pwMore(n, shown.length) }),
      text.render(ah.cfg('procwatch.msg_orphans_why'), { modes: modes }),
      text.render(ah.cfg('procwatch.msg_orphans_instead'), { pids: listed.map(function (f) { return f.pid; }).join(',') }), true));
  }
  var stopped = (Array.isArray(r.kills) ? r.kills : []).filter(function (e) { return e.outcome !== 'gone' && typeof e.ts_s === 'number' && e.ts_s + cooldown > nowS; });
  if (stopped.length > 0 && pwFire(st, 'killed:' + sid, nowS, cooldown)) {
    parts.push(pwMsg('tip', text.render(ah.cfg('procwatch.msg_killed'), { n: stopped.length, list: stopped.map(function (f) { return pwProcOwned(f, root); }).join('; ') }), '', ''));
  }
}

// Leaked Codex broker trees: ONE summary per session and set of trees.
function pwAge(sec) { return sec >= 86400 ? Math.floor(sec / 86400) + 'd ' + Math.floor((sec % 86400) / 3600) + 'h' : sec >= 3600 ? Math.floor(sec / 3600) + 'h' : Math.floor(sec / 60) + 'm'; }

function pwBrokers(r, sid, nowS, st, parts) {
  var b = pwObj(r.broker_leaks), listed = Array.isArray(b.listed) ? b.listed : [];
  var count = typeof b.count === 'number' ? b.count : listed.length;
  // once per state: the same trees are not named again, a new one is
  var trees = listed.map(function (l) { return l.pid; }).sort().join(',');
  if (count <= 0 || listed.length === 0 || !pwFire(st, 'brokers:' + sid + ':' + trees, nowS, Infinity)) return;
  var items = listed.map(function (l) {
    return text.render(ah.cfg('procwatch.msg_broker_item'), { pid: l.pid, cwd: l.cwd || '?', children: l.children, mem: l.mem, age: pwAge(typeof l.age_s === 'number' ? l.age_s : 0) });
  });
  parts.push(pwMsg('warn', text.render(ah.cfg('procwatch.msg_broker_what'), { n: count, list: items.join('; '), more: pwMore(count, listed.length) }),
    text.render(ah.cfg('procwatch.msg_broker_why'), { mode: b.mode || '' }),
    text.render(ah.cfg('procwatch.msg_broker_instead'), { cmds: listed.map(function (l) { return l.stop_cmd; }).join(' ; ') }), true));
}

// One warning per state: a process (kind and pid) or a system condition (kind, and the pressure level) is named once while the report
// keeps listing it, whatever its usage figure; once it left the report, its return warns again.
function pwResource(r, sid, myPid, st, parts) {
  var prefix = ah.cfg('procwatch.resource_shown_key') + ':' + sid + ':' + myPid + ':', present = {}, lines = [], pids = [], system = false;
  (Array.isArray(r.resource) ? r.resource : []).forEach(function (w) {
    var sp = typeof w.session_pid === 'number' ? w.session_pid : 0;
    var mine = sp === 0 || (myPid !== 0 && sp === myPid) || (sid !== '' && w.session === sid);
    if (!mine) return;
    var sys = w.kind === 'swap' || w.kind === 'pressure';
    var level = w.kind === 'pressure' ? ah.re.find(ah.cfg('resource_watch.level_re'), '', String(w.usage)) : null;
    var key = prefix + w.kind + ':' + (sys ? (level === null ? '' : String(w.usage)) : w.pid + ':' + w.name);
    var told = present[key] === true || st.last[key] !== undefined;
    present[key] = true;
    if (told) return;
    st.last[key] = typeof w.ts_s === 'number' ? w.ts_s : 0;
    st.dirty = true;
    if (w.kind === 'swap') lines.push(text.render(ah.cfg('resource_watch.msg_swap'), { used: w.usage, limit: w.limit }));
    else if (w.kind === 'pressure') lines.push(text.render(ah.cfg('resource_watch.msg_pressure'), { value: w.usage, limit: w.limit }));
    else { lines.push(text.render(ah.cfg('resource_watch.msg_proc_what'), { name: w.name, pid: w.pid, session: sp, usage: w.usage, limit: w.limit })); pids.push(w.pid); }
    if (sys) system = true;
  });
  Object.keys(st.last).forEach(function (k) { if (k.indexOf(prefix) === 0 && !present[k]) { delete st.last[k]; st.dirty = true; } });
  if (lines.length === 0) return;
  var instead = [];
  if (pids.length > 0) instead.push(text.render(ah.cfg('resource_watch.msg_instead'), { pids: pids.join(',') }));
  if (system) instead.push(ah.cfg('resource_watch.msg_instead_system'));
  parts.push(pwMsg('warn', text.render(ah.cfg('resource_watch.msg_what'), { list: lines.join('; ') }), ah.cfg('resource_watch.msg_why'), instead.join(' '), true));
}

// The free space of a volume line ("38.0 GB", "512 MB") in GB, or NaN.
function pwFreeGb(text0) {
  var m = /^\s*([0-9]+(?:\.[0-9]+)?)\s*(GB|MB)\s*$/.exec(String(text0));
  if (m === null) return NaN;
  return m[2] === 'GB' ? Number(m[1]) : Number(m[1]) * ah.cfgNum('disk_watch.bytes_per_mb') / ah.cfgNum('disk_watch.bytes_per_gb');
}

// diskWatch.repeatOnChangeOnly: the low-space warning is due when a volume's level changed (a worse level is never held back), its
// free space fell by `diskWatch.repeatDropGb` since the last warning, or `diskWatch.repeatSeconds` passed (the reminder floor);
// the drop and the floor also wait out the cooldown. A volume that is no longer low is forgotten, so a relapse warns at once.
function pwDiskDue(st, sid, low, nowS, cooldown) {
  var drop = ah.settings.num('disk_watch.num_repeat_drop_gb'), floorS = ah.settings.num('disk_watch.num_repeat_s'), quiet = ah.settings.num('disk_watch.num_quiet_s');
  var prefix = sid + ':', seen = {}, due = false;
  low.forEach(function (v) {
    var key = prefix + v.path, prev = pwObj(st.disk[key]), free = pwFreeGb(v.free);
    seen[key] = true;
    var idle = typeof prev.at === 'number' ? nowS - prev.at : Infinity;
    if (prev.level !== v.level) {
      // inside the quiet window only a worse level warns: a volume hovering at a floor must not warn at every crossing
      if (quiet > 0 && idle >= 0 && idle < quiet && ah.cfg('disk_watch.level_rank').indexOf(v.level) <= ah.cfg('disk_watch.level_rank').indexOf(prev.level)) return;
      due = true;
      return;
    }
    // a record from the future (the clock was set back) cannot be trusted to hold anything back: warn
    if (idle < 0) { due = true; return; }
    if (idle < cooldown) return;
    if (isFinite(free) && typeof prev.free === 'number' && prev.free - free >= drop) due = true;
    else if (floorS > 0 && idle >= floorS) due = true;
  });
  // a volume no longer low is forgotten, except inside the quiet window: its relapse is the same episode
  Object.keys(st.disk).forEach(function (k) {
    var e = pwObj(st.disk[k]);
    if (k.indexOf(prefix) === 0 && !seen[k] && !(quiet > 0 && typeof e.at === 'number' && nowS - e.at >= 0 && nowS - e.at < quiet)) { delete st.disk[k]; st.dirty = true; }
  });
  if (!due) {
    if (low.length === 0) return false; // nothing is low: only the recovery above ran
    // the old rule (one warning per cooldown at an unchanged level) would have warned again here: a saved repeat
    var seenAll = low.every(function (v) { var e = pwObj(st.disk[prefix + v.path]); return typeof e.at === 'number' && nowS - e.at >= cooldown; });
    if (seenAll) waste.note(sid, 'repeated_advisory', 'disk_unchanged', pwDiskLines(low).join('\n').length);
    return false;
  }
  low.forEach(function (v) { st.disk[prefix + v.path] = { level: v.level, free: pwFreeGb(v.free), at: nowS }; });
  st.dirty = true;
  return true;
}

// Whether the low-space warning is due. With repeat-on-change the state logic runs on every report, also when no volume is low:
// that is how a recovered volume is forgotten, so a relapse at the same level warns again.
function diskDue(st, sid, low, critical, nowS, cooldown) {
  if (ah.settings.bool('disk_watch.sw_repeat_on_change_only')) return pwDiskDue(st, sid, low, nowS, cooldown) && low.length > 0;
  return low.length > 0 && pwFire(st, 'disk:' + sid + ':' + (critical ? 'critical' : 'warn'), nowS, cooldown);
}

function pwDiskLines(low) {
  return low.map(function (v) { return text.render(ah.cfg('disk_watch.msg_vol'), { path: v.path, free: v.free, pct: v.pct, level: v.level }); });
}

// The least free space (GB) among the volumes in `low`, from the report's human size text (`12.3 GB` / `640 MB`); null when a size cannot be read.
function pwLeastFreeGb(low) {
  var least = null, re = ah.cfg('disk_watch.free_re');
  for (var i = 0; i < low.length; i++) {
    var m = ah.re.find(re, '', String(low[i].free));
    if (m === null) return null;
    var g = parseFloat(String(low[i].free));
    if (isNaN(g)) return null;
    if (String(low[i].free).indexOf(ah.cfg('disk_watch.free_mb_unit')) >= 0) g = g * ah.cfgNum('disk_watch.bytes_per_mb') / ah.cfgNum('disk_watch.bytes_per_gb');
    if (least === null || g < least) least = g;
  }
  return least;
}

// True only when every volume the report calls critical was read just now and is above both critical floors: the saved report may be
// up to procwatch.report_max_age_s old. A read that fails is not healthy, so the report's figure then stands.
function pwLiveHealthy(low) {
  var gbMin = ah.settings.num('disk_watch.critical_gb'), pctMin = ah.settings.num('disk_watch.critical_pct');
  return low.filter(function (v) { return v.level === 'critical'; }).every(function (v) {
    var s = null;
    try { s = ah.fs.space(v.path); } catch (e) { return false; }
    if (s === null || !(s.total > 0)) return false;
    var freeGb = s.free / ah.cfgNum('disk_watch.bytes_per_gb'), pct = s.free * ah.cfgNum('disk_watch.percent_base') / s.total;
    return !((gbMin > 0 && freeGb < gbMin) || (pctMin > 0 && pct < pctMin));
  });
}

// The simple commands `cmd` executes, each as its program (path removed) followed by its first disk_watch.judge_words words, as one text:
// heredoc bodies that are only text, quoted arguments and mail or note bodies are no commands; a wrapper (`nice`, `env X=1`, `taskpolicy`,
// `sh -c "..."`, `eval`) is read through, as every other command guard reads it (laneWaste.commandsAll, roles.heredocSplit). null when the
// command cannot be read exactly.
function pwJudged(cmd) {
  var hd = roles.heredocSplit(cmd), texts = [hd.text].concat(hd.runs), out = [], n = ah.cfgNum('disk_watch.judge_words');
  for (var t = 0; t < texts.length; t++) {
    var cs = laneWaste.commandsAll(texts[t], 0);
    if (cs.overflow) return null;
    for (var c = 0; c < cs.length; c++) out.push([shellScan.basename(cs[c].words[0])].concat(cs[c].words.slice(1, 1 + n)).join(' '));
  }
  return out;
}

// Whether `cmd` is a heavy command that the critical level acts on, judged on what it executes (pwJudged), never on text inside it. A
// command of the large class (disk_watch.large_command_re: a release build, a full Rust build, a clone, a worktree) always is. A small
// compile or check (disk_watch.light_command_re) is held back only when the least free space has fallen under disk_watch.light_floor_gb
// (or cannot be read: unknown is held back). Any other match of disk_watch.heavy_command_re keeps the critical floor. An unreadable
// command is judged as heavy.
function pwHeavy(cmd, low) {
  if (typeof cmd !== 'string') return false;
  var cs = pwJudged(cmd), light = false;
  if (cs === null) return true;
  for (var i = 0; i < cs.length; i++) {
    if (!ah.re.test(ah.cfg('disk_watch.heavy_command_re'), 'i', cs[i])) continue;
    if (ah.re.test(ah.cfg('disk_watch.large_command_re'), 'i', cs[i]) || !ah.re.test(ah.cfg('disk_watch.light_command_re'), 'i', cs[i])) return true;
    light = true;
  }
  if (!light) return false;
  var free = pwLeastFreeGb(low);
  return free === null || free < ah.cfgNum('disk_watch.light_floor_gb');
}

function pwDiskInstead(disk) {
  var g = Array.isArray(disk.growth) ? disk.growth : [], growth = '';
  if (g.length > 0) growth = text.render(ah.cfg('disk_watch.msg_growth'), { list: g.map(function (e) { return e.path + ' (' + e.size + ')'; }).join(', ') });
  var rc = Array.isArray(disk.reclaim) ? disk.reclaim : [], reclaim = '';
  if (rc.length > 0) {
    reclaim = text.render(ah.cfg('disk_watch.msg_reclaim'), { list: rc.map(function (e) {
      return text.render(ah.cfg('disk_watch.msg_reclaim_item'), { path: e.path, size: e.size, cmd: typeof e.cmd === 'string' && e.cmd !== '' ? text.render(ah.cfg('disk_watch.msg_reclaim_cmd'), { cmd: e.cmd }) : '' });
    }).join(ah.cfg('disk_watch.msg_reclaim_sep')) });
  }
  return text.render(ah.cfg('disk_watch.msg_instead'), { growth: growth, reclaim: reclaim });
}

// ---- the size of a project's .anti-hall folder: registered here, measured by the folder_size job, read here ----

function pwStateFile(key) { return ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + ah.cfg(key); }

function pwProjects(key) {
  var raw = pwRead(pwStateFile(key));
  if (raw === null) return {};
  try { return pwObj(pwObj(JSON.parse(raw)).projects); } catch (e) { return {}; }
}

// Record that a session is in the project `root`, so the job measures it. The home directory's own folder is the engine's, no project.
function pwRegister(root, home, nowS) {
  if (!root || root === '/' || root === (ah.fs.realpath(home) || home) || !ah.fs.isDir(root + '/' + ah.cfg('disk_watch.folder_name'))) return;
  var all = pwProjects('disk_watch.folder_projects_file'), seen = all[root];
  if (typeof seen === 'number' && seen <= nowS && nowS - seen < ah.cfgNum('disk_watch.folder_seen_every_s')) return;
  all[root] = nowS;
  var keep = {}, active = ah.cfgNum('disk_watch.folder_active_s');
  Object.keys(all).filter(function (k) { return typeof all[k] === 'number' && nowS - all[k] < active; })
    .sort(function (a, b) { return all[b] - all[a]; }).slice(0, ah.cfgNum('disk_watch.folder_max_projects')).forEach(function (k) { keep[k] = all[k]; });
  try { ah.state.writeAtomic(pwStateFile('disk_watch.folder_projects_file'), JSON.stringify({ projects: keep })); } catch (e) { /* the next prompt records it */ }
}

function pwOver(bytes, key) {
  var gb = ah.settings.num(key);
  return gb > 0 && typeof bytes === 'number' && bytes > gb * ah.cfgNum('disk_watch.bytes_per_gb');
}

function pwFolderSize(e) { return (e.complete === true ? '' : ah.cfg('disk_watch.folder_msg_least')) + e.size; }

function pwFolderList(rows) { return rows.map(function (f) { return text.render(ah.cfg('disk_watch.folder_msg_item'), { name: f.name, size: f.size }); }).join(', '); }

// The warning for a session of the project `root`, once per diskWatch.folderRepeatSeconds and level.
function pwFolderWarn(root, sid, nowS, st, parts) {
  var e = pwObj(pwProjects('disk_watch.folder_sizes_file')[root]), rows = Array.isArray(e.folders) ? e.folders : [];
  if (typeof e.ts_s !== 'number' || nowS - e.ts_s > ah.cfgNum('disk_watch.folder_use_runs') * ah.settings.num('disk_watch.num_folder_every_s')) return;
  var full = pwOver(e.bytes, 'disk_watch.num_folder_block_gb'), total = full || pwOver(e.bytes, 'disk_watch.num_folder_warn_gb');
  var big = rows.filter(function (f) { return pwOver(f.bytes, 'disk_watch.num_folder_part_gb'); });
  if (!total && big.length === 0) return;
  if (!pwFire(st, 'folder:' + sid + ':' + root + ':' + (full ? 'full' : 'warn'), nowS, ah.settings.num('disk_watch.num_folder_repeat_s'))) return;
  parts.push(pwMsg('warn', text.render(ah.cfg('disk_watch.folder_msg_what'), { dir: e.dir, size: pwFolderSize(e), list: pwFolderList(total ? rows : big) }),
    ah.cfg('disk_watch.folder_msg_why'), ah.cfg('disk_watch.folder_msg_instead'), true));
}

// `abs` with the part of it that exists resolved: the target of a copy is often not there yet.
function pwReal(abs) {
  for (var at = abs, rest = ''; at !== ''; at = at.slice(0, at.lastIndexOf('/'))) {
    var real = ah.fs.realpath(at);
    if (real) return real.replace(/\/$/, '') + rest;
    rest = at.slice(at.lastIndexOf('/')) + rest;
  }
  return abs;
}

// Whether `cmd` names one of `names` as a whole word (a path's last part too): `start` and `target/` hold no `tar`.
function pwNames(cmd, names) { return new RegExp('(?:^|[^\\w.-])(?:' + names.map(function (n) { return n.replace(/\W/g, '\\$&'); }).join('|') + ')(?![\\w.-])').test(cmd); }

// Whether an archive command's arguments extract; a create, a list or an update writes nothing into the working directory.
function pwExtracts(args) {
  return args.some(function (a, i) { return (i === 0 || a.charAt(0) === '-') && ah.re.test(ah.cfg('disk_watch.folder_archive_extract_re'), '', a); });
}

// Whether the shell reader took a wrong word of `verb` for the destination: the last word is the value of an option, or an option names the
// folder in a form it does not split. The real target is then unknown, and an unknown target never refuses.
function pwMisread(verb, args) {
  var values = ah.cfg('disk_watch.folder_value_opt_res')[verb], dirs = ah.cfg('disk_watch.folder_dir_opt_res')[verb], last = args.length - 1;
  while (last > 0 && (args[last].charAt(0) === '-' || args[last].indexOf('=') >= 0)) last--;
  if (values && last > 0 && ah.re.test(values, '', args[last - 1])) return true;
  return !!dirs && args.some(function (a) { return ah.re.test(dirs, '', a); });
}

// The paths one written-file row of the shell reader (wd.bashWrites) copies content to, by a command of disk_watch.folder_commands; `rows`
// are all rows of the command. Empty for another command, for a source of a move, for notes, and for a target that cannot be named.
function pwCopyTarget(w, rows) {
  var names = ah.cfg('disk_watch.folder_commands'), indirect = false, words = null;
  laneWaste.commandsAll(w.seg, 0).forEach(function (c) {
    if (words !== null) return;
    var first = shellScan.basename(c.words[0]);
    if (names.indexOf(first) >= 0) { words = c.words; return; }
    if (ah.cfg('workdetect.indirect_verbs').indexOf(first) < 0) return;
    var at = c.words.findIndex(function (x) { return names.indexOf(shellScan.basename(x)) >= 0; });
    if (at > 0) { indirect = true; words = c.words.slice(at); }
  });
  if (words === null) return null;
  var verb = shellScan.basename(words[0]), args = words.slice(1), redirect = String(w.kind).indexOf('redirect') === 0;
  var archive = ah.cfg('disk_watch.folder_archive_commands').indexOf(verb) >= 0, free = ah.cfg('disk_watch.folder_free_re');
  if (redirect) return archive && args.indexOf(ah.cfg('disk_watch.folder_archive_stdout')) >= 0 ? w.abs : null;
  if (w.abs === null) return archive && pwExtracts(args) && !args.some(function (a) { return ah.re.test(ah.cfg('disk_watch.folder_archive_dir_re'), '', a); }) ? w.cwd || null : null;
  if (ah.re.test(free, 'i', w.abs) || pwMisread(verb, args)) return null;
  if (!archive) {
    var sources = args.filter(function (a) { return a.charAt(0) !== '-'; }).slice(0, -1);
    if (!indirect && sources.length > 0 && sources.every(function (a) { return ah.re.test(free, 'i', a); })) return null;
  }
  if (!indirect && ah.cfg('disk_watch.folder_move_commands').indexOf(verb) >= 0) {
    if (w.kind !== 'dest') return null;
    w.from = rows.filter(function (x) { return x.seg === w.seg && x.kind === 'verb' && x.abs !== null; }).map(function (x) { return x.abs; });
  }
  return w.abs;
}

// `cmd` with the shell keywords in front of a command blanked (`do cp ...`, `then mv ...`): the reader takes the first word as the program.
function pwBare(cmd) {
  var words = ah.cfg('lane_waste.prefix_words').filter(function (k) { return /^[a-z]+$/.test(k); }).join('|');
  var hidden = wd.neutralize(cmd), out = cmd, re = new RegExp('(?:^|[;&|\\n(])\\s*((?:(?:' + words + ')\\s+)+)', 'g'), m;
  if (hidden.length !== cmd.length) return cmd;
  while ((m = re.exec(hidden)) !== null) {
    var at = m.index + m[0].length - m[1].length;
    out = out.slice(0, at) + m[1].replace(/\S/g, ' ') + out.slice(at + m[1].length);
  }
  return out;
}

// The refusal of a command that copies into a folder above diskWatch.folderBlockGb; null when it may run. Only a recent measurement
// counts, and a size that is a floor (the time ran out) counts when the floor itself is above the limit.
function pwFolderRefusal(p, cmd, nowS) {
  if (typeof cmd !== 'string' || !ah.settings.bool('disk_watch.sw_folder_block')) return null;
  if (!pwNames(cmd, ah.cfg('disk_watch.folder_commands'))) return null;
  var all = pwProjects('disk_watch.folder_sizes_file'), maxAge = ah.settings.num('disk_watch.num_folder_max_age_s');
  var full = Object.keys(all).filter(function (k) {
    var e = pwObj(all[k]), age = nowS - e.ts_s;
    return typeof e.dir === 'string' && age >= 0 && age <= maxAge && pwOver(e.bytes, 'disk_watch.num_folder_block_gb');
  });
  if (full.length === 0) return null;
  var cwd = p[ah.cfg('procwatch.f_cwd')] || hookProc.cwd(p), rows = wd.bashWrites(pwBare(cmd), { cwd: cwd, vars: {} });
  for (var i = 0; i < rows.length; i++) {
    var to = pwCopyTarget(rows[i], rows);
    if (!to) continue;
    var real = pwReal(to);
    for (var k = 0; k < full.length; k++) {
      var e = all[full[k]], from = rows[i].from || [];
      if (!wd.isUnder(real, e.dir)) continue;
      if (from.length > 0 && from.every(function (f) { return wd.isUnder(pwReal(f), e.dir); })) continue;
      var here = pwProjectRoot(cwd), inside = here.checkout && wd.isUnder(here.root, e.dir);
      return { block: text.message('block', ah.cfg('procwatch.guard_name'), {
        what: text.render(ah.cfg('disk_watch.folder_block_what'), { dir: e.dir, size: pwFolderSize(e), limit: ah.settings.num('disk_watch.num_folder_block_gb'), list: pwFolderList(Array.isArray(e.folders) ? e.folders : []) }),
        why: (inside ? text.render(ah.cfg('disk_watch.folder_msg_inside'), { clone: here.root }) + ' ' : '') + ah.cfg('disk_watch.folder_block_why'),
        instead: text.render(ah.cfg('disk_watch.folder_block_instead'), { root: "'" + full[k].replace(/'/g, "'\\''") + "'" }), details: true }) };
    }
  }
  return null;
}

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  var event = p[ah.cfg('procwatch.f_event')];
  if (typeof event !== 'string' || ah.cfg('procwatch.advisory_events').indexOf(event) < 0) return 'allow';
  if (ah.settings.skipped(ah.cfg('procwatch.guard_name'))) return 'allow';
  var home = ah.env.get(ah.cfg('env.home'));
  if (home === null) home = ah.env.get(ah.cfg('env.home_alt'));
  if (!home) return 'allow';
  var nowS = Math.floor(Date.now() / 1000), pre = event === ah.cfg('procwatch.pre_tool_event');
  var input = p[ah.cfg('procwatch.f_tool_input')], cmd = input && typeof input === 'object' ? input[ah.cfg('procwatch.f_command')] : '';
  var sid = typeof p[ah.cfg('procwatch.f_session')] === 'string' ? p[ah.cfg('procwatch.f_session')] : '';
  var mine = parseInt(ah.env.get(ah.cfg('procwatch.owner_var')) || '', 10);
  var myPid = isNaN(mine) ? 0 : mine;
  var st = null, parts = [];
  function answer() {
    if (st !== null) pwSave(st, nowS);
    return parts.length > 0 ? { advisory: text.advisoryJson(event, parts.join('\n')) } : 'allow';
  }

  // ---- the project's .anti-hall folder: neither the process report nor its switch is needed ----
  var folderOn = ah.settings.bool('disk_watch.sw_folder'), root = pre ? '' : pwProjectRoot(p[ah.cfg('procwatch.f_cwd')] || hookProc.cwd(p)).root;
  if (folderOn && pre) {
    var refusal = pwFolderRefusal(p, cmd, nowS);
    if (refusal !== null) return refusal;
  }
  var r = ah.settings.bool('procwatch.sw_enabled') ? pwReport() : null;
  if (r !== null && (typeof r.ts_s !== 'number' || nowS - r.ts_s > ah.cfgNum('procwatch.report_max_age_s'))) r = null;
  if (pre && r === null) return 'allow';
  st = pwLoad();
  if (folderOn && !pre) {
    pwRegister(root, home, nowS);
    pwFolderWarn(root, sid, nowS, st, parts);
  }
  if (r === null) return answer();

  // ---- disk: the report's volumes; a heavy command at critical is warned about (or blocked by opt-in) ----
  var disk = r.disk && typeof r.disk === 'object' ? r.disk : null;
  if (disk !== null && ah.settings.bool('disk_watch.sw_enabled')) {
    var low = (Array.isArray(disk.volumes) ? disk.volumes : []).filter(function (v) { return v.level !== 'ok'; });
    var critical = low.some(function (v) { return v.level === 'critical'; });
    var cooldown = ah.settings.num('disk_watch.cooldown_s');
    if (pre) {
      if (critical && pwHeavy(cmd, low)) {
        if (ah.settings.bool('disk_watch.block_at_critical')) {
          pwSave(st, nowS);
          if (pwLiveHealthy(low)) return 'allow'; // the space came back since the report: nothing to block or to record as told
          return { block: text.message('block', ah.cfg('procwatch.guard_name'), { what: text.render(ah.cfg('disk_watch.msg_blocked'), { list: pwDiskLines(low).join('; ') }), instead: pwDiskInstead(disk) }) };
        }
        if (ah.settings.bool('tool_advisory.sw_disk') ? dedupe.advisory(p, 'disk', low.map(function (v) { return [v.path, v.level]; }).sort(), ah.cfg('disk_watch.msg_heavy')) : pwFire(st, 'heavy:' + sid, nowS, cooldown)) {
          parts.push(pwMsg('warn', ah.cfg('disk_watch.msg_heavy') + ' ' + text.render(ah.cfg('disk_watch.msg_what'), { list: pwDiskLines(low).join('; ') }), ah.cfg('disk_watch.msg_why'), pwDiskInstead(disk)));
        }
      } else if (!critical) {
        dedupe.advisory(p, 'disk', low.map(function (v) { return [v.path, v.level]; }).sort(), '');
      }
    } else if (diskDue(st, sid, low, critical, nowS, cooldown)) {
      parts.push(pwMsg('warn', text.render(ah.cfg('disk_watch.msg_what'), { list: pwDiskLines(low).join('; ') }), ah.cfg('disk_watch.msg_why'), pwDiskInstead(disk)));
    }
  }
  if (pre) return answer();

  // ---- orphans, stops and resource warnings from the report ----
  pwOrphans(r, sid, nowS, st, parts, root);
  pwBrokers(r, sid, nowS, st, parts);
  pwResource(r, sid, myPid, st, parts);
  return answer();
}
