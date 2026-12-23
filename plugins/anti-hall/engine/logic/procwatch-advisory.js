// check = "procwatch-advisory" (SessionStart, UserPromptSubmit, PreToolUse; engine-only, no Node twin). Turns the process watch's
// report (the scheduled `procwatch` job writes it: orphans, stops, resource warnings, free disk space) into ONE advisory per event,
// with cooldowns kept in a small state file. It reads facts and warns; it never signals a process and never deletes anything.
// At critical disk space a PreToolUse command that writes a lot of data is warned about, or blocked when the owner opted into
// diskWatch.blockAtCritical. A script failure defers to the no-op fallback hook: a broken script is silence, never a block.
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
  var keep = ah.cfgNum('procwatch.state_keep_s');
  Object.keys(st.last).forEach(function (k) { if (nowS - st.last[k] > keep) delete st.last[k]; });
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

// Leaked Codex broker trees: ONE summary per session and cooldown (the subject of each tree is in its line, never in the key).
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

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  var event = p[ah.cfg('procwatch.f_event')];
  if (typeof event !== 'string' || ah.cfg('procwatch.advisory_events').indexOf(event) < 0) return 'allow';
  if (!ah.settings.bool('procwatch.sw_enabled') || ah.settings.skipped(ah.cfg('procwatch.guard_name'))) return 'allow';
  var home = ah.env.get(ah.cfg('env.home'));
  if (home === null) home = ah.env.get(ah.cfg('env.home_alt'));
  if (!home) return 'allow';
  var r = pwReport();
  if (r === null || typeof r.ts_s !== 'number') return 'allow';
  var nowS = Math.floor(Date.now() / 1000);
  if (nowS - r.ts_s > ah.cfgNum('procwatch.report_max_age_s')) return 'allow';
  var sid = typeof p[ah.cfg('procwatch.f_session')] === 'string' ? p[ah.cfg('procwatch.f_session')] : '';
  var mine = parseInt(ah.env.get(ah.cfg('procwatch.owner_var')) || '', 10);
  var myPid = isNaN(mine) ? 0 : mine;
  var st = pwLoad(), parts = [];

  // ---- disk: the report's volumes; a heavy command at critical is warned about (or blocked by opt-in) ----
  var disk = r.disk && typeof r.disk === 'object' ? r.disk : null;
  if (disk !== null && ah.settings.bool('disk_watch.sw_enabled')) {
    var low = (Array.isArray(disk.volumes) ? disk.volumes : []).filter(function (v) { return v.level !== 'ok'; });
    var critical = low.some(function (v) { return v.level === 'critical'; });
    var cooldown = ah.settings.num('disk_watch.cooldown_s');
    if (event === ah.cfg('procwatch.pre_tool_event')) {
      var input = p[ah.cfg('procwatch.f_tool_input')], cmd = input && typeof input === 'object' ? input[ah.cfg('procwatch.f_command')] : '';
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
  if (event === ah.cfg('procwatch.pre_tool_event')) {
    pwSave(st, nowS);
    return parts.length > 0 ? { advisory: text.advisoryJson(event, parts.join('\n')) } : 'allow';
  }

  // ---- orphans, stops and resource warnings from the report ----
  pwOrphans(r, sid, nowS, st, parts, pwProjectRoot(p[ah.cfg('procwatch.f_cwd')] || hookProc.cwd(p)).root);
  pwBrokers(r, sid, nowS, st, parts);
  pwResource(r, sid, myPid, st, parts);
  pwSave(st, nowS);
  return parts.length > 0 ? { advisory: text.advisoryJson(event, parts.join('\n')) } : 'allow';
}
