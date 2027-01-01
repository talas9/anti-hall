// 73-state.js: shared lib, 17 modules concatenated in file-name order (formerly lib/73-handover.js .. lib/89-usage.js). Section markers keep the old names.

// ==== 73-handover ====
// Shared helpers of the handover checks (mirror hooks/lib/handover-find.js): the session id, the local date, the repository root
// a project's handovers live under and the search for the newest handover. Names, patterns and limits: codex_handover.toml
// (codex_handover.*).
'use strict';
var ho = {
  sanitize: function (raw) {
    var safe = String(raw || '').replace(/[^A-Za-z0-9_-]/g, '');
    return safe || ah.cfg('codex_handover.unknown_session');
  },
  // `localDate()`: the local calendar date as YYYY-MM-DD, or null when the zone is not the engine's own (a request that sets TZ to a
  // zone other than UTC).
  localDate: function () {
    var tz = ah.env.get(ah.cfg('codex_handover.tz_var')), pad = function (n) { return String(n).padStart(2, '0'); };
    if (tz !== null) {
      // a request that names UTC itself has its date from the UTC clock; any other zone is Node's to apply
      if (ah.cfg('codex_handover.utc_zone_names').indexOf(tz) < 0) return null;
      var u = new Date(ah.clock.now());
      return u.getUTCFullYear() + '-' + pad(u.getUTCMonth() + 1) + '-' + pad(u.getUTCDate());
    }
    var t = ah.clock.local(ah.clock.now());
    return t.year + '-' + pad(t.month) + '-' + pad(t.day);
  },
  // The day folders that can hold a file written "today": agents name them by local time, the engine's own writers by UTC. Local first; one
  // entry when the two are the same day or the local date is not known.
  dayNames: function () {
    var utc = new Date(ah.clock.now()).toISOString().slice(0, 10), local = ho.localDate();
    return local === null || local === utc ? [utc] : [local, utc];
  },
  // Of the folders `base/<day>` for `days`, the day whose `name` is the newest non-empty file, or null when none has one.
  dayOf: function (base, name, days) {
    var best = null, bestM = -1;
    for (var i = 0; i < days.length; i++) {
      var st = ah.fs.lstat(base + '/' + days[i] + '/' + name);
      if (st && st.kind === 'file' && st.size > 0 && st.mtimeMs > bestM) { bestM = st.mtimeMs; best = days[i]; }
    }
    return best;
  },
  // `repoRoot(cwd)`: the git top level, or cwd itself when there is none or it is the home directory. null: the host cannot say.
  // The checkout around a directory the way hooks/lib/handover-find.js asks for it: a path that does not exist has none (the host's
  // own answer would look at its nearest existing ancestor, which Node's default does not).
  context: function (cwd) {
    if (ah.fs.realpath(cwd) === null) return { unsure: false, toplevel: null, root: null };
    return ah.repo.context(cwd);
  },
  repoRoot: function (cwd) {
    var ctx = ho.context(cwd);
    if (ctx.unsure) return null;
    var rh = ah.fs.realpath(spawn.osHome() || '') || spawn.osHome();
    return ctx.toplevel && ctx.toplevel !== rh ? ctx.toplevel : cwd;
  },
  // `sessionProjectRoot(cwd)`: the outermost superproject's checkout (a submodule cwd climbs to it), or cwd itself when there is none
  // or it is the home directory; hooks/lib/handover-find.js sessionProjectRoot. null: the host cannot say.
  sessionProjectRoot: function (cwd) {
    var ctx = ho.context(cwd);
    if (ctx.unsure) return null;
    var rh = ah.fs.realpath(spawn.osHome() || '') || spawn.osHome();
    return ctx.root && ctx.root !== rh ? ctx.root : cwd;
  },
  handoversRoot: function (cwd) {
    var r = ho.repoRoot(cwd);
    return r === null ? null : ah.path.join(r, ah.cfg('codex_handover.handovers_dir'));
  },
  dirs: function (p) {
    var names = ah.fs.readdir(p);
    if (names === null) return [];
    return names.filter(function (n) { return ah.fs.kind(p + '/' + n) === 'dir'; });
  },
  // Every file of the session directories under root whose name matches `re` (a RegExp): {filePath, mtimeMs, date, sessionId, seq}.
  collect: function (root, re, only) {
    var out = [];
    ho.dirs(root).forEach(function (date) {
      ho.dirs(root + '/' + date).forEach(function (sid) {
        if (only && sid !== only) return;
        var sp = root + '/' + date + '/' + sid, files = ah.fs.readdir(sp);
        if (files === null) return;
        files.forEach(function (f) {
          var m = re.exec(f);
          if (!m) return;
          var fp = sp + '/' + f, st = ah.fs.lstat(fp), real = ah.fs.isFile(fp);
          if (!st || !real) return;
          out.push({ filePath: fp, mtimeMs: ah.fs.mtimeMs(fp), date: date, sessionId: sid, seq: m[1] ? parseInt(m[1], 10) : 1 });
        });
      });
    });
    return out;
  },
  handoverRe: /^HANDOVER(?:-(\d+))?\.md$/,
  precompactRe: /^PRECOMPACT-(\d+)\.md$/,
  newestHandover: function (root, want) {
    var c = ho.collect(root, ho.handoverRe, null);
    if (c.length === 0) return null;
    var pool = c;
    if (want) { var same = c.filter(function (x) { return x.sessionId === want; }); if (same.length > 0) pool = same; }
    pool.sort(function (a, b) { return b.mtimeMs - a.mtimeMs; });
    // Keep the selected date and session. Editing an earlier brief must not rewind its sequence.
    var newest = pool[0];
    return pool.reduce(function (best, x) {
      return x.date === newest.date && x.sessionId === newest.sessionId && x.seq > best.seq ? x : best;
    }, newest);
  },
};

// ==== 74-emit-dedupe ====
// Shared emit-dedupe store: UserPromptSubmit delivery state, tool-hook advisory fingerprints and the context-loss marker.
// The prompt-delivery helpers mirror hooks/lib/emit-dedupe.js. Files, limits and switches: prompt_emit.toml (emit_dedupe.*).
'use strict';
var dedupe = {
  // `disabled()`: guards.emitDedupe is off, or context.dedupeWindowMin is 0.
  disabled: function () { return !ah.settings.bool('emit_dedupe.sw_enabled') || ah.settings.num('emit_dedupe.num_window_min') === 0; },
  stateRel: function (sessionId) {
    var safe = String(sessionId).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('emit_dedupe.session_safe_max'));
    return ah.cfg('emit_dedupe.state_dir') + '/' + ah.cfg('emit_dedupe.file_prefix') + '-' + safe + '.json';
  },
  readState: function (rel) {
    var raw = ah.state.readText(rel);
    if (raw === null) return {};
    try { var o = JSON.parse(raw); return o && typeof o === 'object' && !Array.isArray(o) ? o : {}; } catch (e) { return {}; }
  },
  // Merge one key into the session file (re-read right before the write), drop keys unseen for the TTL, write atomically.
  // false when the file could not be written.
  writeEntry: function (sessionId, key, entry, now) {
    var rel = dedupe.stateRel(sessionId), state = dedupe.readState(rel);
    state[key] = entry;
    Object.keys(state).forEach(function (k) {
      var e = state[k], seen = e && typeof e.lastSeenAt === 'number' && isFinite(e.lastSeenAt) ? e.lastSeenAt : 0;
      if (!(e && e.sessionOnly) && now - seen > ah.cfgNum('emit_dedupe.key_ttl_ms')) delete state[k];
    });
    var ok = false;
    try { ok = ah.state.writeAtomic(rel, JSON.stringify(state), { leaveTemp: true }); } catch (e) { return false; }
    if (ok) gk.pruneStale(rel.slice(0, rel.lastIndexOf('/')), ah.cfg('emit_dedupe.file_prefix'));
    return ok;
  },
  // Tool-event attachments are not UserPromptSubmit attachments: transcript delivery scans cannot prove them.
  // Store the LAST normalized facts, including silent recovery, not a set of facts ever seen. The caller
  // supplies advisory text only; block text never passes through this method. Persistence failures always speak.
  advisory: function (p, source, facts, content, subject) {
    try {
      var sid = p && p.session_id, profiles = ah.cfg('tool_advisory.profiles'), profile = profiles[source];
      if (!profile || dedupe.disabled() || !ah.settings.bool(profile.setting) || typeof sid !== 'string' || !sid) return !!content;
      var now = ah.clock.now(), key = ah.cfg('tool_advisory.key_prefix') + source + ':' + (subject || '');
      var state = dedupe.readState(dedupe.stateRel(sid)), prev = state[key], hash = ah.sha1(JSON.stringify(facts === undefined ? null : facts));
      var reset = state[ah.cfg('emit_dedupe.reset_key')], resetAt = reset && reset.resetAt || 0;
      var sessionOnly = profile.session_only === true;
      // The saved reset marker distinguishes a new context even when its reset and the previous emit share a timestamp.
      var valid = prev && typeof prev.lastEmittedAt === 'number' && isFinite(prev.lastEmittedAt) && prev.lastEmittedAt <= now && prev.lastEmittedAt >= resetAt && (prev.resetAt || 0) === resetAt;
      var seconds = ah.settings.num(profile.repeat), elapsed = valid ? now - prev.lastEmittedAt : 0;
      var emit = !!content && (!valid || prev.hash !== hash || (seconds > 0 && elapsed >= seconds * ah.cfgNum('emit_dedupe.ms_per_second')));
      var entry = { hash: hash, lastSeenAt: now, lastEmittedAt: emit || !valid ? now : prev.lastEmittedAt, sessionOnly: sessionOnly, resetAt: resetAt };
      if (!dedupe.writeEntry(sid, key, entry, now)) return !!content;
      if (content && !emit) {
        dedupe.bumpSuppressed(sid, now);
        waste.note(sid, 'repeated_advisory', source, content.length);
      }
      return emit;
    } catch (e) { return !!content; } // absent/unreadable home or a failed state operation must not lose context
  },
  // `resetSession`: mark a context loss, so every record emitted before now counts as absent.
  reset: function (sessionId) {
    if (dedupe.disabled() || !sessionId) return;
    var now = ah.clock.now();
    dedupe.writeEntry(sessionId, ah.cfg('emit_dedupe.reset_key'), { resetAt: now, lastSeenAt: now }, now);
  },
  // `exactId(content)`: the hash of the exact emitted text and its segment count.
  exactId: function (content) {
    var t = String(content == null ? '' : content);
    return { ch: ah.sha1(t), k: t.split(ah.cfg('emit_dedupe.segment_sep')).length };
  },
  tpId: function (tp) { return tp && typeof tp === 'string' ? ah.sha1(tp).slice(0, 16) : null; },
  // Some attachment content element IS the emitted string, or holds it as a run of k whole separator-delimited segments.
  matchesExact: function (els, ch, k) {
    var sep = ah.cfg('emit_dedupe.segment_sep');
    for (var i = 0; i < els.length; i++) {
      if (ah.sha1(els[i]) === ch) return true;
      var pieces = els[i].split(sep);
      for (var j = 0; j + k <= pieces.length; j++) if (ah.sha1(pieces.slice(j, j + k).join(sep)) === ch) return true;
    }
    return false;
  },
  // The UserPromptSubmit hook_additional_context attachments in the last `bytes` of the transcript: {atts, size}, null when the tail cannot
  // be used (missing, empty, or no timestamp anywhere in it), or {unsure: true} when an attachment's timestamp is in a form only V8 reads
  // exactly (the decision then defers). Memoized per call.
  scanMemo: {},
  scanTail: function (tp, bytes) {
    var mk = tp + '\0' + bytes;
    if (Object.prototype.hasOwnProperty.call(dedupe.scanMemo, mk)) return dedupe.scanMemo[mk];
    // The host reads the window and returns the delivered attachments (a 4 MB window is far past the script's CPU limit line by line).
    var raw = ahHost.transcriptDedupeTail(tp, bytes), result = raw === null || raw === undefined ? null : JSON.parse(raw);
    dedupe.scanMemo[mk] = result;
    return result;
  },
  // true / false, null (unknown), or 'unsure' (a timestamp only V8 reads exactly): does some attachment in the tail (widened once to the
  // wide window) satisfy `pred`?
  findInTail: function (tp, pred) {
    if (!tp || typeof tp !== 'string') return null;
    var small = ah.cfgNum('emit_dedupe.tail_bytes'), t = dedupe.scanTail(tp, small);
    if (!t) return null;
    if (t.unsure) return 'unsure';
    if (t.atts.some(pred)) return true;
    var any = t.atts.length > 0;
    if (t.size > small) {
      var w = dedupe.scanTail(tp, ah.cfgNum('emit_dedupe.tail_bytes_wide'));
      if (w && w.unsure) return 'unsure';
      if (w) { if (w.atts.some(pred)) return true; any = any || w.atts.length > 0; }
    }
    return any ? false : null;
  },
  // guards.keepaliveCountsScheduled: true restores the old rule (a scheduled turn counts toward the keepalive like any other).
  countsScheduled: function () { return ah.settings.bool('emit_dedupe.sw_counts_scheduled'); },
  // The turns of the transcript newer than `afterTs` that count toward a keepalive: {n, sched, maxTs}, or null when the tail holds no user turn
  // that names its origin (or cannot be read), so the caller counts the old way. Scheduled turns (emit_dedupe.uncounted_origins) are
  // passed over: they advance `maxTs` and are counted in `sched`, but not in `n`.
  countedTurns: function (tp, afterTs) {
    if (!tp || typeof tp !== 'string') return null;
    var r = ah.transcript.grep(tp, ah.cfgNum('emit_dedupe.tail_bytes_wide'), ah.cfg('emit_dedupe.origin_needles'), '', '');
    if (!r || r.unsure || !Array.isArray(r.lines)) return null;
    var field = ah.cfg('emit_dedupe.origin_field'), skip = ah.cfg('emit_dedupe.uncounted_origins');
    var n = 0, sched = 0, maxTs = afterTs, seen = false;
    r.lines.forEach(function (line) {
      var rec;
      try { rec = JSON.parse(line); } catch (e) { return; }
      if (!rec || rec.type !== ah.cfg('emit_dedupe.origin_record_type') || typeof rec[field] !== 'string') return;
      seen = true;
      var ts = Date.parse(rec[ah.cfg('emit_dedupe.origin_ts_field')]);
      if (!isFinite(ts) || ts <= afterTs) return;
      if (skip.indexOf(rec[field]) < 0) n += 1; else sched += 1;
      if (ts > maxTs) maxTs = ts;
    });
    return seen ? { n: n, sched: sched, maxTs: maxTs } : null;
  },
  // Whether the prompt now submitted is a turn the host scheduler delivered, PROVABLY: the newest user PROMPT record of the transcript (tool
  // results are not prompts) names a scheduled origin (emit_dedupe.uncounted_origins), its text is this prompt, and no assistant record
  // follows it (one would mean this prompt's own record is not written yet and the match is an earlier tick). A person's prompt differs from
  // the cron's text, so it never reads as scheduled. Everything else - an unreadable transcript, a newer record naming no origin, an earlier
  // tick with the same text - reads as not scheduled, so the caller speaks.
  scheduledTurn: function (tp, prompt) {
    if (!tp || typeof tp !== 'string' || typeof prompt !== 'string' || prompt.trim() === '') return false;
    var r = ah.transcript.grep(tp, ah.cfgNum('emit_dedupe.tail_bytes_wide'), ah.cfg('emit_dedupe.record_needles'), '', '');
    if (!r || r.unsure || !Array.isArray(r.lines)) return false;
    var field = ah.cfg('emit_dedupe.origin_field'), userType = ah.cfg('emit_dedupe.origin_record_type'), asstType = ah.cfg('emit_dedupe.assistant_record_type');
    var resultType = ah.cfg('emit_dedupe.tool_result_block_type'), last = null, answered = false;
    r.lines.forEach(function (line) {
      var rec;
      try { rec = JSON.parse(line); } catch (e) { return; }
      if (!rec || typeof rec !== 'object') return;
      if (rec.type === asstType) { answered = true; return; }
      if (rec.type !== userType) return;
      var c = rec.message ? rec.message.content : null;
      var isResult = Array.isArray(c) && c.length > 0 && c.every(function (b) { return b && b.type === resultType; });
      if (isResult) return;
      last = rec;
      answered = false;
    });
    if (last === null || answered || typeof last[field] !== 'string' || ah.cfg('emit_dedupe.uncounted_origins').indexOf(last[field]) < 0) return false;
    var c = last.message ? last.message.content : null;
    var body = typeof c === 'string' ? c : Array.isArray(c) ? c.map(function (b) { return b && typeof b.text === 'string' ? b.text : ''; }).join('') : '';
    return body.trim() === prompt.trim();
  },
  windowMs: function () {
    var mins = ah.settings.num('emit_dedupe.num_window_min');
    return isFinite(mins) && mins > 0 ? mins * ah.cfgNum('emit_dedupe.ms_per_minute') : ah.cfgNum('emit_dedupe.window_default_ms');
  },
  // `shouldEmit({sessionId, key, content, transcriptPath, keepaliveTurns, readPath})`: false when the block is a repeat the model
  // already holds. Anything that cannot be persisted emits. `readPath` (optional) is the path the transcript is opened at when the
  // payload's is relative (hookProc.open); the record still names the payload's own path, as Node's does.
  shouldEmit: function (o) {
    var r = dedupe.evaluate(o, true);
    if (r === 'unsure') throw new Error('emit-dedupe: a transcript timestamp only JavaScript reads exactly');
    return r;
  },
  // Whether the store can decide this block exactly (false: a transcript timestamp only V8 reads exactly, so the caller defers). Writes nothing.
  canDecide: function (o) { return dedupe.evaluate(o, false) !== 'unsure'; },
  // The decision of `shouldEmit` (true / false, or 'unsure'); false writes nothing, 'suppressed' writes only suppression records.
  evaluate: function (o, commit) {
    dedupe.scanMemo = {}; // the memo lives for one decision: the context outlives the request, and a transcript grows between requests
    if (dedupe.disabled()) return true;
    if (!o.sessionId || !o.key) return true;
    var now = ah.clock.now(), windowMs = dedupe.windowMs(), maxPending = ah.cfgNum('emit_dedupe.max_pending_ms'), tol = ah.cfgNum('emit_dedupe.ts_tolerance_ms');
    var keepalive = typeof o.keepaliveTurns === 'number' && isFinite(o.keepaliveTurns) && o.keepaliveTurns > 0 ? o.keepaliveTurns : 0;
    var content = o.content == null ? '' : String(o.content), hash = ah.sha1(typeof o.normalize === 'function' ? String(o.normalize(content)) : content), key = String(o.key);
    var tp = dedupe.tpId(o.transcriptPath), rel = dedupe.stateRel(o.sessionId), state = dedupe.readState(rel), prev = state[key];
    var rk = ah.cfg('emit_dedupe.reset_key');
    var resetAt = state[rk] && typeof state[rk].resetAt === 'number' && isFinite(state[rk].resetAt) ? state[rk].resetAt : 0;
    var fin = function (v) { return typeof v === 'number' && isFinite(v); };
    var prevOk = prev && typeof prev.hash === 'string' && fin(prev.lastEmittedAt) && prev.lastEmittedAt <= now && prev.lastEmittedAt >= resetAt && (prev.tp || null) === tp && (!o.stateOnly || (prev.resetAt || 0) === resetAt);
    var same = prevOk && prev.hash === hash, lastSeen = prevOk && fin(prev.lastSeenAt) ? prev.lastSeenAt : 0, turns = prevOk && fin(prev.turnsSinceEmit) ? prev.turnsSinceEmit : 0;
    var emit = true, nextTurns = 0, ctNext = null, delivered = false;
    if (same) {
      var since = prev.lastEmittedAt - tol, ch = typeof prev.ch === 'string' ? prev.ch : '', k = fin(prev.k) && prev.k > 0 ? prev.k : 1;
      // A state-only caller may name the stable content that survives the dispatcher cuts.
      // Neither a pending emission nor an unrelated attachment proves delivery.
      var consumed = o.stateOnly && prev.delivered === true ? true : dedupe.findInTail(o.readPath || o.transcriptPath, function (a) {
        return a.ts >= since && ((!!ch && dedupe.matchesExact(a.els, ch, k)) ||
          (o.stateOnly && typeof prev.deliveryCh === 'string' && dedupe.matchesExact(a.els, prev.deliveryCh, prev.deliveryK)));
      });
      if (consumed === 'unsure') return 'unsure';
      delivered = consumed === true;
      if (o.stateOnly && delivered) { emit = false; nextTurns = turns; }
      else if (consumed === null) {
        if ((now - prev.lastEmittedAt) < windowMs) { emit = false; nextTurns = turns; }
        else if (keepalive > 0 && !o.stateOnly) {
          var newTurn = (now - lastSeen) >= ah.cfgNum('emit_dedupe.window_default_ms');
          if (!(newTurn && turns >= keepalive)) { emit = false; nextTurns = turns + (newTurn ? 1 : 0); }
        }
      } else if (!consumed) {
        if ((now - prev.lastEmittedAt) < maxPending) { emit = false; nextTurns = turns; }
      } else if (keepalive > 0) {
        // #709: a cron-delivered (scheduled) turn is not a turn the model needs a reminder for. Unless guards.keepaliveCountsScheduled is
        // on, count the user turns of the transcript that are not scheduled and are newer than the last one counted (`ct`, absent until the first count: then the emit time); a wall-clock
        // floor (guards.injectionRepeatMinS) still re-shows the block in a session that only ever sees scheduled turns. A transcript
        // that shows no turn origin (another host, an old file) counts as before: one turn per call that finds a delivery.
        var counted = dedupe.countsScheduled() ? null : dedupe.countedTurns(o.readPath || o.transcriptPath, fin(prev.ct) ? prev.ct : lastSeen);
        var t;
        if (counted !== null) { t = turns + counted.n; ctNext = counted.maxTs; }
        else {
          var nt = dedupe.findInTail(o.readPath || o.transcriptPath, function (a) { return a.ts >= lastSeen - tol; });
          if (nt === 'unsure') return 'unsure';
          t = turns + (nt === true ? 1 : 0);
        }
        var floorS = ah.settings.num('emit_dedupe.num_repeat_min_s');
        var floorHit = counted !== null && isFinite(floorS) && floorS > 0 && (now - prev.lastEmittedAt) >= floorS * ah.cfgNum('emit_dedupe.ms_per_second');
        if (t > keepalive || floorHit) emit = true; else {
          emit = false; nextTurns = t;
          // each evaluation that passed over a scheduled turn and still suppressed the block is one repeat of an unchanged advisory that
          // the old rule (every delivered turn counts) moved toward re-sending: counted once, whatever the keepalive length
          if (commit && counted !== null && counted.sched > 0) waste.note(o.sessionId, 'repeated_advisory', 'keepalive_scheduled', content.length);
        }
      }
    }
    var entry = emit
      ? Object.assign({ hash: hash, tp: tp, lastEmittedAt: now, lastSeenAt: now, turnsSinceEmit: 0 }, dedupe.exactId(content))
      : { hash: prev.hash, tp: prev.tp || null, ch: prev.ch, k: prev.k, lastEmittedAt: prev.lastEmittedAt, lastSeenAt: now, turnsSinceEmit: nextTurns, ct: ctNext !== null ? ctNext : prev.ct };
    if (o.stateOnly) {
      entry.sessionOnly = true; entry.resetAt = resetAt; entry.delivered = delivered;
      if (emit && typeof o.deliveryContent === 'string' && o.deliveryContent) {
        var deliveryId = dedupe.exactId(o.deliveryContent); entry.deliveryCh = deliveryId.ch; entry.deliveryK = deliveryId.k;
      } else if (!emit) { entry.deliveryCh = prev.deliveryCh; entry.deliveryK = prev.deliveryK; }
    }
    if (!commit || (emit && commit === 'suppressed')) return emit;
    if (!dedupe.writeEntry(o.sessionId, key, entry, now)) return true;
    if (!emit) dedupe.bumpSuppressed(o.sessionId, now);
    return emit;
  },
  // `record(opts)`: record an emit the caller makes regardless, so that later lookalikes still pending are suppressed. A write that fails
  // is lost silently, as in Node.
  record: function (o) {
    if (dedupe.disabled() || !o.sessionId || !o.key) return;
    var now = ah.clock.now(), content = o.content == null ? '' : String(o.content);
    var hash = ah.sha1(typeof o.normalize === 'function' ? String(o.normalize(content)) : content);
    dedupe.writeEntry(o.sessionId, String(o.key), Object.assign({ hash: hash, tp: dedupe.tpId(o.transcriptPath), lastEmittedAt: now, lastSeenAt: now, turnsSinceEmit: 0 }, dedupe.exactId(content)), now);
  },
  bumpSuppressed: function (sessionId, now) {
    var state = dedupe.readState(dedupe.stateRel(sessionId)), sk = ah.cfg('emit_dedupe.stats_key'), prev = state[sk];
    var count = prev && typeof prev.suppressed === 'number' && isFinite(prev.suppressed) ? prev.suppressed : 0;
    dedupe.writeEntry(sessionId, sk, { suppressed: count + 1, lastSeenAt: now, lastSuppressedAt: now }, now);
  },
};

