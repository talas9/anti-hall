// rules = "codex-scripts": the two Codex-only helper scripts as engine verbs (v1.0 lane L16; ports of codex/scripts/limit-conserve-status.js
// and codex/scripts/write-activation-sentinel.js). `ah-engine codex-limit-status` and `codex-activate` hand in the resolved settings
// (mode, where the mode came from, threshold, account check) and the working directory and print the text this script returns.
// `limitStatus` prints the current figure of each bucket from all usage snapshots (csPick), with its source, age and the other
// readings, and judges limit conservation on those figures (mode, threshold, account-switch guard); `codex` adds Codex's own figures from its rollout files; `activate` is the advisory marker the anti-hall-activate skill writes. Keys: codex_scripts.toml and ctxbudget.toml.
'use strict';

function csAbsent(readings) {
  return { active: false, reason: 'cache-absent', weekly: null, fiveHour: null, sonnetWeekly: null, source: 'manual-only', stale: false, resetsAt: null,
    weeklySource: null, weeklyAgeMs: null, weeklyResetsAt: null, readings: readings || [] };
}

// Every snapshot on disk that belongs to this account: the configured source's files and the host figure. Read only.
function csReadings(home) {
  var out = [], now = ah.clock.now();
  usage.paths(home).concat([usage.orcaPath(home)]).forEach(function (path) {
    var s = usage.parse(path); // a fresh read: this may run inside the daemon, where no request renews the shared memo
    if (s) out.push({ path: path, data: s.parsed.data, source: s.parsed.source || null, id: s.id, ts: s.ts, ageMs: now - s.ts });
  });
  return out;
}

// The current figure of one bucket, or null. A reading counts while it is young enough and its window has not reset. With a
// session profile, readings of that profile come first (one that names no account never outranks them). The newest one fixes the
// window; among the readings of that window the higher figure wins, because usage only rises inside a window.
function csPick(readings, pct, resets) {
  var now = ah.clock.now(), maxAge = ah.cfgNum('ctxbudget.usage_max_stale_ms'), tol = ah.cfgNum('codex_scripts.reset_match_ms');
  var at = function (r) { var t = r.data[resets] ? new Date(r.data[resets]).getTime() : NaN; return isFinite(t) ? t : null; };
  var usable = readings.filter(function (r) {
    return typeof r.data[pct] === 'number' && r.ageMs <= maxAge && !(at(r) !== null && at(r) <= now);
  });
  var profile = usage.profile();
  var own = profile ? usable.filter(function (r) { return r.id === profile; }) : [];
  var pool = own.length ? own : usable;
  if (!pool.length) return null;
  var newest = pool.reduce(function (a, b) { return b.ts > a.ts ? b : a; });
  return pool.filter(function (r) {
    if (r.id && newest.id && r.id !== newest.id) return false;
    // only a reading known to be of the same window may outrank the newest one
    return r === newest || (at(r) !== null && at(newest) !== null && Math.abs(at(r) - at(newest)) <= tol);
  }).reduce(function (a, b) { return b.data[pct] > a.data[pct] || (b.data[pct] === a.data[pct] && b.ts > a.ts) ? b : a; });
}

function csJson(path) {
  var raw = ah.fs.readText(path, 0);
  if (raw === null) return { bad: true };
  try { return { v: JSON.parse(raw) }; } catch (e) { return { bad: true }; }
}

// isAccountSwitchStale of limit-conserve.js: the account state file is read and kept current as the shared lib helpers do
// (hashed account of the session's config directory, one entry per config directory).
function csAccountStale(home, input, cacheMtime) {
  if (!input.accountCheck) return false;
  var who = lcAccountIdentity(home);
  if (who.big || who.id === null) return false;
  var rel = ah.cfg('ctxbudget.account_state'), acc = csJson(home + '/' + rel);
  var entry = lcAccountEntry(acc.v, who);
  var write = function (m) {
    try { ah.state.writeAtomic(rel, lcAccountBody(acc.v, who, m)); } catch (e) { /* best effort, as in Node */ }
  };
  if (!entry) { write(cacheMtime); return false; }
  if (entry[ah.cfg('ctxbudget.account_state_field')] !== who.id) {
    if (cacheMtime !== null && cacheMtime <= entry.usageCacheMtime) return true;
    write(cacheMtime);
    return false;
  }
  if (cacheMtime !== null && cacheMtime !== entry.usageCacheMtime) write(cacheMtime);
  return false;
}

