// check = "codex-availability" (SessionStart; codex-quota-detect.js and codex-nudge.js build on this script). The Codex availability and
// quota hooks, which share the quota record in `~/.anti-hall/codex-availability.json`. This one probes PATH for a real codex executable,
// records it (merging into the file, never clobbering the quota half), folds a usage-limit error found in a background Codex job log into
// the quota record, and tells the session: the Codex text when the session is a Codex one, or a Claude tip while Codex is on PATH, plus a
// warning line while a recorded outage is live. A state file or date the script cannot read the way Node reads it is never overwritten and adds no outage note (counted). Mirrors
// hooks/codex-availability.js and hooks/lib/codex-quota.js. Keys and texts: codex_handover.toml (codex_handover.*).
'use strict';

function cxT(k) { return ah.cfg('codex_handover.' + k); }
function cxN(k) { return ah.cfgNum('codex_handover.' + k); }

// `ANTIHALL_JUDGE_CHILD=1`: the judge child's hooks are no-ops.
function cxJudgeChild() { return ah.env.get(cxT('judge_child_env')) === cxT('judge_child_on'); }

// The home directory state files live under, or null (no usable HOME, or a test run on the real home).
function cxHome() {
  var h = spawn.stateHome();
  return h.ok === undefined || h.ok === '' ? null : h.ok;
}

// `detectPlatform(payload) === 'codex'`: a turn id, or a Codex rollout transcript.
function cxIsCodex(p) {
  if (!jx.isObj(p)) return false;
  if (typeof p.turn_id === 'string' && p.turn_id !== '') return true;
  var tp = p.transcript_path;
  if (typeof tp !== 'string') return false;
  var last = tp.split(/[\/\\]/).pop(), head = cxT('rollout_prefix'), tail = cxT('rollout_suffix');
  if (last.indexOf(head) === 0 && last.slice(-tail.length) === tail && last.length >= head.length + tail.length) return true;
  var dir = cxT('codex_dir_name'), at = tp.indexOf(dir);
  while (at >= 0) {
    if (at > 0 && /[\/\\]/.test(tp.charAt(at - 1)) && /[\/\\]/.test(tp.charAt(at + dir.length))) return true;
    at = tp.indexOf(dir, at + 1);
  }
  return false;
}

var CX_STATE = ah.cfg('codex_handover.availability_file');

// `readRaw`: the file as an object, {} when missing, unreadable, not JSON or not an object; null when it cannot be read the way Node reads it.
function cxReadRaw(home) {
  var f = jx.read(home + '/' + CX_STATE);
  if (f.big) return null;
  if (f.text === undefined) return {};
  var r = jx.parse(f.text);
  if (r.unsure) return null;
  return !r.invalid && jx.isObj(r.v) ? r.v : {};
}

// `readQuota`: the live outage record {until, reason}, `false` for none, null when unsure.
function cxReadQuota(home, now) {
  var raw = cxReadRaw(home);
  if (raw === null) return null;
  var q = raw.quota;
  if (!q || q.available === true || typeof q.until !== 'number' || !isFinite(q.until) || q.until <= now) return false;
  return { until: q.until, reason: typeof q.reason === 'string' ? q.reason : cxT('quota_default_reason') };
}

// The existing file for a merge. Node merges with `Object.assign`, which runs the `__proto__` setter for such a key instead of copying
// it, so the key is not in what Node writes back: it is dropped here too.
function cxReadForWrite(home) {
  var raw = cxReadRaw(home);
  if (raw !== null) delete raw[cxT('proto_key')];
  return raw;
}

// The UTF-8 size of a text, in bytes.
function cxBytes(t) {
  var n = 0;
  for (var i = 0; i < t.length; i++) {
    var c = t.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < t.length) { n += 4; i++; }
    else n += 3;
  }
  return n;
}

// One atomic write of the record: true / false when the disk refused, null when the text is larger than one script write may carry (Node writes it).
function cxWriteRecord(obj) {
  var t = JSON.stringify(obj), cap = ah.cfgNum('script.write_max_bytes');
  if (t.length > cap || (t.length * 3 > cap && cxBytes(t) > cap)) return null;
  try { return ah.state.writeAtomic(CX_STATE, t); } catch (e) { return false; }
}