// ==== 75-ctxbudget ====
// Shared helpers of the context-budget checks (mirror hooks/lib/context-pct.js, context-pct-store.js, auto-handover-config.js,
// auto-handover-state.js, auto-handover-gate.js and auto-handover-text.js): the context reading, the per-session latch, the effective
// auto-handover settings, the post-handover gate and every text the checks inject. Files, limits, switches and texts:
// ctxbudget.toml (ctxbudget.*).
'use strict';
var cb = {
  r: function (k, a) { return text.render(ah.cfg(k), a || {}); },
  c: function (k) { return ah.cfg(k); },
  n: function (k) { return ah.cfgNum(k); },
  sanitizeTag: function (s) { return s.trim().replace(/[^A-Za-z0-9_-]/g, '').slice(0, cb.n('ctxbudget.session_tag_max')); },
  // `tagFromSessionId`: a non-blank string id, sanitized; null otherwise.
  tagFromSessionId: function (sid) {
    if (typeof sid !== 'string' || !sid.trim()) return null;
    return cb.sanitizeTag(sid) || null;
  },
  // `sessionTag(payload)`: the sanitized session id, else the first 16 hex digits of the transcript path's SHA-1.
  sessionTag: function (p) {
    if (p && typeof p.session_id === 'string' && p.session_id.trim()) {
      var safe = cb.sanitizeTag(p.session_id);
      if (safe) return safe;
    }
    if (p && typeof p.transcript_path === 'string' && p.transcript_path) return ah.sha1(p.transcript_path).slice(0, cb.n('ctxbudget.ah_hash_tag_len'));
    return null;
  },
  // A case only Node's own process state settles exactly (what it is is `why`): logged under ctxbudget.ah_unsure_log_kind and counted
  // (native_unable at ctxbudget:<why>); the caller goes on with the stated stand-in.
  unsure: function (why) { ah.log(ah.cfg('ctxbudget.ah_unsure_log_kind'), why); ah.unable('ctxbudget:' + why); },
  // The transcript path to open (hookProc.openKnown); a relative one without an absolute payload cwd opens against the stand-in directory.
  open: function (p, tp) { var o = hookProc.openKnown(p, tp); if (o === null) { cb.unsure('relative_transcript'); o = hookProc.open(p, tp); } return o; },
  rel: function (dir, name) { return cb.c('ctxbudget.state_root') + '/' + dir + '/' + name; },
  readObj: function (rel) {
    var raw = ah.state.readText(rel);
    if (raw === null) return null;
    try { var o = JSON.parse(raw); return o && typeof o === 'object' && !Array.isArray(o) ? o : null; } catch (e) { return null; }
  },
  atomic: function (rel, obj) { try { ah.state.writeAtomic(rel, JSON.stringify(obj)); } catch (e) { /* best effort */ } },
  // ---- the latch ----
  latchRel: function (tag) { return cb.rel(cb.c('ctxbudget.latch_dir'), tag + '.json'); },
  readLatch: function (tag) { return cb.readObj(cb.latchRel(tag)) || {}; },
  writeLatch: function (tag, obj) { cb.atomic(cb.latchRel(tag), obj); },
  // ---- the context reading ----
  // A record the hook writer made (`ctxbudget.pct_source_key` = `ctxbudget.pct_source_hook`) is an estimate from this same transcript, so it is
  // never the exact reading and never a stored window (#1310): the callers below recompute it from the transcript.
  isHookRecord: function (raw) { return !!raw && raw[cb.c('ctxbudget.pct_source_key')] === cb.c('ctxbudget.pct_source_hook'); },
  readStore: function (tag, maxAge) {
    var raw = cb.readObj(cb.rel(cb.c('ctxbudget.pct_dir'), tag + '.json'));
    if (!raw || cb.isHookRecord(raw) || typeof raw.pct !== 'number' || !isFinite(raw.pct)) return null;
    var ts = typeof raw.ts === 'number' ? raw.ts : 0;
    if (!ts || (ah.clock.now() - ts) > maxAge) return null;
    return { pct: raw.pct, usedTokens: typeof raw.usedTokens === 'number' && raw.usedTokens > 0 ? raw.usedTokens : null, maxTokens: typeof raw.maxTokens === 'number' ? raw.maxTokens : null, ts: ts };
  },
  readSticky: function (tag) {
    var raw = cb.readObj(cb.rel(cb.c('ctxbudget.pct_dir'), tag + '.json'));
    // a hook record's window counts only when it was itself carried over from a statusline reading (label `sticky`), never a guess
    if (cb.isHookRecord(raw) && raw[cb.c('ctxbudget.pct_hook_label_key')] !== 'sticky') return null;
    return raw && typeof raw.maxTokens === 'number' && isFinite(raw.maxTokens) && raw.maxTokens > 0 ? { maxTokens: raw.maxTokens } : null;
  },
  inferredRel: function (tag) { return cb.rel(cb.c('ctxbudget.pct_dir'), tag + cb.c('ctxbudget.inferred_suffix')); },
  readInferred: function (tag) { var o = cb.readObj(cb.inferredRel(tag)); return !!(o && o.inferred === true); },
  writeInferred: function (tag) { cb.atomic(cb.inferredRel(tag), { inferred: true, ts: ah.clock.now() }); },
  // `side`: the transcript is a subagent's own, whose rows are all sidechain rows. A compaction newer than every usage row leaves no reading
  // (the older rows measure the context that was compacted away); its time is left in cb.compactedAt.
  lastUsage: function (lines, side) {
    var mark = cb.c('ctxbudget.compact_marker');
    for (var i = lines.length - 1; i >= 0; i--) {
      var line = lines[i];
      var boundary = !!line && line.indexOf(mark) !== -1;
      if (!line || (!boundary && line.indexOf(cb.c('ctxbudget.usage_marker')) === -1)) continue;
      var e;
      try { e = JSON.parse(line); } catch (x) { continue; }
      if (!e || typeof e !== 'object' || (e.isSidechain === true && side !== true)) continue;
      if (boundary && e.type === 'system' && e.subtype === mark) {
        var at = typeof e.timestamp === 'string' ? ah.date.parse(e.timestamp) : null;
        cb.compactedAt = at && isFinite(at.ms) ? at.ms : Infinity; // an undated boundary: no stored reading is known to follow it
        return null;
      }
      if (e.type !== 'assistant') continue;
      var u = e.message && e.message.usage;
      if (!u || typeof u !== 'object') continue;
      var input = typeof u.input_tokens === 'number' ? u.input_tokens : 0, cc = typeof u.cache_creation_input_tokens === 'number' ? u.cache_creation_input_tokens : 0, cr = typeof u.cache_read_input_tokens === 'number' ? u.cache_read_input_tokens : 0;
      if (input === 0 && cc === 0 && cr === 0) continue;
      return Object.assign(cb.contextOf(u) || { input: input, cacheCreate: cc, cacheRead: cr }, { model: typeof e.message.model === 'string' ? e.message.model : '' });
    }
    return null;
  },
  // The real context size of one assistant usage object (#709). A message that holds a server-tool call (an advisor call) lists its model
  // requests under `iterations` and reports the SUM of its main-model requests at the top level, which is what the host bills, not what
  // the next request reads. The context is the LAST iteration whose kind is in `ctxbudget.usage_context_iteration_types`. null when the
  // usage lists none (the caller reads the top-level fields, which are then the one request).
  contextOf: function (u) {
    var its = u[cb.c('ctxbudget.usage_iterations_key')], kinds = cb.c('ctxbudget.usage_context_iteration_types'), tk = cb.c('ctxbudget.usage_iteration_type_key');
    if (!Array.isArray(its) || !Array.isArray(kinds)) return null;
    var num = function (v) { return typeof v === 'number' && isFinite(v) ? v : 0; };
    for (var i = its.length - 1; i >= 0; i--) {
      var it = its[i];
      if (!it || typeof it !== 'object' || kinds.indexOf(it[tk]) === -1) continue;
      var r = { input: num(it.input_tokens), cacheCreate: num(it.cache_creation_input_tokens), cacheRead: num(it.cache_read_input_tokens) };
      if (r.input + r.cacheCreate + r.cacheRead > 0) return r;
    }
    return null;
  },
  // The window a model id states (ctxbudget.model_windows, first match wins; GH #1442): the real window without a statusline. null when no
  // row names it. A session held at the smaller window by the host (ctxbudget.window_hold) takes that one.
  modelWindow: function (model) {
    if (typeof model !== 'string' || model === '') return null;
    var rows = cb.c('ctxbudget.model_windows'), hold = cb.c('ctxbudget.window_hold');
    for (var i = 0; i < rows.length; i++) if (ah.re.test(rows[i].re, 'i', model)) return ah.env.get(hold.env) === hold.on ? Math.min(rows[i].tokens, hold.tokens) : rows[i].tokens;
    return null;
  },
  lastCodex: function (lines) {
    var c = cb.c('agent_nudge.codex_turn'), r = cb.c('agent_nudge.rollout');
    for (var i = lines.length - 1; i >= 0; i--) {
      var line = lines[i];
      if (!line || line.indexOf(cb.c('ctxbudget.token_count_marker')) === -1) continue;
      var e;
      try { e = JSON.parse(line); } catch (x) { continue; }
      if (!e || e[c.type_key] !== r.event) continue;
      var pl = e[c.payload];
      if (!pl || pl[c.ptype] !== r.count) continue;
      var info = pl[r.info];
      if (!info || typeof info !== 'object') continue;
      var lastKey = cb.c('ctxbudget.codex_usage_key'), last = info[lastKey]; // the last request's usage is the context; total_token_usage is the session's cumulative billing total
      var used = last && typeof last[r.total] === 'number' ? last[r.total] : null; // no fallback to total_token_usage: that cumulative billing total is not the context, so the row is skipped
      var max = typeof info[r.window] === 'number' ? info[r.window] : null;
      if (used === null || max === null || max <= 0) continue;
      return { used: used, max: max };
    }
    return null;
  },
  // A context reading: {pct, used, max, source, estimated, windowKnown, windowLabel} or null. `tp` is the path to open (a relative payload path
  // joined to the hook's directory by the caller, hookProc.open), so it is read as Node's process reads it. `writes.inferred` is set when the
  // inferred window must be recorded.
  explicitWindow: function () {
    var raw = ah.env.get(cb.c('ctxbudget.context_window_env'));
    // A partial number (for example 1_000_000) is not a one-token window.
    return raw && /^\d+$/.test(raw.trim()) && Number.isSafeInteger(Number(raw)) && Number(raw) > 0 ? Number(raw) : null;
  },
  withExplicitWindow: function (reading) {
    var max = cb.explicitWindow();
    if (max === null) return reading;
    if (typeof reading.used === 'number' && isFinite(reading.used)) reading.pct = Math.min(100, 100 * reading.used / max);
    else if (max !== reading.max) return null;
    reading.max = max;
    reading.windowKnown = true;
    reading.windowLabel = 'env';
    return reading;
  },
  // A statusline reading as a reading in tokens. Its percent is of Claude Code's auto-compact window when one is set (else of the stated
  // window), never of the window size stored beside it; a stored token count is taken as it is. null when the two cannot be related.
  storedReading: function (stored) {
    var used = stored.usedTokens, stated = stored.maxTokens, explicit = cb.explicitWindow();
    if (used === null && stated > 0) {
      var raw = ah.env.get(cb.c('ctxbudget.compact_window_env')), win = raw === null ? NaN : parseInt(raw, 10);
      used = (stored.pct * (isFinite(win) && win > 0 ? Math.min(win, stated) : stated)) / 100;
    }
    var max = explicit !== null ? explicit : stated;
    if (used === null || !(max > 0)) return cb.withExplicitWindow({ pct: stored.pct, used: used, max: stated, source: 'statusline', estimated: false, windowKnown: true, windowLabel: null });
    return { pct: Math.max(0, Math.min(100, (used / max) * 100)), used: used, max: max, source: 'statusline', estimated: false, windowKnown: true, windowLabel: explicit !== null ? 'env' : null };
  },
  // The transcript's newest usage decides (on both hosts); the statusline's reading answers only when the transcript gives no usage and no
  // compaction followed that reading.
  getContextPct: function (tp, sessionId, writes) {
    var tag = cb.tagFromSessionId(sessionId);
    var codex = tp && cb.codexPayload({ transcript_path: tp });
    var measured = cb.estimate(tp, tag, writes);
    if (codex && (!measured || measured.source !== 'codex-transcript')) return null;
    if (measured) return measured; // with a stored window size it is already measured against it (readSticky)
    var stored = tag ? cb.readStore(tag, cb.n('ctxbudget.pct_fresh_ms')) : null;
    return stored && !(cb.compactedAt !== null && stored.ts <= cb.compactedAt) ? cb.storedReading(stored) : null;
  },
  // A statusline reading may state only a ceiling (a percent of the auto-compact window against the model window) or describe the previous
  // turn: before it orders a handover or refuses a tool, the session is measured (getContextPct). Any other reading is returned as it is.
  // A Codex rollout that gives no figure leaves the stored reading standing, unless the rollout shows a compaction since (codexCompacted):
  // an unreadable rollout must not lift the hard stop.
  confirmed: function (p, reading) {
    if (!reading || reading.source !== 'statusline') return reading;
    var tp = typeof p.transcript_path === 'string' && p.transcript_path ? hookProc.open(p, p.transcript_path) : null;
    var measured = cb.getContextPct(tp, p.session_id, null);
    return measured === null && cb.codexPayload(p) && !cb.codexCompacted(tp, reading.ts) ? reading : measured;
  },
  // Whether the rollout's tail holds a compaction row (auto_rotate.codex_compact_markers) not older than `ts`; an undated one counts.
  codexCompacted: function (tp, ts) {
    var marks = cb.c('auto_rotate.codex_compact_markers'), c = cb.c('agent_nudge.codex_turn'), r = cb.c('agent_nudge.rollout');
    var lines = tp ? ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false, marks) : null;
    return (lines || []).some(function (line) {
      var row = line ? jx.parse(line) : null, e = row && row.v;
      if (!e || typeof e !== 'object') return false;
      var kind = e[c.type_key] === r.event ? e[c.payload] && e[c.payload][c.ptype] : e[c.type_key];
      if (marks.indexOf(kind) < 0) return false;
      var at = typeof e[c.ts] === 'string' ? jx.isoMs(e[c.ts]) : NaN;
      return !isFinite(at) || at >= ts;
    });
  },
  // The transcript-based estimate of getContextPct (also what the hook writer stores, #1310): {pct, used, max, source, estimated, windowKnown,
  // windowLabel} or null. `writes.inferred` is set when the inferred window must be recorded.
  estimate: function (tp, tag, writes, side) {
    cb.compactedAt = null;
    if (typeof tp !== 'string' || !tp) return null;
    var size = ah.fs.size(tp);
    if (size === null || size <= 0) return null;
    // both readers below look at the newest line holding their marker and skip every other, so only those lines are fetched
    var lines = ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false, [cb.c('ctxbudget.token_count_marker'), cb.c('ctxbudget.usage_marker'), cb.c('ctxbudget.compact_marker')]);
    if (lines === null) return null;
    var codex = cb.lastCodex(lines);
    if (codex) return { pct: Math.max(0, Math.min(100, (codex.used / codex.max) * 100)), used: codex.used, max: codex.max, source: 'codex-transcript', estimated: false, windowKnown: true, windowLabel: null };
    var usage = cb.lastUsage(lines, side);
    if (!usage) return null;
    var used = usage.input + usage.cacheCreate + usage.cacheRead, max, label, known = true;
    var envMax = cb.explicitWindow();
    if (isFinite(envMax) && envMax > 0) { max = envMax; label = 'env'; }
    else {
      var sticky = tag ? cb.readSticky(tag) : null, already = tag ? cb.readInferred(tag) : false, over = used > cb.n('ctxbudget.default_window');
      var byModel = cb.modelWindow(usage.model);
      if (sticky && isFinite(sticky.maxTokens) && sticky.maxTokens > 0) { max = sticky.maxTokens; label = 'sticky'; }
      else if (!over && byModel !== null) { max = byModel; label = 'model'; }
      else if (over || already) { max = cb.n('ctxbudget.inferred_window'); label = 'inferred-1m'; if (over && tag && writes) writes.inferred = tag; }
      else { max = cb.n('ctxbudget.default_window'); label = 'default'; known = false; }
    }
    return { pct: Math.max(0, Math.min(100, (used / max) * 100)), used: used, max: max, source: 'estimate', estimated: true, windowKnown: known, windowLabel: label };
  },
  // ---- effective settings ----
  markers: function () {
    var entry = ah.cfg('ctxbudget.set_ah_markers'), raw = ah.state.readText(ah.cfg('guardkit.settings_file')), v = '';
    if (raw !== null) {
      try {
        var o = JSON.parse(raw), sec = o && o[entry.section], x = sec && typeof sec === 'object' ? sec[entry.key] : undefined;
        if (typeof x === 'string') v = x.trim(); else if (typeof x === 'number' || typeof x === 'boolean') v = String(x);
      } catch (e) { /* no file settings */ }
    }
    return v ? v.split(new RegExp('[' + cb.c('ctxbudget.ah_marker_seps').join('') + ']')).map(function (s) { return s.trim(); }).filter(Boolean) : [];
  },
  // Whether the handover is on at all: the environment switch and the setting only (no role, no lookup).
  enabled: function () {
    var envRaw = ah.env.get(cb.c('ctxbudget.env_pct_off'));
    if (envRaw !== null && String(envRaw).trim() !== '' && parseInt(envRaw, 10) === 0) return false;
    return ah.settings.bool('ctxbudget.set_ah_enabled');
  },
  // The effective settings. `child` (a boolean) is the caller's role when it already knows it; omitted, the role is resolved here.
  // `worker` (a boolean) says the same for a dispatched single-task worker.
  resolveEffective: function (child, worker) {
    var off = { enabled: false, pct: 0, maxTokens: 0, workspaceMaxTokens: 0, nag: false, nagStepPct: 0, nagQuietMin: 0, gateNewWork: false, gateBudgetPct: 0, decisivePrompt: false, gateHousekeepingMarkers: [] };
    if (!cb.enabled()) return off;
    var ws = typeof child === 'boolean' ? child : cb.childWorkspace();
    // a single-task worker has its own point (autoHandover.workerMaxTokens), apart from Primaries and lane leads; 0: the same as every session
    var own = (typeof worker === 'boolean' ? worker : leadRole.worker()) ? Math.floor(ah.settings.num('ctxbudget.set_ah_worker_max_tokens')) : 0;
    return {
      enabled: true, pct: ah.settings.num('ctxbudget.set_ah_pct'), maxTokens: own > 0 ? own : Math.floor(ah.settings.num('ctxbudget.set_ah_max_tokens')), worker: own > 0,
      // GH #884: only an explicit owner preference adds a lower child ceiling
      workspaceMaxTokens: ws && own <= 0 ? Math.floor(ah.settings.num('ctxbudget.set_ah_ws_max_tokens')) : 0, child: ws,
      nag: ah.settings.bool('ctxbudget.set_ah_nag'), nagStepPct: ah.settings.num('ctxbudget.set_ah_nag_step'), nagQuietMin: ah.settings.num('ctxbudget.set_ah_nag_quiet'),
      gateNewWork: ah.settings.bool('ctxbudget.set_ah_gate'), gateBudgetPct: ah.settings.num('ctxbudget.set_ah_gate_budget'),
      decisivePrompt: ah.settings.bool('ctxbudget.set_ah_decisive'), gateHousekeepingMarkers: cb.markers(),
    };
  },
  // The token count at which Claude Code compacts: {at, stated}. CLAUDE_CODE_AUTO_COMPACT_WINDOW from the hook's own environment (clamped
  // to the model window), else the model window itself, minus the reserve the host keeps back (ctxbudget.compact_reserve_tokens); a
  // CLAUDE_AUTOCOMPACT_PCT_OVERRIDE (a percent of that window) counts when it gives a LOWER point. `stated`: one of the two variables
  // is set. null on Codex and for a guessed window.
  compactPoint: function (result, p) {
    if (!result || result.windowKnown === false || !isFinite(result.max) || result.max <= 0 || cb.codexPayload(p)) return null;
    var wRaw = ah.env.get(cb.c('ctxbudget.compact_window_env')), pRaw = ah.env.get(cb.c('ctxbudget.compact_pct_env'));
    var win = wRaw === null ? NaN : parseInt(wRaw, 10), ovr = pRaw === null ? NaN : parseInt(pRaw, 10);
    var hasWin = isFinite(win) && win > 0, hasPct = isFinite(ovr) && ovr > 0 && ovr <= 100, base = hasWin ? Math.min(win, result.max) : result.max;
    var point = base - cb.n('ctxbudget.compact_reserve_tokens');
    if (hasPct) point = Math.min(point, Math.floor((base * ovr) / 100));
    return point > 0 ? { at: point, stated: hasWin || hasPct } : null;
  },
  // Codex's own compaction limit when its config states one (ctxbudget.codex_limit), else null.
  codexLimit: function () {
    var c = cb.c('ctxbudget.codex_limit'), home = ah.env.get(cb.c('omc_coexist.omx_home_env'));
    var path = home && ah.path.isAbsolute(home) ? home + '/' + cb.c('omc_coexist.omx_config_file') : ah.home() && ah.home() + '/' + c.file;
    var t = path ? ah.fs.readText(path, c.max_bytes) : null;
    var m = t === null ? null : new RegExp(c.re, 'm').exec(t), n = m ? parseInt(m[1], 10) : NaN;
    return isFinite(n) && n > 0 ? n : null;
  },
  // Whether this session's auto-compact is refused by the PreCompact check (GH #1442): only while the handover that replaces it is on.
  refuses: function () { return ah.settings.bool('ctxbudget.set_refuse_compact') && ah.settings.bool('ctxbudget.set_ah_enabled'); },
  // The tokens a reading stands at, or null.
  usedOf: function (result) {
    if (!result) return null;
    if (typeof result.used === 'number' && isFinite(result.used)) return result.used;
    return result.windowKnown !== false && typeof result.pct === 'number' && isFinite(result.pct) && result.max > 0 && isFinite(result.max) ? (result.pct * result.max) / 100 : null;
  },
  // `fit(cfg, result, p)`: the settings with the timeline of this session (GH #1442), every step before the host's own compaction:
  //   pointTokens  the handover order: the lowest of autoHandover.maxTokens, autoHandover.pct percent of the real window, (a child
  //                workspace) autoHandover.workspaceMaxTokens, and a gap under that compaction;
  //   hardTokens   the hard stop: autoHandover.preToolBlockPct percent of the point, at most half way from it to clearTokens;
  //   clearTokens  the latest rotation: ctxbudget.clear_margin_tokens under the compaction (0: no compaction point is known).
  // A refused auto-compact (PreCompact) is only the net below: a daemon that answers late lets it through. pointVia names what set the point.
  fit: function (cfg, result, p) {
    if (!cfg || !cfg.enabled) return cfg;
    var max = result && result.windowKnown !== false && result.max > 0 && isFinite(result.max) ? result.max : null, at = [];
    // Only a rollout supplies the live window. A stored child reading must not invent a late rotation that forbids reads.
    var codex = cb.codexPayload(p), limit = codex ? cb.codexLimit() : null, limitSource = 'codex';
    if (limit === null && result && result.source === 'codex-transcript' && codex) {
      limit = cb.n('ctxbudget.codex_fallback_limit');
      limitSource = 'base';
      if (cfg.child && max !== null) {
        var scaled = Math.floor(max * cb.n('ctxbudget.codex_lane_fallback_pct') / 100);
        if (scaled > limit) { limit = scaled; limitSource = 'scaled'; }
      }
    }
    var host = limit !== null ? { at: max === null ? limit : Math.min(limit, max), stated: true } : cb.compactPoint(result, p);
    if (cfg.workspaceMaxTokens > 0) at.push({ via: cb.c('ctxbudget.ah_via_workspace'), n: cfg.workspaceMaxTokens });
    if (max !== null) at.push({ via: cb.c('ctxbudget.ah_via_pct'), n: Math.floor((max * cfg.pct) / 100) });
    if (cfg.maxTokens > 0) at.push({ via: cb.c('ctxbudget.ah_via_tokens'), n: cfg.maxTokens });
    if (host !== null) at.push({ host: true, via: cb.c('ctxbudget.ah_via_tokens'), n: Math.max(host.at - cb.n(host.stated ? 'ctxbudget.handover_gap_tokens' : 'ctxbudget.handover_gap_default_tokens'), Math.ceil((host.at * cb.n('ctxbudget.handover_min_point_pct')) / 100)) });
    if (at.length === 0) return cfg;
    var low = at.reduce(function (a, b) { return b.n < a.n ? b : a; });
    var clear = host === null ? 0 : Math.max(low.n, host.at - cb.n('ctxbudget.clear_margin_tokens'));
    var hard = Math.max(low.n, Math.floor((low.n * ah.settings.num('ctxbudget.set_ah_pretool_block_pct')) / 100));
    if (clear > 0) hard = Math.min(hard, Math.floor((low.n + clear) / 2));
    return Object.assign({}, cfg, { pointTokens: low.n, pointVia: low.via, pointHost: low.host === true, codexLimitSource: codex ? limitSource : null, hardTokens: hard, clearTokens: clear });
  },
  // Whether a reading stands at or past one mark of fit (`key`: hardTokens, clearTokens).
  past: function (result, fit, key) { var used = cb.usedOf(result); return used !== null && !!fit && fit[key] > 0 && used >= fit[key]; },
  // A prompt and its Stop share the same order. Only a transition to
  // another action or a more urgent zone warrants another interruption.
  chatNeedsRefresh: function (p, result, cfg, saved, linesOf) {
    if (!saved || cb.past(result, cfg, 'hardTokens')) return false;
    var at = cb.cwdOf(p);
    return cb.isFresh(linesOf(), saved.mtimeMs, at === null ? null : ah.fs.realpath(at) || at) !== true;
  },
  chatNotice: function (result, cfg, action) {
    return action + ':' + (cb.past(result, cfg, 'clearTokens') ? 'late' : cb.past(result, cfg, 'hardTokens') ? 'hard' : 'point');
  },
  overThreshold: function (result, cfg) {
    if (!result || !cfg || !cfg.enabled) return null;
    var used = cb.usedOf(result), byPct = typeof result.pct === 'number' && isFinite(result.pct) && result.pct >= cfg.pct;
    if (used !== null && cfg.pointTokens > 0 && used >= cfg.pointTokens) return cfg.pointVia;
    if (byPct && result.windowKnown === false) return 'pct-unknown-window';
    return byPct && used === null ? cb.c('ctxbudget.ah_via_pct') : null;
  },
  // ---- workspace freshness (GH #1356): ONE decision for every surface ----
  // Whether the session is a child workspace: a DevSwarm or an Orca child (the serving harness's role, else the DevSwarm builder variable).
  // The role comes from the workspace answer the daemon already holds (spawn.childServed); only a cold role (none held yet) waits for the lookup.
  childWorkspace: function () { return typeof cb.pinned === 'boolean' ? cb.pinned : spawn.childServed(ah.cfg('devswarm_prompt.branch_env'), true); },
  // Fixes the role every later cb.childWorkspace() of this call answers (a boolean), so a check that already decided the role renders its
  // messages and tiers from that one decision and never asks the lookup again; undefined lifts it.
  pinChild: function (child) { cb.pinned = typeof child === 'boolean' ? child : undefined; },
  // The last known role for advisory evaluation, without waiting. A stale lead cannot relax the hard stop.
  // Defer advice only while the first lookup is pending. Failed lookups can retry independently.
  childRole: function () {
    var h = spawn.harnessServed(false);
    if (h === null) { var legacy = ah.env.get(ah.cfg('devswarm_prompt.branch_env')); return { child: legacy !== null && legacy.trim() !== '', defer: false }; }
    if (h.cold === true) return { child: null, defer: h.uncacheable !== true && h.failed !== true };
    if (h.unresolved === true) return { child: null, defer: false };
    return { child: h.child === true, defer: false, staleLead: h.staleLead === true };
  },
  // The chat id of the session's OWN Orca chat, or null when it is not on the chat surface (the harness is not Orca, no chat mark, no id).
  ownChat: function (p) {
    if (ah.harness.name() !== ah.cfg('auto_rotate.harness')) return null;
    var mark = ah.cfg('auto_rotate.structured_env');
    if (cb.codexPayload(p) ? !cb.codexLead(p) : ah.env.get(mark.name) !== mark.on) return null;
    var id = ah.harness.envIdentity(ah.cfg('auto_rotate.identity_field'));
    return id !== null && ah.re.test(ah.cfg('auto_rotate.id_re'), '', id) ? id : null;
  },
  // A shell or helper can inherit the chat id. Only the lead rollout identifies the Orca provider and the hook's own thread.
  codexLead: function (p) {
    if (!p.session_id || !p.transcript_path || !ah.path.isAbsolute(p.transcript_path) ||
        ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] != null; })) return false;
    var chat = cb.c('auto_rotate.codex_chat'), head = ah.fs.readText(p.transcript_path, cb.c('agent_tracker.limits').codex_first_line_max);
    if (!head) return false;
    try {
      var c = cb.c('agent_tracker.codex'), row = JSON.parse(head.split('\n', 1)[0]), meta = row[c.payload];
      return row[c.type_key] === c.meta_type && !!meta && meta[c.id] === p.session_id && meta[cb.c('agent_nudge.rollout').source] === chat.source && meta[c.originator] === chat.originator;
    } catch (e) { return false; }
  },
  // A worker marker alone is insufficient. Match the engine record and this terminal too.
  recordedWorker: function () {
    var id = ah.env.get(ah.cfg('cm.env_worker')), terminal = ah.env.get(ah.cfg('cm_proof.terminal_env'));
    if (!terminal || !id || !ah.re.test(ah.cfg('cm.id_re'), '', id)) return null;
    var rec = cb.readObj(cb.rel(ah.cfg('cm.state_dir'), id + ah.cfg('mesh_write.json_suffix')));
    return rec && rec.id === id && rec.handle === terminal && rec.process && rec.state !== ah.cfg('cm.state_closed') ? rec : null;
  },
  // A hook can request rotation only for its own recorded terminal. Rust checks the live process again at send time.
  ownWorker: function (p) {
    if (cb.codexPayload(p) || ah.harness.name() !== ah.cfg('auto_rotate.harness') || cb.ownChat(p) !== null) return null;
    var rec = cb.recordedWorker();
    return rec && rec.state === ah.cfg('cm.state_running') &&
      rec.launch_stage === ah.cfg('cm.stage_ready') && rec.cwd === ah.fs.realpath(cb.cwdOf(p) || '') ? rec.id : null;
  },
  // The id a clear is asked for: the session's own Orca chat (Claude or a Codex lead), else its recorded worker terminal.
  rotationId: function (p) { return cb.ownChat(p) || cb.ownWorker(p); },
  // Whether this is an Orca chat (Claude or a Codex lead).
  orcaChat: function (p) { return cb.ownChat(p) !== null; },
  // Whether the selected method (auto_rotate.method) ends a chat's context without its owner.
  rotates: function () { var m = cb.c('auto_rotate.methods')[cb.c('auto_rotate.method')]; return !!m && m.via !== ''; },
  // Whether the engine can end this session's context itself: such a chat, with auto-rotate on and a way to do it (cb.rotates).
  canClear: function (p) { return cb.rotationId(p) !== null && ah.settings.bool('auto_rotate.set_enabled') && cb.rotates(); },
  // The session's surface (ctxbudget.fresh_surfaces): `chat` when the engine can clear it, main session or workspace lead alike (GH #1442),
  // or an Orca chat only its owner can move on; `child` for a child workspace nothing can clear (it finishes and a fresh one continues),
  // `other` for any other main session (for example, a plain terminal).
  // `child`: the caller's role when it already holds it (a boolean); omitted, cb.childWorkspace() decides.
  surface: function (p, child) {
    var s = cb.c('ctxbudget.fresh_surfaces');
    return cb.canClear(p) ? s.chat : (typeof child === 'boolean' ? child : cb.childWorkspace()) ? s.child : cb.orcaChat(p) ? s.chat : s.other;
  },
  finishes: function (p, child) { return cb.surface(p, child) === cb.c('ctxbudget.fresh_surfaces').child; },
  // `freshness(p, result, cfg)`: the one decision every surface adapter calls: {surface, action, via, cfg}. Under the point the action is
  // none; from it on every surface gets the same sequence (handover first, then the context ends; never a compaction) and the action
  // differs only by what the surface can do: rotate (the engine clears), finish (a child reports DONE), advise (the owner clears).
  freshness: function (p, result, cfg) {
    var a = cb.c('ctxbudget.fresh_actions'), s = cb.c('ctxbudget.fresh_surfaces'), surface = cb.surface(p, cfg && typeof cfg.child === 'boolean' ? cfg.child : undefined);
    var fit = result ? cb.fit(cfg, result, p) : cfg, via = cb.overThreshold(result, fit);
    // a live request for a clear (cb.demanded) counts below the point too; the marks of fit (hard stop, latest rotation) stay tied to usage
    if (cfg && cfg.enabled && (via === null || via === 'pct-unknown-window') && cb.demanded(p)) via = cb.c('ctxbudget.ah_via_asked');
    return { surface: surface, action: !via ? a.none : surface === s.child ? a.finish : surface === s.chat && cb.canClear(p) ? a.rotate : a.advise, via: via, cfg: fit };
  },
  // ---- a clear asked for ----
  // The mark is its own small file per session (the latch is rewritten whole in several places). A new session id never reads it.
  demandRel: function (p) { var sid = p && p.session_id ? ho.sanitize(p.session_id) : ''; return sid ? cb.rotFile('auto_rotate.demand_prefix', sid) : null; },
  demanded: function (p) {
    var rel = cb.demandRel(p), m = rel === null ? null : cb.readObj(rel);
    if (m === null || m.sessionId !== String(p.session_id) || m.cancelledAt !== undefined || typeof m.askedAt !== 'number') return false;
    var age = ah.clock.now() - m.askedAt;
    return age >= 0 && age <= cb.n('ctxbudget.clear_demand_max_age_ms');
  },
  demandMetric: function (word) { ah.metric(cb.c('ctxbudget.clear_demand_metric'), ['reason', cb.c('ctxbudget.clear_demand_reasons')[word]]); },
  // The done record of this session when its handover is complete, else null.
  recordedHandover: function (p) { var d = cb.doneHandover(p); return d !== null && cb.complete(d.filePath) ? d : null; },
  // The handover a request may take as it is when no order was given yet: the newest complete one the session wrote, done signal or not
  // (the done signal comes last, so a clear asked for right after the write has none), else the recorded one. An unrecorded one counts
  // only while the transcript window reaches back to it, so no work can have left the window unseen. A worker's clear needs its done
  // signal (auto-rotate arRequest), so only the recorded one serves it.
  foundHandover: function (p) {
    var done = cb.recordedHandover(p);
    if (cb.ownWorker(p) !== null) return done;
    var newest = cb.sessionHandovers(p, true)[0];
    if (!newest || (done !== null && done.filePath === newest.real) || !cb.complete(newest.real) || !cb.tailReaches(p, newest.mtimeMs)) return done;
    return { filePath: newest.filePath, mtimeMs: newest.mtimeMs };
  },
  // Whether the transcript window holds an entry from before `mtime` (a Codex rollout is proven from its beginning instead).
  tailReaches: function (p, mtime) {
    var tp = typeof p.transcript_path === 'string' && p.transcript_path ? p.transcript_path : null;
    if (tp === null) return false;
    if (cb.codexPayload(p)) return true;
    var lines = ah.fs.tailLines(hookProc.open(p, tp), cb.n('ctxbudget.tail_bytes'), false) || [], key = cb.c('agent_nudge.codex_turn').ts;
    for (var i = 0; i < lines.length; i++) {
      var r = lines[i] ? jx.parse(lines[i]) : null;
      if (r === null || r.invalid || r.unsure || !r.v || typeof r.v[key] !== 'string') continue;
      var ts = jx.isoMs(r.v[key]);
      if (isFinite(ts)) return ts <= mtime + cb.n('ctxbudget.ah_freshness_grace_ms');
    }
    return false;
  },
  // Whether no work is known to have followed a handover of `mtime` (cb.isFresh; a Codex rollout by its proof). Unknown is not current.
  currentHandover: function (p, mtime) {
    var tp = typeof p.transcript_path === 'string' && p.transcript_path ? p.transcript_path : null;
    if (tp === null) return false;
    var at = hookProc.open(p, tp);
    if (cb.codexPayload(p)) { var proof = cb.rolloutProof(Object.assign({}, p, { transcript_path: at }), mtime); return !!proof && proof.fresh === true && proof.tasks.length === 0; }
    var dir = cb.cwdOf(p);
    return cb.isFresh(ah.fs.tailLines(at, cb.n('ctxbudget.tail_bytes'), false), mtime, dir === null ? null : ah.fs.realpath(dir) || dir) === true;
  },
  // Arms the order for a live request. `firedAt` is always now (a new order: an earlier give-up or agent hold is not this one's);
  // `current`, a saved handover nothing followed, is taken by its own time (`accepted`, read by cb.savedHandover).
  // `held` (cb.heldUntil) is the end of a wait already running: it stays the latest end, and a locked session stays locked.
  armAsked: function (p, cfg, surface, current, held) {
    var tag = cb.sessionTag(p), latch = cb.readLatch(tag), now = ah.clock.now(), next;
    if (latch.fired === true) {
      next = Object.assign({}, latch, { firedAt: now });
      if (cb.isLocked(latch)) next.lockedAt = now;
      if (typeof held === 'number') next.holdBy = held; else delete next.holdBy;
    } else {
      var reading = cb.confirmed(p, cb.cheapReading(p.session_id)), pct = reading && isFinite(reading.pct) ? reading.pct : undefined;
      next = { fired: true, firedAt: now, firedPct: pct, firedVia: cb.c('ctxbudget.ah_via_asked'), lastNagPct: pct, lastNagAt: now, softFired: false, child: cfg.child === true, demanded: true };
    }
    if (current !== null) next.accepted = current.mtimeMs; else delete next.accepted;
    if (surface === cb.c('ctxbudget.fresh_surfaces').chat) next.chatNotice = cb.chatNotice(null, cfg, current !== null ? 'saved' : 'write');
    cb.writeLatch(tag, next);
  },
  // The one function behind every way to ask (the verb, the skill that runs it, the typed words): marks the request, accepts the saved
  // handover or arms the order, and says what comes next: {kind: off | unwritten | later | child | saved | write, path, chat}. `later`: the
  // caller could not tell the session's surface (no transcript), so the Stop check gives the order when the turn ends.
  demandClear: function (p, word, later) {
    var cfg = cb.resolveEffective(), tag = cb.sessionTag(p), path = cb.orderPath(p);
    if (!cfg.enabled || !tag || ah.settings.skipped(cb.c('ctxbudget.skip_auto_handover'))) { cb.demandMetric('off'); return { kind: 'off', path: path, chat: false }; }
    var rel = cb.demandRel(p), now = ah.clock.now(), held = cb.heldUntil(p, cb.readLatch(tag));
    if (rel !== null) cb.atomic(rel, { sessionId: String(p.session_id), askedAt: now, source: word });
    if (!cb.demanded(p)) return { kind: 'unwritten', path: path, chat: false };
    cb.demandMetric(word);
    if (later === true) {
      // the Stop check, which has the rollout, takes the recorded handover or gives the order
      cb.writeLatch(tag, { fired: false });
      return { kind: 'later', path: path, chat: false };
    }
    var surfaces = cb.c('ctxbudget.fresh_surfaces'), surface = cb.surface(p, cfg.child === true), chat = surface === surfaces.chat && cb.canClear(p);
    var latch = cb.readLatch(tag), h = latch.fired === true ? cb.savedHandover(p, latch) : cb.foundHandover(p);
    var current = h !== null && cb.currentHandover(p, h.mtimeMs) ? h : null;
    cb.armAsked(p, cfg, surface, current, held);
    return { kind: surface === surfaces.child ? 'child' : current !== null ? 'saved' : 'write', path: current !== null ? current.filePath : path, chat: chat };
  },
  // The text of an answer of demandClear: {brief, full} (`brief` fits a visible line).
  demandText: function (r, p) {
    var path = r.path || cb.c('ctxbudget.ah_suffix_no_path'), line = cb.clearLine(p, path);
    var key = r.kind === 'write' || r.kind === 'saved' ? r.kind + (r.chat ? '_chat' : '_owner') : r.kind;
    var vars = { path: path, line: line, skill: cb.words(p).skill, stop: r.chat ? cb.stopOwn(p) : '', done: r.kind === 'child' ? cb.doneCmd() : cb.handoverDoneCmd(r.path, p) };
    // each full text's key is spelled out: the defaults check reads the literal keys a script names
    var fullKeys = { off: 'ctxbudget.clear_off', unwritten: 'ctxbudget.clear_unwritten', later: 'ctxbudget.clear_later', child: 'ctxbudget.clear_child', write_chat: 'ctxbudget.clear_write_chat', write_owner: 'ctxbudget.clear_write_owner', saved_chat: 'ctxbudget.clear_saved_chat', saved_owner: 'ctxbudget.clear_saved_owner' };
    return { what: cb.c('ctxbudget.clear_what')[key], brief: cb.c('ctxbudget.clear_brief')[key], full: cb.r(fullKeys[key], vars) };
  },
  // Ends a live request: the mark, the order it armed and a request still waiting for the job. False when there was none.
  cancelClear: function (p) {
    if (!cb.demanded(p)) return false;
    var rel = cb.demandRel(p), now = ah.clock.now(), tag = cb.sessionTag(p);
    cb.atomic(rel, Object.assign({}, cb.readObj(rel), { cancelledAt: now }));
    var latch = tag ? cb.readLatch(tag) : {};
    if (latch.demanded === true) cb.writeLatch(tag, { fired: false });
    else if (tag && latch.holdBy !== undefined) {
      // the order stays; the end the request carried over to it goes with the request
      var kept = Object.assign({}, latch);
      delete kept.holdBy;
      cb.writeLatch(tag, kept);
    }
    var id = cb.rotationId(p), file = id === null ? null : cb.rotFile('auto_rotate.request_prefix', id), req = file === null ? null : cb.readObj(file);
    if (req !== null && req.sessionId === String(p.session_id) && typeof req.cancelledAt !== 'number') cb.atomic(file, Object.assign({}, req, { cancelledAt: now }));
    cb.demandMetric('cancelled');
    return true;
  },
  // This session's newest complete handover written since the order (`latch`), or null (the one recorded with its done signal is one candidate among the others).
  savedHandover: function (p, latch) {
    if (!latch || latch.fired !== true) return null;
    var from = typeof latch.firedAt === 'number' ? latch.firedAt : 0;
    if (typeof latch.accepted === 'number') from = Math.min(from, latch.accepted);
    var since = from - cb.n('ctxbudget.ah_mtime_slack_ms');
    // the newest complete one since the order, whichever place it lies in: the recorded one never wins over a newer handover of the session
    var c = cb.sessionHandovers(p, true);
    for (var i = 0; i < c.length; i++) if (c[i].mtimeMs >= since && cb.complete(c[i].real)) return { filePath: c[i].filePath, mtimeMs: c[i].mtimeMs };
    return null;
  },
  // Whether a handover file can carry the work (ctxbudget.ah_handover_ready).
  complete: function (file) {
    var want = cb.c('ctxbudget.ah_handover_ready'), t = ah.fs.readText(file, want.read_bytes);
    return t !== null && t.trim().length >= want.min_chars && ah.re.test(want.next_re, 'i', t);
  },
  // ---- the clear (GH #1442): what auto-rotate (Stop) and precompact-snapshot (PreCompact) write for the auto_rotate job ----
  rotFile: function (prefixKey, id) { return cb.c('auto_rotate.dir') + '/' + cb.c(prefixKey) + id + cb.c('auto_rotate.file_ext'); },
  // One running agent as the new context is told it: its id and what it was started for.
  agentLine: function (r) {
    var keys = cb.c('auto_rotate.agent_keys'), parts = [];
    for (var i = 0; i < keys.length; i++) if (r && typeof r[keys[i]] === 'string' && r[keys[i]] !== '' && parts.indexOf(r[keys[i]]) < 0) parts.push(r[keys[i]].slice(0, ah.cfgNum('auto_rotate.agent_text_max')));
    return parts.join(' ');
  },
  // Ask the job to clear this chat and resume it from `file`. `wait` ms before the send, `running` the agents still at work, `ids` theirs. False when
  // the request could not be written.
  // `since`: when this clear was first asked for, so a renewed request never holds longer than one. `roleOf`: the role word the engine had on
  // record when the Stop check saw the session (the idle recheck runs outside the session's environment), used when no done record names one.
  askClear: function (p, id, file, result, wait, running, since, roleOf, proof, ids) {
    var now = ah.clock.now(), tp = typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null;
    var rec = cb.doneHandover(p), role = rec !== null && typeof rec.role === 'string' ? rec.role : typeof roleOf === 'string' && roleOf !== '' ? roleOf : cb.doneRole();
    var req = { chatId: id, sessionId: String(p.session_id || ''), handover: file, role: role, cwd: cb.cwdOf(p), transcript: tp, pct: result && isFinite(result.pct) ? Math.round(result.pct) : null, running: running || [], requestedAt: now, askedAt: since === undefined ? now : since, notBefore: now + wait };
    if (ids) req.runningIds = ids; // a Stop after a given-up clear tells from these which agents ended
    if (cb.codexPayload(p)) {
      if (!cb.codexLead(p) || !proof || !proof.fresh || proof.tasks.length || req.running.length || ah.fs.size(tp) !== proof.size) return false;
      req.codex = true;
      req.rolloutBytes = proof.size;
      req.helperFiles = proof.files;
      req.rolloutTurn = proof.turn;
    } else if (cb.ownWorker(p) === id) {
      var done = cb.doneHandover(p);
      if (!done || done.filePath !== file || req.running.length || !p.cm_work_stopped) return false;
      req.workerId = id;
      req.workStopped = true;
      req.chatId = null;
    }
    var written = false;
    try { written = ah.state.writeAtomic(cb.rotFile('auto_rotate.request_prefix', id), JSON.stringify(req)); } catch (e) { /* handled below */ }
    if (written !== true) { ah.unable('auto-rotate:request_write'); return false; }
    ah.metric(cb.c('auto_rotate.metric'), ['outcome', cb.c('auto_rotate.outcomes').requested]);
    return true;
  },
  // One interval per order. A completed compaction ends it, even if the same thread stays above the point.
  codexStalled: function (p, id) {
    var rel = cb.rotFile('auto_rotate.codex_stall_prefix', id), rec = cb.readObj(rel), now = ah.clock.now();
    var latch = cb.readLatch(cb.sessionTag(p)), order = latch.fired && latch.firedAt || 0;
    var same = rec && rec.sessionId === p.session_id && rec.since > 0 && rec.since <= now;
    if (same && rec.orderedAt === order) {
      if (now - rec.since < cb.n('auto_rotate.codex_stall_ms')) return false;
      var lines = ah.fs.tailLines(p.transcript_path, cb.n('script.tail_max_bytes'), false, cb.c('auto_rotate.codex_compact_markers')) || [];
      var compacted = lines.some(function (line) {
        var event = cadv.classify(line);
        return event && event.kind === 'compact' && event.at >= rec.since && event.at <= now;
      });
      if (!compacted) return true;
    }
    cb.atomic(rel, { sessionId: p.session_id, since: now, orderedAt: order, cwd: cb.cwdOf(p), workspace: cb.childWorkspace() });
    rec = cb.readObj(rel);
    return !rec || rec.sessionId !== p.session_id || rec.since !== now;
  },
  // The handover a clear typed by the owner resumes from: after a /clear the session id is new, so one small file per Orca chat, else per
  // working directory, names it (handover-resume reads it on the SessionStart that follows and marks it used).
  ownerKey: function (dir, p) { return ah.sha1(cb.ownChat(p) || dir).slice(0, 16); },
  ownerClearRel: function (dir, p) { return cb.rotFile('auto_rotate.owner_prefix', cb.ownerKey(dir, p)); },
  noteOwnerClear: function (p, file) {
    var dir = cb.cwdOf(p);
    if (dir === null) return;
    var note = { handoverPath: file, sessionId: String(p.session_id || ''), writtenAt: ah.clock.now() };
    // the transcript, chat and host let the auto_rotate job read the last answers for the recap (clear_recap); without them the note still resumes
    try { Object.assign(note, { transcript: typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null, chat: cb.ownChat(p), codex: cb.codexPayload(p) }); } catch (e) { ah.unable('auto-rotate:recap_note'); }
    try { ah.state.writeAtomic(cb.ownerClearRel(dir, p), JSON.stringify(note)); } catch (e) { ah.unable('auto-rotate:owner_marker'); }
  },
  // Why a session at its point was not cleared: counted, and kept for the doctor line.
  declined: function (key) {
    var word = cb.c('auto_rotate.outcomes')[key];
    ah.metric(cb.c('auto_rotate.metric'), ['outcome', word]);
    cb.atomic(cb.c('auto_rotate.dir') + '/' + cb.c('auto_rotate.declined_file'), { ts: ah.clock.now(), outcome: word });
  },
  // True once the ordered handover is written and the turn only has to end for the clear (GH #1442): the Stop checks that hold a turn for
  // open tasks step aside, because the tasks go on in the next context. Never for a child that finishes: its own gate wants the DONE report.
  clearing: function (p) {
    // A latch is home-relative. Let the caller adopt or refuse the passwd home first.
    if (!ah.home()) return false;
    if (!p || typeof p !== 'object' || ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return false;
    var tag = cb.sessionTag(p);
    return !!tag && ah.settings.bool('ctxbudget.set_ah_enabled') && cb.savedHandover(p, cb.readLatch(tag)) !== null && !cb.finishes(p);
  },
  // Whether this turn is the handover's own (GH #1442), for the gates that hold a turn for unread mail: `writing` (ordered, not saved
  // yet), `saved`, `manual` (a handover nobody ordered, saved within ctxbudget.ah_handover_turn_ms) or null. The mail waits for the next context.
  handoverTurn: function (p) {
    if (!p || typeof p !== 'object' || ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return null;
    var tag = cb.sessionTag(p), latch = tag && ah.settings.bool('ctxbudget.set_ah_enabled') ? cb.readLatch(tag) : null;
    if (latch !== null && latch.fired === true) return cb.savedHandover(p, latch) !== null ? 'saved' : 'writing';
    var h = cb.sessionHandover(p), age = h === null ? -1 : ah.clock.now() - h.mtimeMs;
    return h !== null && age < cb.n('ctxbudget.ah_handover_turn_ms') ? 'manual' : null;
  },
  // A shell word: bare when it holds only characters sh never treats specially, else in single quotes (nothing inside expands).
  shWord: function (w) { return /^[A-Za-z0-9_\-.\/:@%+=,]+$/.test(w) ? w : "'" + w.split("'").join("'\\''") + "'"; },
  // The child's done command (ctxbudget.ah_child_done_cmd): the engine binary, shell-quoted, then the mesh done verb.
  doneCmd: function () {
    var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
    return cb.r('ctxbudget.ah_child_done_cmd', { bin: cb.shWord(bin), verb: ah.cfg('devswarm_role.engine_verb') });
  },
  // The done signal's command (ctxbudget.ah_handover_done_cmd) with the handover path when known, else a placeholder; the role is the engine's own record.
  handoverDoneCmd: function (hp, p) {
    if (!ah.settings.bool('auto_rotate.set_done')) return cb.c('ctxbudget.ah_done_off_cmd');
    var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
    if (cb.codexPayload(p)) {
      var id = cb.ownChat(p);
      if (id) cb.atomic(cb.codexOrderRel(id), { session_id: p.session_id, transcript_path: p.transcript_path, cwd: cb.cwdOf(p) });
    }
    return cb.r('ctxbudget.ah_handover_done_cmd', { bin: cb.shWord(bin), path: hp ? cb.shWord(hp) : cb.c('ctxbudget.ah_done_path_placeholder'), role: cb.doneRole() });
  },
  // The child workspace's finish order (the fire of a child session): cut scope, handover, report DONE, stop. Never compact or clear.
  childFire: function (what, p, hp) {
    var w = cb.words(p);
    return text.message('order', cb.c('ctxbudget.ah_guard'), {
      what: what, why: cb.c('ctxbudget.ah_why_workspace'),
      instead: cb.r('ctxbudget.ah_instead_workspace', { skill: w.skill, file: hp ? cb.r('ctxbudget.ah_fire_main_file', { path: hp }) : '', done: cb.doneCmd() }),
    });
  },
  // ---- the mid-turn freshness check (GH #1356 slice 2: fresh-pretool) ----
  // The cheap context reading: the session's small context file only (an exact statusline reading or a hook-writer record), never the
  // transcript, younger than ctxbudget.fresh_pretool_max_age_ms. Shaped as getContextPct's result; null when absent, stale or empty.
  // A statusline percent without tokens is a ceiling here (its real window is at most the stated one): under a limit it settles the call,
  // at or over one the caller measures (cb.confirmed).
  // A hook record of an unknown window has no percent (pct NaN, windowKnown false) but keeps its tokens.
  cheapReading: function (sessionId) {
    var tag = cb.tagFromSessionId(sessionId);
    if (!tag) return null;
    var raw = cb.readObj(cb.rel(cb.c('ctxbudget.pct_dir'), tag + '.json'));
    if (!raw || typeof raw.ts !== 'number' || !isFinite(raw.ts)) return null;
    var age = ah.clock.now() - raw.ts;
    if (age < 0 || age > cb.n('ctxbudget.fresh_pretool_max_age_ms')) return null;
    var num = function (v) { return typeof v === 'number' && isFinite(v) ? v : null; };
    var pct = num(raw.pct), used = num(raw.usedTokens), max = num(raw.maxTokens), hook = cb.isHookRecord(raw);
    if (pct === null && used === null) return null;
    var known = hook ? raw[cb.c('ctxbudget.pct_hook_known_key')] === true && pct !== null : pct !== null;
    var inferred = hook && known && raw[cb.c('ctxbudget.pct_hook_label_key')] === 'inferred-1m';
    return cb.withExplicitWindow({ ts: raw.ts, pct: pct === null ? NaN : pct, used: used, max: max === null ? NaN : max, source: hook ? cb.c('ctxbudget.pct_source_hook') : 'statusline', estimated: hook, windowKnown: known, windowLabel: inferred ? 'inferred-1m' : null });
  },
  // Whether a stored reading stamped `ts` predates the session transcript's last write by more than auto_rotate.reading_slack_ms (the
  // statusline refreshes just after a write): such a reading may be a turn old, so it must not decide alone. True when the transcript
  // cannot be dated (no path, no file): nothing shows the reading is current.
  readingPredates: function (p, ts) {
    if (typeof ts !== 'number' || !isFinite(ts)) return true;
    var tp = p && typeof p.transcript_path === 'string' && p.transcript_path ? hookProc.open(p, p.transcript_path) : null, mt = tp ? ah.fs.mtimeMs(tp) : null;
    return mt === null || mt - ts > ah.cfgNum('auto_rotate.reading_slack_ms');
  },
  // ---- platform, handover paths ----
  codexPayload: function (p) {
    if (!p || typeof p !== 'object') return false;
    if (typeof p.turn_id === 'string' && p.turn_id) return true;
    var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
    return /(^|[\\/])rollout-[^\\/]*\.jsonl$/.test(tp) || /[\\/]\.codex[\\/]/.test(tp);
  },
  // A child workspace without automatic clear finishes (GH #1356): its reset words name the finish (report DONE, a fresh workspace replaces it).
  words: function (p) {
    var codex = cb.codexPayload(p), w = codex ? { skill: cb.c('ctxbudget.ah_skill_codex'), reset: cb.c('ctxbudget.ah_reset_codex') } : { skill: cb.c('ctxbudget.ah_skill_claude'), reset: cb.c('ctxbudget.ah_reset_claude') };
    if (cb.finishes(p)) w.reset = cb.c('ctxbudget.ah_reset_child');
    else if (cb.orcaChat(p)) w.reset = cb.c('ctxbudget.ah_reset_orca');
    return w;
  },
  nextHandoverName: function (sessionDir) {
    var names = ah.fs.readdir(sessionDir) || [], count = names.filter(function (f) { return ho.handoverRe.test(f); }).length, seq = count + 1;
    return seq > 1 ? text.render(cb.c('ctxbudget.ah_handover_name_n'), { n: seq }) : cb.c('ctxbudget.ah_handover_name');
  },
  // The payload's working directory, or null without one; a relative one (resolved by Node against its own directory) resolves
  // against the stand-in directory (counted).
  cwdOf: function (p) {
    if (!p || typeof p.cwd !== 'string' || !p.cwd) return null;
    if (!ah.path.isAbsolute(p.cwd)) { cb.unsure('relative_cwd'); return hookProc.cwd(p); }
    return p.cwd;
  },
  // ho.localDate(); a request time zone other than UTC (which only Node applies) takes the UTC date (counted).
  localDate: function () {
    var d = ho.localDate();
    if (d === null) { cb.unsure('local_date'); d = new Date(ah.clock.now()).toISOString().slice(0, 10); }
    return d;
  },
  // handover-find repoRoot(cwd): the git top level unless it is the home directory, else cwd. The home compared is the call's own
  // (ah.home(): HOME, or the passwd home hookProc.adoptHome made it), as Node's realHome(). A checkout the resolver cannot classify
  // exactly is read as the directory itself (counted).
  repoRoot: function (cwd) {
    var ctx = ho.context(cwd), h = ah.home(), rh = ah.fs.realpath(h || '') || h;
    if (ctx.unsure) { cb.unsure('repo_root'); ctx = { unsure: false, toplevel: null, root: null }; }
    return ctx.toplevel && ctx.toplevel !== rh ? ctx.toplevel : cwd;
  },
  // `expectedHandoverPath(payload)`: the repo-relative path of the next handover; null with no cwd.
  expectedHandoverPath: function (p) {
    var cwd = cb.cwdOf(p);
    if (cwd === null) return null;
    var date = cb.localDate(), rr = cb.repoRoot(cwd);
    var sid = ho.sanitize(p.session_id), name = cb.nextHandoverName(ah.path.join(rr, cb.c('ctxbudget.ah_handover_dir_rel')) + '/' + date + '/' + sid);
    return [cb.c('ctxbudget.ah_handover_dir_rel'), date, sid, name].join('/');
  },
  // The same path, absolute: what every order names, so the handover lands in the session's own repository or workspace.
  orderPath: function (p) { var rel = cb.expectedHandoverPath(p); return rel === null ? null : ah.path.join(cb.repoRoot(cb.cwdOf(p)), rel); },
  // `sessionHandovers(payload, deep)`: every handover of this session, newest first: the folder of its repository, the one its done signal
  // recorded and, with `deep` (and the order given), those of the submodules and nested repositories of its workspace. Each is a regular
  // file (never a link) whose real path is this session's own (cb.ownedHandover): a link to another session's file never counts.
  sessionHandovers: function (p, deep) {
    var cwd = cb.cwdOf(p);
    if (cwd === null) return [];
    var rr = cb.repoRoot(cwd);
    var sid = ho.sanitize(p.session_id), roots = [ah.path.join(rr, cb.c('ctxbudget.ah_handover_dir_rel'))];
    var c = [];
    roots.forEach(function (root) { c = c.concat(ho.collect(root, ho.handoverRe, sid)); });
    // only when the cheap lookups found nothing, or the caller wants them all, and the order was given (the latch is fired): the submodules
    // and nested repositories of the session's own workspace, so a Stop of a session that never reached its point reads no folder beyond one
    var tag = c.length === 0 || deep === true ? cb.sessionTag(p) : null;
    if (tag && cb.readLatch(tag).fired === true) cb.nestedRoots(cwd, roots[0]).forEach(function (root) { c = c.concat(ho.collect(root, ho.handoverRe, sid)); });
    var own = [];
    c.forEach(function (x) {
      var st = ah.fs.lstat(x.filePath), real = st && st.kind === 'file' ? ah.fs.realpath(x.filePath) : null;
      if (real !== null && cb.ownedHandover(p.session_id, cwd, real) !== null) own.push({ filePath: x.filePath, real: real, mtimeMs: x.mtimeMs });
    });
    var rec = cb.doneHandover(p);
    if (rec !== null && !own.some(function (x) { return x.real === rec.filePath; })) own.push({ filePath: rec.filePath, real: rec.filePath, mtimeMs: rec.mtimeMs, role: rec.role });
    own.sort(function (a, b) { return b.mtimeMs - a.mtimeMs; });
    return own;
  },
  // `sessionHandover(payload)`: {filePath, mtimeMs} of this session's newest handover; null. It looks in the session's own repository and
  // in the one the session recorded with its done signal (cb.doneHandover).
  sessionHandover: function (p) {
    var c = cb.sessionHandovers(p, false);
    return c.length === 0 ? null : { filePath: c[0].filePath, mtimeMs: c[0].mtimeMs };
  },
  // The handovers folders of the session's own workspace below its top (the outermost superproject of cwd, or cwd) other than `skip`: the
  // submodules and nested repositories an agent may have saved into. Bounded by ctxbudget.ah_nested_depth, ah_nested_max_dirs and
  // ah_nested_skip; a link is never followed, so it never leaves the workspace; only this session's own folder is read later (ho.collect).
  nestedRoots: function (cwd, skip) {
    var top = ho.sessionProjectRoot(cwd) || cwd, base = ah.fs.realpath(top) || top, rel = cb.c('ctxbudget.ah_handover_dir_rel');
    var names = cb.c('ctxbudget.ah_nested_skip'), depthMax = cb.n('ctxbudget.ah_nested_depth'), left = cb.n('ctxbudget.ah_nested_max_dirs'), out = [], level = [base];
    for (var d = 0; d <= depthMax && level.length > 0 && left > 0; d++) {
      var next = [];
      for (var i = 0; i < level.length && left > 0; i++, left--) {
        var dir = level[i], at = dir + '/' + rel;
        if (at !== skip && ah.fs.kind(at) === 'dir') out.push(at);
        if (d === depthMax) continue;
        var kids = ah.fs.readdir(dir);
        if (kids === null) continue;
        kids.forEach(function (n) { if (names.indexOf(n) < 0 && ah.fs.kind(dir + '/' + n) === 'dir') next.push(dir + '/' + n); });
      }
      level = next;
    }
    return out;
  },
  // Whether the chat's marker says the clear of this session's order was given up. The marker is per chat, so one another session's request
  // left behind (ended or given up late) says nothing about this one.
  gaveUp: function (mark, p, latch) {
    return !!mark && mark.gaveUpAt >= latch.firedAt && !(mark.sessionId && mark.sessionId !== String(p.session_id || ''));
  },
  // ---- the done signal (GH #1442): `ah-engine handovers done <path> --role <role>` ----
  codexOrderRel: function (id) { return cb.c('auto_rotate.dir') + '/' + cb.c('auto_rotate.codex_chat').prefix + id + cb.c('auto_rotate.file_ext'); },
  doneRel: function (sid) { return cb.rotFile('auto_rotate.done_prefix', ho.sanitize(sid)); },
  // The engine's own record of this caller's role, as the handover words (auto_rotate.done_role_map): the declared role (roles.declared_env)
  // only narrows what the environment proves, as the command line's role detection does.
  doneRole: function () {
    var names = ah.cfg('roles.names'), floor = cb.childWorkspace() ? 'workspace' : 'main', d = ah.env.get(ah.cfg('roles.declared_env'));
    if (leadRole.worker() || leadRole.supervised()) floor = 'subagent'; // one assigned job, whatever folder it runs in
    var role = d !== null && names.indexOf(d) >= 0 && names.indexOf(d) <= names.indexOf(floor) ? d : floor;
    return ah.cfg('auto_rotate.done_role_map')[role] || ah.cfg('auto_rotate.done_role_map')[floor];
  },
  handoverProjectRoot: function (cwd) {
    var root = ho.sessionProjectRoot(cwd) || cwd;
    return ah.fs.realpath(root) || root;
  },
  // Whether `file` (a real path) is one of this session's own handovers in a handovers folder of its workspace; the folder's top, or null.
  // The file is <top>/<ah_handover_dir_rel>/<date>/<session>/HANDOVER[-n].md and <top> lies at or below the workspace's top.
  ownedHandover: function (sid, cwd, file) {
    var rel = cb.c('ctxbudget.ah_handover_dir_rel'), parts = file.split('/');
    if (parts.length < 4 || !ho.handoverRe.test(parts[parts.length - 1]) || parts[parts.length - 2] !== ho.sanitize(sid)) return null;
    var at = file.lastIndexOf('/' + rel + '/');
    if (at < 0 || file.slice(at + rel.length + 2).split('/').length !== 3) return null;
    var top = file.slice(0, at), base = cb.handoverProjectRoot(cwd);
    return top === base || top.indexOf(base + '/') === 0 ? top : null;
  },
  // The handover this session recorded with its done signal, still there and still its own: {filePath, mtimeMs}, else null.
  doneHandover: function (p) {
    var cwd = cb.cwdOf(p);
    var rec = cb.doneRecord(p);
    if (cwd === null || rec === null) return null;
    var real = ah.fs.realpath(rec.handover);
    if (real === null || !ah.fs.isFile(real) || cb.ownedHandover(p.session_id, cwd, real) === null) return null;
    return { filePath: real, mtimeMs: ah.fs.mtimeMs(real), role: rec.role };
  },
  doneRecord: function (p) {
    if (!p.session_id || !ah.settings.bool('auto_rotate.set_done')) return null;
    var rec = cb.readObj(cb.doneRel(p.session_id));
    return rec !== null && rec.sessionId === String(p.session_id) && typeof rec.handover === 'string' ? rec : null;
  },
  // ---- the gate ----
  isHousekeeping: function (prompt, extra) {
    if (typeof prompt !== 'string' || !prompt.trim()) return false;
    var lower = prompt.toLowerCase(), markers = cb.c('ctxbudget.ah_housekeeping').concat(Array.isArray(extra) ? extra : []);
    for (var i = 0; i < markers.length; i++) if (typeof markers[i] === 'string' && markers[i].trim() && lower.indexOf(markers[i].toLowerCase()) !== -1) return true;
    return false;
  },
  isArmed: function (cfg, latch) { return !!(cfg && cfg.enabled && cfg.gateNewWork && latch && latch.fired === true && typeof latch.handoverPct === 'number' && isFinite(latch.handoverPct)); },
  backstopDue: function (cfg, latch, pct) {
    if (!cb.isArmed(cfg, latch) || !isFinite(pct)) return false;
    if (typeof latch.gateBackstopAt === 'number' && isFinite(latch.gateBackstopAt)) return false;
    return pct > latch.handoverPct + cfg.gateBudgetPct;
  },
  // `noteHandover`: the latch with the newest handover recorded, null when none is new.
  noteHandover: function (latch, p, pct, now) {
    if (!latch || latch.fired !== true || !isFinite(pct)) return null;
    var h = cb.sessionHandover(p);
    if (!h) return null;
    var since = typeof latch.firedAt === 'number' && isFinite(latch.firedAt) ? latch.firedAt - cb.n('ctxbudget.ah_mtime_slack_ms') : 0;
    if (h.mtimeMs < since) return null;
    if (typeof latch.handoverMtime === 'number' && isFinite(latch.handoverMtime) && h.mtimeMs <= latch.handoverMtime) return null;
    var next = Object.assign({}, latch, { handoverMtime: h.mtimeMs, handoverPath: h.filePath, handoverPct: pct, handoverSeenAt: now });
    delete next.gateBackstopAt;
    delete next.gateBackstopPct;
    return next;
  },
  // ---- quiet mode (GH #958 (b)) ----
  // Whether the session must keep working: the machine-wide AFK flag or the session's no-stop state is on, or a task is open (lib/87-nostop.js).
  // A task of a subagent's own sidechain is not the session's work: the store lists only the session's tasks, and the transcript tail is read
  // as hasOpenTasks reads it (sidechain records skipped); `lines` is the tail the caller already holds (read here when omitted).
  quiet: function (p, lines) {
    if (nostop.afkOn() || nostop.session(p) !== null) return true;
    // GH #981: an OMC autonomous loop drives this session (task-guard defers to it the same way): no stopping-point advice against it
    if (ah.settings.bool('ctxbudget.set_quiet_on_omc_loop') && omcx.loopActive(ah.home() || '', p && typeof p.cwd === 'string' ? p.cwd : '', p && p.session_id ? String(p.session_id) : '', ah.clock.now(), ah.cfg('ctxbudget.omc_tag'))) {
      ah.metric('auto_handover_quiet_omc', []);
      return true;
    }
    var home = ah.home(), sid = p && p.session_id ? String(p.session_id) : '';
    if (home && sid !== '') {
      var gaps = { n: 0, strict: true }, st = tk.storeTasks(home, sid, gaps);
      if (st !== null && gaps.n === 0) return tk.withStore([], st).some(tk.isOpen);
    }
    if (lines === undefined) {
      var tp = p && typeof p.transcript_path === 'string' ? p.transcript_path : null;
      lines = tp ? ah.fs.tailLines(hookProc.open(p, tp), cb.n('ctxbudget.tail_bytes'), false) : null;
    }
    return cb.hasOpenTasks(lines) === true;
  },
  // The refresh nudge (the only context message in quiet mode): null unless the saved handover is older than the last task or milestone change
  // by ctxbudget.refresh_stale_ms (or there is none) and the last nudge is older than ctxbudget.refresh_interval_ms.
  refreshNudge: function (p, latch, pct, now) {
    var last = latch && typeof latch.lastRefreshAt === 'number' && isFinite(latch.lastRefreshAt) ? latch.lastRefreshAt : 0;
    if (now - last < cb.n('ctxbudget.refresh_interval_ms')) return null;
    var h = cb.sessionHandover(p), change = nostop.lastChangeMs(p);
    if (h !== null && change - h.mtimeMs <= cb.n('ctxbudget.refresh_stale_ms')) return null;
    var instead = h === null ? cb.c('ctxbudget.refresh_instead_none') : cb.r('ctxbudget.refresh_instead', { min: Math.max(0, Math.round((now - h.mtimeMs) / 60000)) });
    return text.message('order', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.refresh_what', { pct: Math.round(pct) }), instead: instead });
  },
  // ---- texts ----
  pointKey: function (cfg, via) {
    var ownPoint = cfg.worker === true && via === cb.c('ctxbudget.ah_via_tokens');
    var key = cfg.pointHost ? cb.c('ctxbudget.ah_point_host') : cb.c('ctxbudget.ah_point_keys')[ownPoint ? 'worker' : via] || '';
    if (!cfg.child) return key;
    var labels = cb.c('ctxbudget.ah_lane_origin'), overridden;
    if (cfg.pointHost) {
      if (!cfg.codexLimitSource) return key;
      key = labels[cfg.codexLimitSource];
      overridden = cfg.codexLimitSource === 'codex';
    } else {
      var entry = via === cb.c('ctxbudget.ah_via_workspace') ? 'ctxbudget.set_ah_ws_max_tokens'
        : via === cb.c('ctxbudget.ah_via_pct') ? 'ctxbudget.set_ah_pct' : ownPoint ? 'ctxbudget.set_ah_worker_max_tokens' : 'ctxbudget.set_ah_max_tokens';
      overridden = ah.settings.numOverridden(entry);
      if (overridden === null) return key;
    }
    return text.render(overridden ? labels.overridden : labels.default, { key: key });
  },
  fire: function (result, via, p, cfg, hp) {
    var codex = cb.codexPayload(p), w = cb.words(p), s = cb.c('ctxbudget.fresh_surfaces'), surface = cb.surface(p, cfg && typeof cfg.child === 'boolean' ? cfg.child : undefined), used = cb.usedOf(result);
    var k = function (n) { return Math.round((n || 0) / 1000); }, label = '';
    result = result || {};
    // Transcript usage can be estimated even when the window is known.
    if (result.estimated && result.windowLabel === 'inferred-1m') label = cb.c('ctxbudget.ah_label_inferred');
    else if (result.estimated && result.windowKnown === false) label = cb.c('ctxbudget.ah_label_estimated');
    // the key that set the point is named, so a session (or its Primary) sees where to change it (GH #1427)
    var asked = via === cb.c('ctxbudget.ah_via_asked');
    var what = asked ? cb.c('ctxbudget.ah_what_asked') : cfg && cfg.pointTokens > 0 && used !== null
      ? cb.r('ctxbudget.ah_what_point', { usedK: k(used), k: k(cfg.pointTokens), key: cb.pointKey(cfg, via), label: label })
      : cb.r('ctxbudget.ah_what_pct', { pct: Math.round(result.pct), label: label });
    if (surface === s.child) return cb.childFire(what, p, hp);
    var chat = surface === s.chat && cb.canClear(p), locked = cb.past(result, cfg, 'hardTokens'), over = cb.past(result, cfg, 'clearTokens');
    // where only the owner can clear, the order ends with the line that carries the path: shorter words, and the path is not written twice
    var file = hp ? chat ? cb.r('ctxbudget.ah_fire_main_file', { path: hp }) : cb.c('ctxbudget.ah_fire_main_file_named') : '';
    var end = chat ? cb.r('ctxbudget.ah_fire_end_chat', { stop: cb.stopOwn(p, locked, over), done: cb.handoverDoneCmd(hp, p) }) : cb.r('ctxbudget.ah_fire_end_owner', { line: cb.clearLine(p, hp) });
    var step = !chat ? cb.c('ctxbudget.ah_fire_step1_owner') : codex ? cb.c('ctxbudget.codex_chat').step : cb.c('ctxbudget.ah_fire_step1');
    var full = text.render(step, { skill: chat ? w.skill : cb.c('ctxbudget.ah_skill_short')[codex ? 'codex' : 'claude'], file: file }) + end;
    // the details file is the session's own: it names its handover path
    return text.message('order', cb.c('ctxbudget.ah_guard'), { what: what, why: cb.c(asked ? 'ctxbudget.ah_fire_why_asked' : 'ctxbudget.ah_fire_why'), instead: chat ? cb.briefChat(p, locked, over) : full, extra: chat ? [full] : [], details: chat }, p.session_id);
  },
  // The stop of the session's own background work before its clear (Orca refuses to clear a chat that still has any).
  // `locked`: the session is past its hard stop, so its agents hold the clear only cb.holdEnd's shorter time: the minutes named are what is
  // left of it, and only with less than one left are they told to stop.
  // `over`: it is at or past the latest rotation point, where nothing holds the clear: an agent may run on only the short time.
  briefChat: function (p, locked, over) { return cb.codexPayload(p) ? cb.c('ctxbudget.codex_chat').brief : cb.c(!over && cb.agentsFinish(p) && cb.waitMin(p, locked) >= 1 ? 'ctxbudget.ah_brief_chat' : 'ctxbudget.ah_brief_chat_now'); },
  stopOwn: function (p, locked, over) {
    if (cb.codexPayload(p)) return cb.c('ctxbudget.codex_chat').stop;
    if (over && cb.agentsFinish(p)) return cb.r('ctxbudget.ah_stop_own_now', { min: cb.minutes(cb.n('auto_rotate.agent_wait_short_ms')) });
    return cb.stopOwnClaude(p, cb.waitMin(p, locked));
  },
  stopOwnClaude: function (p, min) { return min < 1 ? cb.c('ctxbudget.ah_stop_own_all') : cb.r(cb.agentsFinish(p) ? 'ctxbudget.ah_stop_own' : 'ctxbudget.ah_stop_own_now', { min: min }); },
  // Whether this session's agents finish before its clear: a Claude session at the automatic clear. A worker terminal, a Codex session
  // and a clear asked for by hand have their agents stopped with the rest.
  agentsFinish: function (p) { return !cb.codexPayload(p) && cb.ownWorker(p) === null && !cb.demanded(p); },
  // How long running agents may hold this session's clear.
  agentWaitMs: function (p) {
    if (cb.codexPayload(p) || cb.ownWorker(p) !== null) return cb.n('auto_rotate.agent_wait_short_ms');
    return cb.demanded(p) ? cb.n('auto_rotate.agent_wait_asked_ms') : cb.n('auto_rotate.agent_wait_ms');
  },
  minutes: function (ms) { return Math.round(ms / cb.n('ctxbudget.fresh_rt_ms_per_min')); },
  // The minutes a text may promise the agents: that time, and never more than is left of a wait already running (cb.holdEnd), in whole
  // minutes; 0 when less than one is left.
  waitMin: function (p, locked) {
    var full = cb.minutes(locked && cb.agentsFinish(p) ? Math.min(cb.n('auto_rotate.agent_wait_locked_ms'), cb.agentWaitMs(p)) : cb.agentWaitMs(p));
    var tag = cb.sessionTag(p), latch = tag ? cb.readLatch(tag) : {};
    if (latch.fired !== true) return full;
    var id = cb.rotationId(p), since = id === null ? null : cb.askedSince(p, id, latch), now = ah.clock.now();
    if (since === null && !cb.isLocked(latch) && typeof latch.holdBy !== 'number') return full;
    // a locked session not yet marked so is marked now, so its short time starts now
    var at = locked && !cb.isLocked(latch) ? Object.assign({}, latch, { lockedAt: now }) : latch;
    var left = cb.holdEnd(p, at, since === null ? now : since, locked) - now;
    return Math.max(0, Math.min(full, Math.floor(left / cb.n('ctxbudget.fresh_rt_ms_per_min'))));
  },
  // The latch with the time this order's session was first seen past its hard stop (`lockedAt`: its first refused tool call, or the first
  // Stop past it), written once per order.
  isLocked: function (latch) { return typeof latch.lockedAt === 'number' && !(latch.lockedAt < latch.firedAt); },
  lock: function (tag, latch) {
    if (latch.fired !== true || cb.isLocked(latch)) return latch;
    var next = Object.assign({}, latch, { lockedAt: ah.clock.now() });
    cb.writeLatch(tag, next);
    return next;
  },
  // When running agents stop holding this session's clear, first asked for at `since`. A locked session can do nothing meanwhile, so there
  // they hold it only auto_rotate.agent_wait_locked_ms from the lock on, and never longer than without it. `holdBy` (cb.heldUntil): the end
  // a request for the clear found already running, which it never moves later.
  holdEnd: function (p, latch, since, locked) {
    var end = Math.min(since + cb.agentWaitMs(p), typeof latch.holdBy === 'number' ? latch.holdBy : Infinity);
    if (!locked || !cb.agentsFinish(p)) return end;
    return Math.min(end, (cb.isLocked(latch) ? latch.lockedAt : since) + cb.n('auto_rotate.agent_wait_locked_ms'));
  },
  // When the agents' present wait ends, read before a new request for the clear is marked: a time still ahead, or of a locked session also
  // one already over (there a request gives no new time). Null when no wait runs.
  heldUntil: function (p, latch) {
    if (latch.fired !== true) return null;
    var id = cb.rotationId(p), since = id === null ? null : cb.askedSince(p, id, latch), locked = cb.isLocked(latch), now = ah.clock.now();
    if (since === null && !locked && typeof latch.holdBy !== 'number') return null;
    var end = cb.holdEnd(p, latch, since === null ? now : since, locked);
    return locked || end > now ? end : null;
  },
  // When this order's clear was first asked for, as the chat's request file keeps it (a later Stop renews the request, not this time),
  // else null.
  askedSince: function (p, id, latch) {
    var r = cb.readObj(cb.rotFile('auto_rotate.request_prefix', id));
    return r !== null && r.sessionId === String(p.session_id || '') && r.askedAt >= latch.firedAt && r.askedAt <= ah.clock.now() ? r.askedAt : null;
  },
  // The clear this session waits for because of its agents: {n, until}, or null when none is pending or nothing holds it.
  pendingClear: function (p, latch, locked) {
    var id = cb.rotationId(p), r = id === null ? null : cb.readObj(cb.rotFile('auto_rotate.request_prefix', id)), now = ah.clock.now();
    if (r === null || r.cancelledAt !== undefined || !Array.isArray(r.running) || r.running.length === 0 || !(r.notBefore > now) || cb.askedSince(p, id, latch) === null) return null;
    var until = Math.min(r.notBefore, cb.holdEnd(p, latch, r.askedAt, locked));
    return until > now ? { n: r.running.length, until: until } : null;
  },
  // What a session the engine clears is told about that clear, so it never sends its owner to do it. `wait`: {n, until} or null.
  clearNote: function (wait) {
    if (wait === null) return cb.c('auto_rotate.clear_note_follows');
    var ms = cb.n('ctxbudget.fresh_rt_ms_per_min'), t = ah.clock.local(Math.ceil(wait.until / ms) * ms), two = function (n) { return ('0' + n).slice(-2); };
    return cb.r('auto_rotate.clear_note_waits', { n: wait.n, time: cb.r('auto_rotate.clear_note_time', { h: two(t.hour), m: two(t.minute) }) });
  },
  // The one line the owner gets where nothing can send the clear: the handover and the command to type.
  // In an Orca chat nothing runs after it until the next message, so its line says what to send.
  clearLine: function (p, hp) { return cb.r(cb.orcaChat(p) ? 'ctxbudget.ah_new_chat_line' : 'ctxbudget.ah_clear_line', { path: hp || cb.c('ctxbudget.ah_suffix_no_path'), clear: cb.codexPayload(p) ? cb.c('ctxbudget.ah_clear_codex') : cb.c('ctxbudget.ah_clear_claude') }); },
  milestone: function (pct, p) {
    return text.message('order', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.ah_nag_what', { pct: Math.round(pct) }), instead: cb.r('ctxbudget.ah_nag_instead', { bloat: cb.c('ctxbudget.ah_bloat'), reset: cb.words(p).reset }) });
  },
  soft: function (pct) {
    return text.message('order', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.ah_soft_what', { pct: Math.round(pct) }), why: cb.c('ctxbudget.ah_soft_why'), instead: cb.r('ctxbudget.ah_soft_instead', { bloat: cb.c('ctxbudget.ah_bloat') }) });
  },
  // The budget in percent of the model window and its token size.
  budgetLabel: function (cfg, max) {
    var b = cfg.gateBudgetPct, tokK = isFinite(max) && max > 0 ? Math.round((max * b) / 100 / 1000) : null;
    return cb.r('ctxbudget.ah_budget', { b: b, win: cb.c('ctxbudget.ah_window_model'), tok: tokK ? cb.r('ctxbudget.ah_budget_tokens', { k: tokK }) : '' });
  },
  gateDirective: function (result, latch, cfg, p) {
    var codex = cb.codexPayload(p), w = cb.words(p);
    return text.message('warn', cb.c('ctxbudget.ah_guard'), {
      what: cb.r('ctxbudget.ah_gate_what', { pct: Math.round(result.pct), hp: Math.round(latch.handoverPct), budget: cb.budgetLabel(cfg, result.max) }),
      why: cb.c('ctxbudget.ah_gate_why'), instead: cb.r('ctxbudget.ah_gate_instead', { ask: codex ? cb.c('ctxbudget.ah_gate_ask_codex') : cb.c('ctxbudget.ah_gate_ask_claude'), reset: w.reset }),
      allowed: cb.c('ctxbudget.ah_gate_allowed'), override: cb.c('ctxbudget.ah_gate_override'),
    });
  },
  // The state of the post-handover gate (GH #894): the handover point and the context band (autoHandover.nagStepPct points). An
  // unchanged state is told again only after the on-change profile's repeat interval (ctxbudget.ah_gate_profile).
  gateFacts: function (result, latch, cfg) {
    var step = isFinite(cfg.nagStepPct) && cfg.nagStepPct > 0 ? cfg.nagStepPct : 1;
    return { hp: Math.round(latch.handoverPct), band: Math.floor(result.pct / step) };
  },
  gateBackstop: function (pct, latch, cfg, p) {
    var w = cb.words(p);
    return text.message('warn', cb.c('ctxbudget.ah_guard'), {
      what: cb.r('ctxbudget.ah_backstop_what', { pct: Math.round(pct), b: cfg.gateBudgetPct, hp: Math.round(latch.handoverPct) }),
      instead: cb.r('ctxbudget.ah_backstop_instead', { skill: w.skill, reset: w.reset }),
    });
  },
  // ---- the pause nag and the decisive prompt (hooks/auto-handover-pause-nag.js, hooks/lib/handover-freshness.js) ----
  pause: function (pct, p, hp) {
    // a child workspace has no user to tell: its pause is the finish (GH #1356)
    var instead = cb.finishes(p) ? cb.r('ctxbudget.ah_pause_instead_child', { done: cb.doneCmd() }) : cb.canClear(p) && ah.settings.bool('auto_rotate.set_done') ? cb.r('ctxbudget.ah_pause_instead_chat', { done: cb.handoverDoneCmd(hp, p) }) : cb.r('ctxbudget.ah_pause_instead', { bloat: cb.c('ctxbudget.ah_bloat'), reset: cb.words(p).reset });
    return text.message('order', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.ah_pause_what', { pct: Math.round(pct) }), instead: instead });
  },
  // `relativeHandoverPath(payload, filePath)`: the path relative to the working directory when it lies under it.
  relativeHandoverPath: function (p, file) {
    var cwd = cb.cwdOf(p);
    if (!cwd || !file) return file;
    var rel = ah.path.relative(cwd, file);
    return rel && rel.indexOf('..') !== 0 ? rel : file;
  },
  // The line the reply must end with when a handover file exists: fresh, stale (refresh first) or unknown.
  decisiveSuffix: function (p, path, fresh) {
    return cb.r(fresh === false ? 'ctxbudget.ah_suffix_stale' : 'ctxbudget.ah_suffix_fresh', { line: cb.clearLine(p, path) });
  },
  // The tool uses inside an entry (`collectToolUses`).
  toolUses: function (node, out) {
    if (node === null || typeof node !== 'object' || Array.isArray(node)) return;
    if (node.type === 'tool_use' && node.name) out.push(node);
    var keys = ah.cfg('taskstate.tools_collect_keys');
    for (var i = 0; i < keys.length; i++) {
      var v = node[keys[i]];
      if (Array.isArray(v)) v.forEach(function (it) { cb.toolUses(it, out); });
      else if (v !== null && typeof v === 'object') cb.toolUses(v, out);
    }
  },
  // `isFresh(lines, handoverMtimeMs, cwd)`: null (unknown), true (no counted work after the handover) or false. `cwd` is the hook's
  // physical directory (the payload's absolute cwd, links resolved; null without one): Node's isUnderTmpRoot resolves a relative
  // written path against it with path.resolve, which is exactly the lexical resolution below; with no cwd known that path resolves
  // against the stand-in directory (counted). A line or a timestamp only V8 reads leaves the freshness unknown (null, counted).
  isFresh: function (lines, mtime, cwd) {
    if (typeof mtime !== 'number' || !isFinite(mtime)) return null;
    return cb.withFreshPaths(cwd, function (cx) { return cb.freshScan(lines, mtime, cx); });
  },
  withFreshPaths: function (cwd, scan) {
    var under = wd.underTmp;
    wd.underTmp = function (q, c) {
      if (!q) return false;
      var base = c.cwd;
      if (q.charAt(0) !== '/' && !base) { cb.unsure('fresh_path'); base = hookProc.base(); }
      return wd.isUnder(ah.path.resolveAbs(q.charAt(0) === '/' ? q : base + '/' + q), c.tmp);
    };
    try { return scan({ tmp: wd.tmpdir(), cwd: cwd }); } finally { wd.underTmp = under; }
  },
  // The UUID timestamp gives the rollout date, not the lead's date. Use the same sessions tree even with a custom CODEX_HOME.
  helperTurn: function (path, id, dirs, c, r) {
    var cfg = cb.c('agent_nudge.helper_turn'), paths = cb.c('agent_tracker.paths'), limits = cb.c('agent_tracker.limits');
    var dir = path.slice(0, path.lastIndexOf('/')), tree = dir.replace(new RegExp(cfg.tree), ''), days = [dir];
    if (tree !== dir) {
      var stamp = parseInt(id.replace(/-/g, '').slice(0, 12), 16);
      days = cfg.offsets.map(function (offset) {
        var date = new Date(stamp);
        date.setUTCDate(date.getUTCDate() + offset);
        return tree + '/' + date.toISOString().slice(0, 10).replace(/-/g, '/');
      });
    }
    var file = null, suffix = '-' + id + paths.transcript_ext;
    for (var i = 0; i < days.length && !file; i++) {
      var day = days[i];
      if (!dirs[day]) dirs[day] = ah.fs.readdir(day) || [];
      var matches = dirs[day].filter(function (name) { return name.indexOf(paths.rollout_prefix) === 0 && name.endsWith(suffix); });
      if (matches.length > 1) return null;
      if (matches.length) file = day + '/' + matches[0];
    }
    if (!file) return { inactive: true };
    var size = ah.fs.size(file), time = ah.fs.mtimeMs(file), tail = ah.fs.readEnd(file, limits.codex_tail_bytes);
    if (size === null || time === null || tail === null || size !== ah.fs.size(file)) return null;
    var lines = tail.split('\n'), turn = cb.c('agent_tracker.codex');
    for (var j = lines.length - 1; j >= 0; j--) {
      if (!lines[j]) continue;
      var row;
      try { row = JSON.parse(lines[j]); } catch (e) { if (j === 0 && size > limits.codex_tail_bytes) break; return null; }
      if (!row || row[c.type_key] !== r.event || !row[c.payload]) continue;
      var kind = row[c.payload][c.ptype];
      if (turn.terminal_types.indexOf(kind) >= 0) return { file: file, size: size };
      if (turn.start_types.indexOf(kind) >= 0) break;
    }
    // A long open turn can push its start outside the bounded tail.
    return ah.clock.now() - time >= limits.codex_stale_after_ms ? { inactive: true, file: file, size: size } : { running: true };
  },
  rolloutHelpers: function (c, r, path) {
    var ids = Object.create(null), pending = Object.create(null), cfg = cb.c('agent_nudge.helper_turn');
    var spawns = 0, starts = 0;
    function add(row, p, kind) {
      var callId = p[r.call_id];
      if (row[c.type_key] === c.item && kind === c.call && p[c.name] === r.spawn) {
        if (!cb.rolloutId(callId)) return false;
        spawns++;
        pending[callId] = true;
        if (Object.keys(pending).length > cfg.max_helpers) return false;
      }
      if (kind === r.output && cb.rolloutId(callId) && pending[callId]) {
        delete pending[callId];
        // Successful replies name a task. A failure without a started activity creates no helper.
        var reply;
        try { reply = JSON.parse(p[r.result]); } catch (e) { reply = null; }
        if (!reply || !reply[r.task]) spawns--;
      }
      if (kind !== r.completed || !p[r.item] || p[r.item][c.type_key] !== r.activity) return true;
      var item = p[r.item], id = item[r.thread], action = item[r.kind];
      if (typeof id !== 'string' || !ah.re.test(cfg.uuid, '', id)) return false;
      if (action === r.start) {
        starts++;
        var description = item[r.path];
        ids[id] = typeof description === 'string' ? description.slice(0, cb.n('auto_rotate.agent_text_max')) : undefined;
        return Object.keys(ids).length <= cfg.max_helpers;
      }
      return action === r.end || action === cfg.interrupted || action === r.interaction;
    }
    function finish() {
      if (spawns > starts || Object.keys(pending).length) return null;
      var result = { tasks: [], inactive: [], files: [] }, dirs = Object.create(null), keys = Object.keys(ids);
      for (var i = 0; i < keys.length; i++) {
        var id = keys[i], turn = cb.helperTurn(path, id, dirs, c, r);
        if (!turn) return null;
        if (turn.file) result.files.push({ path: turn.file, size: turn.size });
        if (turn.inactive) result.inactive.push(id);
        if (turn.running) result.tasks.push({ id: id, description: ids[id] });
      }
      return result;
    }
    return { add: add, finish: finish };
  },
  // Bound the keys kept past the current JSON line. An unprovable identity must hold rotation.
  rolloutId: function (id) { return typeof id === 'string' && id.length > 0 && id.length <= cb.n('auto_rotate.rollout_id_max'); },
  // Completed activities, not the number of outer JavaScript calls, identify writes.
  rolloutUses: function (p, cx, c, r) {
    var kind = p[c.ptype], item = p[r.item], cmd, cwd = cx.cwd;
    if (kind === r.completed) {
      if (!item) return null;
      var type = item[c.type_key];
      if (type === r.change) {
        var changes = item[r.changes];
        if (!changes || typeof changes !== 'object' || Array.isArray(changes) || !Object.keys(changes).length) return null;
        var files = Object.keys(changes);
        for (var i = 0, count = files.length; i < count; i++) {
          var change = changes[files[i]];
          if (!change || !files[i] || typeof change !== 'object') return null;
          if (change[r.moved]) files.push(change[r.moved]);
        }
        if (files.some(function (f) { return typeof f !== 'string' || !f; })) return null;
        return files.map(function (f) { return { name: 'Write', input: { file_path: f } }; });
      }
      if (type !== r.command) {
        if (type === r.activity || r.harmless.indexOf(type) >= 0 || item[r.read_only] === true) return [];
        // A tool with file effects can overtake a handover. Display items cannot.
        return r.capable.indexOf(type) >= 0 || item[r.changes] || item[r.argv] || item[r.tool] ? [{ work: true }] : [];
      }
      var argv = item[r.argv];
      if (!Array.isArray(argv) || argv.length !== 3 || r.shell_flags.indexOf(argv[1]) < 0) return null;
      cmd = argv[2];
      cwd = item[r.cwd] || cwd;
    } else {
      if (kind !== c.call && kind !== r.custom && kind !== r.local_shell) return [];
      var args = p[c.args] || p[r.action] || {};
      if (typeof args === 'string') { try { args = JSON.parse(args); } catch (e) { args = {}; } }
      if (!args || typeof args !== 'object') args = {};
      if (p[c.name] === cb.c('ctxbudget.fresh_block_write_tools').patch) {
        var patch = applyPatch.parse(p[r.input] || args[r.input] || args[r.patch]);
        if (!patch.ok || !cwd) return null;
        return applyPatch.targetPaths(patch.files, cwd).map(function (path) { return { name: 'Write', input: { file_path: path } }; });
      }
      if (p[c.name] === r.wrapper) return [];
      if (kind !== r.local_shell && cb.c('agent_nudge.codex_tools')[p[c.name]] !== 'Bash') return kind === r.custom ? null : [];
      cmd = args[r.cmd] || args[r.argv];
      if (Array.isArray(cmd)) cmd = cmd[cmd.length - 1];
    }
    return typeof cmd === 'string' && cmd.trim() ? [{ name: 'Bash', input: { command: cmd }, cwd: cwd }] : null;
  },
  // Read from the beginning. A tail without its start cannot rule out a still running helper.
  rolloutProof: function (p, mtime) {
    var path = p.transcript_path, size = ah.fs.size(path), c = cb.c('agent_nudge.codex_turn'), r = cb.c('agent_nudge.rollout');
    if (!size || !isFinite(mtime)) return null;
    var helpers = cb.rolloutHelpers(c, r, path), turn = null, close = cb.c('auto_rotate.codex_turn_close'), cwd = cb.cwdOf(p);
    var fresh = cb.withFreshPaths(cwd && (ah.fs.realpath(cwd) || cwd), function (cx) {
      var scan = cb.freshRows(mtime, cx);
      var complete = ah.transcript.scanLines(path, function (line) {
        if (!line) return true;
        var parsed = jx.parse(line), row = parsed.v;
        if (parsed.invalid || parsed.unsure || !row || !row[c.payload] || !row[c.type_key]) return false;
        var payload = row[c.payload], event = row[c.type_key] === r.event, kind = payload[c.ptype];
        if ((event || row[c.type_key] === c.item) && !helpers.add(row, payload, kind)) return false;
        if (event) {
          var id = payload[close.id];
          if (kind === close.start) {
            if (!cb.rolloutId(id)) return false;
            turn = id;
          }
          if ((kind === close.complete || kind === close.abort) && id === turn) turn = null;
        }
        scan.add(row);
        return true;
      });
      return complete && size === ah.fs.size(path) ? scan.finish() : null;
    });
    var result = fresh === null ? null : helpers.finish();
    return result === null ? null : { fresh: fresh, tasks: result.tasks, inactive: result.inactive, files: result.files, size: size, turn: turn };
  },
  freshScan: function (lines, mtime, cx) {
    var scan = cb.freshRows(mtime, cx);
    for (var i = 0; i < (lines || []).length; i++) {
      if (!lines[i]) continue;
      var r = jx.parse(lines[i]);
      if (r.unsure) { cb.unsure('fresh_line'); return null; }
      if (!r.invalid && !scan.add(r.v)) break;
    }
    return scan.finish();
  },
  rolloutOrcaMail: function (text) {
    if (typeof text !== 'string') return false;
    var prefix = '[Orca: mail from your workers, whole in orca_mail. If you have not handled one and its text is not there, you have not read it yet; read it with: ';
    var header = text.trimStart().split('\n', 1)[0];
    return header.indexOf(prefix) === 0 && header.endsWith('orca orchestration inbox --id <id> --full]');
  },
  rolloutInjected: function (p, c) {
    var content = p[c.content], meta = p.internal_chat_message_metadata_passthrough;
    if (!Array.isArray(content) || !content.length) return false;
    var items = meta && meta.content_item_metadata;
    if (Array.isArray(items) && items.length === content.length && items.every(function (item) {
      var source = item && item.provenance;
      return source && (source.type === 'agents_md' || source.type === 'harness');
    })) return true;
    return content.length === 1 && content[0] && cb.rolloutOrcaMail(content[0][c.text]);
  },
  freshRows: function (mtime, cx) {
    var c = cb.c('agent_nudge.codex_turn'), proto = cb.c('agent_nudge.rollout'), wrappers = Object.create(null), codex = false;
    var terminals = cb.c('agent_tracker.codex').terminal_types;
    var recognized = false, last = 0, answer, byFiles = ah.settings.bool('tasklist_guard.file_count_setting'); // GH #794: real project files, not command text
    var maxWrappers = cb.c('agent_nudge.helper_turn').max_helpers;
    function stop(value) { answer = value; return false; }
    function add(e) {
      if (answer !== undefined) return false;
      if (!e || typeof e !== 'object') return true;
      var p = e[c.payload], event = e[c.type_key] === proto.event, kind = p && p[c.ptype];
      var message = e[c.type_key] === c.item && kind === c.message;
      var owner = (event && kind === 'user_message') || (message && p[c.role] === 'user');
      if ((event && kind === 'user_message' && cb.rolloutOrcaMail(p.message)) ||
          (message && (p[c.role] === 'developer' || (owner && cb.rolloutInjected(p, c))))) return true;
      // A code cell may finish with no command or patch at all. Its unresolved wrapper only holds an open turn.
      if (event && terminals.indexOf(kind) >= 0) wrappers = Object.create(null);
      var rollout = !!p && (e[c.type_key] === c.item || (event && kind === proto.completed));
      if (!owner && !rollout && (!e.message || typeof e.message !== 'object')) {
        if (event && kind === proto.count) recognized = true;
        return true;
      }
      recognized = true;
      var ts = typeof e[c.ts] === 'string' ? jx.isoMs(e[c.ts]) : NaN;
      if (ts === undefined) ts = jx.dateParse(e[c.ts]);
      if (ts === undefined) { cb.unsure('fresh_timestamp'); return stop(null); }
      if (owner) {
        codex = true;
        return !isFinite(ts) ? stop(null) : (ts > mtime ? stop(false) : true);
      }
      if (rollout && !isFinite(ts)) return stop(null);
      if (!isFinite(ts)) return true;
      if (rollout) {
        codex = true;
        if (ts <= mtime) return true;
        if ((kind === proto.custom || kind === c.call) && p[c.name] === proto.wrapper) {
          if (!cb.rolloutId(p[proto.call_id])) return stop(null);
          wrappers[p[proto.call_id]] = true;
          if (Object.keys(wrappers).length > maxWrappers) return stop(null);
        }
      }
      var uses = rollout ? cb.rolloutUses(p, cx, c, proto) : [];
      if (rollout && uses && uses.length) {
        var pending = Object.keys(wrappers);
        if (pending.length === 1) delete wrappers[pending[0]];
      }
      if (uses === null) return ts > mtime ? stop(null) : true;
      if (!rollout) cb.toolUses(e, uses);
      for (var u = 0; u < uses.length; u++) {
        if (rollout && uses[u].work) return stop(false);
        var context = uses[u].cwd ? Object.assign({}, cx, { cwd: uses[u].cwd }) : cx;
        if ((byFiles ? wd.countedFiles(uses[u], context) : wd.counted(uses[u], context)) && ts > last) last = ts;
      }
      return true;
    }
    function finish() {
      if (answer !== undefined) return answer;
      if (Object.keys(wrappers).length) return null;
      return recognized ? last <= mtime + (codex ? 0 : cb.n('ctxbudget.ah_freshness_grace_ms')) : null;
    }
    return { add: add, finish: finish };
  },
  extractSection: function (t, heading) {
    var escaped = heading.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    var m = new RegExp('^' + cb.c('ctxbudget.ah_heading_mark') + '\\s+' + escaped + '\\s*$', 'im').exec(t);
    if (!m) return null;
    var rest = t.slice(m.index + m[0].length), next = rest.search(new RegExp('^' + cb.c('ctxbudget.ah_heading_mark') + '\\s+', 'm'));
    return (next === -1 ? rest : rest.slice(0, next)).trim();
  },
  // `hasOpenTasks(lines)`: true, false, or null when no task tool appeared in the tail.
  hasOpenTasks: function (lines) {
    if (!lines) return null;
    var tools = cb.c('ctxbudget.ah_task_tools'), todo = tools[0], create = tools[1], update = tools[2], dflt = cb.c('ctxbudget.ah_default_status');
    var saw = false, map = {}, keys = cb.c('ctxbudget.ah_task_id_keys'), i, j;
    for (i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (!line) continue;
      if (!tools.some(function (t) { return line.indexOf(t) !== -1; })) continue;
      var r = jx.parse(line);
      if (r.invalid) continue;
      if (r.unsure) { cb.unsure('task_line'); continue; }
      var e = r.v;
      if (!e || e.type !== 'assistant' || e.isSidechain === true) continue;
      var content = e.message && Array.isArray(e.message.content) ? e.message.content : [];
      for (j = 0; j < content.length; j++) {
        var item = content[j];
        if (!item || item.type !== 'tool_use') continue;
        if (item.name === todo) {
          var todos = item.input && Array.isArray(item.input.todos) ? item.input.todos : [], n = 0;
          map = {};
          saw = true;
          for (var k = 0; k < todos.length; k++) {
            var t = todos[k], id = (t && (t.id || t.content)) || String(n++);
            map['todo:' + id] = (t && t.status) || dflt;
          }
          continue;
        }
        if (item.name === create) {
          saw = true;
          var inp = item.input || {}, tuid = item.id || '';
          if (tuid) map['task:' + tuid] = inp.status || dflt;
          continue;
        }
        if (item.name === update) {
          saw = true;
          var up = item.input || {}, uid = null;
          for (var q = 0; q < keys.length && uid === null; q++) if (up[keys[q]] !== undefined && up[keys[q]] !== null) uid = String(up[keys[q]]);
          if (uid !== null && up.status) map['task:' + uid] = up.status;
        }
      }
    }
    if (!saw) return null;
    var open = cb.c('ctxbudget.ah_open_statuses');
    return Object.keys(map).some(function (key) { return open.indexOf(map[key]) !== -1; });
  },
  // `hasRecentSpawn(tag, now)`: a `<ms> <tag>` line of the spawn log within the activity window; a log over the read cap shows no
  // spawn (counted).
  recentSpawn: function (tag, now) {
    if (!tag) return false;
    var rel = cb.c('ctxbudget.ah_spawn_log'), size = ah.fs.size(ah.home() + '/' + rel);
    if (size !== null && size > ah.cfgNum('script.read_max_bytes')) { cb.unsure('spawn_log_big'); return false; }
    var txt = ah.state.readText(rel);
    if (txt === null) return false;
    var lines = txt.trim().split(/\r?\n/), win = cb.n('ctxbudget.ah_spawn_activity_ms');
    return lines.some(function (line) {
      if (!line) return false;
      var sp = line.indexOf(' ');
      if (sp < 0) return false;
      var ms = parseInt(line.slice(0, sp), 10);
      return line.slice(sp + 1) === tag && isFinite(ms) && (now - ms) <= win;
    });
  },
  // `decisiveSuffixFor(payload, settings, lines)`: '' when off or without a handover file.
  decisiveSuffixFor: function (p, cfg, lines) {
    // its /clear line is for the owner of a session nothing else can clear (GH #1356, #1442)
    if (!cfg.decisivePrompt || cb.surface(p) !== cb.c('ctxbudget.fresh_surfaces').other) return '';
    var h = cb.sessionHandover(p);
    if (!h) return '';
    // Node's process.cwd() is the physical directory (getcwd resolves links, e.g. /tmp to /private/tmp)
    var dir = cb.cwdOf(p), fresh = cb.isFresh(lines, h.mtimeMs, dir === null ? null : ah.fs.realpath(dir) || dir);
    return cb.decisiveSuffix(p, cb.relativeHandoverPath(p, h.filePath), fresh);
  },
};

// ==== 76-compact-advice ====
// Which "recommend compacting" replies are wrongly timed, and the current turn of a transcript (D88 batch 7): a translation of
// hooks/lib/compact-advice.js (`findAdvice`, `lastRetraction`, `stripQuoted`, `readTurn`) for the compact-advice-guard. A check script
// runs in the same language the Node hook does, so the phrase rules are the Node regular expressions as they are; this file is where
// they are edited. A transcript line the interpreter might read differently from Node (JSON that only V8 parses, a timestamp of a
// form only V8 reads) sets `cadv.unsure`, and the caller defers.
'use strict';
var cadv = {
  unsure: false,
  // Injected (not typed) user content never starts a turn.
  NOT_TYPED_RE: /^\s*<(task-notification|local-command-|system-reminder|bash-std(out|err))/,
  LEADING_REMINDERS_RE: /^(?:\s*<system-reminder>[\s\S]*?<\/system-reminder>)+/,
  NOTIFY_RE: /^\s*<task-notification>/,
  COMPACT_CMD_RE: /^\s*<command-name>\s*\/compact\s*<\/command-name>/,
  // Negation just before a match, conditional and meta lead-ins, negation just after.
  NEGATION_BEFORE_RE: /(?:\bnot\s+yet\b|\bnot\b|n['’]t\b|\bnever\b|\bno\s+need\b|\bno\s+reason\b|\bfar\s+from\b|\bnowhere\s+near\b|\bonce\b[\s\S]{0,60}\bit\s+will\s+be\b|\bretract(?:ed|ing)?\b)[^.!?\n]{0,20}$/i,
  NEGATION_AFTER_RE: /^[^.!?\n]{0,30}[,;]\s*(?:but\s+|and\s+)?first\b|^\s*(?:after|once|when|if)\b/i,
  CONDITIONAL_BEFORE_RE: /\b(?:if|when|once|after|until)\b[^:\n]{0,60}:\s*$/i,
  META_BEFORE_RE: /\bwill\s+(?:only\s+)?(?:say|write|declare)\s*$|\bwhen\s+I\s+(?:say|write|declare)\s*$/i,
  // Explicit recommendation forms only.
  ADVICE_RES: [
    /\bsafe\s+to\s+(?:\/compact|compact|\/clear)\b/gi,
    /\bgood\s+(?:point|time|moment)\s+(?:to|for)\s+(?:\/?compact|\/?clear|\/new)\b/gi,
    /\bsafe\s+for\s+(?:a\s+)?(?:context\s+)?(?:reset|compaction|\/?compact|\/new)\b/gi,
    /\b(?:run|type|use|do|then|now|recommend(?:ed)?|suggest(?:ed)?)\s*:?\s*`*\/compact\b/gi,
    /^[ \t]*(?:[-*+]|\d+[.)])?[ \t]*`*\/compact\b(?:[ \t]+(?:now|focus:\s*\S[^\n]*))?[ \t]*`*[ \t]*$/gim,
  ],
  RETRACT_RE: /\bretract(?:ed|ing)?\b[\s:,\-—–*_`"'“”]*(?:the\s+)?(?:[*_`✅🟢]\s*)*(?:safe[\s-]+(?:to|for)[\s-]+(?:compact|clear|reset|a\s+(?:context\s+)?reset)|good\s+point\s+(?:to|for)\s+\/?compact|\/compact)/gi,
  LINE_RETRACT_RE: /^[ \t]*[*_`>\-•]*[ \t]*retract(?:ed|ing)?\b/gim,
  MARKER_LINE_RE: /^[ \t]*(?:#{1,6}[ \t]+)?(?:[-*+•][ \t]+)?[*_`✅🟢⏳ \t]*(?:HANDOVER[ \t]+COMPLETE[ \t]*[—–-]+[ \t]*)?[*_`]*SAFE[ \t]+TO[ \t]+(?:\/?COMPACT|\/CLEAR)(?:[ \t]+(?:OR|AND)[ \t]+\/?(?:CLEAR|COMPACT|NEW))?(?:[ \t]+NOW)?[*_`]*[ \t]*[.!]?[ \t]*$/u,
  LEAD_INTERJECTION_RE: /^(?:yes|yeah|yep|no|nope|ok|okay|sure|right|correct|agreed|indeed|actually|honestly|overall|great|good|alright|well|so|also|anyway|regardless)$/i,

  // Whether a text holds the words of at least one recommendation wording (a necessary condition of findAdvice): the cheap first test.
  mayAdvise: function (t) {
    var lower = String(t).toLowerCase(), has = function (w) { return lower.indexOf(w.toLowerCase()) !== -1; };
    var any = function (key) { return ah.cfg(key).some(has); };
    return (has(ah.cfg('ctxbudget.advice_safe_word')) && any('ctxbudget.advice_needs_safe')) || has(ah.cfg('ctxbudget.advice_slash_compact')) ||
      (has(ah.cfg('ctxbudget.advice_good_word')) && any('ctxbudget.advice_needs_good'));
  },

  // Fenced code, blockquote lines, double-quoted spans and quoted mentions blanked to spaces (same length, so indices stay comparable).
  stripQuoted: function (text) {
    var t = String(text || '');
    // a pass that needs a character the text does not hold changes nothing: skipped, so a very long plain reply costs no regex scans
    var has = function (c) { return t.indexOf(c) !== -1; };
    if (has('```')) t = t.replace(/```[\s\S]*?```/g, function (m) { return m.replace(/[^\n]/g, ' '); });
    if (has('>')) t = t.replace(/^[ \t]*>.*$/gm, function (m) { return ' '.repeat(m.length); });
    if (has('"') || has('“') || has('”')) t = t.replace(/”[^”\n]{0,400}”|“[^”\n]{0,400}”|"[^"\n]{0,400}"/g, function (m) { return ' '.repeat(m.length); });
    if (has('`')) t = t.replace(/`[^`\n]{0,400}`/g, function (m, off) {
      if (!/\/(?:compact|clear|new)\b/i.test(m)) return ' '.repeat(m.length);
      var before = t.slice(Math.max(0, off - 40), off);
      var instruction = /(?:^|\n)[ \t]*(?:[-*+]|\d+[.)])?[ \t]*$/.test(before) || /\b(?:run|type|use|do|then|now|recommend(?:ed)?|suggest(?:ed)?)\s*:?\s*$/i.test(before);
      return instruction ? m : ' '.repeat(m.length);
    });
    if (has("'")) t = t.replace(/(^|[\s([{])'([^'\n]{0,400})'(?=[\s.,;:!?)\]}]|$)/g, function (m, pre, inner) {
      return /\/(?:compact|clear|new)\b/i.test(inner) ? m : pre + ' '.repeat(inner.length + 2);
    });
    return t;
  },
  isMarkerLine: function (t, index) {
    var start = t.lastIndexOf('\n', index - 1) + 1, end = t.indexOf('\n', index);
    if (end === -1) end = t.length;
    return cadv.MARKER_LINE_RE.test(t.slice(start, end));
  },
  isTableRow: function (t, index) {
    var start = t.lastIndexOf('\n', index - 1) + 1, end = t.indexOf('\n', index);
    if (end === -1) end = t.length;
    var line = t.slice(start, end), rel = index - start;
    return /^\s*\|/.test(line) || (line.slice(0, rel).includes('|') && line.slice(rel).includes('|'));
  },
  isAtSentenceOrLineStart: function (t, index) {
    var i = index, crossedNewline = false;
    while (i > 0 && /[\s*_`"'“”✅🟢⏳❌⚠️\-•>]/.test(t[i - 1])) {
      if (t[i - 1] === '\n') crossedNewline = true;
      i--;
    }
    if (i === 0 || crossedNewline) return true;
    if (/[.!?:]/.test(t[i - 1])) return true;
    if (t[i - 1] === ',') {
      var j = i - 1;
      while (j > 0 && /\s/.test(t[j - 1])) j--;
      var k = j;
      while (k > 0 && /[A-Za-z]/.test(t[k - 1])) k--;
      if (k < j && cadv.LEAD_INTERJECTION_RE.test(t.slice(k, j))) {
        var s = k, crossed2 = false;
        while (s > 0 && /\s/.test(t[s - 1])) {
          if (t[s - 1] === '\n') crossed2 = true;
          s--;
        }
        if (s === 0 || crossed2 || /[.!?:]/.test(t[s - 1])) return true;
      }
    }
    return false;
  },
  isQuestionSentence: function (t, index) {
    var m = /[.!?]/.exec(t.slice(index));
    return !!m && m[0] === '?';
  },
  // The assistant's own compact recommendations as [{index, phrase}] by index, negated, quoted and questioned ones excluded.
  findAdvice: function (text) {
    var t = cadv.stripQuoted(text), out = [];
    cadv.ADVICE_RES.forEach(function (re, reIndex) {
      re.lastIndex = 0;
      var m;
      while ((m = re.exec(t)) !== null) {
        var before = t.slice(Math.max(0, m.index - 60), m.index), after = t.slice(m.index + m[0].length, m.index + m[0].length + 40);
        var negated = cadv.NEGATION_BEFORE_RE.test(before) || cadv.NEGATION_AFTER_RE.test(after) || cadv.CONDITIONAL_BEFORE_RE.test(before) || cadv.META_BEFORE_RE.test(before);
        var questioned = cadv.isQuestionSentence(t, m.index), isBareSafePhrase = reIndex === 0, isCommandForm = reIndex === 3;
        var isAllCaps = isBareSafePhrase && /^SAFE\s+TO\s+(?:\/?COMPACT|\/CLEAR)$/.test(m[0].trim());
        var positioned = isAllCaps ? (cadv.isMarkerLine(t, m.index) || !cadv.isTableRow(t, m.index))
          : ((!isBareSafePhrase && !isCommandForm) || cadv.isAtSentenceOrLineStart(t, m.index));
        if (!negated && !questioned && positioned) out.push({ index: m.index, phrase: m[0].trim() });
        if (m[0].length === 0) re.lastIndex++;
      }
    });
    return out.sort(function (a, b) { return a.index - b.index; });
  },
  // The index of the last retraction line, or -1.
  lastRetraction: function (text) {
    var t = String(text || ''), last = -1, m;
    cadv.RETRACT_RE.lastIndex = 0;
    while ((m = cadv.RETRACT_RE.exec(t)) !== null) last = Math.max(last, m.index);
    cadv.LINE_RETRACT_RE.lastIndex = 0;
    while ((m = cadv.LINE_RETRACT_RE.exec(t)) !== null) last = Math.max(last, m.index);
    return last;
  },

  textOfBlocks: function (content, textTypes) {
    if (typeof content === 'string') return content;
    if (!Array.isArray(content)) return '';
    return content.filter(function (b) { return b && textTypes.indexOf(b.type) !== -1 && typeof b.text === 'string'; }).map(function (b) { return b.text; }).join('\n');
  },
  // The entry's time in ms, or null; `unsure` is set for a form only V8 reads.
  tsOf: function (e) {
    if (!e || typeof e.timestamp !== 'string') return null;
    var ms = jx.isoMs(e.timestamp);
    if (ms === undefined) { cadv.unsure = true; return null; }
    return isFinite(ms) ? ms : null;
  },
  // One normalized event, a list of them (kind 'multi') or null.
  classify: function (line) {
    if (!line) return null;
    var r = jx.parse(line);
    if (r.unsure) { cadv.unsure = true; return null; }
    if (r.invalid) return null;
    var e = r.v;
    if (!e || typeof e !== 'object') return null;
    if (e.type === 'system' && e.subtype === 'compact_boundary') return { kind: 'compact', at: cadv.tsOf(e) };
    if (e.isSidechain === true) return null;
    if (e.type === 'user' && e.message) {
      if (e.isMeta || e.isCompactSummary) return null;
      var c = e.message.content;
      if (Array.isArray(c) && c.some(function (b) { return b && b.type === 'tool_result'; })) return { kind: 'tool' };
      var txt = cadv.textOfBlocks(c, ['text']);
      if (cadv.NOTIFY_RE.test(txt)) return { kind: 'notify' };
      var typed = txt.replace(cadv.LEADING_REMINDERS_RE, '');
      if (!typed.trim() || cadv.NOT_TYPED_RE.test(typed) || cadv.COMPACT_CMD_RE.test(typed)) return null;
      return { kind: 'user' };
    }
    if (e.type === 'assistant' && e.message) {
      var ac = e.message.content, events = [];
      if (Array.isArray(ac)) {
        for (var i = 0; i < ac.length; i++) {
          var b = ac[i];
          if (!b) continue;
          if (b.type === 'text' && typeof b.text === 'string' && b.text.trim()) events.push({ kind: 'text', text: b.text });
          else if (b.type === 'tool_use') events.push({ kind: 'tool' });
        }
      } else if (typeof ac === 'string' && ac.trim()) {
        events.push({ kind: 'text', text: ac });
      }
      return events.length === 1 ? events[0] : (events.length ? { kind: 'multi', events: events } : null);
    }
    if (e.type === 'compacted') return { kind: 'compact', at: cadv.tsOf(e) };
    var p = e.payload;
    if (!p || typeof p !== 'object') return null;
    if (e.type === 'event_msg') {
      if (p.type === 'context_compacted') return { kind: 'compact', at: cadv.tsOf(e) };
      if (p.type === 'user_message' && typeof p.message === 'string' && p.message.trim() && !cadv.NOT_TYPED_RE.test(p.message)) return { kind: 'user' };
      return null;
    }
    if (e.type === 'response_item') {
      if (p.type === 'message' && p.role === 'assistant') {
        var ct = cadv.textOfBlocks(p.content, ['output_text', 'text']);
        return ct.trim() ? { kind: 'text', text: ct } : null;
      }
      if (/(?:function_call|tool_call|shell_call)/.test(String(p.type || ''))) return { kind: 'tool' };
    }
    return null;
  },
  // {turnText, finalText, turnsSinceCompact, compactAt} of the transcript lines, or null when a line cannot be read as Node reads it.
  readTurn: function (lines) {
    var turnParts = [], finalParts = [], since = null, compactAt = null;
    cadv.unsure = false;
    var apply = function (ev) {
      if (ev.kind === 'user') { turnParts = []; finalParts = []; if (since !== null) since++; }
      else if (ev.kind === 'notify') { finalParts = []; if (since !== null) since++; }
      else if (ev.kind === 'compact') { since = 0; compactAt = ev.at; }
      else if (ev.kind === 'tool') finalParts = [];
      else if (ev.kind === 'text') { turnParts.push(ev.text); finalParts.push(ev.text); }
    };
    for (var i = 0; i < (lines || []).length; i++) {
      var ev = cadv.classify(lines[i]);
      if (cadv.unsure) return null;
      if (!ev) continue;
      if (ev.kind === 'multi') ev.events.forEach(apply); else apply(ev);
    }
    return { turnText: turnParts.join('\n'), finalText: finalParts.join('\n'), turnsSinceCompact: since, compactAt: compactAt };
  },
};

// ==== 77-apply-patch ====
// The Codex `apply_patch` parser shared by the guards that read a patch (api-guard, ship-it-guard, edit-guard): a translation of
// hooks/lib/codex-apply-patch.js, itself a port of Codex's own lenient parser (codex-rs/apply-patch parser.rs +
// streaming_parser.rs), so it accepts and rejects the same text Codex does. The markers are the patch grammar (a format, not a
// setting). `applyPatch.parse(text)` never throws: {ok: true, files: [{op, path, moveTo, addedLines}]} or {ok: false, error}.
// `applyPatch.targetPaths(files, base)` resolves every touched path (source and Move-to destination) onto `base`, an absolute
// directory, the way Codex joins them onto the turn cwd (an absolute path wins).
'use strict';
var applyPatch = (function () {
  var BEGIN = '*** Begin Patch', END = '*** End Patch', ADD = '*** Add File: ', DELETE = '*** Delete File: ';
  var UPDATE = '*** Update File: ', MOVE = '*** Move to: ', EOF_MARK = '*** End of File', CTX = '@@ ', CTX_EMPTY = '@@';
  var ENV_ID = '*** Environment ID:';

  function fail(error) { return { ok: false, error: error }; }

  // Rust str::lines(): split on \n, drop one trailing \r per line.
  function rustLines(s) {
    if (!s.length) return [];
    return s.split('\n').map(function (l) { return l.endsWith('\r') ? l.slice(0, -1) : l; });
  }

  function boundariesOk(lines) {
    if (!lines.length) return false;
    return lines[0].trim() === BEGIN && lines[lines.length - 1].trim() === END;
  }

  function parse(text) {
    if (typeof text !== 'string') return fail('patch text is not a string');
    var lines = rustLines(text.trim());
    if (!boundariesOk(lines)) {
      var first = lines[0], last = lines[lines.length - 1];
      if (lines.length >= 4 && (first === '<<EOF' || first === "<<'EOF'" || first === '<<"EOF"') && last.endsWith('EOF')) {
        lines = lines.slice(1, -1);
        if (!boundariesOk(lines)) return fail('patch must start with *** Begin Patch and end with *** End Patch');
      } else {
        return fail('patch must start with *** Begin Patch and end with *** End Patch');
      }
    }
    var files = [], mode = 'notStarted', envSeen = false, cur = null;

    function updateNotEmpty(line) {
      if (mode !== 'update' || !cur) return null;
      if (!cur.chunks.length) return "update hunk for '" + cur.file.path + "' is empty";
      var lastc = cur.chunks[cur.chunks.length - 1];
      if (lastc.old === 0 && lastc.nw === 0) {
        return line === END ? 'update hunk does not contain any lines' : 'unexpected line in update hunk: ' + line;
      }
      return null;
    }

    // true (handled), false (not a header), or a string error.
    function headers(trimmed) {
      if (mode === 'started' && trimmed.startsWith(ENV_ID)) {
        if (envSeen) return 'environment id specified more than once';
        if (!trimmed.slice(ENV_ID.length).trim()) return 'environment id cannot be empty';
        envSeen = true;
        return true;
      }
      var err;
      if (trimmed === END) {
        if ((err = updateNotEmpty(trimmed))) return err;
        mode = 'ended';
        return true;
      }
      var marks = [[ADD, 'add'], [DELETE, 'delete'], [UPDATE, 'update']];
      for (var k = 0; k < marks.length; k++) {
        var marker = marks[k][0], op = marks[k][1];
        if (trimmed.startsWith(marker)) {
          if ((err = updateNotEmpty(trimmed))) return err;
          var file = { op: op, path: trimmed.slice(marker.length), moveTo: null, addedLines: [] };
          files.push(file);
          mode = op;
          cur = op === 'update' ? { file: file, chunks: [] } : null;
          return true;
        }
      }
      return false;
    }

    function processLine(line) {
      var trimmed = line.trim(), h;
      switch (mode) {
        case 'notStarted':
          if (trimmed === BEGIN) { mode = 'started'; return null; }
          return 'first line must be *** Begin Patch';
        case 'started':
        case 'delete':
          h = headers(trimmed);
          if (h === true) return null;
          return typeof h === 'string' ? h : 'invalid hunk header: ' + trimmed;
        case 'add':
          h = headers(trimmed);
          if (h === true) return null;
          if (typeof h === 'string') return h;
          if (line.startsWith('+')) { files[files.length - 1].addedLines.push(line.slice(1)); return null; }
          return 'invalid hunk header: ' + trimmed;
        case 'update': {
          var u = line.replace(/\s+$/, '');
          h = headers(u);
          if (h === true) return null;
          if (typeof h === 'string') return h;
          var chunks = cur.chunks, lastc = chunks[chunks.length - 1];
          var emptyLast = !!lastc && lastc.old === 0 && lastc.nw === 0;
          if (lastc && lastc.eof) {
            if (!u.length) return null;
            if (u !== CTX_EMPTY && !u.startsWith(CTX)) return 'expected @@ after End of File';
          }
          if (!chunks.length && cur.file.moveTo === null && u.startsWith(MOVE)) {
            cur.file.moveTo = u.slice(MOVE.length);
            return null;
          }
          if ((u === CTX_EMPTY || u.startsWith(CTX)) && emptyLast) return 'unexpected line in update hunk: ' + line;
          if (u === CTX_EMPTY || u.startsWith(CTX)) { chunks.push({ old: 0, nw: 0, eof: false }); return null; }
          if (u === EOF_MARK) {
            if (emptyLast) return 'update hunk does not contain any lines';
            if (lastc) lastc.eof = true;
            return null;
          }
          var ensure = function () { if (!chunks.length) chunks.push({ old: 0, nw: 0, eof: false }); return chunks[chunks.length - 1]; };
          var c;
          if (!line.length || line.startsWith(' ')) { c = ensure(); c.old++; c.nw++; return null; }
          if (line.startsWith('+')) { c = ensure(); c.nw++; cur.file.addedLines.push(line.slice(1)); return null; }
          if (line.startsWith('-')) { c = ensure(); c.old++; return null; }
          return 'unexpected line in update hunk: ' + line;
        }
        case 'ended':
          return trimmed.length ? 'content after *** End Patch' : null;
        default:
          return 'parser state error';
      }
    }

    for (var i = 0; i < lines.length; i++) {
      var line = lines[i], err;
      if (i === lines.length - 1 && line.length) {
        if (line.trim() === END) {
          err = updateNotEmpty(line.trim());
          if (!err) mode = 'ended';
        } else {
          err = processLine(line);
        }
      } else {
        err = processLine(line);
      }
      if (err) return fail(err);
    }
    if (mode !== 'ended') return fail('last line must be *** End Patch');
    return { ok: true, files: files };
  }

  function targetPaths(files, base) {
    var out = [], res = function (q) { return ah.path.resolveAbs(ah.path.isAbsolute(q) ? q : base + '/' + q); };
    (files || []).forEach(function (f) {
      out.push(res(f.path));
      if (f.moveTo !== null && f.moveTo !== undefined) out.push(res(f.moveTo));
    });
    return out;
  }

  return { parse: parse, targetPaths: targetPaths };
})();

// ==== 78-hook-proc ====
// What a Node hook read from its own process and the daemon cannot see (v1.0 lane L07): the working directory (`process.cwd()`)
// and the home directory (`os.homedir()`). The engine answers them from the request instead of deferring: the payload's cwd when
// it is absolute, else the first absolute directory among the configured stand-ins (hook_proc.cwd_envs; a relative payload cwd
// resolves against it), and HOME as Node's `os.homedir()` reads it (the variable when set and non-empty, the passwd entry
// otherwise; a relative value resolved against the working directory, as every Node path call on it would be). Also the text a
// host call can take from a string Node would have kept as it is (`usv`).
'use strict';
var hookProc = {
  // The directory the hook process would have run in, before the payload's own cwd is considered.
  base: function () {
    var names = ah.cfg('hook_proc.cwd_envs');
    for (var i = 0; i < names.length; i++) {
      var v = ah.env.get(names[i]);
      if (v !== null && ah.path.isAbsolute(v)) return ah.path.resolveAbs(v);
    }
    return ah.cfg('hook_proc.cwd_last');
  },
  // `payload.cwd || process.cwd()`, made absolute.
  cwd: function (p) {
    var c = p !== null && typeof p === 'object' ? p.cwd : undefined;
    if (typeof c === 'string' && c !== '') return ah.path.isAbsolute(c) ? c : ah.path.resolveAbs(hookProc.base() + '/' + c);
    return hookProc.base();
  },
  // `path.resolve(cwd, q)` for the hook process of payload `p`.
  resolve: function (p, q) { return ah.path.isAbsolute(q) ? ah.path.resolveAbs(q) : ah.path.resolveAbs(hookProc.cwd(p) + '/' + q); },
  // The path a file read opens: an absolute `q` as it is (the kernel, not a lexical normalisation, decides `dir/..` and a trailing
  // slash), a relative one joined to the hook process's directory.
  open: function (p, q) { return ah.path.isAbsolute(q) ? q : hookProc.cwd(p) + '/' + q; },
  // `os.homedir()`, absolute (null only when neither the variable nor the passwd entry gives one).
  home: function (p) {
    var h = ah.env.get(ah.cfg('env.home'));
    if (h === null || h === '') h = ah.env.passwdHome();
    if (h === null || h === '') return null;
    return ah.path.isAbsolute(h) ? h : hookProc.resolve(p, h);
  },
  // The payload's cwd when it is an absolute path (the directory the host runs the hook in), else null.
  absCwd: function (p) { var c = p !== null && typeof p === 'object' ? p.cwd : undefined; return typeof c === 'string' && ah.path.isAbsolute(c) ? c : null; },
  // The path a Node hook would open, where that is known exactly: an absolute `q` as it is, a relative one joined to an absolute payload
  // cwd; null when only the hook process's own directory (not in the payload) could resolve it.
  openKnown: function (p, q) { if (ah.path.isAbsolute(q)) return q; var c = hookProc.absCwd(p); return c === null ? null : c + '/' + q; },
  // Node's `os.homedir()` for the hook process: HOME when set (even empty or relative: libuv takes it as it is), else the passwd
  // entry. {home, passwd} (absolute; `passwd` true when it came from the passwd entry, so the call must adopt it with ah.useHome),
  // {relative: true} (HOME set but relative or empty: Node resolves every path on it against its own directory, which the engine
  // cannot see) or {none: true} (neither gives a home).
  nodeHome: function () {
    var h = ah.env.get(ah.cfg('env.home')), passwd = h === null;
    if (passwd) h = ah.env.passwdHome();
    if (h === null) return { none: true };
    if (!ah.path.isAbsolute(h)) return { relative: true };
    return { home: h, passwd: passwd };
  },
  // companion/lib/test-home-guard.js `resolveHome`: true when a test marker (spawn_ctx.test_markers) is set without the opt-out and
  // `h` is the real (passwd) home, which the Node hooks refuse to use under a test.
  testGuarded: function (h) {
    var set = function (k) { var v = ah.env.get(k); return v !== null && v !== ''; };
    if (set(ah.cfg('spawn_ctx.real_home_optout_env')) || !ah.cfg('spawn_ctx.test_markers').some(set)) return false;
    var real = ah.env.passwdHome();
    return real !== null && real !== '' && ah.path.resolveAbs(h) === ah.path.resolveAbs(real);
  },
  // The home a Node hook would use, made the call's home: null when the call may go on, else why the engine cannot use it as Node
  // does (relative_home, no_home, test_guard: the passwd home is the real one under a test marker, never touched); the caller defers.
  adoptHome: function () {
    var nh = hookProc.nodeHome();
    if (nh.relative) return 'relative_home';
    if (nh.none) return 'no_home';
    if (nh.passwd) {
      if (hookProc.testGuarded(nh.home)) return 'test_guard';
      ah.useHome(nh.home);
    }
    return null;
  },
  // `t` with every lone surrogate (which a Node string may hold and a host call cannot take) replaced by U+FFFD: the same length in
  // UTF-16 units, so offsets the host returns index the original text.
  usv: function (t) { return t.toWellFormed(); }, // the interpreter's own native pass (a script regex over a 200 KB output cost ~8 ms)
};

// ==== 79-advisory ====
// The advisory layer shared by the task and reply scripts (GitHub #225): fixed text once per session (again after a number of calls),
// state tables once per content change, a per-session soft and hard cap per kind, and the per-kind counters (flagged, asked,
// confirmed, injected, suppressed, jev_error, over_soft_cap) the engine reports under `advisory`. Blocks never pass through here.
// All limits and names: advisory.toml. State: one small file per session; any read problem starts a fresh state (fail-open).
'use strict';
var adv = {
  // Count one event of advisory kind `kind`; `name` is a key of advisory.metric_*.
  metric: function (kind, name) { try { ahHost.advisory(kind, ah.cfg('advisory.metric_names')[name]); } catch (e) { /* a lost count never changes a decision */ } },
  fileName: function (session) {
    var safe = String(session === undefined || session === null || session === '' ? 'nosession' : session).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('advisory.session_safe_max'));
    return ah.cfg('advisory.state_prefix') + '-' + safe + ah.cfg('advisory.state_ext');
  },
  rel: function (session) { return ah.cfg('paths.base_dir') + '/' + adv.fileName(session); },
  by: function (table, kind, dflt) {
    var t = ah.cfg(table);
    return t !== null && typeof t === 'object' && typeof t[kind] === 'number' && isFinite(t[kind]) && t[kind] > 0 ? t[kind] : ah.cfgNum(dflt);
  },
  // The session's state: {kinds: {kind: {n, seen, hash, t, fb}}}. Anything unreadable or of another shape is a fresh state.
  load: function (session) {
    var raw = null;
    try { raw = ah.state.readText(adv.rel(session)); } catch (e) { raw = null; }
    if (raw !== null) {
      var r = jx.parse(raw);
      if (!r.unsure && !r.invalid && jx.isObj(r.v) && jx.isObj(r.v.kinds)) return r.v;
      ah.unable('advisory:state_shape');
    }
    return { kinds: {} };
  },
  entry: function (st, kind) {
    var e = st.kinds[kind];
    if (!jx.isObj(e)) e = st.kinds[kind] = {};
    ['n', 'seen', 't', 'fb'].forEach(function (k) { if (typeof e[k] !== 'number' || !isFinite(e[k]) || e[k] < 0) e[k] = 0; });
    if (typeof e.hash !== 'string') e.hash = '';
    return e;
  },
  // The decision for one candidate, with nothing written: `content` null is a fixed text, a string is a state table.
  // {emit, why, overSoft, st, e, hash}
  // `shared` (optional): a state from `adv.load`, so several kinds decided together write one consistent file.
  decide: function (kind, session, content, shared) {
    var st = shared || adv.load(session), e = adv.entry(st, kind), hash = content === null ? '' : ah.sha1(content).slice(0, ah.cfgNum('advisory.hash_len'));
    var out = { emit: true, why: '', overSoft: false, st: st, e: e, hash: hash, kind: kind, session: session };
    if (e.n >= adv.by('advisory.cap_hard_by_kind', kind, 'advisory.cap_hard_default')) { out.emit = false; out.why = 'cap'; return out; }
    if (content !== null) {
      if (e.n > 0 && e.hash === hash) { out.emit = false; out.why = 'unchanged'; return out; }
    } else if (e.n > 0 && e.seen + 1 < adv.by('advisory.repeat_turns_by_kind', kind, 'advisory.repeat_turns_default')) {
      out.emit = false; out.why = 'repeat'; return out;
    }
    out.overSoft = e.n + 1 > adv.by('advisory.cap_soft_by_kind', kind, 'advisory.cap_soft_default');
    return out;
  },
  save: function (d) {
    var kinds = d.st.kinds, names = Object.keys(kinds), max = ah.cfgNum('advisory.max_kinds');
    if (names.length > max) {
      names.sort(function (a, b) { return (kinds[a].t || 0) - (kinds[b].t || 0); });
      names.slice(0, names.length - max).forEach(function (k) { delete kinds[k]; });
    }
    try {
      if (ah.state.writeAtomic(adv.rel(d.session), JSON.stringify(d.st))) ah.state.prune(ah.cfg('advisory.state_prefix'), adv.fileName(d.session));
    } catch (e) { /* the state is best effort: a lost write only means a repeat */ }
  },
  // Record a decision from `decide`: counts it, updates and writes the state. Returns d.emit.
  commit: function (d) {
    adv.metric(d.kind, 'flagged');
    var e = d.e;
    e.t = ah.clock.now();
    if (d.emit) {
      e.n++; e.seen = 0; if (d.hash !== '') e.hash = d.hash;
      adv.metric(d.kind, 'injected');
      if (d.overSoft) adv.metric(d.kind, 'over_soft');
    } else {
      e.seen++;
      adv.metric(d.kind, 'suppressed');
    }
    adv.save(d);
    return d.emit;
  },
  // decide + commit: should this fixed text / state table reach the model now?
  gate: function (kind, session, content) { return adv.commit(adv.decide(kind, session, content === undefined ? null : content)); },
  // decide only (no count, no write): would `gate` let it through?
  peek: function (kind, session, content) { return adv.decide(kind, session, content === undefined ? null : content).emit; },
  // The rate-limited rule fallback of a judgment advisory whose Jev question failed: true at most advisory.fallback_per_session times a session.
  fallback: function (kind, session) {
    var st = adv.load(session), e = adv.entry(st, kind);
    adv.metric(kind, 'jev_error');
    if (e.fb >= ah.cfgNum('advisory.fallback_per_session')) { adv.metric(kind, 'suppressed'); return false; }
    e.fb++; e.t = ah.clock.now();
    adv.save({ st: st, session: session });
    return true;
  },
};

// ==== 80-inference ====
// The unsupported-inference scan of the speculation guard (guards.inferenceCheck, default off; mirrors hooks/lib/inference-check.js):
// a causal sentence in the reply whose stated cause no tool evidence in the transcript tail mentions. Every pattern and word list is in
// inference.toml. Total: bad input answers null / [].
'use strict';
var inf = {
  re: function (key, flags) { return jx.re(key, flags); },
  stop: function () {
    var g = ah.cfgGen();
    if (inf.stopGen !== g) { inf.stopGen = g; inf.stopSet = new Set(ah.cfg('inference.stop_words').split(/\s+/)); }
    return inf.stopSet;
  },
  connectives: function () {
    var out = [];
    ah.cfg('inference.connectives_after').forEach(function (s) { out.push({ src: s, before: false }); });
    ah.cfg('inference.connectives_before').forEach(function (s) { out.push({ src: s, before: true }); });
    return out;
  },
  // Cheap pre-filter: does the reply hold any causal wording?
  anyConnective: function (t) {
    var all = ah.cfg('inference.connectives_after').concat(ah.cfg('inference.connectives_before'));
    for (var i = 0; i < all.length; i++) if (new RegExp(all[i], 'i').test(t)) return true;
    return false;
  },
  stem: function (w) { return w.replace(new RegExp(ah.cfg('inference.stem_re'), 'i'), '').slice(0, ah.cfgNum('inference.stem_len')); },
  // { idents: [lowercased], words: [stems] }
  tokens: function (clause) {
    var idents = new Set(), words = new Set(), stop = inf.stop();
    var raw = String(clause).match(new RegExp(ah.cfg('inference.token_re'), 'g')) || [];
    var trim = new RegExp(ah.cfg('inference.token_trim_re'), 'g'), ident = new RegExp(ah.cfg('inference.ident_re'));
    for (var i = 0; i < raw.length; i++) {
      var t = raw[i].replace(trim, '');
      if (!t) continue;
      var lower = t.toLowerCase();
      if (stop.has(lower)) continue;
      if (ident.test(t) && (/[a-z]/i.test(t) ? t.length >= ah.cfgNum('inference.ident_min_len_letters') : t.length >= ah.cfgNum('inference.ident_min_len_other'))) { idents.add(lower); continue; }
      if (lower.length < ah.cfgNum('inference.word_min_len') || !/^[a-z]+$/.test(lower)) continue;
      words.add(inf.stem(lower));
    }
    return { idents: Array.from(idents), words: Array.from(words) };
  },
  // [{text, start}] with offsets into `text`: split on newlines and on sentence punctuation followed by white space and a capital.
  sentences: function (text) {
    var out = [], src = String(text), lineRe = /[^\n]+/g, lm, sep = ah.cfg('inference.sentence_sep_re');
    while ((lm = lineRe.exec(src)) !== null) {
      var line = lm[0], cuts = [0], sepRe = new RegExp(sep, 'g'), sm;
      while ((sm = sepRe.exec(line)) !== null) { cuts.push(sm.index + sm[0].length); if (sm[0].length === 0) sepRe.lastIndex++; }
      cuts.push(line.length + 1);
      for (var i = 0; i + 1 < cuts.length; i++) {
        var seg = line.slice(cuts[i], Math.min(cuts[i + 1], line.length));
        var lead = seg.length - seg.replace(/^\s+/, '').length, body = seg.trim();
        if (body) out.push({ text: body, start: lm.index + cuts[i] + lead });
      }
    }
    return out;
  },
  // [{sentence, cause}] of the masked reply (quoted spans blanked, offsets unchanged); the sentence and cause are read from `raw` when given.
  claims: function (masked, raw) {
    if (typeof masked !== 'string' || !inf.anyConnective(masked)) return [];
    var src = typeof raw === 'string' && raw.length === masked.length ? raw : masked, claims = [], cons = inf.connectives();
    var hyp = new RegExp(ah.cfg('inference.hypothetical_re'), 'i'), first = new RegExp(ah.cfg('inference.first_person_re')), question = new RegExp(ah.cfg('inference.question_re'));
    var plan = new RegExp(ah.cfg('inference.plan_prefix_re'), 'i'), clauseEnd = new RegExp(ah.cfg('inference.cause_clause_split_re'));
    var ss = inf.sentences(masked);
    for (var i = 0; i < ss.length; i++) {
      var s = ss[i].text, start = ss[i].start;
      if (question.test(s) || plan.test(s)) continue;
      var best = null;
      for (var c = 0; c < cons.length; c++) {
        var m = new RegExp(cons[c].src, 'i').exec(s);
        if (m && (best === null || m.index < best.m.index)) best = { c: cons[c], m: m };
      }
      if (!best) continue;
      var head = s.slice(0, best.m.index), tail = s.slice(best.m.index + best.m[0].length);
      if (hyp.test(head) || hyp.test(tail.split(clauseEnd)[0])) continue;
      if (first.test(head)) continue;
      var rs = src.slice(start, start + s.length);
      claims.push({ sentence: rs, cause: best.c.before ? rs.slice(0, best.m.index) : rs.slice(best.m.index + best.m[0].length) });
    }
    return claims;
  },
  textOf: function (v) {
    if (v === null || v === undefined) return '';
    if (typeof v === 'string') return v;
    if (Array.isArray(v)) return v.map(function (b) { return (b && typeof b === 'object') ? inf.textOf(b.text !== null && b.text !== undefined ? b.text : b.content) : inf.textOf(b); }).join('\n');
    if (typeof v === 'object') {
      if (typeof v.text === 'string') return v.text;
      if (v.content !== null && v.content !== undefined) return inf.textOf(v.content);
      if (typeof v.output === 'string') return v.output;
      try { return JSON.stringify(v); } catch (e) { return ''; }
    }
    return String(v);
  },
  fenced: function (s) {
    var out = [], re = new RegExp(ah.cfg('inference.fence_re'), 'g'), m;
    s = String(s);
    while ((m = re.exec(s)) !== null) { out.push(m[2]); if (m[0].length === 0) re.lastIndex++; }
    return out;
  },
  // Lowercased evidence chunks, oldest first, from transcript lines (Claude and Codex shapes).
  evidence: function (lines) {
    var chunks = [], max = ah.cfgNum('inference.max_chunk'), observe = new RegExp(ah.cfg('inference.observe_tools_re'), 'i'), notice = new RegExp(ah.cfg('inference.task_notification_re'));
    function push(s) { var t = String(s || ''); if (t.trim()) chunks.push(t.slice(0, max).toLowerCase()); }
    for (var i = 0; i < (lines || []).length; i++) {
      var trimmed = typeof lines[i] === 'string' ? lines[i].trim() : '';
      if (!trimmed || trimmed.charAt(0) !== '{') continue;
      var pr = jx.parse(trimmed);
      if (pr.unsure) { ah.unable('inference:line_unsure'); continue; }
      var e = pr.v;
      if (pr.invalid || !e || typeof e !== 'object') continue;
      if (e.type === 'response_item' && e.payload && typeof e.payload === 'object') {
        var p = e.payload;
        if (p.type === 'function_call' || p.type === 'custom_tool_call' || p.type === 'local_shell_call') {
          if (observe.test(String(p.name || 'shell'))) push(inf.textOf(p.arguments != null ? p.arguments : (p.input != null ? p.input : p.action)));
        } else if (/_output$/.test(String(p.type || ''))) push(inf.textOf(p.output));
        continue;
      }
      if (e.type === 'event_msg' && e.payload && e.payload.type === 'user_message') { inf.fenced(e.payload.message).forEach(push); continue; }
      var msg = e.message && typeof e.message === 'object' ? e.message : e, role = e.role || msg.role || e.type, content = msg.content;
      if (role === 'assistant') {
        if (Array.isArray(content)) content.forEach(function (b) { if (b && b.type === 'tool_use' && observe.test(String(b.name || ''))) push(inf.textOf(b.input)); });
      } else if (role === 'user') {
        if (Array.isArray(content)) {
          content.forEach(function (b) {
            if (!b || typeof b !== 'object') return;
            if (b.type === 'tool_result') push(inf.textOf(b.content));
            else if (b.type === 'text') { if (notice.test(b.text || '')) push(b.text); else inf.fenced(b.text).forEach(push); }
          });
        } else if (typeof content === 'string') { if (notice.test(content)) push(content); else inf.fenced(content).forEach(push); }
      }
    }
    return chunks;
  },
  supported: function (cause, chunks) {
    var t = inf.tokens(cause);
    if (t.idents.length === 0 && t.words.length === 0) return true; // nothing assessable: do not flag
    var need = Math.min(ah.cfgNum('inference.words_needed'), t.words.length);
    for (var i = 0; i < chunks.length; i++) {
      var ch = chunks[i];
      if (t.idents.some(function (x) { return ch.indexOf(x) >= 0; })) return true;
      var hits = 0;
      t.words.forEach(function (w) { if (ch.indexOf(w) >= 0) hits++; });
      if (need > 0 && hits >= need) return true;
    }
    return false;
  },
  // { sentence, cause } of the first causal claim the evidence does not support, or null.
  unsupported: function (masked, lines, raw) {
    try {
      if (typeof masked !== 'string' || new RegExp(ah.cfg('inference.unverified_re'), 'i').test(masked)) return null;
      var claims = inf.claims(masked, raw);
      if (claims.length === 0) return null;
      var chunks = inf.evidence(lines);
      for (var i = 0; i < claims.length; i++) if (!inf.supported(claims[i].cause, chunks)) return claims[i];
      return null;
    } catch (e) { return null; }
  },
  // The reply's own sentence quoted back into the block reason.
  oneLine: function (s, max) {
    var o = String(s).replace(new RegExp(ah.cfg('inference.oneline_control_re'), 'g'), ' ').replace(new RegExp(ah.cfg('inference.oneline_bidi_re'), 'g'), '').replace(/\s+/g, ' ').trim();
    if (o.length > max) o = jx.sliceUnits(o, max).replace(/\s+$/, '') + ah.cfg('inference.ellipsis');
    return o;
  },
};

// ==== 81-standdown ====
// Shared by delegate-only guards and the up-front switch notice: read-only spawn capability and guard predicates,
// and the once-per-state stand-down note. Keys and texts: session_switches.toml
// (standdown.*), spawn_guards.toml (spawn_usage.*), ctxbudget.toml (usage cache).
'use strict';

function swgUsageBuckets(home) {
  var snap = usage.fresh(home, ah.cfg('ctxbudget.usage_reader_spawn')); // GH #981: the configured source; stale = no reading
  if (snap === null) return null;
  var parsed = snap.parsed;
  var d = parsed.data, ts = typeof parsed.timestamp === 'number' ? parsed.timestamp : 0, now = ah.clock.now();
  var pcts = ah.cfg('spawn_usage.bucket_pct'), resets = ah.cfg('spawn_usage.bucket_resets'), names = ah.cfg('spawn_usage.bucket_names'), out = [];
  for (var i = 0; i < pcts.length; i++) {
    var at = typeof d[resets[i]] === 'string' ? d[resets[i]] : null, pct = typeof d[pcts[i]] === 'number' ? d[pcts[i]] : null;
    // The older ceiling must not reinstate another account's weekly stop. Keep its five-hour source unchanged.
    if (pcts[i] === ah.cfg('spawn_usage.weekly_stop_pct_field')) {
      var weekly = usage.weekly(home, null);
      at = weekly && weekly.resetsAt;
      pct = weekly && weekly.pct;
    }
    if (pct === null) { usage.unjudged(ah.cfg('ctxbudget.usage_reader_spawn'), ah.cfg('usage_state.unknown'), ah.cfg('usage_state.reason_missing_bucket')); out.push({ name: names[i], pct: null, resetsAt: at, unknown: true }); continue; } // a missing bucket is unknown, never 0%
    if (at) { var rt = new Date(at).getTime(); if (isFinite(rt) && rt <= now) pct = 0; } // a window that already reset counts as empty
    else if (ts > 0 && (now - ts) > ah.cfgNum('ctxbudget.usage_max_stale_ms')) pct = 0; // a stale reading with no reset time
    out.push({ name: names[i], pct: pct, resetsAt: at });
  }
  return out;
}

// The fullest bucket {name, pct, resetsAt}, or null when there is no reading.
function swgFullest(buckets) {
  var known = (buckets || []).filter(function (b) { return typeof b.pct === 'number'; }); // an unknown bucket is never compared
  if (!known.length) return null;
  return known.reduce(function (a, b) { return b.pct > a.pct ? b : a; });
}

function swgResetText(b) {
  var t = b.resetsAt ? new Date(b.resetsAt).getTime() : NaN;
  return isFinite(t) ? text.render(ah.cfg('spawn_usage.msg_resets_at'), { at: new Date(t).toISOString().slice(0, 16) + 'Z' }) : ah.cfg('spawn_usage.msg_resets_unknown');
}

// The weekly stop: {name, pct, resetsAt} when the weekly figure (the profile-aware reading from usage.weekly) is at or above
// spawn_usage.weekly_stop_pct, else null (under it, or unknown: an unknown figure never blocks; the once-per-state notice says so).
function swgWeeklyStop(home) {
  var cap = ah.settings.num('spawn_usage.weekly_stop_pct');
  if (!(cap > 0)) return null;
  var w = usage.weekly(home, ah.cfg('spawn_usage.weekly_stop_reader'));
  if (w === null || w.pct < cap) return null;
  return { name: ah.cfg('spawn_usage.weekly_stop_name'), pct: w.pct, resetsAt: w.resetsAt };
}

// The ceiling at this usage: the base, less the reduce of the highest step whose percent the fullest bucket has reached, never under the floor.
function swgCeiling(full) {
  var ceil = ah.cfgNum('spawn_ceiling.base'), at = ah.cfg('spawn_ceiling.step_pct'), cut = ah.cfg('spawn_ceiling.step_reduce');
  if (full) for (var i = 0; i < at.length; i++) if (full.pct >= at[i]) ceil = ah.cfgNum('spawn_ceiling.base') - cut[i];
  return Math.max(ah.cfgNum('spawn_ceiling.floor'), ceil);
}

// The transcript's agent scan and the tracker's rows, each read ONCE per check call and shared by every swarm-guard count (the owner's
// cap and the ceiling both count, and a long transcript made each host call the bulk of the script's time: GH #537). Keyed on the call's
// request and payload objects, so the next call reads afresh. `agents`: null when there is no transcript path, else the host's answer.
var swgSnap = { req: null, p: null, tp: null, agents: null, tracked: null };
function swgSnapshot(p, tp) {
  if (swgSnap.req !== ah.request || swgSnap.p !== p || swgSnap.tp !== tp) swgSnap = { req: ah.request, p: p, tp: tp, agents: undefined, tracked: undefined };
  return swgSnap;
}
function swgSnapAgents(p, tp) {
  var sn = swgSnapshot(p, tp);
  if (sn.agents === undefined) sn.agents = typeof tp === 'string' && tp !== '' ? ah.transcript.agents(hookProc.open(p, tp)) : null;
  return sn.agents;
}
function swgSnapTracked(p) {
  var sn = swgSnapshot(p, p.transcript_path);
  if (sn.tracked === undefined) sn.tracked = ah.transcript.trackedAgents(p);
  return sn.tracked;
}

// The running agents of the session {n, names}, or null when they cannot be counted exactly (counted).
function swgRunning(p) {
  var tp = p.transcript_path;
  if (typeof tp !== 'string' || tp === '') return null;
  var found = swgSnapAgents(p, tp);
  if (found === null) return null;
  if (found.unsure) { ah.unable('swarm-guard:ceiling_agents_unsure'); return null; }
  // The ceiling filters transcript launches. The independent owner cap
  // still counts tracker-only children, even outside the launch window.
  if (found.rows.length === 0) return { n: 0, names: [] };
  var tracked = swgSnapTracked(p), excluded = ah.cfg('spawn_ceiling.excluded_task_types'), unknownLive = !ah.cfg('spawn_ceiling.ignore_unknown_liveness');
  var rows = found.rows.filter(function (a) {
    if (excluded.indexOf(a.taskType) >= 0) return false;
    var live = ah.transcript.trackedLiveness(a.id, tracked);
    return live === null ? unknownLive : live;
  });
  var max = ah.cfgNum('spawn_ceiling.list_max'), ctl = new RegExp(ah.cfg('spawn_ceiling.control_re'), 'g');
  var names = rows.slice(0, max).map(function (a) {
    return String(a.description || '').replace(ctl, ' ').trim().slice(0, ah.cfgNum('spawn_ceiling.desc_max')) || ah.cfg('spawn_ceiling.unnamed');
  });
  return { n: rows.length, names: names };
}


// The agent type a spawn input names ('' when none): the first non-empty swarm_guard.agent_type_fields field.
function swgAgentType(inp) {
  if (!inp || typeof inp !== 'object') return '';
  var fields = ah.cfg('swarm_guard.agent_type_fields');
  for (var i = 0; i < fields.length; i++) if (typeof inp[fields[i]] === 'string' && inp[fields[i]]) return inp[fields[i]];
  return '';
}

// Whether the owner's cap leaves this agent type out (guards.cap_excluded_agent_types: the Codex reviewers, on their own quota).
function swgCapExcluded(atype) {
  return atype !== '' && ah.cfg('guards.cap_excluded_agent_types').indexOf(atype) >= 0;
}

// The owner's cap count {n, names, toolUseIds} of the session, never null (a lower bound): the transcript's running agents (one of
// unknown liveness counts as running) united with the tracker's live agent children, whose launches may lie outside the transcript
// window (GH #494). Agent types of guards.cap_excluded_agent_types and tracker children of spawn_ceiling.cap_excluded_tracked_kinds
// (background shell jobs) are not agents of the cap; a tracker child's agent type is the tracker's (its meta, or a known Codex
// rescue). children: the counted tracker children {id, toolUseId, agentType}. toolUseIds: the launching tool call ids the transcript or a tracker child's meta shows.
function swgCapRunning(p) {
  var tp = p.transcript_path, session = typeof p.session_id === 'string' ? p.session_id : '';
  var found = swgSnapAgents(p, tp);
  if (found !== null && found.unsure) { ah.unable('swarm-guard:cap_agents_unsure'); found = null; }
  var tracked = swgSnapTracked(p), rows = [], seen = {}, uses = {}, children = [];
  if (!Array.isArray(tracked)) tracked = [];
  var kinds = ah.cfg('spawn_ceiling.cap_excluded_tracked_kinds'), excluded = ah.cfg('spawn_ceiling.excluded_task_types');
  if (found !== null && Array.isArray(found.rows)) found.rows.forEach(function (a) {
    if (typeof a.toolUseId === 'string' && a.toolUseId !== '') uses[a.toolUseId] = true;
    if (excluded.indexOf(a.taskType) >= 0) return;
    if (swgCapExcluded(swgAgentType(a.spawnInput))) { seen[a.id] = true; return; } // nor counted again through the tracker
    if (ah.transcript.trackedLiveness(a.id, tracked) === false) return;
    seen[a.id] = true;
    rows.push(a.description);
  });
  tracked.forEach(function (t) {
    if (!t || t.id === session || t.parent !== session || kinds.indexOf(t.kind) >= 0) return;
    // a child whose meta names its launch is that launch: its reservation is released and it counts once, as a child (P2-A)
    if (typeof t.toolUseId === 'string' && t.toolUseId !== '') uses[t.toolUseId] = true;
    if (seen[t.id] || seen[t.name] || swgCapExcluded(typeof t.agentType === 'string' ? t.agentType : '')) return;
    if (ah.transcript.trackedLiveness(t.id, [t]) !== true) return;
    seen[t.id] = true;
    rows.push(t.name);
    children.push({ id: t.id, toolUseId: typeof t.toolUseId === 'string' ? t.toolUseId : '', agentType: typeof t.agentType === 'string' ? t.agentType : '' });
  });
  var max = ah.cfgNum('spawn_ceiling.list_max'), ctl = new RegExp(ah.cfg('spawn_ceiling.control_re'), 'g');
  var names = rows.slice(0, max).map(function (d) {
    return String(d || '').replace(ctl, ' ').trim().slice(0, ah.cfgNum('spawn_ceiling.desc_max')) || ah.cfg('spawn_ceiling.unnamed');
  });
  return { n: rows.length, names: names, toolUseIds: uses, children: children };
}

// The tool call ids among `ids` (an object used as a set) that have a tool result in the transcript tail: an answered call, a
// foreground result or an async launch, whether or not its agent still runs. {} when the tail cannot be read.
function swgAnsweredIds(tp, ids) {
  var out = {};
  if (typeof tp !== 'string' || tp === '' || !Object.keys(ids).length) return out;
  var r = ah.transcript.tailEntries(tp, ah.cfgNum('spawn_ceiling.answered_window_bytes'), ah.cfgNum('spawn_ceiling.answered_line_max_bytes'),
    [['message', 'content', '*', 'type'], ['message', 'content', '*', 'tool_use_id']], 0);
  if (r === null || !Array.isArray(r.lines)) { ah.unable('swarm-guard:cap_answered_unreadable'); return out; }
  r.lines.forEach(function (l) {
    var v = l[1];
    if (typeof v === 'string') { try { v = JSON.parse(v); } catch (e) { return; } }
    var c = v && v.message && v.message.content;
    if (!Array.isArray(c)) return;
    c.forEach(function (it) {
      if (it && it.type === 'tool_result' && typeof it.tool_use_id === 'string' && ids[it.tool_use_id]) out[it.tool_use_id] = true;
    });
  });
  return out;
}

// The same fresh breaker marker gates every spawn and every non-report tool call. Read-only.
function bbMarker(p) {
  var id = p[ah.cfg('burn.agent_field')];
  if (typeof id !== 'string' || id === '') return null;
  if (!ah.settings.bool('burn.sw') || ah.settings.skipped(ah.cfg('burn.guard_name'))) return null;
  var home = ah.env.get(ah.cfg('env.home'));
  if (home === null) home = ah.env.get(ah.cfg('env.home_alt'));
  if (!home) return null;
  var paths = ah.cfg('agent_tracker.paths'), key = [], max = ah.cfg('agent_reminders.key_max');
  for (var i = 0; i < id.length && i < max; i++) key.push(/[A-Za-z0-9._-]/.test(id.charAt(i)) ? id.charAt(i) : '_');
  var rel = ah.cfg('paths.base_dir') + '/' + paths.dir + '/' + ah.cfg('burn.marker_dir') + '/' + key.join('') + ah.cfg('burn.marker_ext');
  var marker = ah.path.join(home, rel);
  if (ah.fs.size(marker) === null) return null;
  var raw = ah.fs.readText(marker), m;
  if (raw === null) return null;
  try { m = JSON.parse(raw); } catch (e) { return null; }
  if (m === null || typeof m !== 'object' || typeof m.ts !== 'number' || ah.clock.now() - m.ts > ah.cfgNum('burn.marker_ttl_ms')) return null;
  return { marker: m, rel: rel };
}

// A request-local decision: never infer a session-wide ban from one rejected model choice.
var sd = {
  reason: function (stop) {
    return text.render(ah.cfg('standdown.reasons')[stop.kind], stop);
  },
  // `o.sessionOnly`: only what holds for the whole session, for the switch notice: no agent scan (spawn ceiling), no per-task routing.
  can_spawn: function (p, o) {
    p = jx.isObj(p) ? p : {};
    var opts = ah.request || {}, host = opts.host || p.host || (coordinator.isCodexPayload(p) ? ah.cfg('standdown.codex_host') : ah.cfg('dispatch.default_host'));
    var hosts = ah.cfg('standdown.hosts'), policy = hosts[host], tools = null;
    var fields = ah.cfg('standdown.tool_fields');
    for (var i = 0; i < fields.length && tools === null; i++) {
      if (Array.isArray(p[fields[i]])) tools = p[fields[i]];
      else if (Array.isArray(opts[fields[i]])) tools = opts[fields[i]];
    }
    var mode = ah.settings.enum('standdown.spawn_setting');
    var available = mode === 'on' || (mode !== 'off' && (!policy || (tools === null ? policy.default_available : tools.some(function (t) {
      var name = typeof t === 'string' ? t : (t && t.name);
      return policy.tools.indexOf(name) >= 0;
    }))));
    // A verified Orca chat can dispatch a worker even without a native agent tool.
    var codex = host === ah.cfg('standdown.codex_host');
    var orca = mode !== 'off' && (!available || codex) && (!codex || cb.codexPayload(p)) && cb.orcaChat(p);
    var stop = available || orca ? null : { kind: 'host', host: host };
    if (stop === null && !ah.settings.bool('nested_spawn.setting') && !ah.settings.skipped(ah.cfg('nested_spawn.guard_name')) && coordinator.subagentByPayload(p)) stop = { kind: 'nested' };
    if (stop === null && bbMarker(p) !== null) stop = { kind: 'burn' };
    // Both leads stop delegating at their own usage cap. The fan-out count is Claude-specific.
    if (stop === null && (!codex || orca) && ah.settings.bool('swarm_guard.setting') && !ah.settings.skipped(ah.cfg('swarm_guard.guard_name'))) {
      stop = sd.spawnStop(p);
      if (!codex && stop === null && !(o && o.sessionOnly) && ah.settings.bool('spawn_ceiling.setting') && !ah.settings.skipped(ah.cfg('spawn_ceiling.guard_name'))) {
        var home = hookProc.home(p), run = swgRunning(p);
        if (home !== null && run !== null) {
          var ceiling = swgCeiling(swgFullest(swgUsageBuckets(home)));
          if (run.n >= ceiling) stop = { kind: 'ceiling', n: run.n, ceiling: ceiling };
        }
      }
    }
    if (stop === null && !(o && o.sessionOnly) && host !== ah.cfg('standdown.codex_host') && mrSpawnBan(p)) stop = { kind: 'routing' };
    return { allowed: stop === null, stop: stop };
  },
  // The usage hard stop for this call as {name, pct, resets}, or null when spawning is allowed (the guard is off or skipped, no
  // reading, or the fullest bucket is under spawn_usage.block_pct).
  spawnStop: function (p) {
    var home = hookProc.home(p);
    if (home === null) return null;
    if (!cb.codexPayload(p)) { // the weekly stop (Claude's own figure; a Codex host is never judged by it)
      var wk = swgWeeklyStop(home);
      if (wk !== null) return { kind: 'usage', name: wk.name, pct: Math.round(wk.pct), resets: swgResetText(wk) };
    }
    if (!ah.settings.bool('spawn_usage.setting') || ah.settings.skipped(ah.cfg('spawn_usage.guard_name'))) return null;
    var full = swgFullest(cb.codexPayload(p) ? codexBuckets(p) : swgUsageBuckets(home));
    if (full === null || full.pct < ah.cfgNum('spawn_usage.block_pct')) return null;
    return { kind: 'usage', name: full.name, pct: Math.round(full.pct), resets: swgResetText(full) };
  },
  // The stop when `guard` is a delegate-only guard that stands down for this call, else null.
  applies: function (p, guard) {
    if (!ah.settings.bool('standdown.setting') || ah.cfg('standdown.guards').indexOf(guard) < 0) return null;
    return sd.can_spawn(p).stop;
  },
  // The stand-down note, once per session and reset time ('' when already told or there is no session).
  note: function (p, stop) {
    var sid = p && typeof p.session_id === 'string' ? p.session_id : '';
    if (sid === '') return '';
    var what = text.render(ah.cfg('standdown.msg_what'), { reason: sd.reason(stop) });
    ah.commit();
    if (!adv.gate(ah.cfg('standdown.note_kind'), sid, what)) return '';
    return text.message('warn', ah.cfg('standdown.guard_name'), { what: what, why: ah.cfg('standdown.msg_why') });
  },
};

function mrRunsUpdate(corpus) {
  var mrT = function (key, t) { return ah.re.test(ah.cfg(key), 'i', t); };
  return mrT('model_routing.update_skill_path_re', corpus) || mrT('model_routing.update_slash_re', corpus) ||
    (mrT('model_routing.update_node_re', corpus) && corpus.toLowerCase().indexOf(ah.cfg('model_routing.update_qualifier')) >= 0);
}

// Only the update-in-session row denies every model. Strict mechanical routing still allows the cheap tier.
function mrSpawnBan(p) {
  if (ah.settings.skipped(ah.cfg('model_routing.guard_name')) || ah.settings.enum('model_routing.mode_setting') === ah.cfg('model_routing.off_mode') || !ah.settings.bool('model_routing.update_setting')) return false;
  var inp = jx.isObj(p.tool_input) ? p.tool_input : {};
  var corpus = jx.sliceUnits((typeof inp.description === 'string' ? inp.description : '') + '\n' + (typeof inp.prompt === 'string' ? inp.prompt : (typeof p.prompt === 'string' ? p.prompt : '')), ah.cfgNum('model_routing.scan_limit'));
  return mrRunsUpdate(corpus);
}

// ==== 82-limit-conserve ====
// Shared read-only conservation decision. Account writes remain pending until the owning check accepts them.
'use strict';

// A JSON file under the home directory: {v} (parsed), {bad: true} (absent or not JSON), or {big: true} (too large to read here).
function lcReadJson(path) {
  var size = ah.fs.size(path);
  if (size === null) return { bad: true };
  if (size > ah.cfgNum('script.read_max_bytes')) return { big: true };
  var raw = ah.fs.readText(path);
  if (raw === null) return { bad: true };
  try { return { v: JSON.parse(raw) }; } catch (e) { return { bad: true }; }
}

// The host config directory the session runs on: the variable ctxbudget.config_dir_env names (a relocated profile), else the home.
function lcConfigDir(home) {
  var v = ah.env.get(ah.cfg('ctxbudget.config_dir_env'));
  return typeof v === 'string' && v !== '' ? v : home;
}

// A string at a key path inside a parsed object, or null.
function lcPathStr(obj, path) {
  var cur = obj;
  for (var i = 0; i < path.length; i++) {
    if (!cur || typeof cur !== 'object') return null;
    cur = cur[path[i]];
  }
  return typeof cur === 'string' && cur !== '' ? cur : null;
}

// {big} when the host config is too large to read, {id: null} when no account can be read, else {id, dir}: id is the leading
// ctxbudget.account_hash_len hex characters of the SHA-256 of the account uuid (the install id when the account field is absent),
// dir the same prefix of the resolved config directory (the key of this account's entry in the state file). The raw ids are never
// stored or logged. A config directory variable that is relative, or whose config file is absent, is logged and reads no account.
function lcAccountIdentity(home) {
  var dir = lcConfigDir(home), n = ah.cfgNum('ctxbudget.account_hash_len'), file = dir + '/' + ah.cfg('ctxbudget.claude_json');
  if (dir !== home) {
    if (dir.charAt(0) !== '/') { ah.unable(ah.cfg('ctxbudget.account_unable_dir_relative')); return { id: null }; }
    if (ah.fs.size(file) === null) { ah.unable(ah.cfg('ctxbudget.account_unable_dir_missing')); return { id: null }; }
  }
  var cj = lcReadJson(file);
  if (cj.big) return { big: true };
  var raw = lcPathStr(cj.v, ah.cfg('ctxbudget.account_field'));
  if (raw === null) raw = lcPathStr(cj.v, ah.cfg('ctxbudget.account_fallback_field'));
  if (raw === null) return { id: null };
  return { id: ah.sha256(raw).slice(0, n), dir: ah.sha256(dir).slice(0, n) };
}

// This config directory's entry {account, usageCacheMtime} of the parsed state file `st`, or null (no state yet: a missing entry, or
// a state written before per-directory entries, whose raw install id cannot be compared with an account).
function lcAccountEntry(st, who) {
  var d = st && typeof st === 'object' ? st[ah.cfg('ctxbudget.account_state_dirs_field')] : null;
  var e = d && typeof d === 'object' ? d[who.dir] : null;
  return e && typeof e === 'object' && typeof e[ah.cfg('ctxbudget.account_state_field')] === 'string' && typeof e.usageCacheMtime === 'number' ? e : null;
}

// The state file body with this directory's entry set to hashed id `who.id` and cache mtime `m` (a number or null); the entries of
// other directories are kept.
function lcAccountBody(st, who, m) {
  var field = ah.cfg('ctxbudget.account_state_dirs_field'), dirs = {}, old = st && typeof st === 'object' ? st[field] : null;
  if (old && typeof old === 'object') for (var k in old) if (Object.prototype.hasOwnProperty.call(old, k)) dirs[k] = old[k];
  var e = {};
  e[ah.cfg('ctxbudget.account_state_field')] = who.id;
  e.usageCacheMtime = m;
  dirs[who.dir] = e;
  var o = {};
  o[field] = dirs;
  return JSON.stringify(o);
}

// The account-switch guard: true when the logged-in account changed and the usage cache has not been refreshed since. The write of
// the account state is not done here but left in `pend.w`: a case that cannot be settled must find nothing written.
function lcAccountStale(home, pend, cachePath) {
  if (!ah.settings.bool('ctxbudget.set_limit_account_check')) return false;
  var who = lcAccountIdentity(home);
  if (who.big) { ah.unable('limit-conserve-inject:claude_json_big'); return false; } // the account cannot be read: no account change is assumed
  if (who.id === null) return false;
  var accountRel = ah.cfg('ctxbudget.account_state'), acc = lcReadJson(home + '/' + accountRel);
  if (acc.big) { ah.unable('limit-conserve-inject:account_big'); return false; } // the stored account state is left as it is
  var entry = lcAccountEntry(acc.v, who), mtime = ah.fs.mtimeMs(cachePath);
  var write = function (m) { pend.w = function () { try { ah.state.writeAtomic(accountRel, lcAccountBody(acc.v, who, m)); } catch (e) { /* best effort */ } }; };
  if (!entry) { write(mtime); return false; }
  if (entry[ah.cfg('ctxbudget.account_state_field')] !== who.id) {
    if (mtime !== null && mtime <= entry.usageCacheMtime) return true;
    write(mtime);
    return false;
  }
  if (mtime !== null && mtime !== entry.usageCacheMtime) write(mtime);
  return false;
}

// The active conservation {reason, resetsAt}, or null when none.
function lcConserving(home, pend) {
  var mode = ah.settings.enum('ctxbudget.set_limit_mode');
  if (mode === 'on') return { reason: ah.cfg('ctxbudget.lc_reason_manual'), resetsAt: null };
  if (mode === 'off') return null;
  var threshold = ah.settings.num('ctxbudget.set_limit_threshold');
  // GH #981: the configured usage source; a stale snapshot is no reading (unknown), even with a reset time ahead
  var snap = usage.fresh(home, ah.cfg('ctxbudget.usage_reader_conserve'));
  if (snap === null) return null;
  var parsed = snap.parsed, now = ah.clock.now();
  var d = parsed.data, ts = typeof parsed.timestamp === 'number' ? parsed.timestamp : 0;
  var effective = function (pct, resetsAt) {
    if (resetsAt && typeof resetsAt === 'string') {
      var rt = new Date(resetsAt).getTime();
      if (isFinite(rt) && rt <= now) return 0;
    } else if (ts > 0 && (now - ts) > ah.cfgNum('ctxbudget.usage_max_stale_ms')) return 0;
    return typeof pct === 'number' ? pct : 0;
  };
  var pcts = ah.cfg('ctxbudget.lc_bucket_pct'), resets = ah.cfg('ctxbudget.lc_bucket_resets'), names = ah.cfg('ctxbudget.lc_bucket_trip');
  var trips = [], candidates = [];
  for (var i = 0; i < pcts.length; i++) {
    if (typeof d[pcts[i]] !== 'number') { usage.unjudged(ah.cfg('ctxbudget.usage_reader_conserve'), ah.cfg('usage_state.unknown'), ah.cfg('usage_state.reason_missing_bucket')); continue; } // a missing bucket is unknown, never 0%
    if (effective(d[pcts[i]], d[resets[i]]) < threshold) continue;
    trips.push(names[i]);
    if (d[resets[i]]) {
      // a number or boolean is read by Date exactly as V8 reads it; an object or array goes through its text, which V8's legacy parser decides
      if (typeof d[resets[i]] === 'object') { ah.unable('limit-conserve-inject:resets_object'); continue; } // no reset time is read from it
      candidates.push(d[resets[i]]);
    }
  }
  if (!trips.length) return null;
  if (lcAccountStale(home, pend, snap.path)) return null;
  var finite = candidates.filter(function (s) { return isFinite(new Date(s).getTime()); });
  finite.sort(function (a, b) { return new Date(a).getTime() - new Date(b).getTime(); });
  return { reason: trips.join('+'), resetsAt: finite.length ? finite[0] : null };
}


// Node's os.homedir() for this call: false when there is none or it is the real home under a test marker (Node's own guard then writes
// nothing); a relative HOME is resolved against the stand-in directory (counted).
function lcAdopt(p) {
  var why = hookProc.adoptHome();
  if (why === null) return true;
  ah.unable('limit-conserve-inject:' + why);
  if (why !== 'relative_home') return false;
  var h = hookProc.home(p);
  if (h === null) return false;
  ah.useHome(h);
  return true;
}

// Record the first notice of this type and model in a session. On a state failure, emit the notice.
function modelRouteFirstNotice(p, subagentType, model) {
  var sid = p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
  var home = ah.home();
  if (!sid || !home) return true;
  var prefix = ah.cfg('model_routing.notice_state_prefix');
  var name = prefix + '-' + sid.replace(jx.re('model_routing.session_safe_re', 'g'), '_') + '-' + ah.sha1(JSON.stringify([jx.asciiLower(subagentType), model])) +
    ah.cfg('model_routing.handover_state_suffix');
  var rel = ah.cfg('model_routing.state_dir') + '/' + name;
  if (ah.fs.kind(home + '/' + rel) !== null) return false;
  if (ah.state.writeAtomic(rel, ah.cfg('model_routing.handover_state_json'))) ah.state.prune(prefix, name);
  return true;
}

// Quote-preserving recognition of shell worker starts, shared by the routing and usage guards.
function workerStarts(cmd) {
  var route = ah.cfg('model_routing.worker_start'), policy = ah.cfg('model_routing.worker_policy');
  var lower = cmd.toLowerCase(), orcaExe = ah.env.get(route.orca_env);
  var orcaAlias = typeof orcaExe === 'string' && shellScan.basename(orcaExe).toLowerCase() === route.orca[0];
  if (lower.indexOf(route.orca[0]) < 0 && lower.indexOf(route.engine[0]) < 0) return [];
  var passive = ah.cfg('spawn_usage.weekly_stop_options').passive;
  var commands = laneWaste.commands(roles.heredocSplit(shellScan.normalize(cmd)).text, 0), starts = [];
  for (var i = 0; i < commands.length && i < ah.cfgNum('spawn_usage.weekly_stop_max_commands'); i++) {
    var words = commands[i].words.slice();
    if (!words.length) continue;
    words[0] = orcaAlias && route.orca_tokens.indexOf(words[0]) >= 0 ? route.orca[0] : shellScan.basename(words[0]).toLowerCase();
    var engine = hostGuardPhrase(words, route.engine, route.values);
    if (!engine && !hostGuardPhrase(words, route.orca, route.values)) continue;
    if (passive.some(function (flag) { return hostGuardHasFlag(words, flag, route.values); })) continue;
    var value = function (keys) { return hostGuardValue(words, keys, route.values) || ''; };
    if (!engine && value([route.terminal])) continue;
    var prev = i > 0 ? commands[i - 1].words : [];
    starts.push({ provider: engine ? route.code_provider : value([route.provider]).toLowerCase(), model: value([route.model]), effort: value([route.effort]),
      title: value([route.title]), name: value([route.name]), brief: value(route.brief), file: value(route.files),
      followUp: !engine && route.sizing_exempt.some(function (flag) { return hostGuardHasFlag(words, flag, route.values); }),
      reason: prev[0] === policy.bypass ? prev.slice(1).join(' ') : '' });
  }
  return starts;
}

// Read only a bounded prefix. Never log the auth document or the identifiers used for the comparison.
function csJsonHead(path, bytes, firstLine) {
  var raw = ah.fs.readText(path, bytes);
  if (!raw) return null;
  try { return JSON.parse(firstLine ? raw.split('\n', 1)[0] : raw); } catch (_) { return null; }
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
  var lines = tail && tail.lines || [], c = cb.c('agent_nudge.codex_turn'), r = cb.c('agent_nudge.rollout');
  var now = ah.clock.now(), id = ah.cfg('codex_scripts.rollout_limit_id');
  for (var i = lines.length - 1; i >= 0; i--) {
    var text = lines[i][1];
    if (typeof text !== 'string' || text.indexOf(r.limits) < 0) continue;
    var o;
    try { o = JSON.parse(text); } catch (e) { continue; }
    if (!o || o[c.type_key] !== r.event || !o[c.payload] || o[c.payload][c.ptype] !== r.count) continue;
    var limits = o[c.payload][r.limits];
    if (!jx.isObj(limits) || limits[r.bucket] !== id) continue;
    if (typeof o[c.ts] !== 'string') return null;
    var ts = ah.date.parse(o[c.ts]);
    if (ts.unsure || !isFinite(ts.ms) || ts.ms > now) return null;
    var windows = ah.cfg('codex_handover.recovery_windows').filter(function (k) {
      var w = limits[k], pct = w && w[r.percent];
      return jx.isObj(w) && typeof pct === 'number' && pct >= 0 && pct <= ah.cfgNum('codex_handover.recovery_limit_percent') &&
        (typeof w[r.resets] !== 'number' || isFinite(new Date(w[r.resets] * 1000).getTime()));
    }).map(function (k) { return { name: k, data: limits[k] }; });
    if (windows.length) return { ts: ts.ms, windows: windows, path: path };
  }
  return null;
}

// Codex usage from the newest rollout belonging to the account in the current auth file.
function csCodex(home) {
  var base = ah.env.get(ah.cfg('omc_coexist.omx_home_env'));
  if (typeof base !== 'string' || base.charAt(0) !== '/') base = home + '/' + ah.cfg('omc_coexist.omx_codex_dir');
  var keys = ah.cfg('codex_scripts.rollout_account');
  var auth = csJsonHead(base + '/' + keys.auth, keys.auth_bytes, false);
  var account = auth && auth[keys.tokens] && auth[keys.tokens][keys.id];
  if (typeof account !== 'string' || account === '') return null;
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
  for (var i = 0; i < max; i++) {
    var header = csJsonHead(files[i].path, keys.header_bytes, true);
    if (!header || header.type !== keys.meta || !header.payload || header.payload[keys.creator] !== account) continue;
    best = csRolloutRecord(files[i].path);
    break;
  }
  if (!best) return null;
  var now = ah.clock.now(), age = now - best.ts, old = age > ah.cfgNum('codex_scripts.codex_stale_ms');
  var windows = best.windows.map(function (entry) {
    var w = entry.data;
    var end = typeof w.resets_at === 'number' ? w.resets_at * 1000 : null;
    return { name: entry.name, usedPercent: w.used_percent, windowMinutes: typeof w.window_minutes === 'number' ? w.window_minutes : null,
      resetsAt: end === null ? null : new Date(end).toISOString(), stale: old || (end !== null && end <= now) };
  });
  // the headline is the fullest window that is still current, else the fullest one (marked stale)
  var top = windows.reduce(function (a, b) { return (a.stale && !b.stale) || (a.stale === b.stale && b.usedPercent > a.usedPercent) ? b : a; });
  return { usedPercent: top.usedPercent, windowMinutes: top.windowMinutes, resetsAt: top.resetsAt, ageMs: age, stale: top.stale, source: best.path, windows: windows };
}

// A Codex chat has its own account windows. A stale or missing sample never borrows Claude's usage.
function codexBuckets(p, skipWeekly) {
  var c = cb.c('agent_nudge.codex_turn'), r = cb.c('agent_nudge.rollout');
  var path = p.transcript_path && hookProc.open(p, p.transcript_path);
  // Share only the candidate lines. Re-evaluate freshness and resets with each caller's clock.
  var tail = path && ah.fs.readEnd(path, ah.cfgNum('codex_handover.recovery_tail_bytes'), r.limits);
  if (!tail) return null;
  var lines = tail.split('\n'), now = ah.clock.now();
  for (var i = lines.length - 1; i >= 0; i--) {
    if (lines[i].indexOf(r.limits) < 0) continue;
    var row;
    try { row = JSON.parse(lines[i]); } catch (e) { continue; }
    if (!row || row[c.type_key] !== r.event || !row[c.payload] || row[c.payload][c.ptype] !== r.count) continue;
    var limits = row[c.payload][r.limits];
    if (!limits || limits[r.bucket] !== ah.cfg('codex_handover.recovery_limit_id')) continue;
    if (typeof row[c.ts] !== 'string') return null;
    var ts = ah.date.parse(row[c.ts]);
    if (ts.unsure || !isFinite(ts.ms) || ts.ms > now || now - ts.ms > ah.cfgNum('ctxbudget.usage_max_stale_ms')) return null;
    var buckets = [];
    ah.cfg('codex_handover.recovery_windows').forEach(function (k) {
      var w = limits[k];
      if (skipWeekly && w && w.window_minutes === ah.cfgNum('codex_scripts.rollout_weekly_minutes')) return;
      if (!w || typeof w[r.percent] !== 'number' || w[r.percent] < 0 || w[r.percent] > ah.cfgNum('codex_handover.recovery_limit_percent')) return;
      var reset = null;
      if (typeof w[r.resets] === 'number') {
        var end = w[r.resets] * 1000;
        if (end <= now || !isFinite(new Date(end).getTime())) return;
        reset = new Date(end).toISOString();
      }
      buckets.push({ name: k, pct: w[r.percent], resetsAt: reset });
    });
    return buckets;
  }
  return null;
}

function lcSessionConserving(p, pend) {
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on') || !lcAdopt(p)) return null;
  if (ah.settings.skipped(ah.cfg('ctxbudget.skip_limit_conserve'))) return null;
  if (cb.codexPayload(p) && ah.settings.enum('ctxbudget.set_limit_mode') === 'auto') {
    var threshold = ah.settings.num('ctxbudget.set_limit_threshold'), trips = (codexBuckets(p) || []).filter(function (b) { return b.pct >= threshold; });
    var resets = trips.map(function (b) { return b.resetsAt; }).filter(Boolean).sort();
    return trips.length ? { reason: trips.map(function (b) { return b.name; }).join('+'), resetsAt: resets[0] || null } : null;
  }
  return lcConserving(ah.home(), pend);
}

// ==== 83-waste ====
// The waste ledger (#709): `waste.note` counts an advisory or a turn the smarter rules did not send (events and an estimate of the tokens
// of the text left out) and keeps a small per-session record of it; `waste.warning` turns that record into ONE advisory per level change:
// the tokens saved in the last waste.num_window_min minutes per category against the levels waste.level_multipliers x guards.wasteWarnTokens.
// A constant rate warns once, when it first reaches a level, and again only when the level rises; a fall is recorded silently, so a
// relapse warns again (a dip within waste.hysteresis_pct of a threshold is not a fall). A record the disk will not take means no warning. Everything is best effort: a failure reads as no warning and never changes a decision. Keys, texts and limits:
// prompt_emit.toml (waste.*), telemetry.toml (waste_events_total, waste_tokens_total, waste_warnings_total).
'use strict';

var waste = {
  rel: function (sid) {
    return ah.cfg('paths.base_dir') + '/' + ah.cfg('waste.state_dir') + '/' + String(sid).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('waste.session_key_max')) + ah.cfg('waste.state_ext');
  },
  load: function (sid) {
    var raw = ah.state.readText(waste.rel(sid)), st = { cats: {} };
    if (raw === null || raw === undefined) return st;
    try {
      var o = JSON.parse(raw);
      if (o && typeof o === 'object' && o.cats && typeof o.cats === 'object' && !Array.isArray(o.cats)) st.cats = o.cats;
    } catch (e) { /* a damaged record starts afresh */ }
    return st;
  },
  // The tokens an advisory of `bytes` bytes would have cost (waste.bytes_per_token bytes to a token, rounded up); 0 when unknown.
  tokens: function (bytes) {
    var per = ah.cfgNum('waste.bytes_per_token');
    return typeof bytes === 'number' && isFinite(bytes) && bytes > 0 && per > 0 ? Math.ceil(bytes / per) : 0;
  },
  // One event the smarter rule saved: `category` (waste.categories), `source` (the rule), `bytes` (the text not sent, 0 when unknown).
  note: function (sid, category, source, bytes) {
    var tokens = waste.tokens(bytes);
    ah.metric('waste_events_total', ['category', category, 'source', source]);
    if (tokens > 0) ah.metric('waste_tokens_total', ['category', category, 'source', source], tokens);
    if (tokens <= 0 || !sid || !ah.settings.bool('waste.sw_warn')) return;
    try {
      var st = waste.load(sid), c = st.cats[category];
      if (!c || typeof c !== 'object' || !Array.isArray(c.ev)) c = st.cats[category] = { ev: [], level: 0 };
      c.ev.push([ah.clock.now(), tokens]);
      var cap = ah.cfgNum('waste.max_events');
      if (c.ev.length > cap) c.ev = c.ev.slice(c.ev.length - cap);
      ah.state.writeAtomic(waste.rel(sid), JSON.stringify(st));
    } catch (e) { /* a lost record is a lost warning, never a decision */ }
  },
  // The advisory text for the categories whose level rose since the last call, or '' (nothing rose, the switch is off, no record).
  warning: function (sid) {
    if (!sid || !ah.settings.bool('waste.sw_warn')) return '';
    try {
      var st = waste.load(sid), now = ah.clock.now(), win = ah.settings.num('waste.num_window_min') * ah.cfgNum('waste.ms_per_minute');
      var base = ah.settings.num('waste.num_level_tokens'), mult = ah.cfg('waste.level_multipliers'), rose = [], dirty = false;
      var keep = 1 - ah.cfgNum('waste.hysteresis_pct') / 100; // a level is left only once the sum is under this share of its threshold
      Object.keys(st.cats).forEach(function (cat) {
        var c = st.cats[cat];
        if (!c || typeof c !== 'object' || !Array.isArray(c.ev)) { delete st.cats[cat]; dirty = true; return; }
        var kept = c.ev.filter(function (e) { return Array.isArray(e) && typeof e[0] === 'number' && typeof e[1] === 'number' && e[0] <= now && now - e[0] <= win; });
        if (kept.length !== c.ev.length) { c.ev = kept; dirty = true; }
        var sum = kept.reduce(function (a, e) { return a + e[1]; }, 0), level = 0;
        mult.forEach(function (m, i) { if (sum >= m * base) level = i + 1; });
        var was = typeof c.level === 'number' ? c.level : 0;
        // hysteresis: a dip that stays within the margin of the level held keeps it, so a rate flapping around a threshold warns once
        if (level < was && was <= mult.length && sum >= mult[was - 1] * base * keep) level = was;
        if (level > was) rose.push({ cat: cat, sum: sum, level: level, n: kept.length });
        if (level !== was) { c.level = level; dirty = true; }
        if (kept.length === 0 && level === 0) { delete st.cats[cat]; dirty = true; }
      });
      // the record is what stops a repeat: a write the disk refuses would warn every turn, so it says nothing (fail quiet)
      if (dirty && ah.state.writeAtomic(waste.rel(sid), JSON.stringify(st)) === false) return '';
      if (rose.length === 0) return '';
      rose.sort(function (a, b) { return b.sum - a.sum; });
      var top = rose[0];
      ah.metric('waste_warnings_total', ['category', top.cat]);
      var what = text.render(ah.cfg('waste.msg_what'), { tokens: String(top.sum), cat: top.cat, m: String(ah.settings.num('waste.num_window_min')), level: String(top.level), levels: String(mult.length) });
      return text.message('order', ah.cfg('waste.guard_name'), { what: what, instead: ah.cfg('waste.msg_instead') });
    } catch (e) { return ''; }
  },
};

// ==== 84-stop-reblock ====
// #709: bounded repeats of an unchanged coordination Stop block. Safety checks never opt in.
// Persistence is immediate: another Stop may arrive before any assistant reply is recorded.
'use strict';
var stopReblock = {
  stable: function (v) {
    if (Array.isArray(v)) return v.map(stopReblock.stable);
    if (typeof v === 'string') return stopReblock.normal(v);
    if (!v || typeof v !== 'object') return v;
    var o = {}; Object.keys(v).sort().forEach(function (k) { o[k] = stopReblock.stable(v[k]); }); return o;
  },
  normal: function (s) {
    ah.cfg('stop_reblock.normalise').forEach(function (pat) { s = s.replace(new RegExp(pat, 'gi'), ' '); });
    return s.replace(/\s+/g, ' ').trim();
  },
  finish: function (guard, p, result, state) {
    if (!ah.settings.bool('stop_reblock.setting') || !p || !p.session_id) return result;
    if (ah.cfg('stop_reblock.excluded').indexOf(guard) >= 0 || ah.cfg('stop_reblock.guards').indexOf(guard) < 0) return result;
    if (!result || !result.exact || typeof result.exact.out !== 'string') return result;
    var lines = result.exact.out.trim().split('\n'), block = null, at = -1;
    lines.forEach(function (line, i) {
      var o; try { o = JSON.parse(line); } catch (e) { return; }
      if (o && o.decision === 'block' && typeof o.reason === 'string') { block = o; at = i; }
    });
    if (block === null) return result;
    var normal = stopReblock.normal(block.reason);
    var sig = ah.sha1(JSON.stringify([normal, stopReblock.stable(state)]));
    var rel = ah.cfg('paths.base_dir') + '/' + ah.cfg('stop_reblock.path').dir + '/' + ah.sha1(String(p.session_id)) + ah.cfg('stop_reblock.path').ext;
    var lock = ah.cfg('stop_reblock.lock'), held;
    try { held = ah.state.flock(rel + lock.suffix, lock.group, lock.wait_ms); } catch (e) { return result; }
    if (typeof held !== 'number') return result;
    try { return stopReblock.held(guard, result, lines, at, sig, rel); } finally { ah.state.unlock(held); }
  },
  held: function (guard, result, lines, at, sig, rel) {
    var raw = ah.state.readText(rel), doc = {}, prior;
    try { doc = JSON.parse(raw); } catch (e) { doc = {}; }
    if (!doc || typeof doc !== 'object' || Array.isArray(doc)) doc = {};
    prior = doc[guard];
    var count = prior && prior.sig === sig && typeof prior.count === 'number' && isFinite(prior.count) && prior.count >= 0 ? prior.count : 0;
    var max = ah.settings.num('stop_reblock.max_setting');
    if (!isFinite(max) || max < 0) return result;
    max = Math.floor(max);
    var release = count > max;
    doc[guard] = { sig: sig, count: release ? count : count + 1, announced: release || false };
    // An unwritable record cannot prove that a repeat budget was spent. Preserve the guard's decision.
    try { if (!ah.state.writeAtomic(rel, JSON.stringify(doc))) return result; } catch (e) { return result; }
    if (!release) return result;
    ah.metric('waste_events_total', ['category', ah.cfg('stop_reblock.category'), 'source', guard]);
    lines.splice(at, 1);
    return { exact: { code: 0, out: lines.filter(Boolean).join('\n') + (lines.some(Boolean) ? '\n' : ''),
      err: result.exact.err + (prior && prior.announced ? '' : text.render(ah.cfg('stop_reblock.released'), { guard: guard })) } };
  },
};

// ==== 85-idle-order ====
// Escalating idle orders (GH #744), shared by idle-agent-sweep (teammates, Codex agents) and devswarm-parent-inbox (child workspaces).
// A child that stays idle past guards.idleOrderAfterMin gets one order to the coordinator; the order repeats on the escalating schedule
// idle_order.steps_min (never every turn) up to idle_order.max_orders, and stops once the child is no longer idle (given work, answered,
// archived or stopped: counted acted_on). The record is one small file per kind and scope. `plan` only reads; `apply` writes and counts.
// Keys and texts: prompt_emit.toml (idle_order.*).
'use strict';
var idleOrder = {
  enabled: function () { return ah.settings.bool('idle_order.sw_enabled'); },
  afterMs: function () { return ah.settings.num('idle_order.num_after_min') * ah.cfgNum('idle_order.ms_per_minute'); },
  stallEnabled: function () { return ah.settings.bool('idle_order.sw_stall'); },
  stallAfterMs: function () { return ah.settings.num('idle_order.num_stall_after_min') * ah.cfgNum('idle_order.ms_per_minute'); },
  safe: function (s) { return String(s).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('idle_order.key_max')); },
  rel: function (kind, scope) { return ah.cfg('idle_order.dir') + '/' + ah.cfg('idle_order.file_prefix') + '-' + idleOrder.safe(kind) + '-' + idleOrder.safe(scope) + '.json'; },
  skip: function (kind, reason) { ah.metric('idle_order', ['kind', kind, 'outcome', 'suppressed', 'reason', reason]); },
  // The record of one kind and scope: {id: {count, lastAt}}.
  read: function (rel) {
    var raw = ah.state.readText(rel), o = null;
    try { o = raw === null ? null : JSON.parse(raw); } catch (e) { o = null; }
    return o && typeof o === 'object' && o.subjects && typeof o.subjects === 'object' && !Array.isArray(o.subjects) ? o.subjects : {};
  },
  // `cands`: [{id, label, idleMs}] of the children that are idle past the threshold and eligible for an order; `keep`: ids that are
  // idle past it but silenced this turn (unread mail, busy, focused...): their record is carried forward, so a flap neither counts as
  // acted on nor restarts the schedule. Returns {rel, kind, due: [cand], next: subjects, acted: n, held: [reason]}; nothing is written.
  plan: function (kind, scope, cands, now, keep) {
    var rel = idleOrder.rel(kind, scope), prev = idleOrder.read(rel), next = {}, due = [], held = [];
    var steps = ah.cfg('idle_order.steps_min'), max = ah.cfgNum('idle_order.max_orders'), perMin = ah.cfgNum('idle_order.ms_per_minute');
    cands.forEach(function (c) {
      var rec = prev[c.id], count = rec && isFinite(rec.count) ? rec.count : 0, last = rec && isFinite(rec.lastAt) ? rec.lastAt : 0;
      // GH #764: an idle spell that began after the last order is a new one (the child worked in between): re-arm, so a snooze never hides it
      if (count > 0 && isFinite(c.idleMs) && now - c.idleMs > last) { rec = undefined; count = 0; last = 0; }
      if (count >= max) { next[c.id] = rec; held.push('cap'); return; }
      var gap = count > 0 ? steps[Math.min(count, steps.length) - 1] * perMin : 0;
      if (count > 0 && now - last < gap) { next[c.id] = rec; held.push('interval'); return; }
      due.push(c);
      next[c.id] = { count: count + 1, lastAt: now };
    });
    (keep || []).forEach(function (id) { if (Object.prototype.hasOwnProperty.call(prev, id) && !Object.prototype.hasOwnProperty.call(next, id)) next[id] = prev[id]; });
    var acted = Object.keys(prev).filter(function (id) { return !Object.prototype.hasOwnProperty.call(next, id); }).length;
    return { rel: rel, kind: kind, due: due, next: next, acted: acted, held: held, changed: due.length > 0 || acted > 0 };
  },
  // Write the record (only when it changed) and count. Call after ah.commit().
  apply: function (pl) {
    pl.held.forEach(function (r) { idleOrder.skip(pl.kind, r); });
    if (pl.acted > 0) ah.metric('idle_order', ['kind', pl.kind, 'outcome', 'acted_on', 'reason', ''], pl.acted);
    if (pl.due.length > 0) ah.metric('idle_order', ['kind', pl.kind, 'outcome', 'fired', 'reason', ''], pl.due.length);
    if (!pl.changed) return;
    ah.state.writeAtomic(pl.rel, JSON.stringify({ subjects: pl.next }));
    gk.pruneStale(ah.cfg('idle_order.dir'), ah.cfg('idle_order.file_prefix'));
  },
  // The named list: "a (42m), b (31m) +2 more".
  list: function (items, itemKey, joinerKey) {
    var max = ah.cfgNum('idle_order.list_max');
    var shown = items.slice(0, max).map(function (c) { return text.render(ah.cfg(itemKey), { name: c.label, task: c.task || '', min: Math.floor(c.idleMs / ah.cfgNum('idle_order.ms_per_minute')) }); });
    return shown.join(ah.cfg(joinerKey || 'idle_order.list_joiner')) + (items.length > max ? text.render(ah.cfg('idle_order.more'), { m: items.length - max }) : '');
  },
};

// ==== 86-done-order ====
// Completed-task orders (GH #762), shared by tasklist-hygiene (PostToolUse), task-tracker (UserPromptSubmit) and task-guard (Stop).
// Claude only: Codex has no task tools. A completed task that stays in the session list is re-sent on every turn, so it is ordered
// deleted: once when it is marked completed, then again once it has stayed past guards.doneOrderAfterMin, on the escalating schedule
// done_order.steps_min (never every turn) up to done_order.max_orders. A task that leaves the list after an order counts as followed.
// The record is one small file per session: {ids, before, here, made, list}. `ids` is {<task key>: {first, count, lastAt}}; `first` is when the engine
// first saw the task done. `before` is, per task list, the tasks already completed when this session first saw that list (another
// session's, never this one's to delete); `here` is the tasks a hook of this session (subagents included) saw completed, `made` those it saw
// created or updated; both belong to `list`, the list last seen (T-1180).
// `view` records `before`, `here` and `made`; `plan` computes the orders; `apply` writes and counts them. Keys and texts: task_guards.toml (done_order.*).
'use strict';
var dord = {
  on: function () { return ah.settings.bool('done_order.sw_enabled'); },
  rel: function (sid) {
    var s = tk.safeKey(typeof sid === 'string' && sid !== '' ? sid : ah.cfg('done_order.no_session')).slice(0, ah.cfgNum('done_order.key_max'));
    return ah.cfg('done_order.dir') + '/' + ah.cfg('done_order.file_prefix') + '-' + s + '.json';
  },
  event: function (name) { ah.advisory(ah.cfg('metric.tasklist_hygiene').advisory_kind, ah.cfg('done_order.events')[name]); },
  count: function (name, n) { for (var i = 0; i < n; i++) dord.event(name); },
  // The record of one session: {ids, before, here, made, created, list}; anything missing or unreadable is empty, so the next `view` takes a new
  // first sight.
  load: function (rel) {
    var o = null;
    var map = function (v) { return v && typeof v === 'object' && !Array.isArray(v) ? v : {}; };
    // a refused path or a state directory that cannot be read throws: the guards this call also runs must still answer
    try { var raw = ah.state.readText(rel); o = raw === null ? null : JSON.parse(raw); } catch (e) { o = null; }
    o = map(o);
    return { ids: map(o.ids), before: map(o.before), here: map(o.here), made: map(o.made), created: map(o.created), list: typeof o.list === 'string' ? o.list : '' };
  },
  save: function (rel, rec) {
    // bounded: the newest max_entries order records and marks are kept (the 7-day prune only drops whole stale files). `before` is never
    // cut (a dropped entry would turn another session's task into this one's); the size of the store bounds it.
    var ids = rec.ids, cap = ah.cfgNum('done_order.max_entries');
    var newest = function (marks) {
      var keys = Object.keys(marks), kept = {};
      if (keys.length <= cap) return marks;
      keys.slice(-cap).forEach(function (k) { kept[k] = true; });
      return kept;
    };
    var keys = Object.keys(ids);
    if (keys.length > cap) {
      keys.sort(function (a, b) { return dord.num(ids[b] && ids[b].lastAt || ids[b] && ids[b].first) - dord.num(ids[a] && ids[a].lastAt || ids[a] && ids[a].first); });
      var kept = {};
      keys.slice(0, cap).forEach(function (k) { kept[k] = ids[k]; });
      ids = kept;
    }
    var ok = false;
    try { ok = ah.state.writeAtomic(rel, JSON.stringify({ ids: ids, before: rec.before, here: newest(rec.here), made: newest(rec.made), created: newest(rec.created), list: rec.list })); } catch (e) { ok = false; }
    if (ok) gk.pruneStale(ah.cfg('done_order.dir'), ah.cfg('done_order.file_prefix'));
    return ok;
  },
  // The list the orders are about: {list, shared, ambiguous}. A NAMED list (taskstate.list_id_env) is shared with other owners and its ids are
  // keyed `<list>/<id>`; the variable set to a valid id with no store directory is ambiguous (which list the harness writes is unknown).
  ctx: function () {
    var home = ah.home(), named = tk.namedList(home);
    if (named !== null) return { list: named, shared: true, ambiguous: false };
    var id = ah.env.get(ah.cfg('taskstate.list_id_env'));
    var set = typeof id === 'string' && new RegExp(ah.cfg('taskstate.list_id_re')).test(id);
    return { list: '', shared: false, ambiguous: set };
  },
  // What this session knows of its task list, from ONE read of the store, with the record brought up to date: the first sight of a list
  // puts its completed tasks into `before`; a task seen not done is a new life of its id and leaves `before` and `here`; `completed` (the
  // id a hook of this session just saw completed) goes into `here`, `made` (one it saw created or updated) into `made`, and into `created` too
  // when `isNew` says it was created. Another list has ids of its own, so all marks are dropped when the list changes. Nothing is taken as a
  // first sight from a read that is not exact (the list is ambiguous, or a file or directory cannot be read), from no store, or for no
  // session id.
  // Returns {c, rel, rec, list, store, exact, owners}; `owners` is {id: owner, null when unreadable}, or null when not exactly known.
  view: function (sid, completed, made, isNew) {
    var c = dord.ctx(), rel = dord.rel(sid), rec = dord.load(rel), was = JSON.stringify(rec), gaps = { n: 0 };
    var st = c.ambiguous ? null : tk.storeTasks(ah.home(), sid, gaps), exact = !c.ambiguous && gaps.n === 0, list = '', owners = null;
    if (st !== null) {
      list = ah.sha1(tk.storeDirs(ah.home(), sid).join('\n')); // another list (named, or a pointer) has ids of its own
      if (rec.list !== '' && rec.list !== list) { rec.here = {}; rec.made = {}; rec.created = {}; }
      rec.list = list;
      var done = {};
      st.filter(tk.isDone).forEach(function (t) { done[dord.key(c, t.id)] = true; });
      if (exact && !rec.before[list]) rec.before[list] = Object.assign({}, done);
      st.forEach(function (t) {
        var k = dord.key(c, t.id);
        if (done[k]) return;
        if (rec.before[list]) delete rec.before[list][k];
        delete rec.here[k];
      });
      if (exact) { owners = {}; st.forEach(function (t) { owners[t.id] = t.ownerUnknown ? null : t.owner; }); }
    }
    if (typeof sid === 'string' && sid !== '') {
      if (completed !== undefined && completed !== '') {
        var key = dord.key(c, completed);
        rec.here[key] = true;
        if (rec.before[list]) delete rec.before[list][key];
      }
      if (made !== undefined && made !== '') {
        rec.made[dord.key(c, made)] = true;
        if (isNew === true) rec.created[dord.key(c, made)] = true;
      }
    }
    if (JSON.stringify(rec) !== was) dord.save(rel, rec);
    return { c: c, rel: rel, rec: rec, list: list, store: st !== null, exact: exact, owners: owners };
  },
  // May this session count task `id` and order it deleted? The one predicate of `ownDone`, `plan` and `fresh`. With guards.doneOwnOnly on,
  // the task was completed by this session (`here`) or after its first sight of the list (not in `before`; with no store at all the list is
  // the session's own transcript). In a shared list a hook of this session must also have seen the task itself: one with no owner completed
  // (`here`) or created (`created`), never only updated (a rename of a task another session completed is not ownership); one an agent of this
  // session holds (`own`, `ownNames`) created, updated or completed, because a name alone is not ownership (another session can hold a
  // same-named agent). With the switch off a task with no owner needs no such mark.
  may: function (v, id, own) {
    if (v.c.ambiguous) return false;
    var key = dord.key(v.c, id);
    if (ah.settings.bool('done_order.sw_own_only') && v.rec.here[key] !== true) {
      if (!v.store) { if (!v.exact) return false; }
      else if (!v.rec.before[v.list] || v.rec.before[v.list][key] === true) return false;
    }
    if (!v.c.shared) return true;
    if (v.owners === null || !Object.prototype.hasOwnProperty.call(v.owners, String(id))) return false;
    var o = v.owners[String(id)];
    if (o === '') return !ah.settings.bool('done_order.sw_own_only') || v.rec.here[key] === true || v.rec.created[key] === true;
    // null (an owner that could not be read) is another owner
    return typeof o === 'string' && !!own && dord.isOwn(o, own) && (v.rec.here[key] === true || v.rec.made[key] === true);
  },
  // The rows of the tracker that are THIS session's own: the session itself, its launched agents (parent = this session id) and theirs, followed
  // down. The tracker's guard rows hold every row of the project's cwd, other sessions' agents included, so a row whose parent is not this
  // session (or one of its own agents) is never adopted. GH #794 review: ownership is by parent, never by cwd.
  ownRows: function (p) {
    var sid = p && typeof p === 'object' && typeof p.session_id === 'string' ? p.session_id : '';
    if (sid === '') return null;
    var rows;
    try { rows = ah.transcript.trackedAgents(p); } catch (e) { return null; }
    if (!Array.isArray(rows)) return null;
    var ids = {}, own = [], grew = true;
    ids[sid] = true;
    while (grew) {
      grew = false;
      rows.forEach(function (r) {
        var id = typeof r.id === 'string' ? r.id : '';
        if (id === '' || ids[id] === true) return;
        if (typeof r.parent === 'string' && ids[r.parent] === true) { ids[id] = true; grew = true; }
      });
    }
    rows.forEach(function (r) { if (typeof r.id === 'string' && ids[r.id] === true) own.push(r); });
    return own;
  },
  // The agents of this session by lower-case name and id (`n:<name or id>`, its own tracker rows, `ownRows`), for the owner rule of a
  // shared list (`may`); null when it cannot be read.
  ownNames: function (p) {
    if (!p || typeof p !== 'object') return null;
    var set = {};
    if (!ah.settings.bool('done_order.sw_own_owners')) return set;
    var rows = dord.ownRows(p);
    if (rows === null) return set;
    rows.forEach(function (r) {
      if (typeof r.name === 'string' && r.name !== '') set['n:' + r.name.trim().toLowerCase()] = true;
      if (typeof r.id === 'string' && r.id !== '') set['n:' + r.id.toLowerCase()] = true;
    });
    return set;
  },
  // How many completed tasks this session may delete (`may`; with guards.doneOwnOnly off, every completed task). One an earlier session
  // left in the list is not its own (it must never delete it), so it never counts toward an order to prune. The store is read here only
  // when the whole count is over `limit`.
  ownDone: function (p, tasks, limit) {
    var done = tasks.filter(tk.isDone);
    if (!(isFinite(limit) && limit > 0 && done.length > limit)) return done.length;
    var v = dord.view(typeof p.session_id === 'string' ? p.session_id : ''), own = v.c.shared ? dord.ownNames(p) : null;
    return done.filter(function (t) { return dord.may(v, t.id, own); }).length;
  },
  isOwn: function (owner, own) {
    // a coordinator-looking name (`main`) is NOT adopted: in a shared named list another session's coordinator holds tasks under that name too,
    // so only the agents of this session's own parent chain (`ownNames`) are its own. The session's own unnamed list is never shared (`foreign`
    // returns false for it before this is asked).
    return own['n:' + owner.trim().toLowerCase()] === true;
  },
  // Completed and deleted in one turn: the delete's hook can run first, so the task is already gone from an exactly read store.
  gone: function (v, id) { return v.store && v.exact && v.owners !== null && !Object.prototype.hasOwnProperty.call(v.owners, String(id)); },
  // May this task, just marked completed, be ordered deleted (the gate of `fresh`)?
  orderable: function (sid, id, own) { var v = dord.view(sid, id); return !dord.gone(v, id) && dord.may(v, id, own); },
  key: function (c, id) { return c.list === '' ? String(id) : c.list + '/' + id; },
  num: function (v) { return typeof v === 'number' && isFinite(v) && v >= 0 ? v : 0; },
  // `tasks`: the session's task list (a read that is exact). Returns {rel, due: [ids], lingering, followed, next, changed}; nothing is written.
  plan: function (sid, tasks, now, own) {
    var v = dord.view(sid), c = v.c, rel = v.rel, prev = v.rec.ids, next = {}, due = [], lingering = 0;
    var after = ah.settings.num('done_order.num_after_min') * ah.cfgNum('done_order.ms_per_minute');
    var steps = ah.cfg('done_order.steps_min'), max = ah.cfgNum('done_order.max_orders'), perMin = ah.cfgNum('done_order.ms_per_minute');
    var present = {};
    tasks.forEach(function (t) { present[dord.key(c, t.id)] = true; });
    tasks.filter(tk.isDone).forEach(function (t) {
      var id = dord.key(c, t.id), rec = prev[id] && typeof prev[id] === 'object' ? prev[id] : {};
      var first = rec.first > 0 ? rec.first : now, count = dord.num(rec.count), last = dord.num(rec.lastAt);
      next[id] = { first: first, count: count, lastAt: last };
      // fail safe: never order the delete of a task this session may not delete (`may`)
      if (!dord.may(v, t.id, own)) return;
      if (now - first < after) return;
      lingering++;
      if (count >= max) return;
      if (count > 0 && now - last < steps[Math.min(count, steps.length) - 1] * perMin) return;
      due.push(String(t.id));
      next[id] = { first: first, count: count + 1, lastAt: now };
    });
    var followed = Object.keys(prev).filter(function (id) { return !present[id] && dord.num(prev[id] && prev[id].count) > 0; }).length;
    return { rel: rel, rec: Object.assign({}, v.rec, { ids: next }), due: due, lingering: lingering, followed: followed, changed: JSON.stringify(prev) !== JSON.stringify(next) };
  },
  // Write the record (only when it changed) and count; call after ah.commit(). False when the record could not be saved: an order that
  // cannot be counted is never given, so a caller that blocks gives no block then.
  apply: function (pl) {
    var ok = !pl.changed || dord.save(pl.rel, pl.rec);
    if (!ok) return false;
    dord.count('lingering', pl.lingering);
    dord.count('followed', pl.followed);
    dord.count('emitted', pl.due.length);
    return true;
  },
  // The order naming the due ids: "Do now: TaskUpdate status=deleted #a #b +2 more".
  order: function (ids) {
    var max = ah.cfgNum('done_order.list_max');
    var list = ids.slice(0, max).map(function (id) { return text.render(ah.cfg('done_order.item'), { id: id }); }).join(ah.cfg('done_order.list_joiner'));
    if (ids.length > max) list += text.render(ah.cfg('done_order.more'), { m: ids.length - max });
    return text.render(ah.cfg('done_order.msg_list'), { n: ids.length, list: list });
  },
  // A task was just marked completed: the record starts at its first order (the line is given now). Returns the order, or '' when the
  // record cannot be saved.
  // The T-<n> number the subject of task `id` carries (task_window.subject_re), else null (T-1186).
  number: function (p, id) {
    try {
      var r = tk.tasksOf(ah.home(), p.session_id, p.transcript_path, 'state'), list = r && Array.isArray(r.tasks) ? r.tasks : [];
      var t = list.filter(function (x) { return String(x.id) === String(id); })[0];
      var m = t ? jx.re('task_window.subject_re').exec(t.content) : null;
      return m === null ? null : m[1];
    } catch (e) { return null; }
  },
  // GH #794: whether the session's history ledger already holds a written entry (not an engine-appended lifecycle row) for the task. false
  // when it cannot be told (no project, no ledger, one over the read cap).
  logged: function (p, id) {
    if (!ah.settings.bool('done_order.sw_skip_logged') || !p || typeof p !== 'object') return false;
    var cwd = typeof p.cwd === 'string' ? p.cwd : '', sid = typeof p.session_id === 'string' ? p.session_id : '';
    if (cwd === '' || cwd.charAt(0) !== '/' || sid === '' || ah.home() === '') return false;
    var root = task.sessionProjectRoot(cwd, ah.home());
    if (root === null) root = ho.sessionProjectRoot(cwd);
    if (root === null) return false;
    // both day folders: the agent writes its entry under the local date, the engine appends its own rows under the UTC date
    var res = [new RegExp(text.render(ah.cfg('done_order.entry_re'), { id: String(id).replace(/[.*+?^${}()|[\]\\]/g, '\\$&') }), 'm')];
    var n = dord.number(p, id);
    if (n !== null) ah.cfg('done_order.entry_tn_res').forEach(function (src) { res.push(new RegExp(text.render(src, { n: n }), 'mi')); });
    return ho.dayNames().some(function (date) {
      var abs = root + '/' + ah.cfg('task_lifecycle_log.history_dir').join('/') + '/' + date + '/' + task.sessionPathId(sid) + ah.cfg('task_lifecycle_log.ledger_ext');
      var size = ah.fs.size(abs);
      if (size === null || size > ah.cfgNum('script.read_max_bytes')) return false;
      var t = ah.fs.readText(abs);
      return t !== null && res.some(function (re) { return re.test(t); });
    });
  },
  fresh: function (sid, id, now, p) {
    var v = dord.view(sid, id);
    if (dord.gone(v, id) || !dord.may(v, id, dord.ownNames(p))) return '';
    v.rec.ids[dord.key(v.c, id)] = { first: now, count: 1, lastAt: now };
    if (!dord.save(v.rel, v.rec)) return '';
    dord.count('emitted', 1);
    return text.render(ah.cfg(dord.logged(p, id) ? 'done_order.msg_fresh_logged' : 'done_order.msg_fresh'), { id: id });
  },
  // A task was deleted: if it had been ordered, the order was followed. Its id is free again, so its marks go too.
  forget: function (sid, id) {
    var rel = dord.rel(sid), rec = dord.load(rel), was = JSON.stringify(rec);
    id = dord.key(dord.ctx(), id);
    var ordered = dord.num(rec.ids[id] && rec.ids[id].count) > 0;
    delete rec.ids[id];
    delete rec.here[id];
    delete rec.made[id];
    delete rec.created[id];
    Object.keys(rec.before).forEach(function (list) { if (rec.before[list]) delete rec.before[list][id]; });
    if (JSON.stringify(rec) !== was && dord.save(rel, rec) && ordered) dord.count('followed', 1);
  },
};

// ==== 87-nostop ====
// The no-stop facts shared by afk-mode (captures the owner's no-stop orders, holds a Stop), auto-handover and auto-handover-pause-nag
// (stay quiet about stopping points, /compact and /clear while the session must keep working) (GH #958). The per-session no-stop state is
// one small file, <state dir>/<afk.nostop_prefix><sid>.json = {on, since, holds}; the machine-wide AFK flag is read, never written, here.
// Keys and texts: afk.toml (afk.nostop_*, afk.msg_nostop_stop), ctxbudget.toml (ctxbudget.refresh_*).
'use strict';
var nostop = {
  rel: function (name) { return ah.cfg('replykit.state_dir') + '/' + name; },
  readJson: function (rel) {
    var t = ah.state.readText(rel);
    if (t === null) return null;
    try { var v = JSON.parse(t); return v !== null && typeof v === 'object' && !Array.isArray(v) ? v : null; } catch (e) { return null; }
  },
  sid: function (p) {
    var raw = p && p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
    return raw.replace(new RegExp(ah.cfg('afk.session_id_unsafe'), 'g'), '');
  },
  sessRel: function (sid) { return nostop.rel(ah.cfg('afk.nostop_prefix') + sid + ah.cfg('replykit.json_ext')); },
  // The session's no-stop state ({on, since, holds}), or null when none is recorded or the feature is switched off.
  session: function (p) {
    if (!ah.settings.bool('afk.set_nostop')) return null;
    var sid = nostop.sid(p);
    if (!sid) return null;
    var s = nostop.readJson(nostop.sessRel(sid));
    return s !== null && s.on === true ? s : null;
  },
  write: function (p, s) {
    var sid = nostop.sid(p);
    if (!sid) return false;
    try { return ah.state.writeAtomic(nostop.sessRel(sid), JSON.stringify(s)); } catch (e) { return false; }
  },
  // Whether the machine-wide AFK flag is on (the master switch afk.enabled off means it never counts).
  afkOn: function () {
    if (!ah.settings.bool('afk.set_enabled')) return false;
    var f = nostop.readJson(nostop.rel(ah.cfg('afk.flag_file')));
    return f !== null && f.on === true;
  },
  // The session's tasks ([] none; null when the list cannot be read exactly: never a reason to hold or to stay quiet).
  tasks: function (p) {
    var home = ah.home(), tp = p && typeof p.transcript_path === 'string' ? p.transcript_path : null;
    if (!home) return null;
    var sid = p && p.session_id ? String(p.session_id) : undefined;
    if (tp === null && sid === undefined) return null;
    var r = tk.tasksOf(home, sid, tp === null ? undefined : tp, 'guard', true);
    if (r.unsure || r.unreadable) return null;
    return r.tasks || [];
  },
  // The open tasks of `tasks` that no live agent, DevSwarm workspace or running background job is working, read from the same rows
  // and rules as the idle-tasks check (tk.coverRows, #844): an owner that names a live agent (id, launch name or description), a
  // blockedOn that names a live agent or the owner, an in-progress task while a background Agent, shell, Monitor or tracked job runs, and
  // a task that states its wait (holdClock.waitReason: the same markers and time limit as the idle-tasks check).
  uncovered: function (p, open) {
    if (open.length === 0) return [];
    var tracked = [], scan = null, tp = p && typeof p.transcript_path === 'string' ? p.transcript_path : '';
    try { tracked = ah.transcript.trackedAgents(p); } catch (e) { tracked = []; }
    if (tp !== '') { try { scan = ah.transcript.agents(tp); } catch (e) { scan = null; } }
    var rows = tk.coverRows(scan, tracked);
    var coord = new RegExp(ah.cfg('task_guard.coordinator_owner_re'), 'i');
    var bgLive = tk.bgLive(rows) || tk.agentRuns(rows);
    var inProg = ah.cfg('taskstate.in_progress_statuses');
    holdClock.open(ah.home(), ah.cfg('paths.base_dir') + '/' + ah.cfg('afk.nostop_hold_prefix') + nostop.sid(p), ah.clock.now(), tp);
    var left = open.filter(function (t) {
      var o = typeof t.owner === 'string' ? t.owner.trim() : '';
      if (tk.openBlocked(t, open)) return false; // waits on an open blocker: nothing to continue yet (as task-guard and the idle gate read it)
      if (o !== '' && !coord.test(o) && (tk.attendedOwner(o, rows) || tk.childAttended(o) || tk.workerAttended(o, tp, nostop.sid(p)))) return false;
      if (tk.ownerHeld(t) || tk.blockedOnLive(t, rows)) return false;
      if (bgLive && inProg.indexOf(tk.statusLc(t)) >= 0) return false;
      return holdClock.waitReason(t) === '';
    });
    holdClock.close();
    holdClock.state = null;
    return left;
  },
  // The task to name next: an in-progress one first, then the lowest id.
  next: function (list) {
    var inProg = ah.cfg('taskstate.in_progress_statuses'), best = null;
    list.forEach(function (t) {
      var a = inProg.indexOf(tk.statusLc(t)) >= 0, b = best !== null && inProg.indexOf(tk.statusLc(best)) >= 0;
      if (best === null || (a && !b) || (a === b && Number(t.id) < Number(best.id))) best = t;
    });
    return best;
  },
  subject: function (t) {
    var s = t && t.content && t.content !== t.id ? tk.oneLine(t.content, ah.cfgNum('afk.nostop_subject_max')) : '';
    return s !== '' ? s : ah.cfg('afk.nostop_subject_none');
  },
  // The newest change to the session's work: the latest modification of a task-store file or of today's progress file (ms), or 0.
  lastChangeMs: function (p) {
    var best = 0, home = ah.home(), sid = p && p.session_id ? String(p.session_id) : '';
    if (home && sid !== '' && !/[^A-Za-z0-9_-]/.test(sid)) {
      var dirs = tk.storeDirs(home, sid);
      var suffix = ah.cfg('taskstate.store_file_suffix'), cap = ah.cfgNum('taskstate.store_max_files');
      dirs.forEach(function (d) {
        var names = ah.fs.readdir(d);
        if (names === null) return;
        names.slice(0, cap).forEach(function (n) {
          if (n.length < suffix.length || n.slice(-suffix.length) !== suffix) return;
          var m = ah.fs.mtimeMs(d + '/' + n);
          if (typeof m === 'number' && m > best) best = m;
        });
      });
    }
    var cwd = p && typeof p.cwd === 'string' && p.cwd.charAt(0) === '/' ? p.cwd : null, ssid = nostop.sid(p);
    if (cwd !== null && ssid) {
      var root = ah.project.root(cwd);
      if (root === null) root = cwd;
      ho.dayNames().forEach(function (date) {
        var pm = ah.fs.mtimeMs(root + '/' + ah.cfg('tasklist_guard.progress_dir').concat([date, ssid + '.md']).join('/'));
        if (typeof pm === 'number' && pm > best) best = pm;
      });
    }
    return best;
  },
};

// ==== 88-omc ====
// OMC / OMX coexistence facts shared by the checks that must agree on whether the OMC plugin is on (GH #981): edit-guard (a new
// handover under a foreign plugin's folder while that plugin is off), auto-handover-pause-nag (quiet while an OMC loop runs) and
// compact-advice-guard (defer to OMC's own context guard). Read-only: nothing here writes. The OMC plugin switch and loop
// state are read with task-guard's keys (task_guard.omc_*), so every check agrees on when OMC is on; keys of this lib: omc_coexist.*.
'use strict';
var omcx = {
  smallJson: function (path, max) {
    var size = ah.fs.size(path);
    if (size === null || size > max) return { none: true };
    var f = jx.read(path);
    if (f.text === undefined) return { none: true };
    var r = jx.parse(f.text);
    if (r.unsure) return { unsure: true };
    return r.invalid ? { none: true } : { v: r.v };
  },
  // A project directory the files may be read under: an absolute path without `.` or `..` segments, else null (only the home's files are read).
  cwdOk: function (cwd, tag) {
    if (typeof cwd !== 'string' || cwd === '') return null;
    if (cwd.charAt(0) !== '/' || cwd.split('/').some(function (s) { return s === '.' || s === '..'; })) { ah.unable(tag + ':omc_relative_cwd'); return null; }
    return cwd;
  },
  // True when the OMC plugin is enabled in the user's or the project's Claude Code settings (enabledPlugins), and not switched off by its env kill switch.
  enabled: function (home, cwd, tag) {
    if (ah.env.get(ah.cfg('task_guard.omc_disable_env')) === ah.cfg('task_guard.omc_disable_value')) return false;
    var dir = ah.cfg('task_guard.omc_claude_dir');
    var files = home ? [home + '/' + dir + '/' + ah.cfg('task_guard.omc_settings_file')] : [];
    cwd = omcx.cwdOk(cwd, tag);
    if (cwd) ah.cfg('task_guard.omc_project_settings').forEach(function (f) { files.push(cwd + '/' + dir + '/' + f); });
    for (var i = 0; i < files.length; i++) {
      var r = omcx.smallJson(files[i], ah.cfgNum('task_guard.omc_settings_max_bytes'));
      if (r.unsure) { ah.unable(tag + ':omc_settings_unsure'); continue; }
      if (r.none) continue;
      var plugins = jx.field(r.v, ah.cfg('task_guard.omc_plugins_key'));
      if (plugins && plugins[ah.cfg('task_guard.omc_plugin_id')] === true) return true;
    }
    return false;
  },
  // True when OMX (oh-my-codex) is installed for Codex: the Codex config file (under $CODEX_HOME, else <home>/.codex) holds the settings
  // header OMX seeds on install (omc_coexist.omx_marker). A missing, oversized or unreadable file counts as off.
  omxEnabled: function (home, tag) {
    var dir = ah.env.get(ah.cfg('omc_coexist.omx_home_env'));
    if (typeof dir !== 'string' || dir === '' || dir.charAt(0) !== '/') dir = home ? home + '/' + ah.cfg('omc_coexist.omx_codex_dir') : '';
    if (dir === '') return false;
    var size = ah.fs.size(dir + '/' + ah.cfg('omc_coexist.omx_config_file'));
    if (size === null || size > ah.cfgNum('omc_coexist.omx_config_max_bytes')) return false;
    var f = jx.read(dir + '/' + ah.cfg('omc_coexist.omx_config_file'));
    if (f.text === undefined) { ah.unable(tag + ':omx_config_unreadable'); return false; }
    return f.text.indexOf(ah.cfg('omc_coexist.omx_marker')) !== -1;
  },
  // Whether the plugin named by a foreign-path owner (omc_coexist.owner_omc, owner_omx) is on. An owner with no detector is never on.
  ownerEnabled: function (owner, home, cwd, tag) {
    if (owner === ah.cfg('omc_coexist.owner_omc')) return omcx.enabled(home, cwd, tag);
    if (owner === ah.cfg('omc_coexist.owner_omx')) return omcx.omxEnabled(home, tag);
    return false;
  },
  // True while an OMC autonomous loop (ralph, ultrawork, autopilot, team ...) is active for this session: task-guard's tgOmcActive.
  loopActive: function (home, cwd, sid, now, tag) {
    var skip = ah.env.get(ah.cfg('task_guard.omc_skip_env')) || '';
    if (skip.split(',').some(function (s) { return s.trim() === ah.cfg('task_guard.omc_skip_token'); })) return false;
    if (!omcx.enabled(home, cwd, tag)) return false;
    cwd = omcx.cwdOk(cwd, tag);
    var rel = ah.cfg('task_guard.omc_state_dir').join('/');
    var root = cwd && ah.fs.isDir(cwd + '/' + rel) ? cwd + '/' + rel : home + '/' + rel;
    var files = ah.cfg('task_guard.omc_state_files');
    for (var i = 0; i < files.length; i++) {
      var r = omcx.smallJson(root + '/' + files[i], ah.cfgNum('task_guard.omc_state_max_bytes'));
      if (r.unsure) { ah.unable(tag + ':omc_state_unsure'); continue; }
      if (r.none || !jx.isObj(r.v) || r.v[ah.cfg('task_guard.omc_active_key')] !== true) continue;
      var found = false, keys = ah.cfg('task_guard.omc_ts_keys');
      for (var k = 0; k < keys.length && !found; k++) {
        var v = r.v[keys[k]], n = 0;
        if (typeof v === 'number') n = v;
        else if (typeof v === 'string') { n = jx.isoMs(v); if (n === undefined) { ah.unable(tag + ':omc_ts_form'); n = 0; } }
        if (!isFinite(n)) n = 0;
        if (n > 0 && now - n <= ah.cfgNum('task_guard.omc_fresh_ms')) found = true;
      }
      if (!found) continue;
      var s = r.v[ah.cfg('task_guard.omc_session_key')];
      if (s === undefined || s === null) return true;
      if (sid && String(s) === sid) return true;
    }
    return false;
  },
  // OMC's own Stop context guard blocked this session within omc_coexist.guard_recent_ms: its per-session block counter file was written
  // that recently (the file holds only a count, so its modification time is the block time).
  guardBlockedRecently: function (home, sid, now) {
    if (!sid || !new RegExp(ah.cfg('omc_coexist.guard_sid_re')).test(sid)) return false;
    var spec = ah.cfg('omc_coexist.guard_file');
    var m = ah.fs.mtimeMs(home + '/' + spec.dir + '/' + spec.prefix + sid + spec.ext);
    return m !== null && now - m >= 0 && now - m <= ah.cfgNum('omc_coexist.guard_recent_ms');
  }
};

// ==== 89-usage ====
// The subscription usage snapshot every usage reader shares (GH #981): limit conservation (82), the spawn stand-down and swarm-guard (81),
// edit-guard's small-edit relief and the limit-status script. limitConserve.usageSource picks the file: omc-cache (the OMC plugin's
// usage cache, ctxbudget.usage_cache), statusline (anti-hall's statusline snapshot of the host's rate limits, ctxbudget.usage_statusline_file)
// or auto (the fresher of the two). A snapshot older than ctxbudget.usage_max_stale_ms is UNKNOWN, whatever its reset times say: a cache
// nothing refreshes any more must not keep a 70% weekly reading alive for days. Keys: ctxbudget.toml, omc_coexist.toml.
'use strict';
// A check may consult the same files for stand-down, conservation and the notice.
// Cache misses too. The engine replaces ah.request before the next check.
var usageMemo = { req: null, files: new Map() };
var usage = {
  reset: function (v) {
    var t = typeof v === 'number' ? v * (v < ah.cfgNum('account_usage.epoch_ms_floor') ? ah.cfgNum('account_usage.ms_per_second') : 1) :
      typeof v === 'string' ? Date.parse(v) : NaN;
    return isFinite(t) && t > 0 && isFinite(new Date(t).getTime()) ? new Date(t).toISOString() : null;
  },
  profile: function () {
    var match = new RegExp(ah.cfg('account_usage.profile_re')).exec(ah.env.get(ah.cfg('ctxbudget.config_dir_env')) || '');
    return match ? match[1] : null;
  },
  readOne: function (path) {
    if (usageMemo.req !== ah.request) usageMemo = { req: ah.request, files: new Map() };
    if (!usageMemo.files.has(path)) {
      var size = ah.fs.size(path);
      usageMemo.files.set(path, { present: size !== null, snap: size === null || size > ah.cfgNum('script.read_max_bytes') ? null : usage.parse(path) });
    }
    return usageMemo.files.get(path).snap;
  },
  parse: function (path) {
    var parsed;
    try { parsed = JSON.parse(ah.fs.readText(path)); } catch (e) { return null; }
    if (!jx.isObj(parsed) || !jx.isObj(parsed.data)) return null;
    var ts = parsed.timestamp;
    if (typeof ts !== 'number' || !(ts > 0 && ts <= ah.clock.now())) return null;
    var id = parsed[ah.cfg('account_usage.account_field')], profile = usage.profile();
    if (profile && id && id !== profile) return null;
    var data = parsed.data, max = ah.cfgNum('account_usage.pct_max'), buckets = ah.cfg('spawn_usage.bucket_pct');
    buckets.forEach(function (k) {
      if (typeof data[k] !== 'number' || !(data[k] >= 0 && data[k] <= max)) delete data[k];
    });
    if (!buckets.some(function (k) { return data[k] !== undefined; })) return null;
    ah.cfg('spawn_usage.bucket_resets').forEach(function (k) {
      if (data[k] !== undefined) data[k] = usage.reset(data[k]);
    });
    return { path: path, parsed: parsed, ts: ts, id: typeof id === 'string' && id ? id : null };
  },
  // The snapshot files of the configured source, in preference order.
  paths: function (home) {
    var src = ah.settings.enum('ctxbudget.set_usage_source');
    var omc = ah.path.join(home, ah.cfg('ctxbudget.usage_cache')), sl = ah.path.join(home, ah.cfg('ctxbudget.usage_statusline_file'));
    if (src === ah.cfg('ctxbudget.usage_source_omc')) return [omc];
    if (src === ah.cfg('ctxbudget.usage_source_statusline')) return [sl];
    return [sl, omc];
  },
  // Of `readings` (one account, same bucket `pct`) the one that states the usage of the window `first` is in: usage only rises inside a
  // window, so a lower figure stamped later is an old one that an idle session wrote again (T-1194, the rule of csPick in
  // rules/codex-scripts.js). `at(r)`: the reset time of a reading, or null; only a reading known to be of the same window counts.
  highest: function (readings, first, pct, at) {
    var t0 = Date.parse(at(first)), tol = ah.cfgNum('codex_scripts.reset_match_ms');
    return readings.reduce(function (a, r) {
      if (typeof r.parsed.data[pct] !== 'number' || !(r.parsed.data[pct] > a.parsed.data[pct]) || (r.id && first.id && r.id !== first.id)) return a;
      return Math.abs(Date.parse(at(r)) - t0) <= tol ? r : a;
    }, first);
  },
  // The state of the configured source: always an object, never null. {state, reason, ageMs, ts, paths, path, parsed, stale}.
  //   fresh        the freshest snapshot is within ctxbudget.usage_max_stale_ms
  //   stale        a snapshot exists but is older than that (reason older_than_max) or of unknown age (no_timestamp)
  //   unavailable  no source file (no_source_file) or none readable as a snapshot (unreadable)
  //   unknown      reserved: a source that belongs to another account
  // `path`/`parsed` are the freshest snapshot (absent when unavailable); `stale` is true for every state but fresh. A fresh one carries for
  // each bucket the highest figure any fresh reading of the same account and window states (usage.highest), Orca's included.
  snapshot: function (home) {
    var best = null, paths = usage.paths(home), present = 0, orca = usage.orcaPath(home), profile = usage.profile(), maxAge = ah.cfgNum('ctxbudget.usage_max_stale_ms');
    var readings = [];
    paths.forEach(function (p) {
      var s = usage.readOne(p);
      if (usageMemo.files.get(p).present) present++;
      if (s !== null) readings.push(s);
      if (s !== null && (best === null || s.ts > best.ts)) best = s;
    });
    var out = { state: ah.cfg('usage_state.unavailable'), reason: ah.cfg(present > 0 ? 'usage_state.reason_unreadable' : 'usage_state.reason_no_source'), ageMs: null, ts: 0, paths: paths.concat([orca]), stale: true };
    if (best !== null) {
      var age = ah.clock.now() - best.ts;
      out.path = best.path; out.parsed = best.parsed; out.ts = best.ts; out.ageMs = best.ts > 0 ? age : null;
      if (!(best.ts > 0)) { out.state = ah.cfg('usage_state.stale'); out.reason = ah.cfg('usage_state.reason_no_age'); }
      else if (age > maxAge) { out.state = ah.cfg('usage_state.stale'); out.reason = ah.cfg('usage_state.reason_older'); }
      else { out.state = ah.cfg('usage_state.fresh'); out.reason = ah.cfg('usage_state.reason_ok'); out.stale = false; }
    }
    var os = usage.readOne(orca), oage = os === null ? 0 : ah.clock.now() - os.ts;
    if (os !== null && (!profile || os.id === profile) && oage <= maxAge) {
      readings.push(os);
      if (out.stale) { // the Orca snapshot is the fallback: used on its own only when no other source gives a fresh reading
        best = os;
        out.path = os.path; out.parsed = os.parsed; out.ts = os.ts; out.ageMs = oage;
        out.state = ah.cfg('usage_state.fresh'); out.reason = ah.cfg('usage_state.reason_ok'); out.stale = false;
      }
    }
    if (!out.stale) out.parsed = usage.raised(best, readings.filter(function (r) {
      return ah.clock.now() - r.ts <= maxAge && !(profile && best.id === profile && r.id !== profile);
    }));
    return out;
  },
  // `best` with each bucket at usage.highest of `readings`, reset time included: its own parsed object when nothing changes, else a copy
  // (readings are shared). A bucket of `best` whose window has reset starts from the newest reading of a live window instead, as in csPick.
  raised: function (best, readings) {
    var resets = ah.cfg('ctxbudget.lc_bucket_resets'), data = null, now = ah.clock.now();
    ah.cfg('ctxbudget.lc_bucket_pct').forEach(function (k, i) {
      if (typeof best.parsed.data[k] !== 'number') return;
      var at = function (r) { return r.parsed.data[resets[i]] || null; };
      var first = best;
      if (Date.parse(at(best)) <= now) {
        first = readings.reduce(function (a, r) {
          if (typeof r.parsed.data[k] !== 'number' || !(Date.parse(at(r)) > now) || (r.id && best.id && r.id !== best.id)) return a;
          return a === best || r.ts > a.ts ? r : a;
        }, best);
      }
      var top = usage.highest(readings, first, k, at);
      if (top === best) return;
      data = data || Object.assign({}, best.parsed.data);
      data[k] = top.parsed.data[k];
      data[resets[i]] = at(top);
    });
    return data === null ? best.parsed : Object.assign({}, best.parsed, { data: data });
  },
  // The snapshot Orca's own figure is kept in (written by the account_usage job): the fallback of snapshot() and one figure of weekly().
  orcaPath: function (home) { return ah.path.join(home, ah.cfg('ctxbudget.usage_host_file')); },
  // A current profile match is authoritative. With no profile, compare by update time. A reading whose window has reset yields to a live
  // one, and a higher figure of the same account and window wins (usage.highest).
  // Never infer an account match from the shared home or from a file modification time.
  weekly: function (home, tag) {
    var now = ah.clock.now(), profile = usage.profile(), orca = usage.orcaPath(home);
    var pf = ah.cfg('spawn_usage.weekly_stop_pct_field'), rf = ah.cfg('spawn_usage.weekly_stop_resets_field');
    var pool = [], resets = new Map(), seen = false;
    usage.paths(home).concat([orca]).forEach(function (path) {
      var s = usage.readOne(path), host = path === orca;
      if (!s || (host && profile && s.id !== profile)) return;
      if (s.id && s.parsed.data[rf] && (!resets.has(s.id) || s.ts > resets.get(s.id).ts)) resets.set(s.id, s);
      if (s.parsed.data[pf] === undefined) return;
      seen = true;
      if (now - s.ts > (host ? ah.cfgNum('spawn_usage.weekly_stop_max_age_ms') : ah.cfgNum('spawn_usage.weekly_stop_fallback_ms'))) return;
      pool.push(s);
    });
    // a reading without a reset time takes the one last known for its account, when that was still ahead at the reading
    var at = function (s) {
      var own = s.parsed.data[rf] || null, reset = resets.get(s.id);
      return !own && reset && Date.parse(reset.parsed.data[rf]) >= s.ts ? reset.parsed.data[rf] : own;
    };
    if (profile && pool.some(function (s) { return s.path === orca; })) pool = pool.filter(function (s) { return s.id === profile; });
    var live = pool.filter(function (s) { return !(at(s) && Date.parse(at(s)) <= now); });
    if (live.length) pool = live;
    var best = pool.reduce(function (a, s) { return !a || (profile && s.path === orca) || s.ts > a.ts ? s : a; }, null);
    if (!best) {
      if (tag) usage.unjudged(tag, ah.cfg(seen ? 'usage_state.stale' : 'usage_state.unavailable'), ah.cfg(seen ? 'usage_state.reason_older' : 'usage_state.reason_no_source'));
      return null;
    }
    best = usage.highest(pool, best, pf, at);
    var end = at(best);
    return { pct: end && Date.parse(end) <= now ? 0 : best.parsed.data[pf], resetsAt: end, ts: best.ts, path: best.path };
  },
  // A reader that could not judge (state, reason): counted by reader. It never changes a decision.
  unjudged: function (tag, state, reason) {
    try { ah.metric('usage_unjudged_total', ['reader', tag, 'state', state, 'reason', reason]); } catch (e) { /* counting never fails a hook */ }
  },
  // The snapshot to act on, or null: not fresh (counted per reader, `tag`, with its state and reason).
  fresh: function (home, tag) {
    var s = usage.snapshot(home);
    if (s.state === ah.cfg('usage_state.fresh')) return s;
    if (s.state === ah.cfg('usage_state.stale')) { try { ah.metric('usage_snapshot_stale', ['reader', tag]); } catch (e) { /* counting never fails a hook */ } }
    usage.unjudged(tag, s.state, s.reason);
    return null;
  },
  // The guards that WOULD have acted on a usage reading right now (on and not skipped): [names]. Limit conserve counts only in auto mode (on needs no reading).
  // The two spawn guards run inside swarm-guard, which allows every Codex call early and does nothing while swarm_guard.setting is off or the
  // swarm-guard itself is skipped: they are listed only when swarm-guard would reach them for payload `p`.
  actors: function (p) {
    var out = [];
    var swarm = !coordinator.isCodexPayload(p) && ah.settings.bool('swarm_guard.setting') && !ah.settings.skipped(ah.cfg('swarm_guard.guard_name'));
    if (swarm && ah.settings.bool('spawn_usage.setting') && !ah.settings.skipped(ah.cfg('spawn_usage.guard_name'))) out.push(ah.cfg('spawn_usage.guard_name'));
    if (swarm && ah.settings.bool('spawn_ceiling.setting') && !ah.settings.skipped(ah.cfg('spawn_ceiling.guard_name'))) out.push(ah.cfg('spawn_ceiling.guard_name'));
    if (ah.settings.enum('ctxbudget.set_limit_mode') === ah.cfg('usage_state.lc_auto_mode') && !ah.settings.skipped(ah.cfg('ctxbudget.skip_limit_conserve'))) out.push(ah.cfg('ctxbudget.lc_guard'));
    return out;
  },
  // The one visible notice per state change of a session: '' or the line. A change of {state, reason} is counted (usage_state_total);
  // the line is told only while a guard would have acted on a reading it cannot have (stale, unavailable, unknown), once per state,
  // and told again after the source was fresh in between, at most usage_state.max_notices times per session. The session's {key, told, n}
  // lives in the emit-dedupe state file. The write is not done here but left in `pend.w` (when given), to run after ah.commit(): a script cut
  // between the write and the commit would otherwise save the state of a notice that was never shown.
  notice: function (sid, home, p, pend) {
    if (typeof sid !== 'string' || sid === '' || dedupe.disabled() || spawn.osHome() === null) return '';
    var snap = usage.snapshot(home), k = ah.cfg('usage_state.dedupe_key');
    var weeklyOnly = snap.state === ah.cfg('usage_state.fresh') && !coordinator.isCodexPayload(p) && !cb.codexPayload(p) &&
      ah.settings.num('spawn_usage.weekly_stop_pct') > 0 && usage.weekly(home, null) === null;
    var key = weeklyOnly ? ah.cfg('spawn_usage.weekly_stop_reader') : snap.state + ':' + snap.reason;
    var prev = dedupe.readState(dedupe.stateRel(sid))[k], prevKey = prev && typeof prev.key === 'string' ? prev.key : '', told = prev && typeof prev.told === 'string' ? prev.told : '', n = prev && typeof prev.n === 'number' && isFinite(prev.n) && prev.n > 0 ? prev.n : 0;
    if (key !== prevKey) { try { ah.metric('usage_state_total', ['state', snap.state, 'reason', snap.reason]); } catch (e) { /* counting never fails a hook */ } }
    var guards = weeklyOnly ? [ah.cfg('spawn_usage.weekly_stop_reader')] : snap.state === ah.cfg('usage_state.fresh') ? [] : usage.actors(p);
    var say = guards.length > 0 && told !== key && n < ah.cfgNum('usage_state.max_notices');
    var nextTold = !weeklyOnly && snap.state === ah.cfg('usage_state.fresh') ? '' : (say ? key : told);
    if (key !== prevKey || nextTold !== told) {
      var now = ah.clock.now(), entry = { key: key, told: nextTold, n: say ? n + 1 : n, hash: '', lastEmittedAt: now, lastSeenAt: now, sessionOnly: true };
      var write = function () { dedupe.writeEntry(sid, k, entry, now); };
      if (pend) pend.w = write; else write();
    }
    if (!say) return '';
    if (weeklyOnly) return ah.cfg('usage_state.msg_weekly_unknown');
    var unit = ah.cfgNum('usage_state.age_unit_ms');
    return text.render(ah.cfg('usage_state.msg_notice'), {
      state: snap.state, reason: snap.reason, guards: guards.join(ah.cfg('usage_state.join')), paths: snap.paths.join(ah.cfg('usage_state.join')),
      age: snap.ageMs === null ? ah.cfg('usage_state.msg_age_none') : text.render(ah.cfg('usage_state.msg_age'), { n: Math.max(0, Math.round(snap.ageMs / unit)) }),
    });
  }
};

// External dispatches belong to the stable chat, never to rotation's native agent list.
var externalJobs = {
  lead: function (p, cachedOnly) {
    if (!p || !p.session_id || !p.cwd || spawn.subagentByPayload(p) || devswarmGate.isChild() ||
        ah.env.get(ah.cfg('coordinator_work.entrypoint_env')) === ah.cfg('coordinator_work.subagent_entrypoint') ||
        ah.env.get(ah.cfg('cm.env_worker')) || ah.env.get(ah.cfg('spawn_ctx.judge_child_env')) === ah.cfg('spawn_ctx.judge_child_value')) return null;
    var role = ah.env.get(ah.cfg('roles.declared_env'));
    if (role && role !== 'main' && role !== 'codex') return null;
    var chat = cb.ownChat(p);
    if (!chat || ah.harness.envIdentity(ah.cfg('harness.field_terminal_handle'))) return null;
    if (cachedOnly) {
      var info = ah.harness.cached();
      if (!info || info.cold || info.refresh || info.role !== ah.cfg('harness.role_primary')) return null;
    } else if (ah.harness.role() !== ah.cfg('harness.role_primary')) return null;
    if (JSON.parse(ah.cmWorkerRole(p.cwd)) !== null) return null;
    return chat;
  },
  cli: function () {
    var dirs = (ah.env.get(ah.cfg('env.path')) || '').split(':'), bin = ah.cfg('external_work.program');
    return dirs.some(function (dir) {
      if (!ah.path.isAbsolute(dir)) return false;
      var real = ah.fs.realpath(dir + '/' + bin), st = real && ah.fs.lstat(real);
      return st && st.kind === 'file' && (st.mode & 73) !== 0;
    });
  },
  valid: function (id) {
    return typeof id === 'string' && ah.re.test(ah.cfg('external_work.id_re'), '', id);
  },
  scope: function (p, chat) {
    var project = chat && ho.repoRoot(p.cwd);
    if (!project || !ah.path.isAbsolute(project)) return null;
    return { chat: chat, project: project, dir: ah.cfg('external_work.dir') + '/' + ah.fnv(project) + '/' + chat };
  },
  archived: function (scope, id) { return scope.dir + '/finished/' + id + '.json'; },
  read: function (scope, name) {
    if (!name.endsWith('.json') || !externalJobs.valid(name.slice(0, -5))) return null;
    var job = cb.readObj(scope.dir + '/' + name);
    return job && job.project === scope.project && job.chatId === scope.chat && job.dispatchId === name.slice(0, -5) &&
      typeof job.startedAt === 'number' && isFinite(job.startedAt) ? job : null;
  },
  // Writes can drain a directory above readdir's cap. Never replace an archive.
  archive: function (scope) {
    var files = ah.fs.listDir(ah.home() + '/' + scope.dir);
    if (!files) return false;
    var cutoff = ah.clock.now() - ah.cfgNum('external_work.archive_ms'), left = ah.cfgNum('external_work.archive_batch');
    for (var i = 0; i < files.length && left > 0; i++) {
      var job = externalJobs.read(scope, files[i]);
      if (!job || job.startedAt >= cutoff) continue;
      var to = externalJobs.archived(scope, job.dispatchId);
      if (ah.fs.lstat(ah.home() + '/' + to)) continue;
      ah.state.op(ah.home(), 'rename', scope.dir + '/' + files[i], to);
      left--;
    }
    return true;
  },
  // Last SessionStart entry. The environment locates the folder but cannot authorize a read.
  resume: function (p) {
    var chat = ah.env.get(ah.cfg('owner_force.origin_db_session_env'));
    if (!chat || !ah.re.test(ah.cfg('auto_rotate.id_re'), '', chat) || !p.cwd) return 'allow';
    var scope = externalJobs.scope(p, chat);
    var dir = scope && ah.fs.lstat(ah.home() + '/' + scope.dir);
    if (!dir || ah.settings.enum('external_work.receipts') === 'off' || !ah.settings.bool('codex_handover.setting_resume') ||
        externalJobs.lead(p, true) !== chat) return 'allow';
    var lines = [], now = ah.clock.now(), cutoff = now - ah.cfgNum('external_work.recent_ms');
    var files = dir.kind === 'dir' && ah.fs.readdir(ah.home() + '/' + scope.dir);
    if (files) {
      var recent = files.map(function (f) { return externalJobs.read(scope, f); })
        .filter(function (j) { return j && j.startedAt >= cutoff && j.startedAt <= now; })
        .sort(function (a, b) { return b.startedAt - a.startedAt; });
      if (!recent.length) return 'allow';
      lines.push(ah.cfg('external_work.heading'));
      var limit = ah.cfgNum('external_work.max_rows');
      recent.slice(0, limit).forEach(function (j) {
        lines.push('- ' + j.dispatchId + ' ' + JSON.stringify(j.taskId || '-') + ' ' + JSON.stringify(j.specFile || '-') + ' ' + new Date(j.startedAt).toISOString());
      });
      if (recent.length > limit) lines.push(text.render(ah.cfg('external_work.more'), { count: recent.length - limit }));
    }
    lines.push(ah.cfg('external_work.manual'));
    return { advisory: text.advisoryJson(p.hook_event_name, lines.join('\n')) };
  },
};

// Who leads and who works, in an Orca chat (T-1256). Both answers need proof; anything else is null, and no rule stops a null.
//   worker: the dispatch brief addressed to this very chat, until a lead's assignment replaces it or its time is over; for the question
//           whether a call may be stopped, the terminal handle Orca gives every supervised worker counts as well;
//   lead:   this chat started a worker, a dispatch brief names it as the coordinator, or it was given the whole sub-orchestrator template.
// The proofs are kept per chat id, which a clear does not change. When both proofs stand the answer is a doubt: no stop, common limits.
var leadRole = {
  c: function (k) { return ah.cfg('lead_role.' + k); },
  valid: function (id) { return typeof id === 'string' && ah.re.test(ah.cfg('auto_rotate.id_re'), '', id); },
  rel: function (chat) { return leadRole.c('dir') + '/' + chat + '.json'; },
  read: function (chat) { return leadRole.valid(chat) ? cb.readObj(leadRole.rel(chat)) : null; },
  save: function (chat, rec) { if (!ah.state.writeAtomic(leadRole.rel(chat), JSON.stringify(rec))) ah.unable('lead-role:write', 'abandoned'); },
  mark: function (chat, kind, via) {
    if (!leadRole.valid(chat)) return;
    var rec = leadRole.read(chat) || {};
    rec[kind] = { via: via, at: ah.clock.now() };
    leadRole.save(chat, rec);
  },
  live: function (proof) { return !!proof && typeof proof.at === 'number' && proof.at > ah.clock.now() - ah.cfgNum('lead_role.ttl_ms'); },
  // Whether this process runs for a chat of the Orca app, or for one of its supervised workers.
  orcaChat: function () {
    if (!ah.harness || typeof ah.harness.name !== 'function' || ah.harness.name() !== ah.cfg('auto_rotate.harness')) return false;
    return leadRole.supervised() || leadRole.valid(ah.env.get(leadRole.c('chat_env')));
  },
  supervised: function () {
    var handle = ah.env.get(leadRole.c('handle_env'));
    return typeof handle === 'string' && ah.re.test(leadRole.c('worker_handle_re'), '', handle);
  },
  subagent: function (p) { return spawn.subagentByPayload(p) || ah.env.get(ah.cfg('coordinator_work.entrypoint_env')) === ah.cfg('coordinator_work.subagent_entrypoint'); },
  // Whether this chat has a dispatch in hand, and no newer proof that it leads. It reads the environment and one small file, never a lookup.
  worker: function () {
    var rec = leadRole.read(ah.env.get(leadRole.c('chat_env')));
    return !!rec && leadRole.live(rec.worker) && !(leadRole.live(rec.lead) && rec.lead.at > rec.worker.at);
  },
  // The chat id of a chat that may lead: a chat of its own, with no terminal handle and no Code Mode worker behind it; else null.
  canLead: function (p) {
    if (!p || !p.session_id || leadRole.subagent(p) || ah.env.get(leadRole.c('handle_env'))) return null;
    var chat = cb.ownChat(p);
    return chat === null || coordinator.cmWorker(p) ? null : chat;
  },
  // 'lead', 'worker' or null (not certain). A dispatch holds until the chat itself is made a lead (note) or its time is over; no command of the
  // chat ends it, and a helper it starts only makes the answer uncertain. It runs on every call of a file or shell tool: the cheap answers come first, and a receipt
  // found once is kept as the chat's own proof.
  of: function (p) {
    if (!p || !p.session_id || leadRole.subagent(p) || ah.env.get(ah.cfg('cm.env_worker')) || leadRole.supervised()) return 'worker';
    var chat = leadRole.canLead(p);
    if (chat === null) return null;
    var rec = leadRole.read(chat) || {};
    if (leadRole.live(rec.worker)) return leadRole.live(rec.lead) ? null : 'worker';
    if (leadRole.live(rec.lead)) return 'lead';
    if (!leadRole.started(p, chat, ah.clock.now() - ah.cfgNum('lead_role.ttl_ms'))) return null;
    leadRole.mark(chat, 'lead', 'receipt');
    return 'lead';
  },
  // A start receipt of this chat newer than `since` (externalJobs; written before this record existed).
  started: function (p, chat, since) {
    var scope = externalJobs.scope(p, chat), files = scope && ah.fs.readdir(ah.home() + '/' + scope.dir);
    return !!files && files.some(function (f) { var job = externalJobs.read(scope, f); return job !== null && job.startedAt > since; });
  },
  // A prompt that proves a role: Orca's dispatch brief (its own "Your Orca session ID" must be this chat), or the whole sub-orchestrator
  // template. A sentence that only mentions a role proves nothing.
  note: function (p) {
    var chat = p && typeof p.prompt === 'string' && !leadRole.subagent(p) ? cb.ownChat(p) : null;
    if (chat === null) return;
    var head = p.prompt.slice(0, ah.cfgNum('lead_role.brief_head_max')), m = new RegExp(leadRole.c('dispatch_re')).exec(head);
    if (m !== null) {
      if (m[3] !== chat) return;
      leadRole.mark(chat, 'worker', 'dispatch');
      if (m[1] !== chat) leadRole.mark(m[1], 'lead', 'coordinator');
    } else if (new RegExp(leadRole.c('brief_re')).test(head)) leadRole.save(chat, { lead: { via: 'brief', at: ah.clock.now() } }); // a new assignment: it ends an older dispatch
  },
};