// The newest `n` day folders (<sessions>/<year>/<month>/<day>), newest first.
function csDayDirs(root, n) {
  var out = [];
  var walk = function (dir, depth) {
    var names = ah.fs.listDir(dir) || [];
    for (var i = names.length - 1; i >= 0 && out.length < n; i--) {
      var next = dir + '/' + names[i];
      if (ah.fs.kind(next) !== 'dir') continue;
      if (depth === 1) out.push(next); else walk(next, depth - 1);
    }
  };
  walk(root, ah.cfgNum('codex_scripts.rollout_depth'));
  return out;
}

// The newest rate_limits record of Codex's own limit in the tail of one rollout file, or null.
function csRolloutRecord(path) {
  var tail = ah.transcript.tailLines(path, ah.cfgNum('codex_scripts.rollout_tail_bytes'), ah.cfgNum('codex_scripts.rollout_line_max_bytes'));
  var lines = tail && tail.lines || [], marker = ah.cfg('codex_scripts.rollout_marker'), id = ah.cfg('codex_scripts.rollout_limit_id');
  for (var i = lines.length - 1; i >= 0; i--) {
    var text = lines[i][1];
    if (typeof text !== 'string' || text.indexOf(marker) < 0) continue;
    var o;
    try { o = JSON.parse(text); } catch (e) { continue; }
    var limits = jx.isObj(o) && jx.isObj(o.payload) ? o.payload.rate_limits : null;
    if (!jx.isObj(limits) || (typeof limits.limit_id === 'string' && limits.limit_id !== id)) continue;
    var ts = new Date(o.timestamp).getTime();
    var windows = [limits.primary, limits.secondary].filter(function (w) { return jx.isObj(w) && typeof w.used_percent === 'number'; });
    if (isFinite(ts) && windows.length) return { ts: ts, windows: windows, path: path };
  }
  return null;
}

// Codex's OWN usage figures, from the newest record among the rollout files under the Codex home, or null. Separate from the
// Claude figures and never part of the conservation verdict.
function csCodex(home) {
  var base = ah.env.get(ah.cfg('omc_coexist.omx_home_env'));
  if (typeof base !== 'string' || base.charAt(0) !== '/') base = home + '/' + ah.cfg('omc_coexist.omx_codex_dir');
  var prefix = ah.cfg('codex_scripts.rollout_prefix'), ext = ah.cfg('codex_scripts.rollout_ext'), files = [];
  csDayDirs(base + '/' + ah.cfg('codex_scripts.sessions_dir'), ah.cfgNum('codex_scripts.rollout_day_dirs')).forEach(function (dir) {
    (ah.fs.listDir(dir) || []).forEach(function (name) {
      if (name.indexOf(prefix) !== 0 || name.slice(-ext.length) !== ext) return;
      var m = ah.fs.mtimeMs(dir + '/' + name);
      if (m !== null) files.push({ path: dir + '/' + name, mtime: m });
    });
  });
  files.sort(function (a, b) { return b.mtime - a.mtime; });
  var best = null, max = Math.min(files.length, ah.cfgNum('codex_scripts.rollout_files'));
  // a record is never newer than its file, so the search stops at the first file older than the best record
  for (var i = 0; i < max && !(best && best.ts >= files[i].mtime); i++) {
    var r = csRolloutRecord(files[i].path);
    if (r && (!best || r.ts > best.ts)) best = r;
  }
  if (!best) return null;
  var now = ah.clock.now(), age = now - best.ts, old = age > ah.cfgNum('codex_scripts.codex_stale_ms');
  var windows = best.windows.map(function (w) {
    var end = typeof w.resets_at === 'number' ? w.resets_at * 1000 : null;
    return { usedPercent: w.used_percent, windowMinutes: typeof w.window_minutes === 'number' ? w.window_minutes : null,
      resetsAt: end === null ? null : new Date(end).toISOString(), stale: old || (end !== null && end <= now) };
  });
  // the headline is the fullest window that is still current, else the fullest one (marked stale)
  var top = windows.reduce(function (a, b) { return (a.stale && !b.stale) || (a.stale === b.stale && b.usedPercent > a.usedPercent) ? b : a; });
  return { usedPercent: top.usedPercent, windowMinutes: top.windowMinutes, resetsAt: top.resetsAt, ageMs: age, stale: top.stale, source: best.path, windows: windows };
}