// `writeMerged`: merge `patch` into the file and write it atomically; true / false when the disk refused, null when unsure.
function cxWriteMerged(home, patch) {
  var merged = cxReadForWrite(home);
  if (merged === null) return null;
  Object.keys(patch).forEach(function (k) { merged[k] = patch[k]; });
  return cxWriteRecord(merged);
}

// `recordQuota`: record an outage lasting until `until` (epoch ms, or none/unparseable for the default cooldown).
function cxRecordQuota(home, until, reason, now) {
  var u = typeof until === 'number' && isFinite(until) && until > now ? until : now + cxN('default_cooldown_ms');
  var r = (reason || '').trim();
  r = r === '' ? cxT('quota_default_reason') : jx.sliceUnits(r, cxN('quota_reason_max'));
  return cxWriteMerged(home, { quota: { available: false, until: u, reason: r, recordedAt: now } });
}

// Preserve the outage for diagnostics and retain a watermark so old job logs cannot restore it.
function cxRecoverQuota(home, at) {
  var raw = cxReadForWrite(home), q = raw && raw.quota;
  if (!jx.isObj(q) || typeof q.recordedAt !== 'number' || !isFinite(q.recordedAt) || at <= q.recordedAt || (typeof q.recoveredAt === 'number' && at <= q.recoveredAt)) return true;
  q.available = true;
  q.recoveredAt = at;
  return cxWriteRecord(raw);
}

// Inspect bounded newest rollouts (the active one included); the newest reading wins, files without rate-limit observations are skipped.
function cxRolloutRecovery(home, p) {
  var raw = cxReadRaw(home), q = raw && raw.quota;
  if (!jx.isObj(q) || q.available === true || typeof q.until !== 'number' || q.until <= ah.clock.now() || typeof q.recordedAt !== 'number' || !isFinite(q.recordedAt)) return true;
  var excluded = [];
  for (var attempt = 0; attempt < cxN('recovery_rollout_count'); attempt++) {
    var newest = ah.fs.newestFile(home + '/' + cxT('recovery_sessions_dir'), cxT('rollout_prefix'), cxT('rollout_suffix'), cxN('recovery_max_depth'), excluded);
    if (newest === null) return true;
    excluded.push(newest);
    var tail = ah.fs.readEnd(newest, cxN('recovery_tail_bytes'));
    if (tail === null) return true;
    var lines = tail.split('\n');
    for (var n = lines.length - 1; n >= 0; n--) {
      var parsed = jx.parse(lines[n]);
      if (parsed.invalid || parsed.unsure || !jx.isObj(parsed.v)) continue;
      var event = parsed.v, payload = event.payload;
      if (!jx.isObj(payload) || !Object.prototype.hasOwnProperty.call(payload, 'rate_limits')) continue;
      var limits = payload.rate_limits, windows = cxT('recovery_windows'), seen = false;
      if (!jx.isObj(limits) || limits.limit_id !== cxT('recovery_limit_id') || limits.rate_limit_reached_type || limits.spend_control_reached) return true;
      for (var w = 0; w < windows.length; w++) {
        var win = limits[windows[w]];
        if (win === undefined || win === null) continue;
        if (!jx.isObj(win) || typeof win.used_percent !== 'number' || !isFinite(win.used_percent) || win.used_percent < 0 || win.used_percent >= cxN('recovery_limit_percent')) return true;
        seen = true;
      }
      if (!seen || typeof event.timestamp !== 'string') return true;
      var at = ah.date.parse(event.timestamp);
      if (at.unsure || at.ms === undefined || at.ms > ah.clock.now()) return true;
      return cxRecoverQuota(home, at.ms);
    }
  }
  return true;
}

// True when `text` mentions none of the words a quota message needs.
function cxCannotMatch(t) { var l = t.toLowerCase(); return !cxT('quota_target_words').some(function (w) { return l.indexOf(w) >= 0; }); }

// `parseWhen`: strip ordinals and trailing punctuation, then parse the longest word prefix that is a date: ms, null (none), or 'unsure'.
function cxParseWhen(s) {
  var trimmed = s.replace(new RegExp(cxT('ordinal_re'), 'gi'), '$1').replace(/[.,;\s]+$/, '');
  var words = trimmed.split(/\s+/);
  while (words.length > 0) {
    var d = ah.date.parse(words.join(' '));
    if (d.unsure) return 'unsure';
    if (d.ms !== undefined) return d.ms;
    words.pop();
  }
  return null;
}