function limitStatus(input) {
  var r = csEvaluate(input);
  try {
    var codex = csCodex(input.home);
    if (codex) r.codex = codex;
  } catch (e) { /* Codex's figures are extra: without them the answer is unchanged */ }
  return { text: JSON.stringify(r, null, 2) + '\n' };
}

function csEvaluate(input) {
  try {
    var home = input.home, mode = input.mode;
    var src = input.modeSource === 'env' ? 'env' : 'settings';
    var readings = [];
    try { readings = csReadings(home); } catch (e) { /* no readings: a forced mode is still honoured below */ }
    var pcts = ah.cfg('ctxbudget.lc_bucket_pct'), resets = ah.cfg('ctxbudget.lc_bucket_resets'), names = ah.cfg('ctxbudget.lc_bucket_trip');
    var picks = pcts.map(function (k, i) { try { return csPick(readings, k, resets[i]); } catch (e) { return null; } });
    var value = function (key) { var i = pcts.indexOf(key); return i >= 0 && picks[i] ? picks[i].data[key] : null; };
    var week = picks[pcts.indexOf(ah.cfg('spawn_usage.weekly_stop_pct_field'))] || null;
    var result = {
      active: false,
      reason: '',
      weekly: value('weeklyPercent'),
      fiveHour: value('fiveHourPercent'),
      sonnetWeekly: value('sonnetWeeklyPercent'),
      source: 'cache',
      stale: week !== null && week.ageMs > ah.cfgNum('codex_scripts.stale_ms'),
      resetsAt: null,
      weeklySource: week && week.source,
      weeklyAgeMs: week && week.ageMs,
      weeklyResetsAt: week && week.data[ah.cfg('spawn_usage.weekly_stop_resets_field')] || null,
      readings: readings.map(function (r) {
        return { source: r.source, path: r.path, ageMs: r.ageMs, weekly: typeof r.data.weeklyPercent === 'number' ? r.data.weeklyPercent : null,
          fiveHour: typeof r.data.fiveHourPercent === 'number' ? r.data.fiveHourPercent : null, weeklyResetsAt: r.data.weeklyResetsAt || null };
      }),
    };
    if (mode === 'on' || mode === 'off') {
      result.active = mode === 'on';
      result.reason = mode === 'on' ? 'manual-on' : '';
      result.source = src;
      return result;
    }
    if (picks.every(function (r) { return r === null; })) return csAbsent(result.readings);
    var trips = [];
    for (var i = 0; i < pcts.length; i++) {
      if (picks[i] === null) { usage.unjudged(ah.cfg('ctxbudget.usage_reader_conserve'), ah.cfg('usage_state.unknown'), ah.cfg('usage_state.reason_missing_bucket')); continue; } // a missing bucket is unknown, never 0%
      if (picks[i].data[pcts[i]] >= input.threshold) trips.push(i);
    }
    if (!trips.length || csAccountStale(home, input, ah.fs.mtimeMs(picks[trips[0]].path))) return result;
    result.active = true;
    result.reason = trips.map(function (i) { return names[i]; }).join('+');
    var ends = trips.map(function (i) { return picks[i].data[resets[i]]; }).filter(function (v) { return v && isFinite(new Date(v).getTime()); });
    ends.sort(function (a, b) { return new Date(a).getTime() - new Date(b).getTime(); });
    result.resetsAt = ends.length ? ends[0] : null;
    return result;
  } catch (e) {
    return csAbsent();
  }
}

// -> {ok}: the marker body as the Node script writes it; `at` is the ISO time, `cwd` the working directory.
function activate(input) {
  var body = JSON.stringify({ activatedAt: input.at, scope: input.cwd }, null, 2) + '\n';
  var ok = ah.state.writeAtomic(ah.cfg('codex_scripts.sentinel_rel'), body);
  return { ok: ok !== false };
}