// `detectQuotaMessage(text)`: {reason, until} or null; {reason, until: null, dateUnsure: true} when a date only V8 reads exactly is in it; 'unsure' when the reason itself cannot be cut the way Node cuts it.
function cxDetect(t) {
  if (t === '' || cxCannotMatch(t)) return null;
  var m = new RegExp(cxT('quota_re'), 'i').exec(t);
  if (!m) return null;
  var from = t.slice(m.index), head = from.slice(0, Math.min(from.length, cxN('quota_reason_chars')));
  // a cut through a surrogate pair cannot cross into the engine's string handling: the Node hook decides
  var last = head.charCodeAt(head.length - 1);
  if (head.length === cxN('quota_reason_chars') && last >= 0xd800 && last <= 0xdbff) return 'unsure';
  var reason = head.replace(/\s+/g, ' ').trim(), until = null;
  // a date only V8 reads exactly: the outage is still real, so the hit comes back with no date (the default cooldown) and says so
  var tm = new RegExp(cxT('try_again_re'), 'i').exec(from);
  if (tm) { until = cxParseWhen(tm[1]); if (until === 'unsure') return { reason: reason, until: null, dateUnsure: true }; }
  if (until === null) {
    var um = new RegExp(cxT('until_re'), 'i').exec(from);
    if (um) {
      var d = ah.date.parse(um[1].trim());
      if (d.unsure) return { reason: reason, until: null, dateUnsure: true };
      if (d.ms !== undefined) until = d.ms;
    }
  }
  return { reason: reason, until: until };
}

// The newest entries of a directory (by modification time) at least `minMtime` new, at most `limit`.
function cxNewest(dir, filter, limit, minMtime) {
  var names = ah.fs.readdir(dir);
  if (names === null) return null;
  var out = [];
  names.forEach(function (n) {
    if (!filter(n)) return;
    var full = dir + '/' + n, m = ah.fs.mtimeMs(full);
    if (m !== null && m >= minMtime) out.push({ full: full, mtime: m });
  });
  out.sort(function (a, b) { return b.mtime - a.mtime; });
  return out.slice(0, limit);
}

// `scanJobLogs`: fold a usage-limit error found in a background Codex job log into the quota record; false when unsure.
function cxScanJobLogs(home, now) {
  var root = home + '/' + cxT('job_state_dir'), maxFiles = cxN('job_max_files'), minMtime = now - cxN('job_max_age_ms');
  var repos = cxNewest(root, function () { return true; }, cxN('job_max_dirs'), 0);
  if (repos === null) return true;
  var state = cxReadRaw(home), quota = state && state.quota;
  var completed = 0;
  repos.forEach(function (r) {
    var suffix = cxT('recovery_job_suffix');
    var jobs = cxNewest(r.full + '/' + cxT('job_logs_dir'), function (n) { return n.slice(-suffix.length) === suffix; }, maxFiles, minMtime);
    if (jobs === null) return;
    jobs.forEach(function (job) {
      var record = jx.read(job.full);
      if (record.big || record.text === undefined) return;
      var parsed = jx.parse(record.text), v = parsed.v;
      if (parsed.invalid || parsed.unsure || !jx.isObj(v) || v.status !== cxT('recovery_completed_status') || typeof v.completedAt !== 'string') return;
      var at = ah.date.parse(v.completedAt);
      if (!at.unsure && at.ms !== undefined && at.ms <= now && at.ms > completed) completed = at.ms;
    });
  });
  if (jx.isObj(quota) && completed > quota.recordedAt) {
    if (cxRecoverQuota(home, completed) === null) return false;
    state = cxReadRaw(home);
  }
  var recovery = Math.max(completed, (state && state.quota && state.quota.recoveredAt) || 0);
  var suffix = cxT('job_log_suffix'), logs = [];
  repos.forEach(function (r) {
    var l = cxNewest(r.full + '/' + cxT('job_logs_dir'), function (n) { return n.slice(-suffix.length) === suffix; }, maxFiles, minMtime);
    if (l !== null) logs = logs.concat(l);
  });
  logs.sort(function (a, b) { return b.mtime - a.mtime; });
  logs = logs.slice(0, maxFiles);
  for (var i = 0; i < logs.length; i++) {
    if (typeof recovery === 'number' && logs[i].mtime <= recovery) continue;
    var tailText = ah.fs.readEnd(logs[i].full, cxN('job_tail_bytes'));
    if (tailText === null) continue;
    var hit = cxDetect(tailText);
    if (hit === 'unsure') return false;
    if (hit === null) continue;
    var until = hit.until !== null ? hit.until : logs[i].mtime + cxN('default_cooldown_ms');
    if (until <= now) continue;
    var cur = cxReadQuota(home, now);
    if (cur === null) return false;
    if (!(cur && cur.until >= until && jx.isObj(quota) && quota.recordedAt >= logs[i].mtime)) {
      if (cxRecordQuota(home, cur ? Math.max(cur.until, until) : until, hit.reason, Math.max(logs[i].mtime, (jx.isObj(quota) && typeof quota.recordedAt === 'number') ? quota.recordedAt : 0)) === null) return false;
    }
    return true;
  }
  return true;
}

function cxProbe(pathVar) {
  var name = cxT('codex_binary');
  return pathVar.split(cxT('path_separator')).some(function (d) { return d !== '' && ah.fs.isExecutable(posix.normalize(d + '/' + name)); });
}

function cxContext(codex) {
  if (codex) return cxT('avail_context_codex');
  // information, not an order: there is nothing to do at a session start
  return text.message('tip', cxT('avail_guard'), { what: cxT('avail_what'), why: cxT('avail_why') });
}

// `quotaNote`: a warning line while a recorded outage is live, else ''; null when unsure.
function cxQuotaNote(home, codex) {
  var q = cxReadQuota(home, ah.clock.now());
  if (q === null) return null;
  if (q === false) return '';
  var iso;
  try { iso = new Date(q.until).toISOString(); } catch (e) { return ''; }
  var what = text.render(cxT('avail_note_what'), { until: iso, reason: q.reason });
  var instead = text.render(cxT('avail_note_instead'), { tier: codex ? cxT('avail_tier_codex') : cxT('avail_tier_claude') });
  return text.message('warn', cxT('avail_guard'), { what: what, instead: instead }) + '\n';
}

// Once per session and state: true when this session was not yet told `state` (a new outage is a new state). Without a session id,
// or when the record cannot be written, it is told again.
function cxFirstTime(p, state) {
  var sid = jx.isObj(p) && typeof p.session_id === 'string' ? p.session_id : '';
  if (sid === '') return true;
  var dir = cxT('state_dir'), prefix = cxT('avail_told_prefix'), rel = dir + '/' + prefix + '-' + spawn.sanitize(sid) + '.json';
  if (ah.state.readText(rel) === state) return false;
  try { ah.state.writeAtomic(rel, state); } catch (e) { return true; }
  gk.pruneStale(dir, prefix);
  return true;
}

function decide(p) {
  if (cxJudgeChild()) return 'allow';
  var home = cxHome();
  if (home === null) { ah.unable('codex-availability:no_home', 'abandoned'); return 'allow'; } // no usable home (or the real home under a test): no state to keep
  var codex = cxIsCodex(p), available = cxProbe(ah.env.get('PATH') || '');
  // writeState: merge, never clobber the quota half of the file.
  // A file this script cannot read exactly (over the read cap, unparsable depth, a `__proto__` key) is never overwritten: the write is skipped
  // so a recorded outage survives, and the rest of the check goes on (counted).
  var merged = cxReadForWrite(home), ok = true;
  if (merged === null) { ah.unable('codex-availability:state_unreadable'); ok = true; } else {
    merged.available = available;
    merged.checkedAt = ah.clock.now();
    merged.source = cxT('avail_source');
    ok = cxWriteRecord(merged);
    if (ok === null) { ah.unable('codex-availability:record_too_big'); ok = true; }
  }
  if (!ok) return 'allow';
  if (ah.settings.bool('codex_handover.setting_quota_detect') && !cxScanJobLogs(home, ah.clock.now())) ah.unable('codex-availability:job_scan_unsure');
  if (!cxRolloutRecovery(home, p)) ah.unable('codex-availability:recovery_unsure');
  var prefix = cxQuotaNote(home, codex);
  if (prefix === null) { ah.unable('codex-availability:quota_note_unsure'); prefix = ''; }
  // a live outage replaces the availability note: the two say opposite things
  if (!available && prefix === '') return 'allow';
  var said = prefix === '' ? cxContext(codex) : prefix.replace(/\n$/, '');
  if (!cxFirstTime(p, prefix === '' ? 'available' : said)) return 'allow';
  return { advisory: text.advisoryJson(cxT('avail_event'), said) };
}
