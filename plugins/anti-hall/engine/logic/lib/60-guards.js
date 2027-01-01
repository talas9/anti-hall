// 60-guards.js: shared lib, 11 modules concatenated in file-name order (formerly lib/60-b3.js .. lib/72-workdetect.js). Section markers keep the old names.

// ==== 60-b3 ====
// Batch-3 additions to the `ah` API (per-session state files). Shaped from the raw `ahHost` functions the engine installs.
'use strict';
ah.sessionState = {
  // `session_key`: every character outside letters, digits, dot, underscore and hyphen becomes `_` (one per UTF-16 unit),
  // cut to `guardkit.session_key_max` units.
  key: function (sid) { return String(sid).replace(/[^A-Za-z0-9._-]/g, '_').slice(0, ah.cfgNum('guardkit.session_key_max')); },
  homeOk: function () { return ahHost.stateHomeOk(); },
  get: function (ns, key) { return ahNull(ahHost.stateGet(ns, key)); },
  // Whether the state file can be read exactly as Node reads it.
  probe: function (ns, key) { return ahHost.stateProbe(ns, key); },
  // Atomic read-modify-write: fn(current text or null) returns the new text, or null to leave the file as it is.
  update: function (ns, key, fn) { return ahHost.stateUpdate(ns, key, function (cur) { return ahNull(fn(ahNull(cur))); }); },
};
// Shell-command scanning and platform (raw primitives; the rules that use them live in the check scripts).
ah.shell = {
  // A heredoc opener at code point `i` of `cmd` (not inside arithmetic): {end, openerLen} in code points, or null.
  heredocAt: function (cmd, i) { var r = ahHost.shellHeredocAt(cmd, i); return r === undefined || r === null ? null : { end: r[0], openerLen: r[1] }; },
};
ah.platform = function () { return ahHost.platform(); };
// The instructions of the Code Mode worker standing at `cwd` (JSON text; `null` for every other session): cm-worker-role.js.
ah.cmWorkerRole = function (cwd) { return ahHost.cmWorkerRole(String(cwd)); };
// Transcript tail, quoted-text masking and Jev (raw primitives; the questions and rules live in the check scripts).
ah.fs.readTail = function (p, window) { return ahNull(ahHost.readTail(p, window)); };
// The lines of that window (`split('\n')`, or `split(/\r?\n/)` with `crlf`), only those holding one of `needles` when given: null when unreadable.
// Whether that window holds one of `needles`, or its lower-cased text one of `lowerNeedles` (already lower case): null when unreadable.
ah.fs.tailHasAny = function (p, window, needles, lowerNeedles) { return ahNull(ahHost.tailHasAny(p, window, needles || [], lowerNeedles || [])); };
ah.fs.tailLines = function (p, window, crlf, needles) { return ahNull(ahHost.tailLines(p, window, !!crlf, needles || [])); };
// The same lines, newest first, at most `max` of them (0 = all): for a script that wants only the newest of some kind.
ah.fs.tailLinesNewest = function (p, window, crlf, needles, max) { return ahNull(ahHost.tailLinesNewest(p, window, !!crlf, needles || [], max || 0)); };
ah.text = { maskQuoted: function (t) { return ahHost.maskQuoted(t); } };
Object.assign(ah.jev, {
  mode: function (id) { return ahHost.jevMode(id); },
  // spec: {id, question:{type,instructions,criteria:[[k,t]...]}, state, trust, baseline, ...}; detached unless spec.sync.
  ask: function (spec) { var r = ahHost.jevAskSpec(JSON.stringify(spec)); return r === undefined || r === null ? null : JSON.parse(r); },
});
// The speculation judge's model call (raw primitive; the decision and the state live in the check script). spec: {transcript, message}.
// Returns {decision} (the model's parsed answer, or null when the call produced none), or null when the call cannot be made here: this
// process may not wait for a model (check `canBlock` first), or a transcript line cannot be read exactly as Node reads it.
ah.judge = {
  // Whether this process may wait seconds for the model call (a one-shot dispatcher or command); the daemon may not.
  canBlock: function () { return ahHost.judgeBlockingAllowed() === true; },
  cli: function (spec) { var r = ahHost.judgeCliCall(JSON.stringify(spec)); return r === undefined || r === null ? null : JSON.parse(r); },
};

// ==== 60-gates ====
// Shared helpers of the session gates (jev-weekly-scorecard, jev-review-reminder, repair-on-reload): the checks that answer
// "nothing to say" themselves when they can prove the Node hook would print and write nothing. A read the host cannot answer is
// counted (native_unable at gates:*) and takes the stated stand-in, never a hand-back.
// Keys: engine/defaults/session_gates.toml (session_gates.*).
'use strict';
var gates = {
  homeKnown: function () {
    var h = ah.env.get(ah.cfg('env.home'));
    return h !== null && ah.path.isAbsolute(h);
  },
  judgeChild: function () { return ah.env.get(ah.cfg('session_gates.judge_child_env')) === ah.cfg('session_gates.judge_child_value'); },
  pluginRoot: function (opts) {
    if (opts !== null && typeof opts === 'object' && typeof opts.plugin_root === 'string') return opts.plugin_root;
    var r = ah.env.get(ah.cfg('env.plugin_root'));
    return r === null ? '' : r;
  },
  // `get(section, key, dflt)`: the value, or undefined for "nothing". An answer the host cannot give (no plugin root at all) is `dflt`
  // (counted).
  setting: function (key, dflt, root) {
    var r = ah.settings.get(key, dflt, root);
    if (r.status === 'undecidable') { ah.unable('gates:setting_undecidable'); return dflt; }
    return r.status === 'value' ? r.value : undefined;
  },
  isTrue: function (key, dflt, root) { return gates.setting(key, dflt, root) === true; },
  // A small JSON object file under the home directory, or null (absent, unreadable, not an object). A file past the read cap
  // cannot be read whole here and counts as unreadable (counted).
  readObject: function (rel) {
    var path = ah.home() + '/' + rel, size = ah.fs.size(path);
    if (size !== null && size > ah.cfgNum('script.read_max_bytes')) { ah.unable('gates:state_file_big'); return null; }
    var t = ah.fs.readText(path);
    if (t === null) return null;
    var v;
    try { v = JSON.parse(t); } catch (e) { return null; }
    return v !== null && typeof v === 'object' && !Array.isArray(v) ? v : null;
  },
  // The time stored under `key` in a small state file, when it is a finite number.
  storedTime: function (rel, key) {
    var o = gates.readObject(ah.cfg('session_gates.anti_hall_dir') + '/' + rel);
    return o !== null && typeof o[key] === 'number' && isFinite(o[key]) ? o[key] : undefined;
  },
  // `readJevJson(home).enabled === true`: the strict reading of the legacy file, the fallback value Node passes.
  legacyEnabledStrict: function () {
    var o = gates.readObject(ah.cfg('session_gates.anti_hall_dir') + '/' + ah.cfg('session_gates.jev_config_file'));
    return o !== null && o.enabled === true;
  },
  eventName: function (p) {
    var e = p !== null && typeof p === 'object' ? p.hook_event_name : undefined;
    return typeof e === 'string' && e !== '' ? e : ah.cfg('session_gates.default_event');
  },
  isObject: function (p) { return p !== null && typeof p === 'object' && !Array.isArray(p); },
};

// ==== 65-d ====
// Batch-6 additions to the `ah` API (D88): the task list, the agent scan, the Jev outcome and cache probes, the plugin versions
// and the CPU count. Shaped from the raw `ahHost` functions the engine installs; they carry no rule.
'use strict';
// The task snapshot (#390): a transcript tail of taskstate.tail_bytes cannot show a task list whose creates lie further back, so a
// session's last rebuilt list is kept in one file (taskstate.snapshot_*) and the tail's result is laid over it. Every failure leaves the
// rebuild as the tail alone gives it, counted under snapshot_error; the engine never deletes a snapshot file.
// A task's identity is the tool-use id of the TaskCreate that made it (kept per section as `ids`), never its subject: subjects are renamed
// and repeated, a tool-use id is neither.
var taskSnap = {
  count: function (name, labels, by) { ah.metric(name, labels || {}, by); },
  // `<base_dir>/<snapshot_dir>/<file>` for a transcript path.
  rel: function (p) {
    var base = ah.path.basename(p), dot = base.lastIndexOf('.');
    var name = (dot > 0 ? base.slice(0, dot) : base).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('taskstate.snapshot_name_max'));
    var file = text.render(ah.cfg('taskstate.snapshot_file'), { name: name, hash: ah.sha1(p).slice(0, ah.cfgNum('taskstate.snapshot_hash_len')) });
    return ah.cfg('paths.base_dir') + '/' + ah.cfg('taskstate.snapshot_dir') + '/' + file;
  },
  // The task `t` of the tail laid over the same task `s` of the snapshot: what the tail states wins, what it does not (`unknown`: a task
  // the tail only saw updated) stays as the snapshot has it.
  merge: function (t, s) {
    var m = {}, k;
    for (k in t) if (Object.prototype.hasOwnProperty.call(t, k)) m[k] = t[k];
    var tu = t.unknown, su = s.unknown, keys = ['status', 'owner', 'blockedBy', 'blockedOn'], mu = {}, still = false;
    keys.forEach(function (f) { mu[f] = !!(tu && tu[f]) && !!(su && su[f]); still = still || mu[f]; });
    if (t.content === t.id && s.content !== t.id) m.content = s.content;
    if (!t.description) m.description = s.description;
    if (tu && tu.status) m.status = s.status;
    if (tu && tu.owner) m.owner = s.owner;
    if (tu && tu.blockedBy) m.blockedBy = s.blockedBy;
    if (tu && tu.blockedOn) { if (s.blockedOn === undefined) delete m.blockedOn; else m.blockedOn = s.blockedOn; }
    if (t.priority === null || t.priority === undefined) m.priority = s.priority === undefined ? null : s.priority;
    if (t.sinceMs === null || t.sinceMs === undefined) m.sinceMs = s.sinceMs === undefined ? null : s.sinceMs;
    m.subjectUpdated = !!(t.subjectUpdated || s.subjectUpdated);
    m.unknown = still ? mu : null;
    m.blockUnknown = !tu ? !!t.blockUnknown : ((tu.blockedBy || tu.blockedOn) ? !!(s.blockUnknown || mu.blockedBy || mu.blockedOn) : !!t.blockUnknown);
    return m;
  },
  // The snapshot's tasks, then the tail's tasks the snapshot does not hold, each tail task laid over its snapshot twin. A snapshot task the
  // tail found "not found" (`deleted`) is gone: only what the tail itself holds of that id is listed.
  overlay: function (snap, tail, deleted) {
    var byId = Object.create(null), seen = Object.create(null), gone = Object.create(null), out = [];
    tail.forEach(function (t) { byId[t.id] = t; });
    deleted.forEach(function (id) { gone[id] = true; });
    snap.forEach(function (s) {
      if (gone[s.id]) return;
      seen[s.id] = true;
      out.push(byId[s.id] ? taskSnap.merge(byId[s.id], s) : s);
    });
    tail.forEach(function (t) { if (!seen[t.id]) out.push(t); });
    return out;
  },
  // A task as a snapshot may hold it: an id and a status that is text or absent. Anything else is a damaged file.
  sound: function (t) {
    return t !== null && typeof t === 'object' && typeof t.id === 'string' && t.id !== '' && (t.status === null || t.status === undefined || typeof t.status === 'string');
  },
  soundSection: function (sec) {
    return sec !== null && typeof sec === 'object' && Array.isArray(sec.tasks) && typeof sec.size === 'number' && sec.tasks.every(taskSnap.sound) &&
      (sec.ids === undefined || (sec.ids !== null && typeof sec.ids === 'object' && !Array.isArray(sec.ids) && Object.keys(sec.ids).every(function (k) { return typeof sec.ids[k] === 'string' && sec.ids[k] !== ''; })));
  },
  // The create identities a section keeps: for each task of `tasks`, the tool-use id of the TaskCreate that made it. The tail's own
  // creates win over what the section had (a create the tail shows is the latest word on its number); a task no create was ever seen for
  // has none, which `renumbered` reads as "cannot tell".
  idsOf: function (tasks, old, by) {
    var out = {};
    tasks.forEach(function (t) {
      if (old && Object.prototype.hasOwnProperty.call(old, t.id)) out[t.id] = old[t.id];
      if (by && Object.prototype.hasOwnProperty.call(by, t.id) && typeof by[t.id] === 'string' && by[t.id] !== '') out[t.id] = by[t.id];
    });
    return out;
  },
  // The fingerprint of the transcript's generation: a hash of its first bytes and of the same number of bytes just before the tail
  // window as it stands now, read back later at that fixed offset (a transcript only grows at its end). null when it cannot be read.
  fingerprint: function (p, size, win) {
    var n = ah.cfgNum('taskstate.snapshot_fingerprint_bytes'), hl = Math.min(n, size), at = Math.max(0, size - win - n), ml = Math.min(n, size - at);
    var h = ah.fs.rangeSha1Hex(p, 0, hl), m = ah.fs.rangeSha1Hex(p, at, ml);
    if (h === null || m === null) return null;
    return { head: h, headLen: hl, at: at, mid: m, midLen: ml };
  },
  // Whether the transcript at `p` still has the bytes a fingerprint recorded.
  sameFile: function (p, g) {
    if (g === null || typeof g !== 'object' || typeof g.headLen !== 'number' || typeof g.midLen !== 'number' || typeof g.at !== 'number' || typeof g.head !== 'string' || typeof g.mid !== 'string') return false;
    return ah.fs.rangeSha1Hex(p, 0, g.headLen) === g.head && ah.fs.rangeSha1Hex(p, g.at, g.midLen) === g.mid;
  },
  // Whether the tail began a new list under numbers the snapshot already holds. A TaskCreate the tail shows for a number the snapshot
  // holds is either the create the snapshot already saw (the tail reaches back over the bytes the snapshot was written from) or a new
  // list numbered from one again. When the tail starts at or after the snapshot's size every create in it is new. When they overlap, the
  // create is new iff its tool-use id differs from the one the snapshot recorded for that number (the same bytes name the same id).
  // When either id is unknown (a snapshot task no create was recorded for) it cannot be told: the snapshot is kept, and that is counted.
  renumbered: function (sec, r, tailStart) {
    if (!Array.isArray(r.created) || r.created.length === 0) return false;
    var own = Object.prototype.hasOwnProperty, held = Object.create(null), clean = tailStart >= sec.size, unknown = false, fresh = false;
    sec.tasks.forEach(function (t) { held[t.id] = true; });
    r.created.forEach(function (id) {
      if (!held[id]) return;
      if (clean) { fresh = true; return; }
      var rec = sec.ids && own.call(sec.ids, id) ? sec.ids[id] : undefined, use = r.createdBy && own.call(r.createdBy, id) ? r.createdBy[id] : undefined;
      if (typeof rec !== 'string' || rec === '' || typeof use !== 'string' || use === '') unknown = true;
      else if (rec !== use) fresh = true;
    });
    if (unknown && !fresh) taskSnap.count('snapshot_identity_unknown');
    return fresh;
  },
  // The rebuild over the last `need` bytes (the gap between a snapshot's size and the tail's start, plus the tail), or null when that is
  // over taskstate.snapshot_gap_max_bytes or cannot be read exactly. Counted under snapshot_gap by result.
  catchUp: function (p, variant, need) {
    if (need > ah.cfgNum('taskstate.snapshot_gap_max_bytes')) { taskSnap.count('snapshot_gap', { result: 'too_big' }); return null; }
    var w = JSON.parse(ahHost.transcriptTasks(p, variant, need + 1, 0)); // one byte more than the gap: the tail drops its first (cut) line, which must be the line break before the gap
    if (w.unsure || w.unreadable || !Array.isArray(w.tasks)) { taskSnap.count('snapshot_gap', { result: 'unread' }); return null; }
    taskSnap.count('snapshot_gap', { result: 'caught_up' });
    return w;
  },
  // The kill switch, read through the owner's layers (settings.json, config.toml) with `ah.cfgLive`: it is a documented setting, and `ah.cfg`
  // answers the shipped value only (every other logic read relies on that). Falls back to the shipped value when the layers cannot be read.
  enabled: function () {
    try { return ah.cfgLive('taskstate.snapshot_enabled') === true; } catch (e) { return ah.cfg('taskstate.snapshot_enabled') === true; }
  },
  // `r` (the tail's rebuild) over the session's snapshot; `sid` the hook payload's session id (or none), `win` the tail window in bytes.
  // Any failure, and a snapshot that cannot be written, leave `r` as it is.
  apply: function (p, variant, r, sid, win) {
    if (!taskSnap.enabled() || r.unsure || r.unreadable || !Array.isArray(r.tasks) || typeof p !== 'string' || p === '') return r;
    var g = ah.homeGuard();
    if (g.status === 'guarded') return r; // a test run against the real home reads and writes no state
    if (g.status !== 'ok') { taskSnap.count('snapshot_error', { kind: 'home' }); return r; }
    try { return taskSnap.run(p, variant, r, typeof sid === 'string' && sid !== '' ? sid : null, win, g); } catch (e) { taskSnap.count('snapshot_error', { kind: 'read' }); return r; }
  },
  run: function (p, variant, r, sid, win, g) {
    var rel = taskSnap.rel(p), size = ah.fs.size(p), doc = null, sec = null, raw = null, fmt = ah.cfgNum('taskstate.snapshot_format');
    if (size === null) { taskSnap.count('snapshot_error', { kind: 'read' }); return r; }
    try { raw = ah.state.readText(rel); } catch (e) { taskSnap.count('snapshot_error', { kind: 'read' }); return r; }
    var max = ah.cfgNum('taskstate.snapshot_max_bytes');
    if (raw !== null && raw.length > max) { taskSnap.count('snapshot_error', { kind: 'big' }); raw = ''; } // a file over the cap is damaged: it is replaced, never trusted
    if (raw !== null && raw !== '') {
      try { doc = JSON.parse(raw); } catch (e) { doc = null; taskSnap.count('snapshot_error', { kind: 'parse' }); }
      if (doc === null || typeof doc !== 'object' || doc.variants === null || typeof doc.variants !== 'object') doc = null;
    }
    var existed = raw !== null, tasks = r.tasks, recovered = 0, discarded = false, tailStart = r.truncated ? Math.max(0, size - win) : 0;
    if (doc !== null) {
      var why = null;
      sec = doc.variants[variant];
      if (sec !== undefined && sec !== null && !taskSnap.soundSection(sec)) { taskSnap.count('snapshot_error', { kind: 'shape' }); sec = null; }
      else if (sec === undefined || sec === null || typeof sec !== 'object') sec = null;
      if (doc.format !== fmt) why = 'format';
      else if (doc.path !== p || (sid !== null && typeof doc.session === 'string' && doc.session !== sid)) why = 'session';
      else if (sec !== null && size < sec.size) why = 'shrunk';
      else if (!taskSnap.sameFile(p, doc.gen)) why = 'replaced';
      // Bytes between the snapshot's size and the tail's start were read by nobody: a TaskUpdate in them is unseen, so the snapshot's
      // list may name as open a task that was finished there. Read them (the tail widened back to the snapshot's size); when that
      // cannot be done the snapshot is not trusted (fail-open: the tail alone, never a block on a list that may be stale).
      if (why === null && sec !== null && r.truncated && tailStart > sec.size) {
        var wide = taskSnap.catchUp(p, variant, size - sec.size);
        if (wide === null) why = 'gap';
        else { r = wide; win = size - sec.size + 1; tasks = r.tasks; tailStart = sec.size; } // the one byte before it is a line break the tail drops as its cut first line
      }
      if (why === null && r.windowReset) why = 'reset';
      if (why === null && sec !== null && taskSnap.renumbered(sec, r, tailStart)) why = 'renumbered';
      if (why !== null) {
        // any reason retires the whole file's sections: another transcript, or a list that ended, leaves none of them true
        if (sec !== null || why === 'format' || why === 'session' || why === 'replaced') taskSnap.count('snapshot_discarded', { reason: why });
        doc = null; sec = null; discarded = true;
      }
    }
    if (sec !== null) {
      tasks = taskSnap.overlay(sec.tasks, r.tasks, Array.isArray(r.deleted) ? r.deleted : []);
      var tailIds = Object.create(null);
      r.tasks.forEach(function (t) { tailIds[t.id] = true; });
      recovered = tasks.filter(function (t) { return !tailIds[t.id]; }).length;
    }
    var out = sec !== null ? Object.assign({}, r, { tasks: tasks }) : r;
    var ids = taskSnap.idsOf(tasks, sec !== null ? sec.ids : null, r.createdBy);
    try {
      var same = sec !== null && JSON.stringify(sec.tasks) === JSON.stringify(tasks) && JSON.stringify(sec.ids || {}) === JSON.stringify(ids);
      if (same && size - sec.size < ah.cfgNum('taskstate.snapshot_refresh_bytes')) return taskSnap.counted(out, recovered);
      if (tasks.length === 0 && !existed) return r;
      if (!existed) {
        var dir = g.home + '/' + ah.cfg('paths.base_dir') + '/' + ah.cfg('taskstate.snapshot_dir');
        var names = ah.fs.isDir(dir) ? ah.fs.readdir(dir) : [];
        if (names !== null && names.length > 0) { // an absent or empty directory (the first snapshot) has nothing to filter: the suffixes are not read
          var lockEnd = ah.cfg('taskstate.snapshot_lock_suffix'), flockEnd = ah.cfg('taskstate.snapshot_flock_suffix');
          names = names.filter(function (n) { return n.slice(-lockEnd.length) !== lockEnd && n.slice(-flockEnd.length) !== flockEnd; }); // a lock file is no snapshot
        }
        if (names === null || names.length >= ah.cfgNum('taskstate.snapshot_max_files')) { taskSnap.count('snapshot_error', { kind: 'cap' }); return r; }
      }
      var fp = taskSnap.fingerprint(p, size, win);
      if (fp === null) { taskSnap.count('snapshot_error', { kind: 'read' }); return r; }
      // The file is read, merged and rewritten whole by every hook that rebuilds a list, so the last step runs under one lock per file:
      // a hook that cannot take it in taskstate.snapshot_lock_wait_ms writes nothing (its answer is the same; the next rebuild writes)
      // and is counted under snapshot_error kind `lock`. Without the lock two hooks in the same instant could still lose one section.
      var lk = null, lockKind = 'file';
      var kind;
      try { kind = ah.cfgLive('taskstate.snapshot_lock_kind'); } catch (e) { kind = ah.cfg('taskstate.snapshot_lock_kind'); } // the kill switch is the owner's: settings.json or config.toml; the shipped value stands when they cannot be read
      if (kind === 'flock') {
        // Only a flock this platform or filesystem does not have at all (null) may fall back to the lock file, whose protocol does not exclude
        // a holder of the flock. Every other outcome that is not a held lock ('busy', 'failed': an unopenable or linked file, an errno, a refused path) writes nothing.
        try { lk = ah.state.flock(rel + ah.cfg('taskstate.snapshot_flock_suffix'), ah.cfg('taskstate.snapshot_lock_group'), ah.cfgNum('taskstate.snapshot_lock_wait_ms')); } catch (e) { lk = 'failed'; }
        lockKind = 'flock';
        if (lk === 'busy' || lk === 'failed') { taskSnap.count('snapshot_lock', { kind: 'flock', result: lk }); taskSnap.count('snapshot_error', { kind: 'lock' }); return taskSnap.counted(out, recovered); }
        if (lk === null) lockKind = 'fallback'; // no flock here at all: the lock file below
      }
      if (lk === null) {
        // The lock file protocol (kind `file`, or the flock fallback). A write needs a lock POSITIVELY held: only a handle counts. A null
        // (held by another past the wait, or no lock file can be made: a directory or a link in its place, an unwritable directory, a
        // refused path) and an exception both write nothing, counted like a busy flock.
        var res = 'busy';
        try { lk = ah.state.lock(rel + ah.cfg('taskstate.snapshot_lock_suffix'), ah.cfg('taskstate.snapshot_lock_group'), ah.cfgNum('taskstate.snapshot_lock_wait_ms')); } catch (e) { lk = null; res = 'failed'; }
        if (lk === null) { taskSnap.count('snapshot_lock', { kind: lockKind, result: res }); taskSnap.count('snapshot_error', { kind: 'lock' }); return taskSnap.counted(out, recovered); }
      }
      taskSnap.count('snapshot_lock', { kind: lockKind, result: 'taken' });
      try {
        var body = doc === null ? { format: fmt, path: p, variants: {} } : doc;
        body.format = fmt; body.path = p; body.gen = fp;
        body.session = sid !== null ? sid : (typeof body.session === 'string' ? body.session : null);
        if (!discarded) taskSnap.mergeOthers(rel, body, variant, p, fmt, max);
        var done = ah.cfg('taskstate.done_statuses');
        var put = function (list) { body.variants[variant] = { size: size, ms: ah.clock.now(), tasks: list, ids: taskSnap.idsOf(list, ids) }; return JSON.stringify(body); };
        var text1 = put(tasks);
        if (text1.length > max) text1 = put(tasks.filter(function (t) { return done.indexOf((t.status || '').toLowerCase()) < 0; }));
        if (text1.length > max) { taskSnap.count('snapshot_error', { kind: 'big' }); return r; }
        if (!ah.state.writeAtomic(rel, text1)) { taskSnap.count('snapshot_error', { kind: 'write' }); return r; }
        taskSnap.count('snapshot_written');
      } finally { ah.state.unlock(lk); } // lk is a held handle here: no path reaches the write without one
    } catch (e) { taskSnap.count('snapshot_error', { kind: 'write' }); return r; }
    return taskSnap.counted(out, recovered);
  },
  counted: function (out, recovered) { if (recovered > 0) taskSnap.count('snapshot_overlaid', {}, recovered); return out; },
  // The guard and the state variants share one file and each rewrites it whole: read it again just before the write and take the other
  // variants' sections from what is there now, so a section filed since this call's first read is not lost. A file that is not this
  // session's, or no longer this transcript's, adds nothing.
  mergeOthers: function (rel, body, variant, p, fmt, max) {
    var fresh = null, raw = null;
    try { raw = ah.state.readText(rel); } catch (e) { return; }
    if (typeof raw !== 'string' || raw.length > max) return; // a file over the cap is replaced, not merged
    try { fresh = JSON.parse(raw); } catch (e) { return; }
    if (fresh === null || typeof fresh !== 'object' || fresh.format !== fmt || fresh.path !== p || fresh.variants === null || typeof fresh.variants !== 'object') return;
    if (typeof body.session === 'string' && typeof fresh.session === 'string' && body.session !== fresh.session) return;
    if (!taskSnap.sameFile(p, fresh.gen)) return;
    Object.keys(body.variants).forEach(function (k) { if (k !== variant) delete body.variants[k]; });
    Object.keys(fresh.variants).forEach(function (k) { if (k !== variant && taskSnap.soundSection(fresh.variants[k])) body.variants[k] = fresh.variants[k]; });
  },
};
Object.assign(ah.transcript, {
  // The task list a transcript tail shows, rebuilt as the Node hooks rebuild it. variant: 'guard' (task-guard.js), 'state'
  // (lib/task-state.js) or 'scan' (the task part of tasklist-guard.js). window: bytes of tail (the shipped default when 0); wide: only
  // 'scan' reads it. Returns {unsure: true}, or for guard/state {tasks: [{id, content, description, status (null: unknown), owner,
  // blockedBy, blockedOn (absent: never set), priority, subjectUpdated, unknown, blockUnknown, sinceMs}], windowReset, firstCreated,
  // truncated} in task-list order ({tasks: [], unreadable: true} when the file cannot be read), or for scan {sawTaskActivity,
  // taskStoreReset, inProgressCount, openTaskIds} ({quiet: true}: the Node hook ends silently; {unreadable: true}).
  // For guard and state the tail's list is laid over the session's snapshot of it (taskstate.snapshot_enabled), so a task whose creates lie
  // before the tail is still listed; scan is the tail alone.
  // `sid`, the hook payload's session id, ties a snapshot to the session that wrote it.
  tasks: function (p, variant, window, wide, sid) {
    var r = JSON.parse(ahHost.transcriptTasks(p, variant, window || 0, wide || 0));
    return variant === 'guard' || variant === 'state' ? taskSnap.apply(p, variant, r, sid, window || ah.cfgNum('taskstate.tail_bytes')) : r;
  },
  // Every agent the tail shows launched, in launch order, and the ids with terminal evidence: null (unreadable), {unsure: true}, or
  // {launched: [{id, adopted, outputFile, description, launchedAtMs, toolUseId, resumedAtMs, teammate, lastSeenMs, pendingMessage,
  // spawnInput}], terminal: [id]} (a time that is unknown is null).
  // {launched, terminal, pending} (see ahHost.agentScan); `ignoreStops` skips a TaskStop with no result yet
  agentScan: function (p, tailBytes, ignoreStops) { var r = ahHost.agentScan(p, tailBytes || 0, !!ignoreStops); return r === null || r === undefined ? null : JSON.parse(r); },
});
Object.assign(ah.jev, {
  // Report a later observed result against the decision with that hash (the decision log row `outcome`); projectFrom: a directory.
  recordOutcome: function (id, hash, outcome, source, projectFrom) { ahHost.jevRecordOutcome(id, hash, outcome, source || null, projectFrom || null); },
  // Whether the Jev master switch is on for this request (an integration can still be off: see jev.mode).
  enabled: function () { return ahHost.jevEnabled(); },
  // Whether the shared answer cache holds an answer under `hash`: true, false, or null when the file is one only JavaScript reads.
  cacheHas: function (hash) { return ahNull(ahHost.jevCacheHas(hash)); },
});
ah.plugin = {
  root: function () { return ahHost.pluginRoot() || null; },
  install: function (root) { return JSON.parse(ahHost.pluginInstall(root || '')); },
  // {running, registered, unsure}: the version of the plugin at `root` (null when unreadable) and the one the host registered.
  versions: function (root) { return JSON.parse(ahHost.pluginVersions(root || '')); },
};
// The CPU count as Node's os.availableParallelism() reads it, or null when the engine cannot read it the same way.
ah.sys.cores = function () { return ahNull(ahHost.cores()); };
// The home directory state files may live under: {status: 'ok' | 'guarded' | 'unknown', home} (guarded: a test run against the real
// home, so a hook reads and writes no state; unknown: no usable HOME).
ah.homeGuard = function () { return JSON.parse(ahHost.homeGuard()); };
// The project root of an absolute working directory as the handover finder resolves it, or null when the engine cannot tell.
ah.project = {
  root: function (cwd) { return ahNull(ahHost.projectRoot(cwd)); },
  // The git work tree around an absolute directory, or the directory itself when there is none (or the work tree is the home directory);
  // null for a relative directory or a request with no home. The root the task and history ledgers are kept under.
  repoRoot: function (cwd) { return ahNull(ahHost.repoRoot(cwd)); },
};
// What V8's Date.parse makes of a text under the request's time zone: {ms}, {nan: true} or {unsure: true} (a text whose reading the engine
// does not reproduce: the script defers). Facts only; what a date means is the script's.
ah.date = { parse: function (text) { return JSON.parse(ahHost.dateParse(text)); } };
// The last `bytes` bytes of a file as text (the whole file when smaller), no line handling; null when unreadable.
// An optional substring selects just matching lines and shares them across this dispatch.
ah.fs.readEnd = function (p, bytes, needle) {
  return ahNull(needle ? ahHost.readEnd(p, bytes || 0, needle) : ahHost.readEnd(p, bytes || 0));
};
// Newest regular file by modification time within a depth-bounded tree, skipping directory links and optional excluded paths.
ah.fs.newestFile = function (p, prefix, suffix, depth, excluded) { return ahNull(ahHost.newestFile(p, prefix, suffix, depth, JSON.stringify(excluded || []))); };
// `n` bytes of a regular file from byte `from` as lowercase hex (fewer at the end of the file); null when unreadable.
ah.fs.readRangeHex = function (p, from, n) { return ahNull(ahHost.readRangeHex(p, from || 0, n || 0)); };
// The lowercase hex SHA-1 of the lowercase hex text of exactly `n` bytes from byte `from` (= ah.sha1 of ah.fs.readRangeHex, computed in
// the engine without moving the bytes into the script); null when unreadable or fewer than `n` bytes exist.
ah.fs.rangeSha1Hex = function (p, from, n) { return ahNull(ahHost.rangeSha1Hex(p, from || 0, n || 0)); };
// A regular file this process may execute.
ah.fs.isExecutable = function (p) { return ahHost.isExecutable(p); };
// The process's user id.
ah.sys.uid = function () { return ahHost.uid(); };

// ==== 66-jx ====
// JavaScript-exactness helpers shared by the task, reply and routing check scripts (D88 batch 6). A check script runs in the same
// language the Node hooks do, so most of the "does JavaScript read this the same way" questions the compiled ports had to answer
// do not arise; these cover the few that remain at the boundary with the engine (strings that cross it, files it caps).
'use strict';
var jxReMemo = { gen: -1, map: {} };
var jx = {
  // The regular expression of the defaults entry `key` (JavaScript syntax, compiled once per defaults generation); `flags` as RegExp's.
  re: function (key, flags) {
    var g = ah.cfgGen();
    if (g !== jxReMemo.gen) { jxReMemo.gen = g; jxReMemo.map = {}; }
    var id = key + '/' + (flags || '');
    var r = jxReMemo.map[id];
    if (r === undefined) { r = new RegExp(ah.cfg(key), flags || ''); jxReMemo.map[id] = r; }
    r.lastIndex = 0;
    return r;
  },
  // `text.slice(0, max)` without a trailing lone high surrogate (a half pair cannot cross into the engine; the compiled ports cut at
  // whole characters).
  sliceUnits: function (t, max) {
    var s = t.slice(0, max);
    var last = s.length ? s.charCodeAt(s.length - 1) : 0;
    return last >= 0xd800 && last <= 0xdbff && t.length > s.length ? s.slice(0, -1) : s;
  },
  // ASCII-only lowercase (the compiled ports' `to_ascii_lowercase`).
  asciiLower: function (t) { return t.replace(/[A-Z]/g, function (c) { return String.fromCharCode(c.charCodeAt(0) + 32); }); },
  // The UTF-8 length of a string in bytes.
  utf8Len: function (t) { var n = 0; for (var i = 0; i < t.length; i++) { var c = t.charCodeAt(i); if (c < 0x80) n += 1; else if (c < 0x800) n += 2; else if (c >= 0xd800 && c <= 0xdbff) { n += 4; i++; } else n += 3; } return n; },
  // `text` with every match of the pattern `src` (the engine's linear-time matcher, flags as ah.re's) replaced by `repl`.
  replaceAll: function (src, flags, t, repl) {
    var hits = ah.re.findAll(src, flags, t), out = '', at = 0;
    for (var i = 0; i < hits.length; i++) { out += t.slice(at, hits[i][0]) + repl; at = hits[i][1]; }
    return out + t.slice(at);
  },
  // update.js `isSemver`: N.N.N with an optional - or + suffix, after trimming and dropping one leading v.
  isSemver: function (v) {
    var t = String(v).trim().replace(/^[vV]/, ''), i = t.search(/[-+]/);
    var core = i < 0 ? t : t.slice(0, i), suffix = i < 0 ? null : t.slice(i + 1);
    var nums = core.split('.');
    return nums.length === 3 && nums.every(function (n) { return /^[0-9]+$/.test(n); }) && (suffix === null || /^[A-Za-z0-9.-]+$/.test(suffix));
  },
  // update.js `compareVersions`: -1, 0 or 1 over the leading dotted numbers (a missing part counts as 0, unparsable as [0]).
  cmpVersions: function (a, b) {
    function parts(v) { var m = /^([0-9]+(?:\.[0-9]+)*)/.exec(String(v).trim().replace(/^[vV]/, '')); return m ? m[1].split('.').map(Number) : [0]; }
    var pa = parts(a), pb = parts(b), n = Math.max(pa.length, pb.length);
    for (var i = 0; i < n; i++) { var x = i < pa.length ? pa[i] : 0, y = i < pb.length ? pb[i] : 0; if (x < y) return -1; if (x > y) return 1; }
    return 0;
  },
  // True when `s` holds a lone UTF-16 surrogate. Such a string cannot cross into the engine (a Rust string cannot hold one), so a
  // script that would hash it or send it to Jev defers instead.
  loneSurrogate: function (s) { return /[\ud800-\udbff](?![\udc00-\udfff])|(?:^|[^\ud800-\udbff])[\udc00-\udfff]/.test(s); },
  // JSON.parse mapped to {v} (a value), {invalid: true} (JavaScript rejects the text too) or {unsure: true} (the interpreter ran out
  // of stack or memory, which V8 might not: the caller defers).
  parse: function (t) {
    try { return { v: JSON.parse(t) }; } catch (e) { return e && e.name === 'SyntaxError' ? { invalid: true } : { unsure: true }; }
  },
  // A file's text: {text}, {absent: true} (missing, a directory, unreadable) or {big: true} (over the read cap: the caller defers,
  // because a capped read would show a different file). A file that is there (stat works) but does not read, as in a place macOS
  // guards (T-1181), also has `unreadable: true`: a caller that would then create, append or report it missing must not.
  read: function (path) {
    var size = ah.fs.size(path);
    if (size === null) return { absent: true };
    if (size > ah.cfgNum('script.read_max_bytes')) return { big: true };
    var t = ah.fs.readText(path, size + 1);
    return t === null ? { absent: true, unreadable: true } : { text: t };
  },
  // `typeof v === 'object' && v !== null` and not an array: what a Rust-side "is an object" test means.
  isObj: function (v) { return v !== null && typeof v === 'object' && !Array.isArray(v); },
  // `obj[key]` for an object, undefined for anything else (the compiled ports read fields only off objects).
  field: function (v, key) { return jx.isObj(v) ? v[key] : undefined; },
  // JavaScript truthiness of a JSON value.
  truthy: function (v) { return !!v; },
  // Date.parse of the one timestamp form Claude Code writes (YYYY-MM-DDTHH:MM:SS[.mmm]Z): milliseconds, NaN for text with no digit,
  // or undefined for any other form (which only V8 could read exactly: the caller defers).
  isoMs: function (s) {
    if (typeof s !== 'string') return NaN;
    if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{3})?Z$/.test(s)) {
      var ms = Date.parse(s);
      var dt = new Date(ms);
      // a day past the end of its month, an hour of 24: not valid ISO, only V8 could say what it reads
      return isNaN(ms) || dt.toISOString().slice(0, 19) !== s.slice(0, 19) ? undefined : ms;
    }
    return /\d/.test(s) ? undefined : NaN;
  },
  // Date.parse of an ISO-8601 date-time with `Z` or a `+hh:mm` offset exactly as V8 reads it (a day past the end of its month rolls over;
  // an hour of 24 is only midnight): milliseconds, NaN where V8 answers NaN, or undefined for any other form (V8's legacy parser or the
  // local time zone might accept it: the caller defers).
  dateParse: function (s) {
    var m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(?:(Z)|([+-])(\d{2}):(\d{2}))$/.exec(s);
    if (!m) return undefined;
    var y = +m[1], mo = +m[2], d = +m[3], h = +m[4], mi = +m[5], se = +m[6], ms = 0, off = 0;
    if (m[7] !== undefined) for (var i = 0; i < 3; i++) ms = ms * 10 + (i < m[7].length ? +m[7].charAt(i) : 0);
    if (m[9] !== undefined) {
      var oh = +m[10], om = +m[11];
      if (oh > 23 || om > 59) return NaN;
      off = (oh * 60 + om) * (m[9] === '-' ? -1 : 1);
    }
    if (mo < 1 || mo > 12 || d < 1 || d > 31 || h > 24 || mi > 59 || se > 59 || (h === 24 && (mi !== 0 || se !== 0 || ms !== 0))) return NaN;
    var yy = mo <= 2 ? y - 1 : y, era = Math.floor(yy / 400), yoe = yy - era * 400;
    var doy = Math.floor((153 * (mo > 2 ? mo - 3 : mo + 9) + 2) / 5);
    var doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
    var days = era * 146097 + doe - 719468 + (d - 1);
    return (((days * 24 + h) * 60 + mi - off) * 60 + se) * 1000 + ms;
  },
};

// ==== 67-mesh ====
// The DevSwarm mesh data API of the check scripts (D88): thin shapes over the raw `ahHost` mesh primitives (src/script/host_mesh.rs).
// They carry no rule. An answer the engine cannot give exactly is `{unsure: true}` in the host; here it is counted (native_unable at
// mesh:<call>) and becomes the call's stated stand-in, never a throw and never a hand-back to Node. Every stand-in leans the way the
// callers' block decisions lean: an unreadable count is unknown (`known: false`, which the gates block on), an unreadable partition or
// own reader is stale, a session of unknown liveness is alive, a project that cannot be resolved has no key. A stand-in object carries
// `unsure: true` so a caller that must not read it as an answer can tell.
'use strict';
function meshNeed(name, r, standIn) {
  var v = JSON.parse(r);
  if (v === null || v.unsure) { ah.unable('mesh:' + name); return standIn; }
  return v;
}
ah.mesh = {
  // {top, own, key}: the work tree around `cwd`, this Primary's partition id and its project key (each null when there is none).
  ident: function (cwd) { return meshNeed('ident', ahHost.meshIdent(cwd), { top: null, own: null, key: null, unsure: true }); },
  // The project key of a work tree (null when it has none).
  repoKey: function (wt) { return ah.mesh.repoKeyDetail(wt).key; },
  // {key, unsure}: `unsure` is true when the key is a stand-in (null) for a project the host could not resolve.
  repoKeyDetail: function (wt) { return meshNeed('repo_key', ahHost.meshRepoKey(wt), { key: null, unsure: true }); },
  // The canonical mesh id of a work tree (null when it has none).
  canonicalId: function (wt) { return meshNeed('canonical_id', ahHost.meshCanonicalId(wt), { id: null, unsure: true }).id; },
  // The project an id is registered under, from its descriptor.
  registeredKey: function (desc, id) { return meshNeed('registered_key', ahHost.meshRegisteredKey(JSON.stringify(desc), id), { key: null, unsure: true }).key; },
  // {state: 'none'} (no store file) or {state: 'ok', count}.
  messageCount: function (key, id) { return meshNeed('message_count', ahHost.meshMessageCount(key, id), { state: 'none', unsure: true }); },
  // {state: 'none'} or {state: 'ok', storeOnly: [row], age}: the store rows no inbox line covers, the age in ms of the oldest unread row (null: none).
  union: function (key, id, inbox, cursor, own, now) { return meshNeed('store_union', ahHost.meshUnion(key, id, inbox, cursor, !!own, now), { state: 'unsure', unsure: true }); },
  // This hook's own reader on a partition: {reader: false} (no reader key), {reader: true, state: 'none'} (no store) or
  // {reader: true, state: 'ok', own} (own: its store row's value, null when it has none); with `count` and a row, also unread, total.
  ownReader: function (key, id, inbox, cursor, count, now) { return meshNeed('own_reader', ahHost.meshOwnReader(key, id, inbox, cursor, !!count, now), { reader: true, state: 'unsure', own: null, unsure: true }); },
  // The reader nonce of the hook that sent the request (deriveReaderNonce), null for a headless caller.
  readerNonce: function () { return meshNeed('reader_nonce', ahHost.meshReaderNonce(), { nonce: null, unsure: true }).nonce; },
  // A child's own unread mail (openStoreForUnread + countFor with its own reader, else readUnread): {state: 'nd', unread, known}
  // (no key or no store) or {state: 'ok', unread, known, age}.
  countFor: function (key, id, inbox, cursor, now) { return meshNeed('count_for', ahHost.meshCountFor(key, id, inbox, cursor, now), { state: 'nd', unread: 0, known: false, unsure: true }); },
  // The project key of the checkout around `cwd` (resolveContext(cwd, {missingPath: 'ancestor'}).repoKey), null when none.
  contextKey: function (cwd) { return meshNeed('context_key', ahHost.meshContextKey(cwd), { key: null, unsure: true }).key; },
  // {verdict: true | false | null, cache}: the app database's archive verdict; with `cache` a cache write is owed (performCache).
  appArchived: function (id, wt, cache) { return meshNeed('app_archived', ahHost.meshAppArchived(id, wt, !!cache), { verdict: null, cache: null, unsure: true }); },
  // Perform every cache write this call's lookups owe.
  performCache: function () { ahHost.meshPerformCache(); },
  sessionAlive: function (session) { return meshNeed('session_alive', ahHost.meshSessionAlive(session), { alive: true, unsure: true }).alive; },
  // {none: true} (no transcript to read) or {busy, waiting, question}.
  // The Primary seat of the checkout around `cwd` for `session` (companion/lib/primary-seat.js seatVerdict): {state: 'n/a' | 'none' | 'own' |
  // 'adopt' | 'conflict' | 'unknown', id, worktree, holder, handover: {path, sessionId, mtimeMs} | null, stale: {sessionId, activeUntilMs} | null,
  // reason, descriptorPath, evidence}. Read-only.
  seat: function (cwd, session, now) { return meshNeed('seat', ahHost.meshSeat(cwd, session, now), { state: 'unknown', reason: 'unsure', unsure: true }); },
  // `adoptPrimarySeat`: {verdict, adopted}: the seat taken over from a closed holder, or registered for the first time when `real` (a real
  // DevSwarm session). Writes the Primary's descriptor and registry row: call `ah.commit()` first.
  adoptSeat: function (cwd, session, now, real) {
    return meshNeed('adopt_seat', ahHost.meshAdoptSeat(cwd, session, now, !!real), { verdict: { state: 'unknown', reason: 'unsure' }, adopted: false, unsure: true });
  },
  childBusy: function (id, wt, session, now, freshMs) { return meshNeed('child_busy', ahHost.meshChildBusy(id, wt, session, now, freshMs), { none: true, unsure: true }); },
};
// The harness (host orchestrator) serving this request (#1106): identity() -> {field: value | null}, workspaceId() -> the selected mesh id | null, role() -> 'child' | 'primary' | 'unresolved', ownerAgentLock() -> bool (owner verbs refused to agents),
// guards() -> {list: [verbs]}, inWorkspace(path) -> bool, name(), run(op, args, opts) (read ops only). All empty / 'primary' / false when no harness serves the call. identity() and role() share one resolve per call; guards() and inWorkspace() run no op.
ah.harness = {
  identity: function () { return JSON.parse(ahHost.harnessInfo()).identity; },
  workspaceId: function () { return JSON.parse(ahHost.harnessInfo()).workspaceId; },
  role: function () { return JSON.parse(ahHost.harnessInfo()).role; },
  ownerAgentLock: function () { return JSON.parse(ahHost.harnessInfo()).ownerAgentLock === true; },
  agentOwnerAllow: function () { var a = JSON.parse(ahHost.harnessInfo()).agentOwnerAllow; return Array.isArray(a) ? a : []; },
  requireResolvedLookup: function () { return JSON.parse(ahHost.harnessInfo()).requireResolvedLookup === true; },
  // Whether the harness's lineage Primary proof is active on this system (#1141): agentOwnerAllow() then carries `[role] proven_primary_verbs`.
  proofActive: function () { return JSON.parse(ahHost.harnessInfo()).proofActive === true; },
  // The same answer from the workspace rows the daemon already holds, plus `cold`: no lookup op waits or starts on this call (a missing
  // or aged row is refreshed in the background). While none is held, `cold` is true and role() is harness.role_cold. Null on a host
  // without it.
  cached: function () { return typeof ahHost.harnessInfoCached === 'function' ? JSON.parse(ahHost.harnessInfoCached()) : null; },
  guards: function () { return JSON.parse(ahHost.harnessGuards()); },
  inWorkspace: function (path) { return ahHost.harnessInWorkspace(String(path)); },
  // The serving harness's name, null when none serves: static detection only (no op lookup, no process).
  name: function () { var n = JSON.parse(ahHost.harnessName()); return typeof n === 'string' && n !== '' ? n : null; },
  omitsIdentity: function (field) { return typeof ahHost.harnessOmitsIdentity === 'function' && ahHost.harnessOmitsIdentity(String(field)); },
  // Whether the serving harness's op IS this CLI run with exactly these literal args (static, no process): false when a configured probe differs.
  opIs: function (op, program, args) { return JSON.parse(ahHost.harnessOpIs(String(op), String(program), JSON.stringify(args))) === true; },
  // The value (text) the serving harness's op `op` uses for placeholder `arg` when the caller gives none (null when none serves or it has none): static, no process.
  opDefault: function (op, arg) { var v = JSON.parse(ahHost.harnessOpDefault(String(op), String(arg))); return typeof v === 'string' && v !== '' ? v : null; },
  // One identity field the serving harness's file takes from the request environment (null when none serves, the field has no environment
  // source or the variable is blank). No lookup op runs and the other fields stay unresolved (identity() resolves them all).
  envIdentity: function (field) { var v = JSON.parse(ahHost.harnessEnvIdentity(String(field))); return typeof v === 'string' && v !== '' ? v : null; },
  // Run one READ op of the serving harness (the engine's safety table refuses every other class; the caller is a lookup, so an edited,
  // unreviewed harness file is held; a SQLite-backed op is refused). `args` maps placeholder -> text. ONE deadline covers the whole
  // call: `opts.timeoutMs` can only lower the op's own bound. `opts.bin` is the ABSOLUTE path of the harness's declared CLI the script has
  // already found (an executable regular file with the declared name; anything else is refused): it runs as is, never searched again. Returns {served, ok, rows, error, absent, ran,
  // raw, status, truncated, killed, harness}: served=false (no harness: nothing ran), absent (the host CLI is not installed), ran (a
  // process ended cleanly or was stopped at the deadline; its output is raw/status/truncated/killed; output cut short is NOT a run),
  // ok=false with ran=false (refused, not startable or unread: an UNKNOWN answer, never a zero).
  run: function (op, args, opts) {
    // timeoutMs rule (same in harnessRun / scriptop::run): ABSENT (not a number) = the op's own bound, sent as -1; any number that is not
    // a positive finite one (0, negative, NaN, Infinity) is an explicit ask for no time: sent as 0, nothing starts
    var t = opts && typeof opts.timeoutMs === 'number' ? (isFinite(opts.timeoutMs) && opts.timeoutMs > 0 ? opts.timeoutMs : 0) : -1;
    var b = opts && typeof opts.bin === 'string' ? opts.bin : '';
    return JSON.parse(ahHost.harnessRun(String(op), JSON.stringify(args || {}), t, b));
  },
};
// Whether the setting described by defaults entry `key` has a value anywhere in its chain (environment, plugin option, settings file).
ah.settings.touched = function (key) { return ahHost.settingTouched(key); };

// ==== 68-reply ====
// Reading a reply out of a transcript the way the Node Stop hooks do (D88 batch 6): the bounded tail as lines, the text of one
// entry (`collectTextFromEntry`, which reads a nested message again after its parent, so a text can appear twice) and the text of the
// last assistant entry. Shared by the reply checks (speculation-guard, speculation-judge).
'use strict';
var rp = {
  // The reply-length rule's reading of the owner's last real prompt, shared with afk-mode (afk.max_reply_*): detail, a plan, a design, a spec or
  // a report asked for (reply_length.detail_res) means a long reply is wanted.
  asked: function (userText) {
    var res = ah.cfg('reply_length.detail_res');
    for (var i = 0; i < res.length; i++) if (ah.re.find(res[i], 'i', userText)) return true;
    return false;
  },

  // The user's last real prompt in the transcript tail: {text, again}, again = an earlier hit of this guard (its marker inside hook
  // feedback, not in an assistant message) stands after that prompt. null when the transcript cannot be read or holds no prompt.
  owner: function (tp) {
    var types = ah.cfg('block_cap.record_types'), marker = ah.cfg('reply_length.marker');
    var lines = ah.fs.tailLines(tp, ah.cfgNum('reply_length.tail_bytes'), true, [types.claude_user, types.codex_event, '\\u', marker]);
    if (lines === null) return null;
    var flags = ah.cfg('block_cap.non_owner_flags'), origins = ah.cfg('block_cap.owner_origins');
    for (var i = lines.length - 1; i >= 0; i--) {
      var r = jx.parse(lines[i]);
      if (r.unsure) return null;
      if (r.invalid || !jx.isObj(r.v)) continue;
      var e = r.v, msg = e.message, content;
      if (e.type === types.claude_user && jx.isObj(msg)) content = msg.content;
      else if (e.type === types.codex_event && jx.isObj(e.payload) && e.payload.type === types.codex_user) {
        msg = e.payload;
        content = msg.message;
      } else continue;
      if ([e, msg].some(function (o) {
        if (flags.some(function (f) { return !!o[f]; })) return true;
        var origin = o.origin;
        return !!origin && origins.indexOf(jx.isObj(origin) ? origin.kind : origin) < 0;
      })) continue;
      var t = '';
      if (typeof content === 'string') t = content;
      else if (Array.isArray(content)) {
        if (content.some(function (b) { return b && b.type === types.tool_result; })) continue;
        t = content.filter(function (b) { return b && b.type === types.text && typeof b.text === 'string'; })
          .map(function (b) { return b.text; }).join('\n');
      }
      t = t.replace(jx.re('block_cap.leading_reminders_re', 'i'), '');
      if (!t.trim() || jx.re('block_cap.injected_re', 'i').test(t)) continue;
      return { text: t, again: rp.again(lines, i + 1, marker) };
    }
    return null;
  },

  // True when a line from `from` on is hook feedback carrying the marker (an assistant message that quotes the marker is not feedback).
  again: function (lines, from, marker) {
    var tokens = ah.cfg('reply_length.feedback_tokens'), assistant = ah.cfg('reply_length.assistant_type');
    for (var j = from; j < lines.length; j++) {
      var l = lines[j];
      if (l.indexOf(marker) < 0 || !tokens.some(function (k) { return l.indexOf(k) >= 0; })) continue;
      var r = jx.parse(l);
      if (r.unsure || r.invalid || !jx.isObj(r.v)) continue;
      if (r.v.type !== assistant) return true;
    }
    return false;
  },
  // Native Codex message records carry the role/content in payload. Other response items are not conversation messages.
  entry: function (entry) {
    if (entry && entry.type === 'response_item' && entry.payload && entry.payload.type === 'message') return entry.payload;
    if (entry && entry.type === 'event_msg' && entry.payload && entry.payload.type === 'agent_message' && typeof entry.payload.message === 'string') {
      return { type: 'assistant', role: 'assistant', content: entry.payload.message };
    }
    return entry;
  },
  // Filter with the configured Unicode word class; send only adjacent code points to the host, never whole prefixes/suffixes.
  wordBoundary: function (text, hit) {
    var before = hit[0] - 1, after = hit[1];
    // A match offset is UTF-16: retain both halves of an adjacent astral code point.
    if (before > 0 && text.charCodeAt(before) >= 0xDC00 && text.charCodeAt(before) <= 0xDFFF && text.codePointAt(before - 1) > 0xFFFF) before--;
    var end = after + (text.codePointAt(after) > 0xFFFF ? 2 : 1);
    return !ah.re.test(ah.cfg('replykit.word_before_re'), 'r', text.slice(Math.max(0, before), hit[0])) &&
      !ah.re.test(ah.cfg('replykit.word_after_re'), 'r', text.slice(after, end));
  },
  wordHits: function (src, flags, text) {
    return ah.re.findAll(src, flags, text).filter(function (hit) { return rp.wordBoundary(text, hit); });
  },
  phraseHits: function (phrase, text) {
    if (!phrase) return [];
    var src = phrase.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return rp.wordHits(src, 'i', text);
  },
  // The last `window` bytes of a transcript as lines (`split(/\r?\n/)`, a line cut by the window dropped), or null when unreadable.
  // `needles` (optional): only the lines holding one of them come back (the host picks them; a caller that skips every other line
  // anyway never sees the rest, which is what keeps a 512 KB window out of the interpreter).
  lines: function (path, window, needles) {
    return ah.fs.tailLines(path, window, true, needles);
  },
  // The text of one transcript entry; `map` (optional) is applied to every collected string. `dedup` (Jev's input only) skips the
  // nested message when this entry's own `content` was already collected, so the text is not read twice.
  collect: function (node, map, dedup) {
    if (!node || typeof node !== 'object') return '';
    var f = map || function (s) { return s; };
    var parts = [];
    if (typeof node.text === 'string') parts.push(f(node.text));
    var content = node.content || (node.message && node.message.content);
    if (typeof content === 'string') {
      parts.push(f(content));
    } else if (Array.isArray(content)) {
      for (var i = 0; i < content.length; i++) {
        var b = content[i];
        if (!b || typeof b !== 'object') continue;
        if (typeof b.text === 'string') parts.push(f(b.text));
      }
    }
    if (node.message && typeof node.message === 'object' && node.message !== node && (!dedup || node.content)) {
      var sub = rp.collect(node.message, map, dedup);
      if (sub) parts.push(sub);
    }
    return parts.join(' ');
  },
  // The text of the last assistant entry of `lines` that has any: {text} (null when none) or {unsure: true}. `dedup`: see collect.
  lastAssistant: function (lines, map, dedup) {
    var last = null;
    for (var i = 0; i < lines.length; i++) {
      var raw = lines[i];
      // an entry whose role is `assistant` names it in the text (or spells it with an escape): the rest need no parse
      if (raw.indexOf('assistant') < 0 && raw.indexOf('agent_message') < 0 && raw.indexOf('\\u') < 0) continue;
      var t = raw.trim();
      if (!t) continue;
      var r = jx.parse(t);
      if (r.unsure) return { unsure: true };
      if (r.invalid) continue;
      var e = rp.entry(r.v);
      var role = e && (e.role || (e.message && e.message.role));
      if (role !== ah.cfg('replykit.role_assistant')) continue;
      var text = rp.collect(e, map, dedup);
      if (text) last = text;
    }
    return { text: last };
  },
};

// ==== 69-tasks ====
// Helpers the task Stop gates share (D88 batch 6; mirrors hooks/lib/task-state.js and the text helpers of task-guard.js and
// tasklist-guard.js): the task list from the engine's reconstruction, the one-line text sanitizer, the safe state key, the
// unknown-state note and the DevSwarm app database test. Keys: task_guards.toml (taskstate.*, taskkit.*, task_guard.*).
'use strict';
// ---- bounded holds (owner principle: no exemption lasts for ever) ----
// Every marker exemption (owner decision, blockedOn reason, parked, clock) holds a task out of a rule for nudges.hold.hold_max_ms from
// when the Stop first saw that marker text on that task; past it the exemption lapses and the normal rule applies. A changed marker
// text restarts the clock. The first-seen times live in one small state file per session and per check (`rel`): task-guard and the
// no-stop hold each keep their own, so neither drops the other's clocks. Outside a decision (`state` null) nothing lapses.
var holdClock = {
  state: null,
  open: function (home, rel, now, transcript) {
    var prior = {}, raw = ah.state.readText(rel);
    if (raw !== null) {
      var r = jx.parse(raw);
      if (r.unsure) ah.unable('hold_clock:state_unsure');
      else if (!r.invalid && r.v !== null && typeof r.v === 'object' && !Array.isArray(r.v)) prior = r.v;
    }
    holdClock.state = { home: home, rel: rel, now: now, prior: prior, seen: {}, lapsed: {}, max: ah.cfg('nudges.hold').hold_max_ms, path: transcript || null, at: null };
  },
  // When this session's own transcript last wrote `blockedOn` of task `t` with a TaskUpdate (ms), else null. With a task store the list
  // holds no transcript facts, so the transcript is read once for them (the 'guard' variant of the shared reader).
  blockedOnAt: function (t) {
    var h = holdClock.state;
    if (typeof t.blockedOnAtMs === 'number' && isFinite(t.blockedOnAtMs)) return t.blockedOnAtMs;
    if (h.path === null) return null;
    if (h.at === null) {
      h.at = {};
      var r = ah.transcript.tasks(h.path, 'guard', ah.cfgNum('taskstate.tail_bytes'), 0);
      if (r && Array.isArray(r.tasks)) r.tasks.forEach(function (x) { if (typeof x.blockedOnAtMs === 'number' && isFinite(x.blockedOnAtMs)) h.at[x.id] = x.blockedOnAtMs; });
    }
    return typeof h.at[t.id] === 'number' ? h.at[t.id] : null;
  },
  // Whether the `kind` exemption of task `t` (marker text `marker`) is still in force.
  held: function (t, kind, marker) {
    var h = holdClock.state;
    if (h === null) return true;
    var key = t.id + '|' + kind + '|' + ah.sha1(marker), first = h.seen[key];
    if (first === undefined) {
      var was = h.prior[key];
      first = typeof was === 'number' && isFinite(was) && was <= h.now ? was : h.now;
      h.seen[key] = first;
    }
    // The session's own TaskUpdate that writes metadata.blockedOn again (even with the same text) is the re-confirmation the hint asks
    // for: the hold runs from it. Only this transcript's tool calls count (blockedOnAtMs); a task file another session rewrites renews nothing.
    var at = holdClock.blockedOnAt(t);
    if (at !== null && at > first && at <= h.now) {
      first = at;
      h.seen[key] = first;
    }
    if (h.now - first < h.max) return true;
    if (h.lapsed[key] === undefined) { h.lapsed[key] = kind; ah.metric('idle_rule_hold_lapsed', ['reason', kind]); }
    return false;
  },
  // Save the clocks of the holds this Stop saw (the ones gone are dropped); written only when something changed.
  close: function () {
    var h = holdClock.state;
    if (h === null) return;
    var keys = Object.keys(h.seen), same = keys.length === Object.keys(h.prior).length && keys.every(function (k) { return h.prior[k] === h.seen[k]; });
    if (same) return;
    if (keys.length === 0) { ah.state.remove(h.rel); return; }
    ah.state.op(h.home, 'after_reply', h.rel, JSON.stringify(h.seen));
  },
  // The text a task's marker is looked for in: its subject and the start of its description.
  text: function (t) { return ((t.content || '') + '\n' + (t.description || '')).slice(0, ah.cfgNum('idle_rule.text_max')); },
  // Why task `t` states a wait that still holds: a blockedOn with a reason, a parked/blocked/held marker that gives its reason, or a wait
  // on a clock; '' when none. One reading for the idle-tasks check and the no-stop hold.
  waitReason: function (t) {
    var bo = tk.blockedOnText(t), txt = holdClock.text(t);
    var one = function (stated, key, marker) { var k = ah.cfg(key); return stated && holdClock.held(t, k, marker) ? k : ''; };
    return one(bo.length >= ah.cfgNum('idle_rule.blocked_on_min'), 'idle_rule.reason_blocked_on', bo) ||
      one(jx.re('idle_rule.parked_re', 'i').test(txt), 'idle_rule.reason_parked', txt) ||
      one(jx.re('idle_rule.clock_re', 'i').test(txt), 'idle_rule.reason_clock', txt);
  },
};

// Where a session's task store is (task_window.store_dir), for every script that reads or writes it, so they never differ (T-1184).
var taskStore = {
  // The handover this session resumed from, per its resume record: {dir, old: the predecessor's session id}, or null.
  resumeRecord: function (sid) {
    if (!ah.settings.bool('task_window.resume_setting')) return null;
    var raw = ah.state.readText(ah.cfg('codex_handover.state_dir') + '/' + ah.cfg('codex_handover.resume_state_prefix') + ho.sanitize(sid) + '.json');
    if (raw === null) return null;
    var r = jx.parse(raw);
    if (r.unsure || r.invalid || !jx.isObj(r.v) || typeof r.v.handoverFile !== 'string' || r.v.handoverFile.indexOf('/') < 0) return null;
    var dir = r.v.handoverFile.slice(0, r.v.handoverFile.lastIndexOf('/')), old = dir.slice(dir.lastIndexOf('/') + 1);
    if (old === '' || old === sid || old.replace(new RegExp(ah.cfg('taskkit.session_id_unsafe'), 'g'), '') !== old) return null;
    return { dir: dir, old: old };
  },
  // The folder's own answer, before the session's one store is chosen. A shell standing in a checkout BELOW the resumed workspace (a git
  // worktree of it) that holds no store of this session or of its predecessor uses the store of the handover's root.
  here: function (cwd, sid) {
    var root = ah.project.repoRoot(cwd), rec = root === null ? null : taskStore.resumeRecord(sid);
    if (rec === null) return root;
    var dir = root + '/' + ah.cfg('task_window.store_dir').join('/') + '/';
    if (ah.fs.kind(dir + sid + '.json') !== null || ah.fs.kind(dir + rec.old + '.json') !== null) return root;
    var top = ah.project.repoRoot(rec.dir);
    return top !== null && root.indexOf(top + '/') === 0 ? top : root;
  },
  // The main checkout of the repository `root` is a linked worktree of, else `root` itself. A removed worktree takes its files with it,
  // so a session's list is never kept in one.
  mainCheckout: function (root) {
    var g = ah.cfg('task_window.git_layout'), entry = ah.cfg('taskkit.git_entry'), raw = ah.fs.readText(root + '/' + entry, g.link_max_bytes);
    if (raw === null || raw.indexOf(g.link_prefix) !== 0) return root;
    var dir = ah.path.resolve(root, raw.slice(g.link_prefix.length).trim()), common = ah.fs.readText(dir + '/' + g.common_file, g.link_max_bytes);
    if (common === null) return root;
    var abs = ah.path.resolve(dir, common.trim()), tail = '/' + entry;
    return abs.length > tail.length && abs.slice(-tail.length) === tail && ah.fs.isDir(abs) ? abs.slice(0, -tail.length) : root;
  },
  // The linked worktrees of the main checkout `main`.
  linked: function (main) {
    var g = ah.cfg('task_window.git_layout'), dir = main + '/' + ah.cfg('taskkit.git_entry') + '/' + g.worktrees_dir, names = ah.fs.readdir(dir), out = [];
    (names || []).slice(0, g.worktrees_max).forEach(function (n) {
      var raw = ah.fs.readText(dir + '/' + n + '/' + g.back_file, g.link_max_bytes);
      if (raw === null) return;
      var link = ah.path.resolve(dir + '/' + n, raw.trim()), tail = '/' + ah.cfg('taskkit.git_entry');
      if (link.slice(-tail.length) === tail && ah.fs.kind(link) !== null) out.push(link.slice(0, -tail.length));
    });
    return out;
  },
  pinRel: function (sid) { return text.render(ah.cfg('task_window.root_rel'), { sid: sid }); },
  // The folder the session's store was first written in, while it is still a project root; else null.
  pinned: function (sid) {
    var raw = ah.state.readText(taskStore.pinRel(sid)), root = raw === null ? '' : raw.trim();
    return root.charAt(0) === '/' && tk.storeLive(root, ah.home()) ? root : null;
  },
  // A home without a git entry is not pinned: the native list cannot be kept in step with a store there, so a repository takes over.
  pin: function (sid, root) {
    if (taskStore.pinned(sid) !== null || ah.fs.kind(root + '/' + ah.cfg('taskkit.git_entry')) === null) return;
    try { ah.state.writeAtomic(taskStore.pinRel(sid), root + '\n'); } catch (e) { /* the next write tries again */ }
  },
  // The root whose store the native list was last projected from (its owner file), else null: another store would be refused there.
  claimed: function (sid) {
    var tail = '/' + ah.cfg('task_window.store_dir').join('/') + '/' + sid + '.json', out = null;
    tk.storeDirs(ah.home(), sid).forEach(function (d) {
      var raw = ah.fs.readText(d + '/' + ah.cfg('task_window.native_owner_file'), ah.cfgNum('task_window.store_max_bytes'));
      if (out === null && raw !== null && raw.slice(-tail.length) === tail && ah.fs.kind(raw) !== null) out = raw.slice(0, -tail.length);
    });
    return out;
  },
  // The project root whose store a call from `cwd` uses, else null: ONE per session, the same from every folder. A session's own list
  // keeps the root its store was first written in. A `shared` list (a named or pointed-to list other sessions use) is never pinned: it
  // stays with the repository of the calling folder, so two projects never share one store. A list claimed by a store in a linked worktree
  // goes to the main checkout like every other (tasksProjectNative takes the claim over; the worktree's rows are merged).
  root: function (cwd, sid, shared) {
    var pin = shared ? null : taskStore.pinned(sid);
    if (pin !== null) return pin;
    var here = taskStore.here(cwd, sid);
    if (here === null) return null;
    var claimed = shared ? null : taskStore.claimed(sid);
    return taskStore.mainCheckout(claimed === null ? here : claimed);
  }
};

var tk = {
  // A TUI in an Orca pane has its own task list. Only apply the Orca mode to
  // chat, even when the pane inherited its parent chat's session id.
  hostMode: function (hm) {
    var h = null;
    try {
      h = ah.harness.name();
      if (h === ah.cfg('auto_rotate.harness') &&
          (!ah.harness.envIdentity(ah.cfg('harness.field_session_id')) ||
           ah.harness.envIdentity(ah.cfg('harness.field_terminal_handle')))) h = null;
    } catch (e) { h = null; }
    var m = typeof h === 'string' && typeof hm[h] === 'string' ? hm[h] : hm.default;
    return m === 'off' || m === 'block' ? m : 'note';
  },
  // `String(x).replace(/[^A-Za-z0-9_.-]/g, '_')`, one underscore per UTF-16 unit.
  safeKey: function (s) { return String(s).replace(/[^A-Za-z0-9_.-]/g, '_'); },
  // The tasks of a transcript tail ('guard' variant): an array of the engine's task records; a tail the engine cannot read exactly
  // (counted) keeps any known records and carries an uncertainty flag.
  // With a home and a session id the session's task store answers first (the transcript tail of a long session misses the creates, and
  // an old tail disagrees with the store); the transcript is read only when the session has no readable store.
  tasks: function (path, home, sid) {
    var r = tk.tasksOf(home, sid, path, 'guard');
    if (r.unsure) ah.unable('tasks:tail_unsure');
    var tasks = r.unreadable ? [] : (r.tasks || []);
    tasks.unsure = !!r.unsure;
    return tasks;
  },
  // `{tasks, unsure, unreadable, store}` for one session: the store's list when the session has one, else the transcript reconstruction
  // of `variant` ('guard' | 'state'). The one reader the guards share so none of them rebuilds from the transcript while a store exists.
  // `strict` (GH #744, callers that ORDER something from the list): a store with a file the read dropped (unreadable, over the size cap,
  // unparsable, or of an unmodelled shape) or one too big to list is an unknown state, `{unsure: true, unreadable: true}`, never a
  // partial list read as the whole one. Every other caller keeps the lenient read, except that the NAMED list (GH #762) is THE list:
  // when any of its files cannot be read exactly the list is unknown (unsure), never rebuilt from the transcript.
  tasksOf: function (home, sid, path, variant, strict) {
    var gaps = { n: 0, strict: !!strict }, st = tk.storeTasks(home, sid, gaps);
    if (strict && gaps.n > 0) return { tasks: [], unsure: true, unreadable: true, store: true };
    if (gaps.n > 0 && tk.namedList(home) !== null) return { tasks: st === null ? [] : tk.withStore([], st), unsure: true, unreadable: false, store: true };
    if (st !== null) return { tasks: tk.withStore([], st), unsure: false, unreadable: false, store: true };
    if (typeof path !== 'string') return { tasks: [], unsure: false, unreadable: true, store: false };
    var r = ah.transcript.tasks(path, variant, ah.cfgNum('taskstate.tail_bytes'), 0, sid);
    r.store = false;
    return r;
  },
  // The open-task facts of the 'scan' variant (`openTaskIds`, `inProgressCount`) from the store, or null when the session has none. The
  // store carries no priority, so every in-progress task counts (the transcript scan only counts the actionable priorities).
  storeScan: function (home, sid) {
    var st = tk.storeTasks(home, sid);
    if (st === null) return null;
    var ids = [], inProg = 0, prog = [];
    tk.withStore([], st).forEach(function (t) {
      if (!tk.isOpen(t)) return;
      var s = tk.statusLc(t);
      if (ah.cfg('taskstate.in_progress_statuses').indexOf(s) >= 0) { ids.push(t.id); inProg++; prog.push({ id: t.id, content: t.content, owner: t.owner }); } else if (ah.cfg('taskstate.pending_statuses').indexOf(s) >= 0) ids.push(t.id);
    });
    return { openTaskIds: ids, inProgressCount: inProg, inProgress: prog };
  },
  // GH #781: a resumed or shared session keeps its tasks in ANOTHER list; its own directory `own` (under `base`) then holds only a pointer file
  // naming it. The pointer is followed one hop, and only to a valid id whose directory exists; any other pointer leaves the own directory.
  // The ONE resolver every reader of a session's list directory uses (the shared task reader and the R-pair by-id reader).
  followPointer: function (base, own) {
    var ptr = ah.fs.readText(own + '/' + ah.cfg('taskstate.store_pointer_file'), ah.cfgNum('taskstate.store_pointer_max_bytes'));
    var target = typeof ptr === 'string' ? ptr.trim() : '';
    return target !== '' && new RegExp(ah.cfg('taskstate.list_id_re')).test(target) && ah.fs.isDir(base + target) ? base + target : own;
  },
  // The named task list id (taskstate.list_id_env holds a valid id whose store directory exists), else null.
  namedList: function (home) {
    if (!home) return null;
    var id = ah.env.get(ah.cfg('taskstate.list_id_env'));
    if (typeof id !== 'string' || !new RegExp(ah.cfg('taskstate.list_id_re')).test(id)) return null;
    return ah.fs.isDir(home + '/' + ah.cfg('taskstate.store_base').join('/') + '/' + id) ? id : null;
  },
  // The task list in Claude Code's own store for the session (`<home>/<store_base>/<dir name>/<id>.json`): [] for a store directory that lists
  // but holds no readable task (authoritative, no tasks: callers must not fall back to the transcript), or null when there is none or it
  // cannot be read within the bounds. A long session's transcript tail no longer holds the creates, so the store is the source of
  // what is done and open; the transcript's tasks only add what the store does not carry.
  // The directories of a session's task list, in read order and without repeats: the NAMED list alone when it applies, else every
  // candidate of taskstate.store_dir_names (each followed through its pointer file). Claude Code keeps the real list in one of them and a
  // stray sibling may exist beside it (an empty or index-only `session-<8>`), so every reader that asks "what are the session's tasks"
  // reads ALL of them and merges, never the first that exists. `sid` must already be a safe id.
  storeDirs: function (home, sid) {
    var base = home + '/' + ah.cfg('taskstate.store_base').join('/') + '/', named = tk.namedList(home), names = ah.cfg('taskstate.store_dir_names'), dirs = [];
    // A recorded worker owns its session list. An inherited name or shared-list pointer can belong to the Primary.
    var worker = ah.env.get(ah.cfg('cm.env_worker')) && cb.recordedWorker();
    if (!worker && named !== null) return [base + named];
    for (var j = 0; j < names.length; j++) {
      var own = base + text.render(names[j], { sid: sid, sid8: sid.slice(0, 8) });
      var d = worker ? own : tk.followPointer(base, own);
      if (dirs.indexOf(d) < 0) dirs.push(d);
    }
    return dirs;
  },
  // `gaps` (optional `{n, strict}`): `gaps.n` counts what could not be read exactly (a file unreadable, over the cap or not a task record,
  // a directory that exists and cannot be listed, too many files), so a caller can tell a complete list from a partial one; `gaps.strict`
  // makes an unlistable directory end the read (null) instead of trying the next directory.
  // Every candidate directory that lists is read and their tasks are merged by id and subject (list ids restart at 1 per list; the earlier directory of the order wins a clash), so a
  // session whose real list sits beside a stray index-only directory still shows its tasks.
  storeTasks: function (home, sid, gaps) {
    var bad = 0; // files of the directory in hand that could not be read as a task (local: `gaps` is optional)
    var gap = function () { bad++; if (gaps !== null && typeof gaps === 'object') gaps.n = (gaps.n || 0) + 1; };
    if (!home || typeof sid !== 'string' || sid === '' || /[^A-Za-z0-9_-]/.test(sid)) return null;
    var suffix = ah.cfg('taskstate.store_file_suffix'), maxFiles = ah.cfgNum('taskstate.store_max_files'), maxBytes = ah.cfgNum('taskstate.store_file_max_bytes');
    // the NAMED list (taskstate.list_id_env) is where Claude Code writes the session's tasks when it is set and its directory exists: it is
    // THE list, and the session's own `session-<8>` directory is then stale or empty (a read of it would name another list's ids)
    var named = tk.namedList(home), dirs = tk.storeDirs(home, sid), out = [], seen = {}, listed = false;
    for (var i = 0; i < dirs.length; i++) {
      var dir = dirs[i];
      var files = ah.fs.readdir(dir);
      if (files === null) {
        // null is "absent" and also "present but unlistable" (unreadable, not a directory, or over the host's listing cap): a caller that
        // counts gaps must tell them apart, so a directory that exists and cannot be listed (or the named list's) is a gap, never a store
        // the session lacks.
        if (gaps && (named !== null || ah.fs.realpathEx(dir).error !== 'NotFound')) { ah.unable('tasks:store_unlistable'); gap(); if (gaps.strict) return null; }
        continue;
      }
      files = files.filter(function (f) { return f.length > suffix.length && f.slice(-suffix.length) === suffix; });
      if (files.length > maxFiles) { ah.unable('tasks:store_big'); gap(); return null; }
      var here = [];
      bad = 0;
      for (var k = 0; k < files.length; k++) {
        var raw = ah.fs.readText(dir + '/' + files[k], maxBytes);
        if (raw === null) { gap(); continue; }
        var rec;
        try { rec = JSON.parse(raw); } catch (e) { gap(); continue; }
        if (rec === null || typeof rec !== 'object' || (typeof rec.id !== 'string' && typeof rec.id !== 'number') || typeof rec.status !== 'string') { gap(); continue; }
        here.push({
          id: String(rec.id), content: typeof rec.subject === 'string' ? rec.subject : String(rec.id),
          description: typeof rec.description === 'string' ? rec.description : '', status: rec.status,
          owner: typeof rec.owner === 'string' ? rec.owner.trim() : '',
          // only a missing owner is "nobody": any other non-string value (a number, null, an object) is an owner that cannot be read
          ownerUnknown: rec.owner !== undefined && typeof rec.owner !== 'string',
          blockedBy: Array.isArray(rec.blockedBy) ? rec.blockedBy.map(String) : [],
          blockedOn: rec.metadata !== null && typeof rec.metadata === 'object' && typeof rec.metadata.blockedOn === 'string' ? rec.metadata.blockedOn : undefined,
        });
      }
      // a directory whose every file was unreadable is not a proven empty list (an open task may sit in a file the read dropped): it adds
      // nothing and is not a store, so the transcript still answers when no other directory lists; a caller that counts gaps sees them.
      if (here.length === 0 && bad > 0) continue;
      listed = true;
      var fresh = {};
      here.forEach(function (t) { var key = t.id + '\u0000' + t.content; if (!Object.prototype.hasOwnProperty.call(seen, key)) { fresh[key] = true; out.push(t); } });
      Object.keys(fresh).forEach(function (k) { seen[k] = true; }); // only a copy in an EARLIER directory is dropped; two files of one directory stay (the caller reads a repeated id as unclear)
    }
    return listed ? out : null;
  },
  // The store's tasks laid over the transcript's: the store is the list (a task it lacks is gone), and for a task both hold the store
  // gives subject, status, owner and blockers while the transcript keeps its other facts (blockedOn marker, time).
  withStore: function (tasks, store) {
    var byId = {};
    tasks.forEach(function (t) { byId[t.id] = t; });
    return store.map(function (s) {
      var t = byId[s.id] || { id: s.id, priority: null, subjectUpdated: false, sinceMs: null };
      t.content = s.content; t.description = t.description || s.description; t.status = s.status; t.owner = s.owner; t.ownerUnknown = s.ownerUnknown; t.blockedBy = s.blockedBy;
      if (s.blockedOn !== undefined) t.blockedOn = s.blockedOn;
      t.unknown = null; t.blockUnknown = false;
      return t;
    });
  },
  statusLc: function (t) { return (t.status || '').toLowerCase(); },
  // The backlog line (`T-∞ Backlog: …`, task_window.backlog_re) is an index of the backlog, not work: never an open task while the task
  // window is on (GH #982).
  isOpen: function (t) { return ah.cfg('taskstate.open_statuses').indexOf(tk.statusLc(t)) >= 0 && !tk.isBacklogLine(t); },
  isBacklogLine: function (t) {
    return !!t && typeof t.content === 'string' && jx.re('task_window.backlog_re').test(t.content) && ah.settings.bool('task_window.setting');
  },
  isDone: function (t) { return ah.cfg('taskstate.done_statuses').indexOf(tk.statusLc(t)) >= 0; },
  // The blockedOn marker as the owner-blocked test reads it: a string trimmed and lowercased, else empty.
  blockedOnText: function (t) { return typeof t.blockedOn === 'string' ? t.blockedOn.trim().toLowerCase() : ''; },
  // The task's blockedOn reason names the owner or a human ("owner", "NEEDS OWNER: x", "owner: deferred until y"): ah.ownerNamed, the
  // matcher the agent tracker shares (GH #959), never an exact-value compare.
  ownerHeld: function (t) { return ah.ownerNamed(t.blockedOn); },
  // The agent rows every Stop gate reads task coverage from (#844: one source, so the idle-tasks check and the no-stop hold cannot
  // disagree): the transcript scan's running agents (`scan`, ah.transcript.agents: id, description, spawnInput, shellKind) with the
  // tracker's liveness, then every tracker row (`tracked`, ah.transcript.trackedAgents) by id and name. `scan` null or unsure: none.
  coverRows: function (scan, tracked) {
    var t = Array.isArray(tracked) ? tracked : [];
    // an idle teammate (alive between turns, tracker state "done") is attended: the work it owns has somebody on it
    var liveOf = function (id) { var l = ah.transcript.trackedLiveness(id, t); return l !== true && ah.transcript.trackedCovers(id, t) ? true : l; };
    var rows = (scan === null || scan === undefined || scan.unsure ? [] : scan.rows || []).map(function (r) {
      r.live = liveOf(r.id);
      r.scanned = true; // the transcript itself shows it running (its liveness may still be unknown to the tracker)
      return r;
    });
    t.forEach(function (r) { rows.push({ id: r.id, description: r.name, kind: r.kind, live: liveOf(r.id) }); });
    return rows;
  },
  // The task waits on a native blocker (blockedBy) that is itself still open in `tasks`: it cannot be worked yet, so nobody is idle on it.
  // One source for the idle-gate, the task guard and the no-stop hold (#844: they cannot disagree).
  openBlocked: function (t, tasks) {
    return (t.blockedBy || []).some(function (id) { return tasks.some(function (o) { return String(o.id) === String(id) && tk.isOpen(o); }); });
  },
  // The rows whose agent `owner` names: its id, its whole description, the name it was launched with, or (owner at least
  // task_guard.owner_match_min long) a part of its description. The orchestrator itself (task_guard.coordinator_owner_re) names none.
  matchingOwners: function (owner, rows) {
    var o = (owner || '').trim().toLowerCase();
    if (!o || rows === null || rows === undefined || jx.re('task_guard.coordinator_owner_re', 'i').test(o)) return [];
    var min = ah.cfgNum('task_guard.owner_match_min'), nameKey = ah.cfg('task_guard.owner_name_key');
    return rows.filter(function (r) {
      var id = String(r.id || '').toLowerCase(), d = String(r.description || '').toLowerCase();
      var nm = jx.isObj(r.spawnInput) && typeof r.spawnInput[nameKey] === 'string' ? r.spawnInput[nameKey].trim().toLowerCase() : '';
      return o === id || (d !== '' && o === d) || (nm !== '' && o === nm) || (o.length >= min && d.indexOf(o) >= 0);
    });
  },
  liveOwner: function (owner, rows) { return tk.matchingOwners(owner, rows).some(function (r) { return r.live === true; }); },
  // A row a Stop hold may treat as running: the tracker says live, or the transcript shows it running and the tracker does not say it
  // ended (an in-process teammate the tracker has no row for). Holding a stop is only an order to keep working: unknown is covered.
  runningOrUnknown: function (r) { return r.live === true || (r.scanned === true && r.live !== false); },
  attendedOwner: function (owner, rows) { return tk.matchingOwners(owner, rows).some(tk.runningOrUnknown); },
  // ---- GH #1277: ONE reading of "which live agents own no task", shared by task-pair-guard (Stop) and tasklist-hygiene (the pair create), so
  // the two guards cannot disagree on who is unpaired: pairRows (the launched agents and their names), pairAdopt (an agent whose description
  // starts with `#<id>` of an unowned task owns it), pairStoreRows (parked backlog rows) and pairFacts (the pairing by launch name).
  // The pairing key of an owner or an agent name: control characters and white space runs read as one space, trimmed, case-insensitive.
  pairLc: function (s) { return tk.oneLine(String(s === undefined || s === null ? '' : s), Number.MAX_SAFE_INTEGER).toLowerCase(); },
  // The key of a name in a lookup table: prefixed, so no name (`__proto__`, `constructor`, ...) can be an inherited member of the table.
  pairKey: function (s) { return 'n:' + tk.pairLc(s); },
  // The launch name of an Agent/Task call input in the form every message shows ('' when there is none).
  pairName: function (inp) {
    var v = inp !== null && typeof inp === 'object' && !Array.isArray(inp) ? inp[ah.cfg('task_guard.owner_name_key')] : undefined;
    return typeof v === 'string' ? tk.oneLine(v, Number.MAX_SAFE_INTEGER) : '';
  },
  // The loose reading of an owner without the launch name: the agent's id, its whole description or a description substring of at least
  // task_guard.owner_match_min characters.
  pairLoose: function (owner, row) {
    var o = tk.pairLc(owner), id = tk.pairLc(row.id), d = tk.pairLc(row.description);
    return o === id || (d !== '' && o === d) || (o.length >= ah.cfgNum('task_guard.owner_match_min') && d.indexOf(o) >= 0);
  },
  pairRules: function () {
    var inProgress = ah.cfg('taskstate.in_progress_statuses');
    return {
      coordinator: function (owner) { return new RegExp(ah.cfg('task_guard.coordinator_owner_re'), 'i').test(owner); },
      loose: tk.pairLoose,
      // F3 speaks only for an in-progress task; a task in another open status that names the agent loosely does not attend it (F2 fires)
      inProgress: function (t) { return inProgress.indexOf(tk.statusLc(t)) >= 0; },
    };
  },
  // The reference of an Agent/Task call's description (a bounded LINEAR scan, no regex): skip leading characters of pair_rule.ref_lead_chars,
  // then pair_rule.ref_sigil, then a run of ASCII digits, then the end of the FULL description or a character of pair_rule.ref_end_chars.
  // Only the first pair_rule.description_scan_max characters are read. {id} the digits; {none: true} the description has no leading reference;
  // {unclear: true} it starts like one but the scan cannot be sure (the first token lies at or after the scan limit, the digits touch the end
  // of the scan window so a cut may have made them, or anything but the end/a delimiter follows them): denied. A leading no-break space, byte
  // order mark or zero-width character is not in ref_lead_chars: such a description has no reference (denied), never a guessed one.
  pairRef: function (inp) {
    var d = (inp !== null && typeof inp === 'object' && !Array.isArray(inp)) && typeof inp.description === 'string' ? inp.description : '';
    var cap = ah.cfgNum('pair_rule.description_scan_max'), lead = ah.cfg('pair_rule.ref_lead_chars'), sigil = ah.cfg('pair_rule.ref_sigil');
    var ends = ah.cfg('pair_rule.ref_end_chars'), len = d.length, win = Math.min(len, cap), i = 0;
    while (i < win && lead.indexOf(d.charAt(i)) >= 0) i++;
    if (i >= len) return { none: true }; // nothing but leading characters
    if (i >= cap) return { unclear: true }; // the first token lies beyond what is scanned
    if (d.charAt(i) !== sigil) return { none: true };
    var j = i + 1;
    while (j < win && d.charCodeAt(j) >= 48 && d.charCodeAt(j) <= 57) j++;
    if (j === i + 1) return { none: true }; // a sigil with no digits
    if (j >= cap && j < len) return { unclear: true }; // the digit run reaches the end of the window: more digits may follow
    if (j < len && ends.indexOf(d.charAt(j)) < 0) return { unclear: true }; // `#400a`, `#400,#401`, `#400#401`
    return { id: d.slice(i + 1, j) };
  },
  // GH #794: the task a leading `#<id>` of an agent's description names is that agent's task. With guards.pairRuleByTaskId on, an open task with
  // no owner that a live named agent's description names reads as owned by that agent's name (the first agent that names it; a task already
  // owned stays as it is). Returns the tasks with that owner filled in (copies; the list given is not changed). `agents`: [{description, name}].
  pairAdopt: function (tasks, agents) {
    if (!ah.settings.bool('pair_rule.sw_by_id')) return tasks;
    var taken = {}, byId = {};
    tasks.forEach(function (t) { if (tk.pairLc(t.owner) === '') byId['i:' + t.id] = t; });
    agents.forEach(function (a) {
      if (a.name === '') return;
      var ref = tk.pairRef({ description: a.description });
      var t = ref.id !== undefined ? byId['i:' + ref.id] : undefined;
      if (t !== undefined && taken['i:' + t.id] !== true) taken['i:' + t.id] = a.name;
    });
    return tasks.map(function (t) { return taken['i:' + t.id] === undefined ? t : Object.assign({}, t, { owner: taken['i:' + t.id] }); });
  },
  // The launched agents of the transcript with their launch name and liveness: [{id, description, name, live}] (null when unreadable). Only
  // agents whose Agent/Task launch was seen count: adopted rows (a task_status attachment: a Workflow agent, a background shell) carry no
  // launch input and are left out. A name below pair_rule.name_min_chars is no name when pair_rule.sw_by_id is on.
  pairRows: function (p) {
    var own = ah.transcript.agents(p.transcript_path);
    if (own === null || own.unsure) return null;
    var tracked = ah.transcript.trackedAgents(p), out = [];
    own.rows.forEach(function (r) {
      if (r.adopted === true || r.spawnInput === null || typeof r.spawnInput !== 'object' || Array.isArray(r.spawnInput)) return;
      out.push({ id: String(r.id || ''), description: String(r.description || ''), name: tk.pairName(r.spawnInput), live: ah.transcript.trackedLiveness(r.id, tracked) });
    });
    if (ah.settings.bool('pair_rule.sw_by_id')) out.forEach(function (r) { if (r.name.length < ah.cfgNum('pair_rule.name_min_chars')) r.name = ''; });
    return out;
  },
  // GH #1331: may session state live under `root`? The host writes to a root only when it is the home directory or holds a git entry
  // (`state.dead_root` otherwise), so a working folder with neither has NO task store: the task guards then fail open instead of blocking
  // on a save that can never happen.
  storeLive: function (root, home) {
    if (typeof root !== 'string' || root === '') return false;
    if (typeof home !== 'string' || home === '') return true;
    if (root === home) return true;
    var a = ah.fs.realpath(root), b = ah.fs.realpath(home);
    if (a !== null && b !== null && a === b) return true;
    return ah.fs.kind((root === '/' ? '' : root) + '/' + ah.cfg('taskkit.git_entry')) !== null;
  },
  // GH #1331: the per-session stamp the task window leaves when it refuses a TaskCreate because the task could not be saved (the actions of
  // task_window.refused_actions), naming the agent the create was for (its `owner` input). The pair guard reads it so that agent, short of a
  // task only because of that refusal, is not held on `owns no task`. The state-relative path, or null for an unusable session id.
  refusedRel: function (session) {
    var s = typeof session === 'string' ? session : '';
    if (s === '' || s.replace(new RegExp(ah.cfg('taskkit.session_id_unsafe'), 'g'), '') !== s) return null;
    return text.render(ah.cfg('task_window.refused_rel'), { sid: s });
  },
  refusedSet: function (session, agent) {
    var rel = tk.refusedRel(session), name = tk.pairLc(agent);
    if (rel === null || name === '') return false;
    try { return ah.state.writeAtomic(rel, JSON.stringify({ at: ah.clock.now(), agent: name })) === true; } catch (e) { return false; }
  },
  refusedClear: function (session) {
    var rel = tk.refusedRel(session);
    if (rel === null) return;
    try { if (ah.state.readText(rel) !== null) ah.state.remove(rel); } catch (e) { /* no stamp to clear */ }
  },
  // The agent (pairing key) whose latest TaskCreate was refused less than task_window.refused_ttl_ms ago, or null.
  refusedAgent: function (session) {
    var rel = tk.refusedRel(session);
    if (rel === null) return null;
    var raw = null, rec = null;
    try { raw = ah.state.readText(rel); rec = raw === null ? null : JSON.parse(raw); } catch (e) { return null; }
    if (rec === null || typeof rec !== 'object' || typeof rec.agent !== 'string' || rec.agent === '' || typeof rec.at !== 'number') return null;
    return ah.clock.now() - rec.at < ah.cfgNum('task_window.refused_ttl_ms') ? rec.agent : null;
  },
  // The rows of the session's task-window store that wait in the backlog (or blocked) under an owner, as open tasks the pairing counts
  // (pair_rule.sw_backlog): a parked task is not a missing one. `st`: the parsed store; `session`: the asking session (a row another session
  // created is not this session's pairing).
  pairStoreRows: function (st, session) {
    if (!ah.settings.bool('pair_rule.sw_backlog') || st === null || typeof st !== 'object' || !Array.isArray(st.tasks)) return [];
    var states = ah.cfg('task_window.states'), out = [];
    st.tasks.forEach(function (it) {
      if (it === null || typeof it !== 'object' || it.archived === true || it.recoveryStore || (it.state !== states.backlog && it.state !== states.blocked)) return;
      if (typeof it.createdBy === 'string' && it.createdBy !== session) return;
      var owner = typeof it.owner === 'string' ? it.owner.trim() : '';
      if (owner === '') return;
      out.push({
        id: ah.cfg('pair_rule.backlog_id_prefix') + String(it.n),
        content: text.render(ah.cfg('task_window.subject_form'), { n: String(it.n), p: String(it.p), title: String(it.title || '') }),
        status: ah.cfg('taskstate.open_statuses')[0], owner: owner,
      });
    });
    return out;
  },
  // ---- the pairing: a pure function of (tasks, agents) ----
  // Pairing is by agent NAME, as a multiset: an open task owned by a name pairs with ONE live agent of that name and a live agent with ONE
  // task of its name (a name's pairs = min(tasks owned by it, live agents launched with it); tasks and agents are matched one to one, the
  // surplus of either side is the unpaired rest). A name is compared by prgLc. What is left over:
  //   f2: per name, the live agents with no task of their name left (n of them), after the loose attendance below;
  //   f3: the in-progress tasks whose owner is not any named agent's name but loosely names a live agent (its id or description): the owner
  //       must become that agent's name. A task that names an agent of its launch name (live or not, whatever its liveness) is never f3;
  //       a coordinator-like owner never matches loosely (an agent literally named like it pairs by name, above).
  // An f3 task attends an unpaired agent (fixing the task pairs it), by a maximum matching of the f3 tasks onto the unpaired agents, so a
  // block's stated step (TaskUpdate owner to the listed name, TaskCreate/TaskUpdate one task per listed agent) always clears it: the next
  // Stop over the fixed list is clean. Open tasks with no owner, surplus tasks and owners naming no live agent are not this check's facts.
  // tasks: [{id, owner, status}] (open tasks); agents: [{id, description, name, live}] (live: true | false | null = unknown);
  // The rules are tk.pairRules(). Returns {f2: [{name, n, agents, owned}], f3: [{task, row}]}.
  pairFacts: function (tasks, agents) {
    var rules = tk.pairRules();
    // Every map below is keyed by tk.pairKey (a prefixed name), never by the bare name: a name is data, and a plain object resolves `__proto__` and
    // `constructor` to inherited members (a throw in `.push`, or a phantom count), so no name may ever be a bare property key.
    var seenId = {}, rows = [], known = {}, live = [];
    agents.forEach(function (r) {
      if (r.name === '') return; // an unnamed agent cannot be paired (the spawn check's fact)
      if (r.id !== '') { if (seenId['id:' + r.id] === true) return; seenId['id:' + r.id] = true; } // one agent seen twice is one agent
      rows.push(r);
      known[tk.pairKey(r.name)] = true;
      if (r.live === true) live.push(r);
    });
    var taskCount = {}, byName = {}, names = [];
    tasks.forEach(function (t) { var k = tk.pairKey(t.owner); if (tk.pairLc(t.owner) !== '') taskCount[k] = (taskCount[k] || 0) + 1; });
    live.forEach(function (r) {
      var k = tk.pairKey(r.name);
      if (byName[k] === undefined) { byName[k] = []; names.push(k); }
      byName[k].push(r);
    });
    var slots = []; // one per unpaired agent: the name key it belongs to
    names.forEach(function (k) { for (var i = byName[k].length - (taskCount[k] || 0); i > 0; i--) slots.push(k); });
    var cand = []; // the f3 tasks with the names of the live agents each loosely names
    tasks.forEach(function (t) {
      if (tk.pairLc(t.owner) === '' || known[tk.pairKey(t.owner)] === true || rules.coordinator(t.owner) || !rules.inProgress(t)) return;
      var near = live.filter(function (r) { return rules.loose(t.owner, r); });
      if (near.length > 0) cand.push({ task: t, near: near });
    });
    var slotOf = []; // slot -> index of the f3 task attending it (-1 free)
    slots.forEach(function () { slotOf.push(-1); });
    function attend(ci, seen) {
      for (var si = 0; si < slots.length; si++) {
        if (seen[si] === true || !cand[ci].near.some(function (r) { return tk.pairKey(r.name) === slots[si]; })) continue;
        seen[si] = true;
        if (slotOf[si] < 0 || attend(slotOf[si], seen)) { slotOf[si] = ci; return true; }
      }
      return false;
    }
    cand.forEach(function (c, ci) { attend(ci, {}); });
    var left = {}, f3 = [];
    slots.forEach(function (k, si) { if (slotOf[si] < 0) left[k] = (left[k] || 0) + 1; });
    cand.forEach(function (c, ci) {
      var row = c.near[0]; // listed with the agent it attends; an unattending one (its agents are paired) with the first it names
      for (var si = 0; si < slots.length; si++) {
        if (slotOf[si] !== ci) continue;
        for (var j = 0; j < c.near.length; j++) if (tk.pairKey(c.near[j].name) === slots[si]) { row = c.near[j]; break; }
        break;
      }
      f3.push({ task: c.task, row: row });
    });
    // f2: per name, n agents have no task of their name; `agents` live agents bear the name and `owned` open tasks are owned by it (owned > 0:
    // the name has tasks, but fewer than agents, so only a NEW task clears it: changing the owner of a task the name already owns cannot).
    var f2 = [];
    names.forEach(function (k) { if (left[k] > 0) f2.push({ name: byName[k][0].name, n: left[k], agents: byName[k].length, owned: taskCount[k] || 0 }); });
    return { f2: f2, f3: f3 };
  },
  // A live background shell or Monitor among the rows (the transcript scan's shellKind; a tracker job row is kind
  // agent_tracker.guard_job_kind): the work an in-progress task waits on.
  bgLive: function (rows) {
    var job = ah.cfg('agent_tracker.guard_job_kind');
    return (rows || []).some(function (r) { return (typeof r.shellKind === 'string' && r.shellKind !== '' && r.live !== false) || (r.kind === job && r.live === true); });
  },
  // A background Agent the transcript shows running: a scanned row that is no shell and no named teammate. One resumed by SendMessage
  // counts even where the tracker still holds the stop that came before the resume (a finished agent is no longer in the scan's rows).
  agentRuns: function (rows) {
    return (rows || []).some(function (r) {
      return r.scanned === true && !r.shellKind && r.teammate !== true && (r.live !== false || typeof r.resumedAtMs === 'number');
    });
  },
  // The task's blockedOn reason names a live agent row (its id or launch name, or a description of at least
  // task_guard.owner_match_min characters): it waits on in-flight work, not on this session.
  blockedOnLive: function (t, rows) {
    var b = tk.blockedOnText(t), min = ah.cfgNum('task_guard.owner_match_min'), nameKey = ah.cfg('task_guard.owner_name_key');
    if (b === '') return false;
    return (rows || []).some(function (r) {
      if (!tk.runningOrUnknown(r)) return false;
      var nm = jx.isObj(r.spawnInput) && typeof r.spawnInput[nameKey] === 'string' ? r.spawnInput[nameKey].trim().toLowerCase() : '';
      return [String(r.id || '').toLowerCase(), nm, String(r.description || '').toLowerCase()].some(function (k) { return k.length >= min && b.indexOf(k) >= 0; });
    });
  },
  // oneLine: control characters become spaces, white space runs collapse, the text is trimmed and cut to `max` UTF-16 units with an
  // ellipsis; a cut through a surrogate pair drops the half pair (a Rust string cannot hold one).
  oneLine: function (s, max) {
    var o = jx.replaceAll(ah.cfg('taskkit.control_chars'), '', s, ' ').replace(/\s+/g, ' ').trim();
    if (o.length > max) {
      var cut = o.slice(0, max), last = cut.charCodeAt(cut.length - 1);
      if (last >= 0xd800 && last <= 0xdbff) { ah.unable('oneline:pair_cut'); cut = cut.slice(0, -1); }
      return cut.replace(/\s+$/, '') + ah.cfg('taskkit.ellipsis');
    }
    return o;
  },
  // Tasks whose status is unknown, and open tasks whose block state could not be established.
  unknownIds: function (tasks) {
    return tasks.filter(function (t) { return t.status === null || (tk.isOpen(t) && t.blockUnknown); }).map(function (t) { return t.id; });
  },
  // The unknown-state note and the write that goes with saying it: {note, write: function () -> note|''}. A note file of a shape the
  // script does not model is read as absent (counted); the next write replaces it.
  unknownNote: function (tasks, home, sessionId, tag) {
    var none = { note: '', write: function () { return ''; } };
    var ids = tk.unknownIds(tasks);
    if (ids.length === 0) return none;
    var count = ids.length;
    ids.sort();
    var hash = ah.sha1(ids.join('\u0000'));
    var dir = ah.cfg('paths.base_dir'), prefix = ah.cfg('taskstate.unknown_file_prefix');
    var rel = dir + '/' + prefix + '-' + tag + '-' + tk.safeKey(sessionId || 'nosession') + '.json';
    var lastHash = '', lastN = 0;
    var f = jx.read(home + '/' + rel);
    if (f.big) ah.unable('unknown_note:file_big');
    if (f.text !== undefined) {
      var r = jx.parse(f.text.trim());
      if (r.unsure) ah.unable('unknown_note:parse_unsure');
      else if (!r.invalid && r.v !== null && typeof r.v === 'object') {
        var h = r.v.hash;
        if (h) { if (typeof h === 'object') ah.unable('unknown_note:hash_shape'); else lastHash = String(h); }
        var n = r.v.n;
        if (n !== null && n !== undefined && typeof n === 'object') ah.unable('unknown_note:n_shape');
        else lastN = Number(n) || 0;
      }
    }
    if (lastHash === hash || lastN >= ah.cfgNum('taskstate.unknown_max_notes')) return none;
    var note = text.render(ah.cfg('taskstate.unknown_note_text'), { n: count });
    return {
      note: note,
      write: function () {
        if (!ah.state.writeAtomic(rel, JSON.stringify({ hash: hash, n: lastN + 1 }))) return '';
        ah.state.prune(prefix, rel.slice(rel.lastIndexOf('/') + 1));
        return note;
      },
    };
  },
  // The DevSwarm app database file `companion/lib/devswarm-app-db.js` names, or null when there is none.
  appDbPath: function (home) {
    var over = (ah.env.get(ah.cfg('task_guard.app_db_env')) || '').trim();
    if (over) return over.toLowerCase() !== ah.cfg('task_guard.app_db_off') ? over : null;
    if (!home) return null;
    var base;
    var plat = ah.platform();
    if (plat === 'macos') base = home + '/' + ah.cfg('task_guard.app_db_darwin_dir').join('/');
    else if (plat === 'linux') {
      var x = ah.env.get(ah.cfg('task_guard.app_db_xdg_env'));
      base = x ? x : home + '/' + ah.cfg('task_guard.app_db_linux_config');
    } else return null;
    return base + '/' + ah.cfg('task_guard.app_db_file').join('/');
  },
  // True when the DevSwarm app database file exists (without it the answers below are fixed: no record, nothing live).
  appDbPresent: function (home) { var p = tk.appDbPath(home); return p !== null && ah.fs.isFile(p); },
  // An owner that names an Orca worker's dispatch (task_guard.worker_id_re) which this chat started and which has not finished: attended. Read
  // from the chat's own transcript, no Orca call: the answer of the start (a new worker, or a follow-up sent to one) and what ends it (the
  // worker's final report, a stop by the lead, a follow-up that replaced it, a look that shows it settled). An end is final: more work for the
  // worker gets a new dispatch. After a clear the chat goes on in a new transcript, so a start that is not in this one is looked for in the one
  // the resumed handover names (task_guard.worker_sessions_max back). Unknown, unreadable or older than task_guard.worker_recent_ms: not attended.
  workerAttended: function (owner, transcript, sid) {
    var o = owner || '', m = ah.re.find(ah.cfg('task_guard.worker_id_re'), '', o);
    if (m === null || !transcript) return false;
    var id = o.slice(m[0], m[1]), path = transcript, now = ah.clock.now();
    for (var hop = 0; hop < ah.cfgNum('task_guard.worker_sessions_max'); hop++) {
      var got = tk.workerEvents(id, path);
      if (got === null || got.ended) return false;
      if (got.started !== null) return now - got.started <= ah.cfgNum('task_guard.worker_recent_ms');
      var f = sid ? jx.read(ah.home() + '/' + ah.cfg('paths.base_dir') + '/' + ah.cfg('tasklist_guard.resume_marker_prefix') + sid + '.json') : {}, mark = f.text === undefined ? null : jx.parse(f.text);
      var from = mark !== null && !mark.unsure && !mark.invalid && jx.isObj(mark.v) && typeof mark.v.handoverFile === 'string' ? mark.v.handoverFile.split('/') : [];
      var prev = from.length > 1 ? from[from.length - 2] : '';
      if (!new RegExp('^[A-Za-z0-9-]+$').test(prev) || prev === sid || path.indexOf(sid) < 0) return false;
      path = path.slice(0, path.lastIndexOf('/') + 1) + prev + path.slice(path.lastIndexOf('.'));
      sid = prev;
    }
    return false;
  },
  // {started: ms of the start's answer or null, ended} of dispatch `id` in one transcript (Claude rows or a Codex rollout), null when unreadable.
  workerEvents: function (id, path) {
    var lines = ah.fs.tailLines(path, ah.cfgNum('task_guard.worker_window_bytes'), true, ah.cfg('task_guard.worker_needles'));
    if (lines === null) return null;
    var cmds = {}, got = { started: null, ended: false };
    var has = function (key, t) { return ah.re.test(ah.cfg(key), '', t); };
    var command = function (call, cmd) {
      cmds[call] = cmd;
      if (cmd.indexOf(id) >= 0 && has('task_guard.worker_stop_re', cmd)) got.ended = true;
    };
    var result = function (call, out, at) {
      var cmd = cmds[call] || '', t = (typeof out === 'string' ? out : JSON.stringify(out) || '').replace(/\\+"/g, '"');
      if (t.indexOf(id) < 0) return;
      var start = has('task_guard.worker_start_re', cmd), look = has('task_guard.worker_look_re', cmd);
      if (has('task_guard.worker_list_re', cmd)) ah.re.findAll(ah.cfg('task_guard.worker_row_re'), '', t).forEach(function (r) {
        var row = t.slice(r[0], r[1]), first = ah.re.find(ah.cfg('task_guard.worker_answer_id_re'), '', row);
        if (first !== null && row.slice(first[0], first[1]).indexOf('"' + id + '"') >= 0 && has('task_guard.worker_settled_re', row)) got.ended = true;
      });
      if (!start && !look) return;
      var cuts = ah.re.findAll(ah.cfg('task_guard.worker_answer_re'), '', t);
      cuts.forEach(function (c, i) {
        var piece = t.slice(c[0], i + 1 < cuts.length ? cuts[i + 1][0] : t.length), own = ah.re.findAll(ah.cfg('task_guard.worker_answer_id_re'), '', piece).map(function (r) { return piece.slice(r[0], r[1]); });
        // a list of workers is no answer to a start
        if (own.some(function (x) { return x.indexOf('dispatchId') >= 0 && x !== own.filter(function (y) { return y.indexOf('dispatchId') >= 0; })[0]; })) return;
        if (start && own.some(function (x) { return x.indexOf('followUpOf') >= 0 && x.indexOf('"' + id + '"') >= 0; })) got.ended = true;
        if (!own.some(function (x) { return x.indexOf('dispatchId') >= 0 && x.indexOf('"' + id + '"') >= 0; })) return;
        if (has('task_guard.worker_settled_re', piece)) got.ended = true;
        else if (start && isFinite(at) && has('task_guard.worker_started_re', piece)) got.started = at;
      });
    };
    // a message Orca delivered: the whole prompt opens with its banner; each banner starts one message
    var mail = function (t) {
      var cuts = ah.re.findAll(ah.cfg('task_guard.worker_banner_re'), '', t);
      if (!cuts.length || t.slice(0, cuts[0][0]).trim() !== '') return;
      cuts.forEach(function (c, i) {
        if (t.slice(c[0], c[1]).indexOf(ah.cfg('task_guard.worker_done_kind')) >= 0 && t.slice(c[1], i + 1 < cuts.length ? cuts[i + 1][0] : t.length).indexOf('"dispatchId":"' + id + '"') >= 0) got.ended = true;
      });
    };
    var said = function (c) { return typeof c === 'string' ? c : Array.isArray(c) ? c.map(function (b) { return b && typeof b.text === 'string' ? b.text : ''; }).join('\n') : ''; };
    for (var i = 0; i < lines.length && !got.ended; i++) {
      var e;
      try { e = JSON.parse(lines[i]); } catch (x) { continue; }
      if (!jx.isObj(e)) continue;
      var at = Date.parse(e.timestamp), c = jx.isObj(e.message) ? e.message.content : null, p = jx.isObj(e.payload) ? e.payload : null;
      if ((e.type === 'assistant' || e.type === 'user') && Array.isArray(c)) {
        c.forEach(function (b) {
          if (!jx.isObj(b)) return;
          if (b.type === 'tool_use' && jx.isObj(b.input) && typeof b.input.command === 'string') command(b.id, b.input.command);
          else if (b.type === 'tool_result' && b.is_error !== true) result(b.tool_use_id, typeof b.content === 'string' ? b.content : said(b.content), at);
        });
      }
      if (e.type === 'user') mail(said(c));
      else if (e.type === 'attachment' && jx.isObj(e.attachment)) mail(said(e.attachment.prompt));
      else if (p !== null && p.call_id !== undefined && p.output === undefined) command(p.call_id, String(p.arguments || p.input || '').replace(/\\n/g, '\n'));
      else if (p !== null && p.call_id !== undefined) result(p.call_id, p.output, at);
      else if (p !== null && p.role === 'user') mail(said(p.content));
    }
    return got;
  },
  // `devswarmChildAttended(owner)`: true only when `owner` (a workspace id, branch or title) names a workspace the app database shows
  // live. A blank, coordinator-like or unknown owner, an archived workspace and an unreadable database all answer false.
  childAttended: function (owner, self) {
    var o = (owner || '').trim();
    if (!o || jx.re('task_guard.coordinator_owner_re', 'i').test(o)) return false;
    var id = o.replace(jx.re('task_guard.workspace_prefix_re', 'i'), '').trim();
    if (tk.laneAttended(id, self)) return true;
    if (!id || !tk.appDbPresent(ah.home())) return false;
    var verdict = ah.mesh.appArchived(id, '', false).verdict; // null (no verdict, or one the host cannot give: counted) goes on to the builders list
    if (verdict === false) return true;
    if (verdict === true) return false;
    var all = tk.appBuilders();
    return all !== null && all.some(function (w) { return w.archived === false && (w.branch === id || w.label === id); });
  },
  // An owner that names another live session of the host's registry (agent_tracker.paths.sessions, agent_tracker.registry): an Orca lane or
  // any workspace session. It matches the session's name, its working folder's name, the end of its working path (`repo/name`), or the first task_guard.lane_id_prefix_min characters of one of its ids (task_guard.lane_id_fields) held inside the owner, and counts
  // only while the session's process is in the process table. A dead, unknown or unreadable lane never counts (the task stays unowned);
  // `self` (this session's id) never counts as another lane. Off with task_guard.lane_owner = false.
  laneAttended: function (owner, self) {
    var o = (owner || '').trim().toLowerCase();
    if (!o || ah.cfg('task_guard.lane_owner') !== true || o.length < ah.cfgNum('task_guard.lane_owner_min')) return false;
    var home = ah.home();
    if (!home) return false;
    var dir = home + '/' + ah.cfg('agent_tracker.paths').sessions, names = ah.fs.readdir(dir), f = ah.cfg('agent_tracker.registry'), ext = ah.cfg('agent_tracker.paths').json_ext;
    if (names === null) return false;
    var live = null, idFields = ah.cfg('task_guard.lane_id_fields'), idMin = ah.cfgNum('task_guard.lane_id_prefix_min');
    for (var i = 0; i < names.length; i++) {
      if (names[i].length <= ext.length || names[i].slice(-ext.length) !== ext) continue;
      var raw = ah.fs.readText(dir + '/' + names[i], ah.cfgNum('task_guard.lane_file_max')), v = null;
      try { v = raw === null ? null : JSON.parse(raw); } catch (e) { v = null; }
      if (!jx.isObj(v) || (self && String(v[f.session]) === String(self))) continue;
      var cwd = typeof v[f.cwd] === 'string' ? v[f.cwd].replace(/\/+$/, '').toLowerCase() : '', nm = typeof v[f.name] === 'string' ? v[f.name].trim().toLowerCase() : '';
      var named = nm === o || (cwd !== '' && (cwd === o || cwd.slice(-(o.length + 1)) === '/' + o));
      // an owner such as `orca-lane-<first characters of an id>` holds the start of the session's id (task_guard.lane_id_fields)
      for (var q = 0; q < idFields.length && !named; q++) {
        var sid = typeof v[idFields[q]] === 'string' ? v[idFields[q]].toLowerCase() : '';
        if (sid.length >= idMin && o.indexOf(sid.slice(0, idMin)) >= 0) named = true;
      }
      if (!named) continue;
      if (live === null) { var pl = ah.proc.list(); live = {}; if (pl !== null && Array.isArray(pl.rows)) pl.rows.forEach(function (r) { live[String(r.pid)] = true; }); }
      if (live[String(v[f.pid])] === true) return true;
    }
    return false;
  },
  // The app database's workspaces [{id, archived, branch, label}] (read once per call), or null when there is no readable database.
  appBuilders: function () {
    if (tk.buildersMemo === undefined || tk.buildersGen !== ah.clock.now()) {
      var raw = ahHost.meshAppBuilders();
      tk.buildersMemo = raw === null || raw === undefined ? null : JSON.parse(raw);
      tk.buildersGen = ah.clock.now();
    }
    return tk.buildersMemo;
  },
  // `anyLiveDevswarmChildren()`: the database shows at least one workspace that is not archived.
  anyLiveChildren: function () {
    if (!tk.appDbPresent(ah.home())) return false;
    var all = tk.appBuilders();
    return all !== null && all.some(function (w) { return w.archived !== true; });
  },
};

// ---- shared by task-guard (Stop) and task-tracker (UserPromptSubmit): the dispatch demand --------------------------------------------
// The cap, the per-task cover, the label: `lib/dispatch-demand.js` (`evaluate`, `label`). `wantProven` also computes the Stop block's
// proven count (it reads output-file times); the per-turn line does not.
tk.lastActivity = function (r) {
  var act = NaN, vs = [r.launchedAtMs, r.resumedAtMs === null || r.resumedAtMs === undefined ? NaN : r.resumedAtMs, r.lastSeenMs];
  vs.forEach(function (v) { if (typeof v === 'number' && isFinite(v) && (isNaN(act) || v > act)) act = v; });
  if (r.outputFile) {
    if (r.outputFile.charAt(0) !== '/') ah.unable('lastactivity:relative_output'); // Node resolves it against its own directory; here it is not read
    else {
      var m = ah.fs.mtimeMs(r.outputFile);
      if (m !== null && isFinite(m) && (isNaN(act) || m > act)) act = m;
    }
  }
  return act;
};
tk.cap = function () {
  var v = ah.settings.num('task_guard.max_parallel_setting');
  if (isFinite(v) && v > 0) return Math.floor(v);
  var c = ah.sys.cores();
  if (c === null) { ah.unable('cap:cores_unknown'); c = 0; }
  if (c === 0) c = ah.cfgNum('task_guard.cap_fallback_cores');
  return Math.max(ah.cfgNum('task_guard.cap_floor'), Math.min(ah.cfgNum('task_guard.cap_ceiling'), c - ah.cfgNum('task_guard.cap_reserve')));
};
tk.evaluate = function (actionable, tasks, open, running, now, wantProven) {
  if (running === null) return { fire: false, proven: false, unknown: true, dispatch: [], cap: 0 };
  var cap = tk.cap();
  var known = {}, covered = {}, unmapped = 0, refsOf = [];
  tasks.forEach(function (t) { known[t.id] = true; });
  running.forEach(function (a) {
    var refs = [], re = new RegExp(ah.cfg('task_guard.task_ref_re'), 'g'), m;
    while ((m = re.exec(a.description)) !== null) { if (refs.indexOf(m[1]) < 0 && known[m[1]] === true) refs.push(m[1]); if (m[0].length === 0) re.lastIndex++; }
    if (refs.length === 0) unmapped++;
    refs.forEach(function (id) { covered[id] = true; });
    refsOf.push(refs);
  });
  var inProgress = open.filter(function (t) { return jx.re('task_guard.in_progress_re', 'i').test(t.status || '') && covered[t.id] !== true; }).length;
  var onPending = Math.max(0, unmapped - inProgress);
  var dispatch = actionable.filter(function (t) { return covered[t.id] !== true; });
  var fire = dispatch.length > 0 && dispatch.length > onPending && running.length < cap;
  var maxAgeSetting = ah.settings.num('task_guard.agent_max_age_setting');
  var maxAge = (isFinite(maxAgeSetting) && maxAgeSetting >= 0 ? maxAgeSetting : ah.cfgNum('task_guard.agent_max_age_default_min')) * ah.cfgNum('task_guard.ms_per_minute');
  function earliest() {
    if (dispatch.length === 0) return NaN;
    var min = Infinity;
    for (var i = 0; i < dispatch.length; i++) {
      var s = dispatch[i].sinceMs;
      if (s === 'unsure') { ah.unable('evaluate:since_unsure'); return NaN; }
      if (typeof s !== 'number' || !isFinite(s)) return NaN;
      min = Math.min(min, s);
    }
    return min;
  }
  if (!wantProven) return { fire: fire, proven: false, unknown: false, dispatch: dispatch, cap: cap };
  var provenUnmapped = 0, uncounted = 0;
  for (var i = 0; i < running.length; i++) {
    if (refsOf[i].length !== 0) continue;
    var r = running[i], act = tk.lastActivity(r);
    var stale = maxAge > 0 && isFinite(act) && now - act > maxAge;
    var l = typeof r.launchedAtMs === 'number' && isFinite(r.launchedAtMs) ? r.launchedAtMs : -Infinity;
    var rs = typeof r.resumedAtMs === 'number' && isFinite(r.resumedAtMs) ? r.resumedAtMs : -Infinity;
    var started = Math.max(l, rs), before = false;
    if (!stale && isFinite(started)) {
      var e = earliest();
      before = isFinite(e) && started < e;
    }
    if (stale || before) uncounted++; else provenUnmapped++;
  }
  var proven = dispatch.length > 0 && dispatch.length > provenUnmapped && (running.length - uncounted) < cap;
  return { fire: fire, proven: proven, unknown: false, dispatch: dispatch, cap: cap };
};
tk.label = function (t) {
  var src = t.content ? t.content : t.id;
  var subj = tk.oneLine(src.replace(jx.re('task_guard.label_priority_prefix_re', 'i'), ''), ah.cfgNum('task_guard.label_max'));
  var quoted = JSON.stringify(subj ? subj : t.id);
  if (!/^[0-9]+$/.test(t.id)) return quoted;
  return subj && subj !== t.id ? '#' + t.id + ' ' + quoted : '#' + t.id;
};

// ---- raw transcript and Jev primitives of the task family (the rules that use them live in the check scripts) ----------------------
Object.assign(ah.transcript, {
  // The lines of the last `bytes` of a transcript (the cut first line dropped) that contain every string of `needles` and, when `re` is
  // given, match it: {lines: [...]}, null (unreadable), or {unsure: true} (relative path, or more lines than the host hands over).
  grep: function (p, bytes, needles, re, flags) { var r = ahHost.transcriptGrep(p, bytes || 0, JSON.stringify(needles), re || '', flags || ''); return r === null || r === undefined ? null : JSON.parse(r); },
  // {rows: [{id, description}] | null (the count cannot be trusted), seen: [launched ids], windowBytes}, or {unsure: true}.
  countProof: function (p) { return JSON.parse(ahHost.agentCountProof(p)); },
});
// The shared Jev cache entry under `hash`: null (none), {unsure: true}, or {answer: string|null, confidence: number|null}.
ah.jev.cachePeek = function (hash) { var r = ahHost.jevCachePeek(hash); return r === null || r === undefined ? null : JSON.parse(r); };

// ---- the dispatch-tier state file (hooks/lib/dispatch-tier.js readState/writeState), shared by the dispatch-tier hook and task-tracker ----
// `readState(home)`: the state object with `requested` and `sessions` objects in place. A file over the read cap, one the script cannot
// parse exactly, or one whose parts are arrays is read as a fresh state (counted); the next write replaces it (the repair).
// `readOnly`: the caller only looks things up, so a state whose parts are arrays is read as JavaScript reads it (an array is indexed by
// the keys that name no element).
tk.tierRead = function (path, readOnly) {
  var s = {};
  var f = jx.read(path);
  if (f.big) ah.unable('tier:file_big');
  if (f.text !== undefined) {
    var r = jx.parse(f.text);
    if (r.unsure) ah.unable('tier:parse_unsure');
    else if (r.v !== undefined && r.v !== null && typeof r.v === 'object') {
      if (Array.isArray(r.v) && !readOnly) ah.unable('tier:array_state');
      else s = r.v;
    }
  }
  var keys = ['requested', 'sessions'];
  for (var i = 0; i < keys.length; i++) {
    var v = s[keys[i]];
    if (Array.isArray(v) && !readOnly) { ah.unable('tier:array_part'); s[keys[i]] = {}; continue; }
    if (!v || typeof v !== 'object') s[keys[i]] = {};
  }
  return s;
};

// `writeState(home, s)`: bounded, then replaced atomically. Best effort, as in Node.
tk.tierWrite = function (rel, s, now) {
  var max = ah.cfgNum('dispatch_tier.max_sessions');
  var sids = Object.keys(s.sessions);
  if (sids.length > max) {
    sids.sort(function (a, b) { return ((s.sessions[a] && s.sessions[a].t) || 0) - ((s.sessions[b] && s.sessions[b].t) || 0); });
    sids.slice(0, sids.length - max).forEach(function (k) { delete s.sessions[k]; });
  }
  var ttl = ah.cfgNum('dispatch_tier.request_ttl_ms');
  Object.keys(s.requested).forEach(function (k) { var v = s.requested[k]; if (!Number.isFinite(v) || now - v > ttl) delete s.requested[k]; });
  ah.state.writeAtomic(rel, JSON.stringify(s)); // a lost write only means the tier question is asked again
};

// ==== 70-guardkit ====
// Shared helpers of the guard-kit checks (mirror hooks/lib/turn-gate.js and hooks/lib/state-prune.js): the "already shown this
// turn?" gate and the throttled retention sweep of a state sub-directory. Rules and limits: small_guards.toml (turn_gate.*,
// guardkit.prune_*).
'use strict';
var gk = {
  // A regular expression from a defaults entry (JavaScript syntax), compiled once per context.
  reMemo: {},
  re: function (key, flags) {
    var id = key + '/' + (flags || '');
    if (!gk.reMemo[id]) gk.reMemo[id] = new RegExp(ah.cfg(key), flags || '');
    return gk.reMemo[id];
  },
  // `pruneStale`: at most once per throttle window, drop the state files `<prefix>-*` of a sub-directory (relative to the home
  // directory) that are older than the TTL. The live session's file is the newest, so it never goes.
  // Whether the next `pruneStale(dirRel, prefix)` would meet a stale `<prefix>-*` entry that is a symbolic link. Node's sweep
  // (`fs.statSync` + `fs.unlinkSync`) ages a link by its target and unlinks it; the host never removes a link (`stateRemove`
  // refuses one), so a caller defers to Node before writing anything when this is true.
  pruneMeetsLink: function (dirRel, prefix) {
    try {
      var now = ah.clock.now(), stamp = dirRel + '/' + text.render(ah.cfg('guardkit.prune_stamp'), { prefix: prefix });
      var raw = ah.state.readText(stamp);
      if (raw !== null && raw.trim() !== '') {
        try {
          var last = JSON.parse(raw.trim())[ah.cfg('guardkit.prune_stamp_key')];
          if (typeof last === 'number' && isFinite(last) && last <= now && (now - last) < ah.cfgNum('guardkit.prune_throttle_ms')) return false;
        } catch (e) { /* corrupt stamp: the sweep runs */ }
      }
      var names = ah.fs.listDir(ah.home() + '/' + dirRel), ttl = ah.cfgNum('guardkit.prune_ttl_ms'), ext = ah.cfg('guardkit.state_ext');
      for (var i = 0; names && i < names.length; i++) {
        var n = names[i], full = ah.home() + '/' + dirRel + '/' + n;
        if (n.indexOf(prefix + '-') !== 0 || n.slice(-ext.length) !== ext) continue;
        var m = ah.fs.mtimeMs(full), st = ah.fs.lstat(full);
        if (m !== null && (now - m) > ttl && st !== null && st.kind === 'link') return true;
      }
    } catch (e) { return true; }
    return false;
  },
  pruneStale: function (dirRel, prefix) {
    try {
      var now = ah.clock.now(), stamp = dirRel + '/' + text.render(ah.cfg('guardkit.prune_stamp'), { prefix: prefix });
      var raw = ah.state.readText(stamp);
      if (raw !== null && raw.trim() !== '') {
        try {
          var last = JSON.parse(raw.trim())[ah.cfg('guardkit.prune_stamp_key')];
          if (typeof last === 'number' && isFinite(last) && last <= now && (now - last) < ah.cfgNum('guardkit.prune_throttle_ms')) return;
        } catch (e) { /* corrupt stamp: sweep */ }
      }
      var body = {}; body[ah.cfg('guardkit.prune_stamp_key')] = Math.floor(now);
      ah.state.writeAtomic(stamp, JSON.stringify(body));
      // the files `<prefix>-*.json` older than the TTL (the live session's own file is the newest, so it stays)
      var names = ah.fs.listDir(ah.home() + '/' + dirRel), ttl = ah.cfgNum('guardkit.prune_ttl_ms'), left = ah.cfgNum('script.sweep_max_remove'), ext = ah.cfg('guardkit.state_ext');
      for (var i = 0; names && i < names.length && left > 0; i++) {
        var n = names[i];
        if (n.indexOf(prefix + '-') !== 0 || n.slice(-ext.length) !== ext) continue;
        var m = ah.fs.mtimeMs(ah.home() + '/' + dirRel + '/' + n);
        if (m !== null && (now - m) > ttl && ah.state.remove(dirRel + '/' + n)) left--;
      }
    } catch (e) { /* best effort, as in Node */ }
  },
};

var turnGate = {
  humanText: function (msg) {
    if (!msg) return null;
    if (typeof msg.content === 'string') return msg.content;
    if (Array.isArray(msg.content)) {
      if (msg.content.some(function (c) { return c && c.type === 'tool_result'; })) return null;
      var t = msg.content.filter(function (c) { return c && c.type === 'text'; }).map(function (c) { return c.text || ''; }).join('\n');
      return t || null;
    }
    return null;
  },
  // The id of the newest human prompt in the capped transcript tail; null when none can be found.
  currentTurnId: function (transcriptPath) {
    if (!transcriptPath || typeof transcriptPath !== 'string') return null;
    // only the lines that name a user entry are read below, so only those are fetched
    var lines = ah.fs.tailLines(transcriptPath, ah.cfgNum('turn_gate.tail_bytes'), false, ['"user"']);
    if (lines === null) return null;
    var injected = gk.re('turn_gate.injected_re');
    for (var i = lines.length - 1; i >= 0; i--) {
      var line = lines[i];
      if (!line || line.indexOf('"user"') === -1) continue;
      var o;
      try { o = JSON.parse(line); } catch (e) { continue; }
      if (!o || o.type !== 'user' || o.isMeta || o.isSidechain) continue;
      var t = turnGate.humanText(o.message);
      if (!t || injected.test(t)) continue;
      return String(o.uuid || o.timestamp || '') || null;
    }
    return null;
  },
  stateRel: function (sessionId) {
    var safe = String(sessionId).replace(/[^A-Za-z0-9._-]/g, '_').slice(0, ah.cfgNum('turn_gate.session_max'));
    return ah.cfg('script.write_root') + '/' + ah.cfg('turn_gate.dir') + '/' + ah.cfg('turn_gate.prefix') + '-' + safe + ah.cfg('guardkit.state_ext');
  },
  // true: show the advisory (first time this turn, or the turn cannot be told); false: already shown. `o.home` is required.
  firstThisTurn: function (o) {
    try {
      if (!o.sessionId || !o.key) return true;
      var turn = o.agentId ? ah.cfg('turn_gate.agent_prefix') + o.agentId : turnGate.currentTurnId(o.transcriptPath);
      if (!turn) return true;
      var slot = String(o.key) + '|' + (o.agentId || ah.cfg('turn_gate.main_label'));
      var sig = o.sig === undefined ? '' : String(o.sig).slice(0, ah.cfgNum('turn_gate.sig_max'));
      var rel = turnGate.stateRel(o.sessionId), state = {};
      var raw = ah.state.readText(rel);
      try { state = JSON.parse(raw === null ? '' : raw) || {}; } catch (e) { state = {}; }
      var prev = state[slot];
      if (prev && prev.turn === turn && Array.isArray(prev.sigs) && prev.sigs.indexOf(sig) !== -1) return false;
      var sigs = prev && prev.turn === turn && Array.isArray(prev.sigs) ? prev.sigs.slice(-(ah.cfgNum('turn_gate.max_sigs') - 1)) : [];
      sigs.push(sig);
      state[slot] = { turn: turn, sigs: sigs };
      try {
        if (!ah.state.writeAtomic(rel, JSON.stringify(state))) return true; // cannot persist -> show it
        gk.pruneStale(ah.cfg('script.write_root') + '/' + ah.cfg('turn_gate.dir'), ah.cfg('turn_gate.prefix'));
      } catch (e) { return true; }
      return true;
    } catch (e) {
      return true;
    }
  },
};

// A Stop retry and injected user-role content do not open a new block-cap window. Both hosts use this helper;
// Codex's user_message event is the owner record, not its duplicate response_item. Rules: small_guards.toml (block_cap.*).
var blockCap = {
  ownerTurn: function (path) {
    if (typeof path !== 'string' || !path) return null;
    var types = ah.cfg('block_cap.record_types');
    var lines = ah.fs.tailLines(path, ah.cfgNum('turn_gate.tail_bytes'), true, [types.claude_user, types.codex_event, '\\u']);
    if (lines === null) return null;
    var flags = ah.cfg('block_cap.non_owner_flags'), origins = ah.cfg('block_cap.owner_origins');
    for (var i = lines.length - 1; i >= 0; i--) {
      var r = jx.parse(lines[i]);
      if (r.unsure) return null;
      if (r.invalid || !jx.isObj(r.v)) continue;
      var e = r.v, msg = e.message, content;
      if (e.type === types.claude_user && jx.isObj(msg)) content = msg.content;
      else if (e.type === types.codex_event && jx.isObj(e.payload) && e.payload.type === types.codex_user) {
        msg = e.payload;
        content = msg.message;
      } else continue;
      if ([e, msg].some(function (o) {
        if (flags.some(function (f) { return !!o[f]; })) return true;
        var origin = o.origin;
        return !!origin && origins.indexOf(jx.isObj(origin) ? origin.kind : origin) < 0;
      })) continue;
      var t = '';
      if (typeof content === 'string') t = content;
      else if (Array.isArray(content)) {
        if (content.some(function (b) { return b && b.type === types.tool_result; })) continue;
        t = content.filter(function (b) { return b && b.type === types.text && typeof b.text === 'string'; })
          .map(function (b) { return b.text; }).join('\n');
      }
      t = t.replace(jx.re('block_cap.leading_reminders_re', 'i'), '');
      if (!t.trim() || jx.re('block_cap.injected_re', 'i').test(t)) continue;
      var ids = ah.cfg('block_cap.owner_id_fields');
      var at = jx.isoMs(e.timestamp);
      if (typeof at !== 'number' || !isFinite(at)) at = null;
      for (var j = 0; j < ids.length; j++) {
        if (typeof e[ids[j]] === 'string' && e[ids[j]]) return { id: e[ids[j]], at: at };
      }
      return { id: ah.sha1(lines[i]), at: at };
    }
    return null;
  },
  // Missing metadata repairs a legacy, exhausted session counter once. Unknown turns retain the current window;
  // only a positively identified different owner turn reopens it. The last blocked hash is never cleared.
  open: function (prior, transcript, scopeKey, home, rel) {
    var scope = ah.cfg(scopeKey), ownerScope = ah.cfg('block_cap.owner_turn_scope');
    var migrate = !Object.prototype.hasOwnProperty.call(prior, 'capScope') || !Object.prototype.hasOwnProperty.call(prior, 'capTurn');
    var owner = scope === ownerScope ? blockCap.ownerTurn(transcript) : null;
    var turn = owner === null ? null : owner.id;
    var newer = turn !== null && turn !== prior.capTurn;
    // A transcript becoming readable again can reveal the SAME prompt that preceded an unidentified block.
    // Its timestamp must be newer than that block; when both ids are known, a changed id identifies the new turn.
    if (newer && prior.capTurn === null) {
      newer = owner.at !== null && typeof prior.capBlockedAt === 'number' && isFinite(prior.capBlockedAt) && owner.at > prior.capBlockedAt;
    }
    var state = Object.assign({}, prior);
    if (scope === ownerScope && (migrate || prior.capScope !== scope || newer)) state.blocks = 0;
    state.capScope = scope;
    state.capTurn = turn === null && !migrate ? prior.capTurn : turn;
    return {
      state: state,
      blocked: function () { return Object.assign({}, state, { capBlockedAt: ah.clock.now() }); },
      // Keep the original bytes (including a bare legacy hash or unknown fields) before the first migration write.
      // Never replace an existing backup. A refused backup makes the caller allow without rewriting the state.
      backup: function () {
        if (!migrate) return true;
        try {
          var full = home + '/' + rel, saved = rel + ah.cfg('block_cap.backup_suffix');
          var f = jx.read(full);
          if (f.big) return false;
          if (f.text === undefined) return ah.fs.lstat(full) === null;
          var originalHash = ah.fs.sha256File(full);
          if (originalHash === null) return false;
          var backupPath = home + '/' + saved, st = ah.fs.lstat(backupPath);
          if (st === null) ah.state.op(home, 'create', saved, f.text);
          st = ah.fs.lstat(backupPath);
          if (st === null || st.kind !== 'file' || ah.fs.sha256File(backupPath) !== originalHash) return false;
          migrate = false;
          return true;
        } catch (e) { return false; }
      },
    };
  },
};

// ==== 72-session ====
// Shared helpers of the session-maintenance checks (mirror hooks/lib/drift-baseline.js and the common shape of the SessionStart
// hooks version-alert, devswarm-version, claude-cli-version, repo-self-drift, defect-nudge and progress-prune). Files, limits,
// switches and texts: session.toml (session.*).
'use strict';
var sess = {
  // The session heartbeat proves the agent-wake half only. Mailbox coverage requires its workspace lock.
  wakeWatchLive: function (home, sid, now) {
    if (!home || !sid) return false;
    var paths = ah.cfg('agent_tracker.paths');
    var key = String(sid).slice(0, ah.cfgNum('agent_reminders.key_max')).replace(/[^A-Za-z0-9_.-]/g, '_');
    var stamp = ah.fs.mtimeMs(home + '/' + paths.base + '/' + paths.dir + '/' + paths.wake + '/' + key + paths.armed_ext);
    var age = now - stamp;
    return stamp !== null && isFinite(age) && age >= 0 && age <= ah.cfg('agent_tracker.limits').stale_lock_ms;
  },
  // The silent no-op of every hook inside the judge child (judge-child-exit.js).
  judgeChild: function () { return ah.env.get(ah.cfg('session.judge_child_env')) === ah.cfg('session.judge_child_on'); },
  // The plugin root the dispatcher names (opts.plugin_root, else the environment), resolved to its real path; null when unknown.
  pluginRoot: function (opts) {
    var given = opts !== null && typeof opts === 'object' && typeof opts.plugin_root === 'string' && opts.plugin_root !== '' ? opts.plugin_root : ah.env.get(ah.cfg('env.plugin_root'));
    if (given === null || given === '') given = ah.plugin.root();
    if (given === null || given === '') return null;
    return ah.fs.realpath(given);
  },
  advisory: function (t) { return { advisory: text.advisoryJson(ah.cfg('session.event'), t) }; },
  // A cache file under the home directory: the parsed object when it is an object with a finite checkedAt (and passes `extra`), else null.
  readCache: function (rel, extra) {
    var raw = ah.state.readText(rel);
    if (raw === null) return null;
    var o;
    try { o = JSON.parse(raw); } catch (e) { return null; }
    if (!o || typeof o !== 'object') return null;
    if (typeof o.checkedAt !== 'number' || !isFinite(o.checkedAt)) return null;
    if (extra && !extra(o)) return null;
    return o;
  },
  // The age must be non-negative: a clock rolled back reads as stale.
  isFresh: function (cache, now, ttl) {
    if (!cache) return false;
    var age = now - cache.checkedAt;
    return age >= 0 && age < ttl;
  },
  stable: function (key) {
    if (!key || typeof key !== 'object') return JSON.stringify(key);
    var sorted = {};
    Object.keys(key).sort().forEach(function (k) { sorted[k] = key[k]; });
    return JSON.stringify(sorted);
  },
  alreadyAdvised: function (cache, key) {
    var la = cache && cache.lastAdvised;
    if (!la || typeof la !== 'object') return false;
    return sess.stable(la) === sess.stable(key);
  },
  // Best-effort rewrite of the cache with lastAdvised = key.
  persist: function (rel, cache, key) {
    try { ah.state.writeAtomic(rel, JSON.stringify(Object.assign({}, cache, { lastAdvised: key }))); } catch (e) { /* a nicety */ }
  },
  parseSemver: function (v) {
    if (typeof v !== 'string' || !v) return null;
    var m = /^v?(\d+)\.(\d+)(?:\.(\d+))?$/.exec(v.trim());
    if (!m) return null;
    var a = [parseInt(m[1], 10), parseInt(m[2], 10), m[3] !== undefined ? parseInt(m[3], 10) : 0];
    return a.every(isFinite) ? a : null;
  },
  // {advise, reason}: a major or minor difference either way advises.
  classify: function (installed, baseline) {
    var a = sess.parseSemver(installed), b = sess.parseSemver(baseline);
    if (!a || !b) return { advise: false, reason: 'unparseable' };
    if (a[0] === b[0] && a[1] === b[1]) return { advise: false, reason: installed === baseline ? 'match' : 'patch' };
    if (a[0] > b[0] || (a[0] === b[0] && a[1] > b[1])) return { advise: true, reason: 'newer' };
    return { advise: true, reason: 'older' };
  },
  // Ask the engine's refresh job (`ah-engine refresh`, engine/defaults/refresh.toml) to run `probe`: where the Node hook started a
  // detached refresh process, the check writes a request file and answers silently, as the Node hook did that session. Best
  // effort: an unwritten request is written again by the next session that finds the cache stale.
  requestRefresh: function (probe, extra) {
    var body = Object.assign({ requestedAt: ah.clock.now() }, extra || {});
    try { ah.state.writeAtomic(ah.cfg('refresh.request_dir') + '/' + probe + ah.cfg('refresh.request_ext'), JSON.stringify(body)); } catch (e) { /* the next session asks again */ }
  },
  // The drift probe of an installed tool: the cache says what is installed; a stale cache asks the refresh job for the probe
  // and says nothing this session (the Node hook started the probe and said nothing).
  driftProbe: function (o) {
    if (sess.judgeChild()) return 'allow';
    if (!ah.settings.bool(o.setting) || ah.settings.skipped(ah.cfg(o.guard))) return 'allow';
    var now = ah.clock.now(), rel = ah.cfg(o.cache), cache = sess.readCache(rel);
    if (!sess.isFresh(cache, now, ah.cfgNum('session.drift_cache_ttl_ms'))) { sess.requestRefresh(o.probe); return 'allow'; }
    if (cache.installed === null || typeof cache.installed !== 'string' || !cache.installed) return 'allow';
    var baseline = ah.cfg(o.baseline), drift = sess.classify(cache.installed, baseline);
    if (o.exact && drift.reason === 'patch') drift.advise = true;
    if (!drift.advise) return 'allow';
    var key = o.keyed ? { installed: cache.installed, baseline: baseline } : null;
    if (o.keyed ? sess.alreadyAdvised(cache, key) : (cache.lastAdvised && typeof cache.lastAdvised === 'object' && cache.lastAdvised.installed === cache.installed && cache.lastAdvised.baseline === baseline)) return 'allow';
    var t = text.message('warn', ah.cfg(o.guard), {
      what: text.render(ah.cfg(o.what), { installed: cache.installed, baseline: baseline, newer: drift.reason === 'older' ? ah.cfg('session.older_suffix') : '' }),
      why: ah.cfg('session.drift_why'), instead: ah.cfg(o.instead),
    });
    sess.persist(rel, cache, key !== null ? key : { installed: cache.installed, baseline: baseline });
    return sess.advisory(t);
  },
};

// ==== 72-transprotect ====
// Transcript protection (GH #802): whether a path, or a Bash command's write, reaches a session transcript. Shared by command-guard
// (Bash) and edit-guard (Edit/Write/MultiEdit/NotebookEdit/apply_patch). Every table, pattern and text: transcript_protect.toml.
// Bash write targets come from the shared parser (wd.bashWrites, lib/72-workdetect.js), so write detection is one definition.
'use strict';
var tp = {
  // which protected set the lists below come from: '' the session transcripts, 'record' the engine's install record (#1282: the
  // `record_` twins of globs, hints, anchors and probe_name, with `{state_file}` the record's file name, routine.state_file)
  set: '',
  keys: {
    '': { globs: 'transcript_protect.globs', hints: 'transcript_protect.hints', anchors: 'transcript_protect.anchors', probe_name: 'transcript_protect.probe_name' },
    record: { globs: 'transcript_protect.record_globs', hints: 'transcript_protect.record_hints', anchors: 'transcript_protect.record_anchors', probe_name: 'transcript_protect.record_probe_name' }
  },
  list: function (name) {
    var v = ah.cfg(tp.keys[tp.set][name]);
    if (!tp.set) return v;
    // `{base_dir}` / `{state_dir}`: the record's parent folders (paths.base_dir, paths.state_dir), so a move of a parent is parsed too
    var file = ah.cfg('routine.state_file'), base = ah.cfg('paths.base_dir'), state = ah.cfg('paths.state_dir');
    var sub = function (x) { return String(x).split('{state_file}').join(file).split('{base_dir}').join(base).split('{state_dir}').join(state); };
    return Array.isArray(v) ? v.map(sub) : sub(v);
  },
  // run f with the set `set` in force (always restored)
  within: function (set, f) {
    var was = tp.set;
    tp.set = set;
    try { return f(); } finally { tp.set = was; }
  },
  homes: function () {
    var h = ah.home() || '', out = [];
    if (h) {
      out.push(h);
      var r = ah.fs.realpathEx(h);
      if (r && r.path && r.path !== h) out.push(r.path);
    }
    return out;
  },
  flags: function () { return ah.cfg('transcript_protect.case_insensitive') ? 'i' : ''; },
  fold: function (s) { return ah.cfg('transcript_protect.case_insensitive') ? s.toLowerCase() : s; },
  esc: function (s) { return s.replace(/[.+^${}()|[\]\\\/]/g, '\\$&'); },
  // a glob (`*` one part, `**` any depth, `?` one character) as a regular expression source
  globRe: function (g) {
    var out = [], i = 0;
    while (i < g.length) {
      var c = g.charAt(i);
      if (c === '*') {
        if (g.charAt(i + 1) === '*') {
          if (g.charAt(i + 2) === '/') { out.push('(?:.*/)?'); i += 3; } else { out.push('.*'); i += 2; }
        } else { out.push('[^/]*'); i++; }
      } else if (c === '?') { out.push('[^/]'); i++; } else { out.push(tp.esc(c)); i++; }
    }
    return out.join('');
  },
  // {res: [RegExp], roots: [dir], exact: [path]} for this payload: the protected globs under every spelling of the home, and the payload's own transcript
  build: function (payload) {
    var homes = tp.homes(), globs = tp.list('globs'), f = tp.flags(), pat = { res: [], roots: [], exact: [] };
    globs.forEach(function (g) {
      var variants = [];
      if (g.charAt(0) === '~') homes.forEach(function (h) { variants.push(h + g.slice(1)); }); else variants.push(g);
      variants.forEach(function (v) {
        pat.res.push(new RegExp('^' + tp.globRe(v) + '$', f));
        var cut = v.search(/[*?]/), pre = cut < 0 ? v : v.slice(0, cut);
        if (cut >= 0) pre = pre.slice(0, pre.lastIndexOf('/'));
        if (pre) pat.roots.push(tp.fold(pre.replace(/\/+$/, '')));
      });
    });
    var t = !tp.set && payload && typeof payload.transcript_path === 'string' ? payload.transcript_path : ''; // the payload's own transcript: the transcript set only
    if (t && t.charAt(0) === '/') {
      var abs = ah.path.resolveAbs(t), r = tp.real(abs);
      pat.exact.push(tp.fold(abs));
      if (r && r !== abs) pat.exact.push(tp.fold(r));
    }
    return pat;
  },
  // the canonical path of an existing file, or of a new one under an existing directory; null when neither exists
  real: function (abs) {
    var r = ah.fs.realpathEx(abs);
    if (r && r.path) return r.path;
    var at = abs.lastIndexOf('/');
    if (at <= 0) return null;
    var d = ah.fs.realpathEx(abs.slice(0, at));
    return d && d.path ? d.path + abs.slice(at) : null;
  },
  forms: function (abs) {
    var out = [abs], r = tp.real(abs);
    if (r && r !== abs) out.push(r);
    return out;
  },
  // whether an absolute path (as spelled, or through its links) is a protected transcript path
  isProtected: function (abs, pat) {
    var fs = tp.forms(abs);
    for (var i = 0; i < fs.length; i++) {
      if (pat.exact.indexOf(tp.fold(fs[i])) >= 0) return true;
      for (var j = 0; j < pat.res.length; j++) if (pat.res[j].test(fs[i])) return true;
    }
    return false;
  },
  // whether an absolute path is inside a protected folder (not the folder itself)
  insideRoot: function (abs, pat) {
    var fs = tp.forms(abs);
    for (var i = 0; i < fs.length; i++) {
      var f = tp.fold(fs[i]);
      for (var j = 0; j < pat.roots.length; j++) if (f.indexOf(pat.roots[j] + '/') === 0) return true;
    }
    return false;
  },
  // whether an absolute path is a protected folder or one of its parents (a remove or move of it takes the transcripts along)
  isParent: function (abs, pat) {
    var fs = tp.forms(abs);
    for (var i = 0; i < fs.length; i++) {
      var f = tp.fold(fs[i].replace(/\/+$/, ''));
      for (var j = 0; j < pat.roots.length; j++) if (pat.roots[j] === f || pat.roots[j].indexOf(f + '/') === 0) return true;
    }
    // a folder under a protected root (a project folder, a session's tool-results folder) that holds a protected file: among its own files
    // (always read, by name: a project folder holds its transcripts), or anywhere below it (the budgeted walk)
    if (!tp.insideRoot(abs, pat) || !ah.fs.isDir(abs)) return false;
    var dir = abs.replace(/\/+$/, ''), names = ah.fs.readdir(dir) || [];
    for (var k = 0; k < names.length; k++) {
      var p = tp.fold(dir + '/' + names[k]);
      if (pat.exact.indexOf(p) >= 0 || pat.res.some(function (r) { return r.test(p); })) return true;
    }
    return tp.contains(abs, pat);
  },
  // whether a folder holds a protected file at any depth. One budget per command (transcript_protect.walk_max_entries entries and
  // walk_budget_ms of time, shared by every folder the command names, kept on `pat`): past it, or below walk_max_depth, the walk FAILS OPEN
  // (the folder counts as holding none). A folder's own files are checked before its subfolders are entered.
  contains: function (dir, pat) {
    if (!pat.walk) pat.walk = { left: ah.cfg('transcript_protect.walk_max_entries'), until: ah.clock.now() + ah.cfg('transcript_protect.walk_budget_ms') };
    var budget = pat.walk, maxDepth = ah.cfg('transcript_protect.walk_max_depth');
    var walk = function (d, depth) {
      var names = ah.fs.readdir(d) || [], subs = [], i;
      for (i = 0; i < names.length; i++) {
        if (--budget.left < 0 || ah.clock.now() > budget.until) return false;
        var p = d + '/' + names[i];
        if (tp.isProtected(p, pat)) return true;
        if (ah.fs.isDir(p)) subs.push(p);
      }
      if (depth >= maxDepth) return false;
      for (i = 0; i < subs.length; i++) if (walk(subs[i], depth + 1)) return true;
      return false;
    };
    return walk(dir.replace(/\/+$/, ''), 0);
  },
  // a file_path of an edit tool as an absolute path (`~` is the home; a relative path is under `cwd`); null when it cannot be named
  resolve: function (fp, cwd) {
    if (typeof fp !== 'string' || fp === '') return null;
    if (fp === '~' || fp.indexOf('~/') === 0) { var h = ah.home() || ''; if (!h) return null; fp = h + fp.slice(1); }
    if (fp.charAt(0) === '/') return ah.path.resolveAbs(fp);
    return typeof cwd === 'string' && cwd.charAt(0) === '/' ? ah.path.resolve(cwd, fp) : null;
  },
  // Does an edit tool's target (a file_path) reach a transcript?
  editHit: function (fp, payload) {
    var abs = tp.resolve(fp, payload && payload.cwd);
    return abs !== null && tp.isProtected(abs, tp.build(payload));
  },
  // the command word (past leading NAME=value words and wrappers) and its non-option words, of one command part
  parts: function (seg) {
    var rw = wd.words(seg), ws = rw.words, parsed = wrapperCommands(ws, 0, ah.cfg('workdetect.bash_wrappers'), null, rw.raws);
    return { overflow: parsed.overflow, cands: parsed.cands.filter(function (c) { return c.idx < ws.length; }).map(function (c) {
      var args = ws.slice(c.idx + 1);
      return { verb: wd.base(ws[c.idx]), args: args, plain: args.filter(function (a) { return a !== '' && a !== '--' && a.charAt(0) !== '-'; }) };
    }) };
  },
  // whether a folder directly holds a protected file (a project folder holds its transcripts; a memory folder holds notes)
  holds: function (dir, pat) {
    var names = ah.fs.readdir(dir) || [];
    for (var i = 0; i < names.length; i++) if (tp.isProtected(dir + '/' + names[i], pat)) return true;
    return false;
  },
  // `ln -s <source> <link>`: a link made inside a protected folder or to a transcript (or to a folder that holds transcripts, or the folder
  // that holds the projects) is a way round this check: a later write through it reaches a transcript (the link does not exist yet when the
  // command is judged). A link to a memory folder, or a link made elsewhere to something else, is not.
  linksTo: function (seg, pat, parsed) {
    parsed = parsed || tp.parts(seg);
    if (parsed.overflow) return true;
    return parsed.cands.some(function (p) {
      if (p.plain.length < 2) return false;
      var link = wd.expand(p.plain[p.plain.length - 1], {}), srcs = p.plain.slice(0, -1), i;
      if (link !== null && link.charAt(0) === '/') {
        var la = ah.path.resolveAbs(link), dir = /\/$/.test(p.plain[p.plain.length - 1]) || ah.fs.isDir(la);
        if (tp.isProtected(la, pat)) return true;
        if (dir) for (i = 0; i < srcs.length; i++) if (tp.isProtected(la + '/' + srcs[i].replace(/\/+$/, '').replace(/^.*\//, ''), pat)) return true;
      }
      for (i = 0; i < srcs.length; i++) {
        var e = wd.expand(srcs[i], {});
        if (e === null || e.charAt(0) !== '/') continue;
        var abs = ah.path.resolveAbs(e);
        if (tp.isProtected(abs, pat) || tp.isParent(abs, pat)) return true;
        if (tp.insideRoot(abs, pat) && ah.fs.isDir(abs) && tp.holds(abs, pat)) return true;
      }
      return false;
    });
  },
  // `cp`/`mv`/`rsync`/`ditto <sources> <folder>/` and `tar -x -C <folder>` / `unzip -d <folder>`: a file that lands IN a protected folder under
  // its own name. `w` is the last write the parser named in this command part: the destination.
  dirDest: function (seg, w, pat, parsed) {
    parsed = parsed || tp.parts(seg);
    if (parsed.overflow) return true;
    return parsed.cands.some(function (p) {
      var probe = w.abs + '/' + tp.list('probe_name'), joined = [p.verb].concat(p.args).join(' ');
      if (ah.cfg('transcript_protect.extract_res').some(function (r) { return new RegExp(r).test(joined); })) return tp.isProtected(probe, pat);
      if (ah.cfg('transcript_protect.copy_verbs').indexOf(p.verb) < 0 || p.plain.length < 2) return false;
      // `cp -t DIR files`: the parser already names each file under DIR
      if (p.verb !== 'rsync' && p.args.some(function (a) { return a === '-t' || a.indexOf('--target-directory') === 0; })) return false;
      var dest = p.plain[p.plain.length - 1], srcs = p.plain.slice(0, -1);
      if (wd.remoteTarget(dest) || !(/(?:^|\/)\.?\/?$/.test(dest) || ah.fs.isDir(w.abs))) return false;
      var rec = ah.cfg('transcript_protect.recursive_opt_res').map(function (r) { return new RegExp(r); });
      if (p.args.some(function (a) { return a.charAt(0) === '-' && rec.some(function (r) { return r.test(a); }); }) || srcs.some(function (x) { return /(?:^|\/)\.?\/?$/.test(x); })) return tp.isProtected(probe, pat);
      for (var i = 0; i < srcs.length; i++) {
        var base = srcs[i].replace(/\/+$/, '').replace(/^.*\//, '');
        if (base !== '' && tp.isProtected(w.abs + '/' + base, pat)) return true;
      }
      return false;
    });
  },
  // A write whose target the parser cannot name (`perl -pi`, `find -delete`, `truncate $(...)`): blocked when a word of its command part
  // names a protected folder mention (transcript_protect.anchors) that is, or holds, a protected path, or cannot be resolved (a glob, an
  // unknown variable). A part whose every such word is a plain non-protected path (`perl -pi -e .. <memory note>`) is allowed.
  // A relative word that holds a transcript_protect.cwd_relative_anchors fragment (a name that is also a project's own file) is resolved
  // against the directory the part runs in (`cwd`, after any `cd` of the command; null when unknown, which refuses it).
  unnamedHit: function (seg, pat, vars, cwd) {
    var ws = wd.words(seg).words, rel = ah.cfg('transcript_protect.cwd_relative_anchors').map(tp.fold);
    for (var i = 0; i < ws.length; i++) {
      if (tp.anchorAt(ws[i]) < 0) continue;
      var e = /[*?[]/.test(ws[i]) ? null : wd.expand(ws[i], vars);
      if (e !== null && e.charAt(0) !== '/' && typeof cwd === 'string' && cwd.charAt(0) === '/' && rel.some(function (r) { return tp.fold(e).indexOf(r) >= 0; })) e = ah.path.resolve(cwd, e);
      if (e === null || e.charAt(0) !== '/') return true;
      var abs = ah.path.resolveAbs(e);
      if (tp.isProtected(abs, pat) || tp.isParent(abs, pat)) return true;
    }
    return false;
  },
  // `NAME=value` shell assignments of a command, expanded in order (`S=~/scratch; F=$S/x`), for the literal check
  shellVars: function (command) {
    var vars = {}, re = /(?:^|[\s;&|(])([A-Za-z_]\w*)=((?:"[^"\n]*"|'[^'\n]*'|[^\s;&|()'"])+)/g, m;
    while ((m = re.exec(command)) !== null) {
      var e = wd.expand(m[2].replace(/^(["'])([\s\S]*)\1$/, '$2'), vars);
      if (e !== null && e.charAt(0) === '/') vars[m[1]] = e;
    }
    return vars;
  },
  // where an anchor fragment (transcript_protect.anchors) starts in a word, or -1 (an anchor glued to a name, an escape or a pattern
  // delimiter, transcript_protect.anchor_glued_re, is no folder mention)
  anchorAt: function (w) {
    var f = tp.fold(w), anchors = tp.list('anchors').map(tp.fold), glued = new RegExp(ah.cfg('transcript_protect.anchor_glued_re'));
    for (var j = 0; j < anchors.length; j++) {
      var x = f.indexOf(anchors[j]);
      while (x >= 0) {
        if (x === 0 || !glued.test(f.charAt(x - 1))) return x;
        x = f.indexOf(anchors[j], x + 1);
      }
    }
    return -1;
  },
  // The folder an expression names, for the part of a path before its anchor fragment: the home (transcript_protect.home_expr_re), a
  // variable's value (a shell `NAME=value` of the command, or the value the code assigns it), or null when it is read at run time
  // (`process.argv[1]`, `tempfile.mkdtemp()`, a parameter): such a path is not a literal and is never blocked.
  baseOf: function (expr, ctx, depth) {
    var e = expr.trim().replace(/^\$?\{([^{}]*)\}$/, '$1').trim(), home = new RegExp('(?:' + ah.cfg('transcript_protect.home_expr_re') + ')$');
    if (home.test(e)) return ah.home() || null;
    var v = /^\$?([A-Za-z_]\w*)$/.exec(e) || /(?:^|[^\w.$])([A-Za-z_]\w*)$/.exec(e);
    if (!v || depth >= 2) return null;
    if (Object.prototype.hasOwnProperty.call(ctx.vars, v[1])) return ctx.vars[v[1]];
    var vals = tp.assigned(v[1], ctx.code);
    for (var i = 0; i < vals.length; i++) {
      var val = vals[i].replace(/\s*#.*$/, '').trim();
      if (home.test(val)) return ah.home() || null;
      var ps = tp.litPaths(val, ctx, depth + 1);
      if (ps.length) return ps[0];
    }
    return null;
  },
  // The absolute paths the path-like words of a piece of code spell. A word that expands to an absolute path is that path (a memory note or a
  // scratch-home copy stays itself). A word whose folder is an expression (`{home}/.claude/projects/...`, `$ENV{HOME}/...`,
  // `homedir()+'/.claude/projects/...'`, `S+'/.claude/projects/...'`) is taken from its anchor fragment on, under the folder that expression
  // names (tp.baseOf); a fragment that opens a relative path is under the payload's cwd. A glob pattern (`*`, `?`) names no file.
  litPaths: function (text, ctx, depth) {
    var re = new RegExp(ah.cfg('transcript_protect.token_re'), 'g'), op = new RegExp(ah.cfg('transcript_protect.path_join_re')), out = [], m;
    while ((m = re.exec(text)) !== null) {
      var w = m[0];
      if (/[*?]/.test(w) || (w.indexOf('/') < 0 && w.indexOf('~') < 0)) continue;
      var at = tp.anchorAt(w), e = wd.expand(w, ctx.vars);
      if (e !== null && e.charAt(0) === '/' && !(at >= 0 && at <= 1)) { out.push(ah.path.resolveAbs(e)); continue; }
      if (at < 0) continue;
      var inner = w.slice(0, at).replace(/\/+$/, ''), base = null;
      // `${os.homedir()}/...`: the word starts inside an interpolation the word cut split; its expression runs back to the `{`
      if (inner === '}') {
        var ob = text.lastIndexOf('{', m.index);
        while (ob > 0 && /[\w$.]/.test(text.charAt(ob - 1))) ob--;
        inner = ob >= 0 ? text.slice(ob, m.index + 1) : '';
      }
      if (inner !== '') base = tp.baseOf(inner, ctx, depth || 0);
      else {
        // the fragment opens a string: joined to the expression before it (`<expr> + '`, `<expr> / '`, `join(<expr>, '`), else relative
        var before = text.slice(Math.max(0, m.index - 200), m.index), j = op.exec(before);
        if (j) base = tp.baseOf(before.slice(0, j.index), ctx, depth || 0);
        else if (w.charAt(0) === '/') base = '';
        else base = ctx.cwd || null;
      }
      if (base !== null) out.push(ah.path.resolveAbs(base + '/' + w.slice(at)));
    }
    return out;
  },
  // Does a piece of code (a write call's own target argument, a receiver chain, a value a variable is assigned) hold a protected path LITERAL,
  // or a folder holding one (`shutil.move('<the protected file's folder>', ..)`, `rmtree`, `renameSync`: the protected file goes along)?
  litHit: function (text, pat, ctx) {
    return tp.litPaths(text, ctx, 0).some(function (p) { return tp.isProtected(p, pat) || tp.isParent(p, pat); });
  },
  // the values the code assigns a variable (`name = <value>`, to the end of the line or statement)
  assigned: function (id, code) {
    var re = new RegExp('(?:^|[^\\w.$])' + id + '\\s*=(?!=)\\s*([^\\n;]*)', 'g'), m, out = [];
    while ((m = re.exec(code)) !== null && out.length < 8) out.push(m[1]);
    return out;
  },
  // The words each inline interpreter call of a command passes its script after the script (`python3 -c '<code>' a b`, `node -e .. a`,
  // `python3 - a b <<EOF`): what `sys.argv[1]`, `process.argv[1]`, `$ARGV[0]` read (transcript_protect.argv_refs).
  argvLists: function (shell) {
    var interp = ah.cfg('transcript_protect.inline_interp_res').map(function (r) { return new RegExp(r, 'i'); }), out = [];
    wd.segments(shell).forEach(function (seg) {
      var ws = wd.words(seg).words;
      for (var i = 0; i < ws.length; i++) {
        if (!interp.some(function (r) { return r.test(' ' + ws[i] + ' '); })) continue;
        for (var j = i + 1; j < ws.length; j++) {
          if (/^-[ceE]$/.test(ws[j])) { out.push(ws.slice(j + 2)); break; }
          if (ws[j] === '-') { out.push(ws.slice(j + 1)); break; }
          if (ws[j].charAt(0) !== '-') break;
        }
        break;
      }
    });
    return out;
  },
  // Does a target read from the command line (`open(sys.argv[1], 'a')`) name a protected path the command passes there?
  argvHit: function (arg, pat, ctx) {
    var refs = ah.cfg('transcript_protect.argv_refs');
    for (var r = 0; r < refs.length; r++) {
      var re = new RegExp(refs[r].re, 'g'), m;
      while ((m = re.exec(arg)) !== null) {
        var k = Number(m[1]) - refs[r].offset;
        for (var i = 0; i < ctx.argv.length; i++) {
          var w = k >= 0 && k < ctx.argv[i].length ? wd.expand(ctx.argv[i][k], ctx.vars) : null;
          if (w !== null && w.charAt(0) === '/' && tp.isProtected(ah.path.resolveAbs(w), pat)) return true;
        }
      }
    }
    return false;
  },
  // whether a value a variable is assigned is a path (or a file opened on one): not a record (transcript_protect.record_value_re), and every
  // call in it is one that passes a path on (transcript_protect.path_calls: `os.path.expanduser(..)`, `Path(..)`, `open(..)`); data read
  // FROM a path (`pd.read_json('<transcript>')`, `T.replace('.jsonl', '.md')`) is not that path
  pathValue: function (v, rec) {
    if (rec.test(v)) return false;
    var ok = ah.cfg('transcript_protect.path_calls'), re = /([A-Za-z_]\w*)\s*\(/g, m;
    while ((m = re.exec(v)) !== null) if (ok.indexOf(m[1]) < 0) return false;
    return true;
  },
  // Does a write call's own target (argument text or receiver chain) hold a protected literal: spelled out, or in the value a variable it
  // names is assigned in the code (`T='<transcript>'; open(T,'a')`; an alias of one, `b=T`, two levels; a value that builds a record,
  // transcript_protect.record_value_re, is no path)? A target read at run time
  // (`sys.argv[1]`, `process.env.X`, a loop variable) holds no literal and is never blocked.
  argHit: function (arg, pat, ctx, depth) {
    if (tp.litHit(arg, pat, ctx)) return true;
    if (tp.argvHit(arg, pat, ctx)) return true;
    if ((depth || 0) >= 2) return false;
    var ids = (arg.match(/[A-Za-z_]\w*/g) || []).filter(function (x, i, all) { return all.indexOf(x) === i; }).slice(0, 8), rec = new RegExp(ah.cfg('transcript_protect.record_value_re'));
    for (var i = 0; i < ids.length; i++) {
      var vals = tp.assigned(ids[i], ctx.code);
      for (var j = 0; j < vals.length; j++) if (tp.pathValue(vals[j], rec) && tp.argHit(vals[j], pat, ctx, (depth || 0) + 1)) return true;
    }
    return false;
  },
  // The shell command text of a shell call's arguments: string literals as they are, an f-string's or a `+` concatenation's variable as the
  // first path its assigned value spells (`os.system('echo x >> ' + p)`, `subprocess.run(f'echo x >> {p}', shell=True)`).
  shellText: function (args, ctx) {
    var lre = /([fF]?)(['"])((?:\\.|(?!\2)[^\\])*)\2|([A-Za-z_][\w.]*)(?!\s*\()/g, out = [];
    var val = function (id) {
      var vals = tp.assigned(id, ctx.code);
      for (var i = 0; i < vals.length; i++) { var ps = tp.litPaths(vals[i], ctx, 1); if (ps.length) return ps[0]; }
      return '';
    };
    var text = args.join(','), l;
    while ((l = lre.exec(text)) !== null) {
      if (l[4] !== undefined) { if (/^\s*\+|\+\s*$/.test(text.slice(Math.max(0, l.index - 3), l.index) + text.slice(l.index + l[4].length, l.index + l[4].length + 3))) out.push(val(l[4])); continue; }
      out.push(l[1] ? l[3].replace(/\{([A-Za-z_]\w*)\}/g, function (_, id) { return val(id) || _; }) : l[3]);
    }
    return out.join(' ');
  },
  // A command split by what runs its heredoc bodies. `code` (the inline check's text, `-c`/`-e` scripts unescaped) keeps a body only when the
  // heredoc feeds an interpreter (transcript_protect.inline_interp_res: `python3 - <<EOF`). `shell` (the Bash write parse's text) keeps a
  // body as command lines when the heredoc feeds a shell (transcript_protect.shell_res: `bash <<'EOF'`), and drops a quoted-delimiter body
  // fed to anything else (`cat > gen.py <<'EOF'`: a file write judged by its own target; its text, often this check's own probes, does not
  // run). An unquoted body is left to the parse (its `$(...)` runs).
  bodies: function (command) {
    var interp = ah.cfg('transcript_protect.inline_interp_res').map(function (r) { return new RegExp(r, 'i'); }), sh = new RegExp(ah.cfg('transcript_protect.shell_res'), 'i');
    var code = [], shell = [], delim = null, keep = false, run = false, quoted = false, held = [], lines = command.split('\n'), hd = wd.re('workdetect.heredoc_delimiter');
    for (var li = 0; li < lines.length; li++) {
      var line = lines[li];
      if (delim !== null) {
        if (line.trim() === delim) {
          if (!quoted && !run) shell.push.apply(shell, held.concat([line]));
          delim = null; held = [];
          continue;
        }
        if (keep) code.push(line);
        if (run) shell.push(line); else held.push(line);
        continue;
      }
      code.push(line);
      var at = tp.heredocAt(line), m = at < 0 ? null : hd.exec(line.slice(at));
      if (!m) { shell.push(line); continue; }
      delim = m[1].replace(/\\([^\n])|['"]/g, function (_, c) { return c || ''; });
      quoted = /['"\\]/.test(m[1]);
      var head = line.slice(0, at).split(/[;&|]/).pop();
      keep = interp.some(function (r) { return r.test(head); });
      run = sh.test(head);
      shell.push(run || quoted ? line.slice(0, at) + line.slice(at + m[0].length) : line);
    }
    // a body that never closes is left to the parse as it is (the opener may not be one)
    if (delim !== null && !run) shell.push.apply(shell, held);
    return { code: code.join('\n').replace(/\\(["'])/g, '$1'), shell: shell.join('\n') };
  },
  // where a heredoc operator `<<` starts in one line, or -1: outside quotes and a comment, not a here-string `<<<`, not escaped, not a shift
  // inside arithmetic `$((..))` (the opener rules of wd.stripHeredocBodies)
  heredocAt: function (line) {
    var neutral = wd.neutralize(line), end = neutral.length;
    for (var i = 0; i < neutral.length; i++) if (neutral.charAt(i) === '#' && (i === 0 || /\s/.test(neutral.charAt(i - 1)))) { end = i; break; }
    for (var k = 0; k + 1 < end; k++) {
      if (neutral.charAt(k) !== '<' || neutral.charAt(k + 1) !== '<' || (k > 0 && neutral.charAt(k - 1) === '<') || neutral.charAt(k + 2) === '<') continue;
      var bs = 0;
      while (k > bs && neutral.charAt(k - 1 - bs) === '\\') bs++;
      var before = neutral.slice(0, k);
      if (bs % 2 === 0 && before.split('((').length <= before.split('))').length) return k;
    }
    return -1;
  },
  bashHit: function (command, payload) {
    var kinds = ah.cfg('transcript_protect.kinds'), pat = tp.build(payload);
    var cwd = payload && typeof payload.cwd === 'string' && payload.cwd.charAt(0) === '/' ? payload.cwd : null;
    // the parse is for a command that can name a protected path (a long commit message or script that never does is not parsed): it holds one of transcript_protect.hints, or runs inside a protected folder
    var low = tp.fold(command);
    if (!tp.list('hints').some(function (h) { return low.indexOf(tp.fold(h)) >= 0; }) && !(cwd !== null && tp.insideRoot(cwd, pat))) return null;
    var sv = tp.shellVars(command), ws = wd.bashWrites(tp.bodies(command).shell, { cwd: cwd }), destr = new RegExp(ah.cfg('transcript_protect.destructive_re'), 'i'), i;
    var link = new RegExp(ah.cfg('transcript_protect.link_re'), 'i');
    var lastSegs = [], lastWrites = [], parts = new Map();
    function partsFor(seg) {
      if (!parts.has(seg)) parts.set(seg, tp.parts(seg));
      return parts.get(seg);
    }
    for (i = 0; i < ws.length; i++) {
      var w = ws[i];
      if (w.abs === null) {
        if (tp.unnamedHit(w.seg, pat, sv, w.cwd)) return kinds.unnamed;
        continue;
      }
      if (tp.isProtected(w.abs, pat)) return kinds.write;
      var at = lastSegs.indexOf(w.seg);
      if (at < 0) { lastSegs.push(w.seg); lastWrites.push(w); } else lastWrites[at] = w;
      // `ln -s <transcript> /tmp/x && echo >> /tmp/x`: a link to a transcript is a way round this check (the link does not exist yet when the command is judged)
      if (link.test(w.seg) && tp.linksTo(w.seg, pat, partsFor(w.seg))) return kinds.write;
      if (destr.test(w.seg) && tp.isParent(w.abs, pat)) return kinds.remove;
    }
    // a file that lands IN a protected folder (`cp x <project folder>/`, `tar -x -C <folder>`): the destination folder is the last write named
    for (i = 0; i < lastSegs.length; i++) if (tp.dirDest(lastSegs[i], lastWrites[i], pat, partsFor(lastSegs[i]))) return kinds.write;
    return tp.inlineHit(command, payload, pat) ? kinds.inline : null;
  },
  // the arguments (top-level, comma-separated, string-aware) of the call whose `(` is at `at`; null when the call never closes
  callArgs: function (text, at) {
    var out = [], depth = 0, cur = [], q = '', i;
    for (i = at; i < text.length; i++) {
      var c = text.charAt(i);
      if (q !== '') {
        cur.push(c);
        if (c === '\\' && i + 1 < text.length) { cur.push(text.charAt(++i)); } else if (c === q) q = '';
        continue;
      }
      if (c === '"' || c === "'" || c === '`') { q = c; cur.push(c); continue; }
      if (c === '(' || c === '[' || c === '{') { depth++; if (depth > 1) cur.push(c); continue; }
      if (c === ')' || c === ']' || c === '}') {
        depth--;
        if (depth === 0) { out.push(cur.join('')); return out; }
        cur.push(c); continue;
      }
      if (c === ',' && depth === 1) { out.push(cur.join('')); cur = []; continue; }
      cur.push(c);
    }
    return null;
  },
  // the receiver chain of a method call whose `.` is at `dot` (`Path('<p>').expanduser()` of `Path('<p>').expanduser().open('a')`)
  receiver: function (text, dot) {
    var i = dot - 1;
    while (i >= 0 && /\s/.test(text.charAt(i))) i--;
    while (i >= 0) {
      var c = text.charAt(i);
      if (c === ')' || c === ']') {
        var depth = 0;
        for (; i >= 0; i--) {
          var d = text.charAt(i);
          if (d === ')' || d === ']') depth++;
          else if ((d === '(' || d === '[') && --depth === 0) break;
        }
        i--;
        continue;
      }
      if (/[\w.$]/.test(c)) { i--; continue; }
      break;
    }
    return text.slice(i + 1, dot);
  },
  // Inline interpreter code (python -c, node -e, perl -e, ruby -e, a heredoc fed to one, awk): a write call whose OWN target holds a protected
  // path literal (transcript_protect.inline_write_res, inline_calls, inline_receiver_re). A target that is not a literal is never blocked:
  // no static rule stops arbitrary code from writing a file, so this stops the plain forms and never blocks everyday reads and reports.
  inlineHit: function (command, payload, pat) {
    var split = tp.bodies(command), code = split.code, res = ah.cfg('transcript_protect.inline_write_res'), i, m, g;
    var ctx = { argv: tp.argvLists(split.shell), vars: tp.shellVars(command), code: code, cwd: payload && typeof payload.cwd === 'string' && payload.cwd.charAt(0) === '/' ? payload.cwd : null };
    for (i = 0; i < res.length; i++) {
      var wre = new RegExp(res[i], 'gi');
      while ((m = wre.exec(code)) !== null) {
        if (m[0] === '') { wre.lastIndex++; continue; }
        for (g = 1; g < m.length; g++) if (typeof m[g] === 'string' && tp.argHit(m[g], pat, ctx)) return true;
      }
    }
    var interp = ah.cfg('transcript_protect.inline_interp_res');
    if (!interp.some(function (r) { return new RegExp(r, 'i').test(command); })) return false;
    var rre = new RegExp(ah.cfg('transcript_protect.inline_receiver_re'), 'gi');
    while ((m = rre.exec(code)) !== null) if (tp.argHit(tp.receiver(code, m.index), pat, ctx)) return true;
    var roMode = new RegExp(ah.cfg('transcript_protect.inline_readonly_mode_re'), 'i'), hdl = new RegExp(ah.cfg('transcript_protect.inline_handle_re'), 'i');
    var families = ah.cfg('transcript_protect.inline_calls'), f;
    for (f = 0; f < families.length; f++) {
      var re = new RegExp(families[f].re, 'gi');
      while ((m = re.exec(code)) !== null) {
        var args = tp.callArgs(code, m.index + m[0].length - 1), kind = families[f].args;
        if (args === null) continue;
        if (kind === 'shell') {
          // a command string run by a shell, judged as a Bash command when it holds a protected path
          var cmd = tp.shellText(args, ctx);
          if (cmd !== '' && tp.litHit(cmd, pat, ctx) && tp.bashHit(cmd, payload) !== null) return true;
          continue;
        }
        if (kind === 'open') {
          // `open(target, mode ...)`; perl's 3-argument form puts a handle first: `open(my $f, '>>', target)`. No mode (or a read-only one) reads.
          var tgt = args[0], mode = args.length > 1 ? args[1] : '', kw = /^\s*(\w+)\s*=(?!=)\s*([\s\S]*)$/;
          if (args.length >= 3 && hdl.test(args[1]) && /^\s*(?:(?:my|our|local)\s+)?[$*\\]?\w+\s*$/.test(args[0])) { tgt = args[2]; mode = args[1]; }
          var km = kw.exec(mode);
          if (km) mode = /^(?:mode|flags)$/.test(km[1]) ? km[2] : '';
          for (var k = 2; k < args.length && mode === ''; k++) { var kk = kw.exec(args[k]); if (kk && /^(?:mode|flags)$/.test(kk[1])) mode = kk[2]; }
          if (mode === '' || roMode.test(mode.trim())) continue;
          if (tp.argHit(tgt, pat, ctx)) return true;
          continue;
        }
        var pick = kind === 'first' ? args.slice(0, 1) : kind === 'last' ? args.slice(-1) : args.slice(0, 2);
        if (pick.some(function (a) { return a.trim() !== '' && tp.argHit(a, pat, ctx); })) return true;
      }
    }
    return false;
  },
};

// ==== 72-workdetect ====
// What counts as a file-changing action in a transcript (D88 batch 6): a translation of hooks/lib/work-detect.js (`isCountedWork` and
// what it calls). One definition, shared by the tasklist Stop gate and any check that judges work. A relative path is judged against
// the session's directory (the payload's `cwd`); where that cannot be settled (no usable directory) it counts as not under the temp
// root (counted, native_unable at `workdetect.*`). Keys: task_guards.toml (workdetect.*, taskkit.*).
'use strict';
var wd = {
  UNSURE: { unsure: true },
  // `os.tmpdir()` of the request's environment.
  tmpdir: function () {
    var names = ah.cfg('taskkit.tmp_env_names'), p = '/tmp';
    for (var i = 0; i < names.length; i++) { var v = ah.env.get(names[i]); if (v) { p = v; break; } }
    return p.length > 1 && p.slice(-1) === '/' ? p.slice(0, -1) : p;
  },
  re: function (key, flags) { return jx.re(key, flags); },
  // Blank the contents of single- and double-quoted spans (delimiters included).
  neutralize: function (cmd) {
    var out = [], single = false, dbl = false;
    for (var i = 0; i < cmd.length; i++) {
      var c = cmd.charAt(i), hasNext = i + 1 < cmd.length;
      if (single) { out.push(' '); if (c === "'") single = false; continue; }
      if (dbl) {
        if (c === '\\' && hasNext) { out.push('  '); i++; continue; }
        out.push(' ');
        if (c === '"') dbl = false;
        continue;
      }
      if (c === "'") { single = true; out.push(' '); } else if (c === '"') { dbl = true; out.push(' '); } else out.push(c);
    }
    return out.join('');
  },
  // A redirect to a file; one into the null device writes nothing (GH #459: `cmd >/dev/null` is not a file change).
  fileRedirect: function (s) {
    var kept = s.replace(/(?<![0-9&])>{1,2}(?!&)\s*(\S+)/g, function (m, target) { return wd.re('workdetect.dev_null').test(target) ? ' ' : m; });
    return /(?<![0-9&])>{1,2}(?!&)/.test(kept);
  },
  // The first command segment that makes a Bash command count as work (the whole command when none does alone): what the block names.
  workSegment: function (cmd) {
    var segs = cmd.split(/&&|\|\||;|\||\n/);
    for (var i = 0; i < segs.length; i++) { var g = segs[i].trim(); if (g && wd.bashWork(wd.neutralize(g))) return g; }
    return cmd;
  },
  bashWork: function (n) { return wd.re('workdetect.always_work', 'i').test(n) || wd.re('workdetect.command_position', 'i').test(n) || wd.fileRedirect(n); },
  isUnder: function (path, root) { return path === root || (path.indexOf(root) === 0 && path.charAt(root.length) === '/'); },
  // `isUnderTmpRoot(p)`.
  underTmp: function (p, cx) {
    if (!p) return false;
    if (p.charAt(0) === '/') return wd.isUnder(ah.path.resolveAbs(p), cx.tmp);
    if (!cx.cwd || cx.cwd.charAt(0) !== '/') { ah.unable('workdetect:relative_no_cwd'); return false; }
    return wd.isUnder(ah.path.resolve(cx.cwd, p), cx.tmp);
  },
  // The paths a session's ONE user request names (cx.requested: [{raw, abs}]), or [] when the session has more than one request,
  // none, or the window does not hold the whole transcript. A path that is, or holds, the session directory is not an output.
  requestedPaths: function (lines, cx, complete) {
    if (!complete) return [];
    var skip = ah.cfg('workdetect.request_skip_prefixes'), trim = ah.cfg('workdetect.request_path_trim'), count = 0, raws = [];
    for (var i = 0; i < lines.length; i++) {
      var raw = lines[i];
      if (raw.indexOf('"user"') < 0) continue;
      var r = jx.parse(raw.trim());
      if (r.unsure) { ah.unable('workdetect:request_line_unsure'); continue; }
      var e = r.v;
      if (r.invalid || !e || e.type !== 'user' || e.isMeta === true || !e.message) continue;
      var c = e.message.content, txt = '', isResult = false;
      if (typeof c === 'string') txt = c;
      else if (Array.isArray(c)) {
        for (var k = 0; k < c.length; k++) {
          if (c[k] && c[k].type === ah.cfg('task_guard.tool_result_type')) isResult = true;
          else if (c[k] && c[k].type === 'text' && typeof c[k].text === 'string') txt += (txt ? '\n' : '') + c[k].text;
        }
      }
      var head = txt.trim();
      if (isResult || !head || skip.some(function (x) { return head.indexOf(x) === 0; })) continue;
      count++;
      var re = wd.re('workdetect.request_path_re', 'g'), m;
      while ((m = re.exec(txt)) !== null) {
        var t = (m[1] || m[2] || '');
        while (t.length > 0 && trim.indexOf(t.charAt(t.length - 1)) >= 0) t = t.slice(0, -1);
        if (t.length > 1) raws.push(t);
      }
    }
    if (count !== 1) return [];
    var home = ah.home(), out = [];
    for (var j = 0; j < raws.length; j++) {
      var abs;
      if (raws[j].charAt(0) === '/') abs = ah.path.resolveAbs(raws[j]);
      else if (raws[j].charAt(0) === '~') { if (!home || (raws[j].length > 1 && raws[j].charAt(1) !== '/')) continue; abs = ah.path.resolveAbs(home + raws[j].slice(1)); }
      else if (cx.cwd) abs = ah.path.resolve(cx.cwd, raws[j]);
      else continue;
      if (abs === '/' || (cx.cwd && wd.isUnder(ah.path.resolveAbs(cx.cwd), abs))) continue;
      out.push({ raw: raws[j], abs: abs });
    }
    return out;
  },
  // Whether `fp` is, or is inside, a path the single user request named.
  inRequested: function (fp, cx) {
    if (!cx.requested || cx.requested.length === 0) return false;
    var abs;
    if (fp.charAt(0) === '/') abs = ah.path.resolveAbs(fp);
    else if (cx.cwd) abs = ah.path.resolve(cx.cwd, fp);
    else return false;
    return cx.requested.some(function (r) { return wd.isUnder(abs, r.abs); });
  },
  // `isExcludedWritePath(fp)`: the scratchpad, an anti-hall state directory, or a copy under the temp root.
  excludedWritePath: function (fp, cx) {
    if (!fp) return false;
    if (wd.inRequested(fp, cx)) return true;
    if (wd.re('workdetect.scratchpad_path').test(fp) || wd.re('workdetect.state_dir').test(fp)) return true;
    return wd.underTmp(fp, cx);
  },
  // A session whose working directory is the scratchpad writes relative paths there (hooks/lib/work-detect.js hasExcludedPathHint).
  cwdScratch: function (cx) { return !!cx && !!cx.cwd && wd.re('workdetect.scratchpad_path').test(cx.cwd + '/'); },
  pathHint: function (cmd, root, cx) {
    return wd.cwdScratch(cx) || !!cmd && ((cx.requested || []).some(function (r) { return cmd.indexOf(r.raw) >= 0 || cmd.indexOf(r.abs) >= 0; }) || wd.re('workdetect.scratchpad_path').test(cmd) || wd.re('workdetect.state_dir').test(cmd) || (!!root && cmd.indexOf(root) >= 0));
  },
  allPathsExcluded: function (n, cx) {
    var toks = n.split(/\s+/).filter(Boolean);
    for (var i = 0; i < toks.length; i++) if (toks[i].indexOf('/') >= 0 && !wd.excludedWritePath(toks[i], cx)) return false;
    return true;
  },
  // `segmentEscapesHousekeeping(seg)`.
  escapesHousekeeping: function (seg) {
    var n = wd.neutralize(seg);
    if (n.indexOf('$(') >= 0 || n.indexOf('`') >= 0) return true;
    var m = /(?<![0-9&])>{1,2}(?!&)\s*(\S+)/.exec(n);
    return m ? !wd.re('workdetect.dev_null').test(m[1]) && !wd.re('workdetect.tmp_housekeeping_target', 'i').test(m[1]) : false;
  },
  // The command without heredoc bodies, or null when a body holds a command substitution.
  stripHeredocBodies: function (cmd) {
    var out = [], delim = null, lines = cmd.split('\n');
    for (var li = 0; li < lines.length; li++) {
      var line = lines[li];
      if (delim !== null) {
        if (line.indexOf('$(') >= 0 || line.indexOf('`') >= 0) return null;
        if (line.trim() === delim) delim = null;
        continue;
      }
      out.push(line);
      var neutral = wd.neutralize(line), hash = -1;
      for (var i = 0; i < neutral.length; i++) if (neutral.charAt(i) === '#' && (i === 0 || /\s/.test(neutral.charAt(i - 1)))) { hash = i === 0 ? 0 : i - 1; break; }
      var code = hash >= 0 ? line.slice(0, hash) : line, scan = hash >= 0 ? neutral.slice(0, hash) : neutral, at = -1;
      for (var k = 0; k + 1 < scan.length; k++) {
        if (scan.charAt(k) === '<' && scan.charAt(k + 1) === '<' && !(k > 0 && scan.charAt(k - 1) === '<') && scan.charAt(k + 2) !== '<') {
          var bs = 0;
          while (k > bs && scan.charAt(k - 1 - bs) === '\\') bs++;
          // a shift inside arithmetic (`$((1<<2))`, `(( x << 3 ))`) is no heredoc
          var pre = scan.slice(0, k);
          if (bs % 2 === 0 && pre.split('((').length <= pre.split('))').length) { at = k; break; }
        }
      }
      if (at < 0) continue;
      var m = wd.re('workdetect.heredoc_delimiter').exec(code.slice(at));
      if (m) delim = m[1].replace(/\\([^\n\r\u2028\u2029])|['"]/g, function (_, c) { return c || ''; });
    }
    return out.join('\n');
  },
  // `isDevswarmHousekeepingOnly(rawCmd)`: every segment is a DevSwarm launcher verb or a crontab call, with no escaping write.
  housekeepingOnly: function (raw) {
    if (!raw) return false;
    var cmd = raw;
    if (raw.indexOf('<<') >= 0) { cmd = wd.stripHeredocBodies(raw); if (cmd === null) return false; }
    var segs = cmd.split(/&&|\|\||;|\||\n|(?<![<>])&(?!>)/), saw = false;
    for (var i = 0; i < segs.length; i++) {
      var s = segs[i].trim();
      if (!s) continue;
      saw = true;
      var cron = wd.re('workdetect.crontab_segment', 'i').exec(s);
      var isCron = cron !== null && !/[A-Za-z0-9_.-]/.test(s.charAt(cron[0].length));
      if (!wd.re('workdetect.devswarm_housekeeping', 'i').test(s) && !isCron) return false;
      if (wd.escapesHousekeeping(s)) return false;
    }
    return saw;
  },
  // `cmd` without its unquoted shell comments (`# ...` to the end of the line; the newline stays). A `#` starts one only at the start of
  // a word: not inside quotes, `$'..'`, `${..}`, after an escape or inside a word. Where the reading is unsure (a backtick, `$(` inside
  // double quotes, an unclosed quote) the command is returned as it is, so a write is never dropped.
  stripComments: function (cmd) {
    if (cmd.indexOf('#') < 0) return cmd;
    var out = '', q = '', start = true, depth = 0, from = 0;
    for (var i = 0; i < cmd.length; i++) {
      var c = cmd.charAt(i), d = cmd.charAt(i + 1);
      if (q === "'") { if (c === "'") q = ''; continue; }
      if (c === '\\') { i++; if (d !== '\n') start = false; continue; }
      if (q === 'ansi') { if (c === "'") q = ''; continue; }
      if (c === '`' || (q === '"' && c === '$' && d === '(')) return cmd;
      if (q === '"') { if (c === '"') q = ''; continue; }
      if (c === '#' && start && depth === 0) {
        var end = cmd.indexOf('\n', i);
        out += cmd.slice(from, i);
        from = end < 0 ? cmd.length : end;
        i = from - 1;
        continue;
      }
      start = c === ' ' || c === '\t' || c === '\n' || c === ';' || c === '&' || c === '|';
      if (c === "'" || c === '"') q = c;
      else if (c === '$' && d === "'") { q = 'ansi'; i++; }
      else if (c === '$' && d === '$') i++;
      else if (c === '$' && d === '{') { depth++; i++; }
      else if (c === '}' && depth > 0) depth--;
    }
    return q === '' && depth === 0 ? out + cmd.slice(from) : cmd;
  },
  // The value `name` surely has where `code` (a command without comments and heredoc bodies) reads it: assigned exactly once (the name
  // appears nowhere else without `$`), to a value matching `value`, as its own statement before every read, outside any subshell, loop or
  // condition; null otherwise.
  plainVar: function (code, name, value) {
    var neutral = wd.neutralize(code);
    if (new RegExp(ah.cfg('workdetect.plain_var_eval_re')).test(neutral)) return null;
    var seen = new RegExp('(?<![\\w$./{-])' + name + '(?![\\w./-])', 'g'), at = [], m;
    while ((m = seen.exec(code)) !== null) at.push(m.index);
    if (at.length !== 1) return null;
    var i = at[0], a = new RegExp('^' + name + '=("|\'|)(' + value + ')\\1(?=[ \\t]*(?:;|\\n|&&|$))').exec(code.slice(i));
    if (a === null || neutral.charAt(i) !== code.charAt(i)) return null;
    var before = neutral.slice(0, i).replace(/export[ \t]+$/, ''), use = code.search(new RegExp('\\$\\{?' + name + '(?!\\w)'));
    if (!/(?:^|;|\n|&&)[ \t]*$/.test(before) || new RegExp(ah.cfg('workdetect.plain_var_blockers_re')).test(before)) return null;
    if (use >= 0 && (use < i || (/&&[ \t]*$/.test(before) && /;|\n|\|\|/.test(neutral.slice(i, use))))) return null;
    return a[2];
  },
  // ---- temp and scratch targets of a read-only role: one rule for Bash and the edit tools ----
  tmpRoots: function () {
    var names = ah.cfg('command.tmp_env_names'), roots = ah.cfg('command.tmp_fixed_roots').slice(), home = ah.home() || '';
    for (var i = 0; i < names.length; i++) {
      var v = ah.env.get(names[i]);
      if (!v) continue;
      v = v.charAt(0) === '/' ? ah.path.resolveAbs(v) : '';
      // a temp variable that is the root or holds the home directory would open everything in it
      if (v && v !== '/' && !(home && wd.isUnder(home, v))) { roots.push(v); var r = ah.fs.realpath(v); if (r) roots.push(r); }
    }
    return roots;
  },
  tempPath: function (p) {
    var res = ah.cfg('workdetect.excluded_outside_res').concat(ah.cfg('command.scratch_path_res'));
    for (var i = 0; i < res.length; i++) if (new RegExp(res[i]).test(p)) return true;
    return wd.re('workdetect.scratchpad_path').test(p) || wd.tmpRoots().some(function (t) { return p !== t && wd.isUnder(p, t); });
  },
  // Whether absolute path `abs` is a temp or scratch path that stays one with links resolved and lies in no git checkout.
  scratchTarget: function (abs) {
    if (!abs || /[*?[{]/.test(abs) || !wd.tempPath(abs)) return false;
    var cur = abs, rest = '', st;
    while ((st = ah.fs.lstat(cur)) === null && cur.lastIndexOf('/') > 0) { rest = cur.slice(cur.lastIndexOf('/')) + rest; cur = cur.slice(0, cur.lastIndexOf('/')); }
    var real = st !== null && st.kind !== 'error' ? ah.fs.realpath(cur) : null;
    if (real === null || !wd.tempPath(real + rest)) return false; // a dangling link, or one that leads out of temp space
    var mark = ah.cfg('edit_guard.scratch_git_marker');
    for (var d = real + rest; ; d = d.slice(0, d.lastIndexOf('/'))) {
      var m = ah.fs.lstat(d + '/' + mark);
      if (m !== null && (m.kind !== 'error' || ah.fs.isDir(d))) return false; // under a plain file the lookup only fails
      if (d.lastIndexOf('/') <= 0) return ah.fs.lstat('/' + mark) === null;
    }
  },
  // Whether `code` (one text of wd.roleTexts) makes no link, clone or extraction and runs no text the guard cannot read, so the path a
  // write names is the file it reaches (edit_guard.scratch_unsafe_res). A statement that only sets variables (command.scratch_setter_words)
  // is left out: wd.certainVars reads through no variable it names.
  scratchCommand: function (code) {
    var setters = new RegExp('(^|[;&|\\n({]|\\b(?:then|do|while|until|if)\\s)(\\s*)(?:' + ah.cfg('command.scratch_setter_words').join('|') + ')(?=\\s)', 'g');
    var bare = code.replace(/['"\\]/g, '').replace(setters, '$1$2');
    return !ah.cfg('edit_guard.scratch_unsafe_res').some(function (r) { return new RegExp(r).test(bare); });
  },
  // Where the substitution whose text starts at `i` ends (the index after its `)`), or -1: it is unclosed or holds something this reader
  // does not follow (a backtick, a comment, a `case`, whose patterns end in a lone `)`).
  subEnd: function (s, i) {
    for (var dbl = false; i < s.length; i++) {
      var c = s.charAt(i);
      if (c === '\\') { i++; continue; }
      if (c === '`') return -1;
      if (c === '"') { dbl = !dbl; continue; }
      if (c === '$' && s.charAt(i + 1) === '(') { i = wd.subEnd(s, i + 2) - 1; if (i < 0) return -1; continue; }
      if (dbl) continue;
      if (c === "'") { i = s.indexOf("'", i + 1); if (i < 0) return -1; continue; }
      if ((c === '#' && /\s/.test(s.charAt(i - 1))) || (c === 'c' && /^case\s/.test(s.slice(i, i + 5)) && !/\w/.test(s.charAt(i - 1)))) return -1;
      if (c === '(') { i = wd.subEnd(s, i + 1) - 1; if (i < 0) return -1; continue; }
      if (c === ')') return i + 1;
    }
    return -1;
  },
  // What a substitution prints, when command.scratch_known_subs knows it (`mktemp -d`, a plain `date`), else a variable nobody set.
  subValue: function (inner) {
    var known = ah.cfg('command.scratch_known_subs'), m;
    for (var i = 0; i < known.length; i++) {
      if ((m = new RegExp(known[i].re).exec(inner.trim())) !== null) return known[i].value.replace('{tmp}', wd.tmpdir()).replace('{1}', m[1] || '');
    }
    return '$AH_OPAQUE';
  },
  // `text` without comments, each substitution that runs replaced by its value (wd.subValue), `$$` and arithmetic by a number: {code, subs},
  // `subs` the texts of the substitutions. null when one cannot be read. `body`: the text is an unquoted heredoc body, where quotes and `#`
  // mean nothing.
  readSubs: function (text, body) {
    var out = [], subs = [], dbl = body === true, i = 0, n = text.length, end;
    while (i < n) {
      var c = text.charAt(i), d = text.charAt(i + 1);
      if (c === '\\') { out.push(c + d); i += 2; continue; }
      if (c === "'" && !dbl) {
        for (end = i + 1; end < n && text.charAt(end) !== "'"; end++) if (text.charAt(end) === '\\' && text.charAt(i - 1) === '$') end++;
        if (end >= n) return null;
        out.push(text.slice(i, end + 1)); i = end + 1; continue;
      }
      if (c === '"' && !body) dbl = !dbl;
      if (c === '#' && !dbl && (i === 0 || /[\s;&|(]/.test(text.charAt(i - 1)))) { end = text.indexOf('\n', i); i = end < 0 ? n : end; continue; }
      if (c === '$' && d === '$') { out.push('0'); i += 2; continue; }
      if (c === '`' || (c === '$' && d === '(')) {
        var from = c === '`' ? i + 1 : i + 2, inner;
        if (c === '`') { for (end = from; end < n && text.charAt(end) !== '`'; end++) if (text.charAt(end) === '\\') end++; end = end < n ? end + 1 : -1; } else end = wd.subEnd(text, from);
        if (end < 0) return null;
        inner = text.slice(from, end - 1);
        if (c === '$' && inner.charAt(0) === '(' && inner.charAt(inner.length - 1) === ')') {
          if (/\$\(|`/.test(inner)) return null;
          out.push('0');
        } else { subs.push(inner); out.push(wd.subValue(inner)); }
        i = end; continue;
      }
      out.push(c); i++;
    }
    return { code: out.join(''), subs: subs };
  },
  // Every text of a command that runs in this shell, or null when one cannot be read: the command without comments and heredoc bodies, then
  // the text of each substitution, read the same way. A body fed to a shell stays (tp.bodies); of any other unquoted body only the substitutions run.
  roleTexts: function (cmd) {
    var texts = [], todo = [cmd], bodies, r, cap = ah.cfgNum('command.scratch_max_texts');
    while (todo.length > 0) {
      if (texts.length >= cap) return null;
      var text = todo.shift(), held = [];
      if (text.indexOf('<<') >= 0) {
        text = tp.bodies(text).shell;
        bodies = wd.cutBodies(text);
        if (bodies === null) return null;
        text = bodies.code; held = bodies.held;
      }
      if ((r = wd.readSubs(text)) === null) return null;
      texts.push(r.code.replace(/\$\{([A-Za-z_]\w*)\}(?!\w)/g, '$$$1'));
      todo = todo.concat(r.subs);
      for (var h = 0; h < held.length; h++) { if ((r = wd.readSubs(held[h], true)) === null) return null; todo = todo.concat(r.subs); }
    }
    return texts;
  },
  // The unquoted heredoc bodies left in `text`: {code, held}, or null when one never closes.
  cutBodies: function (text) {
    var code = [], held = [], delim = null, cur = [], lines = text.split('\n'), m;
    for (var i = 0; i < lines.length; i++) {
      if (delim !== null) { if (lines[i].trim() === delim) { held.push(cur.join('\n')); delim = null; } else cur.push(lines[i]); continue; }
      code.push(lines[i]);
      var at = tp.heredocAt(lines[i]);
      if (at >= 0 && (m = wd.re('workdetect.heredoc_delimiter').exec(lines[i].slice(at))) !== null) { delim = m[1]; cur = []; }
    }
    return delim === null ? { code: code.join('\n'), held: held } : null;
  },
  // The variables of `code` a scratch write may go through, {name: value}: the temp variables of the environment that the command does not
  // name, and each one the command names once without `$`, where it assigns a plain literal (edit_guard.scratch_value_re, or
  // command.scratch_value_re: it may start at another such variable, and hold a space inside quotes). Whether that statement ran does not
  // matter: the variable then holds nothing. None is read when the command runs text that could set any (workdetect.plain_var_eval_re).
  certainVars: function (code) {
    var vars = {}, neutral = wd.neutralize(code), re = /(?<![\w$.\/{-])([A-Za-z_]\w*)=/g, m;
    var once = function (n, times) { return (code.match(new RegExp('(?<![\\w$./{-])' + n + '(?![\\w./-])', 'g')) || []).length === times; };
    var values = [ah.cfg('edit_guard.scratch_value_re'), ah.cfg('command.scratch_value_re')].map(function (v) { return new RegExp('^("|\'|)(' + v + ')\\1(?=[ \\t]*(?:[;\\n|&)]|$))'); });
    if (new RegExp(ah.cfg('workdetect.plain_var_eval_re')).test(neutral)) return vars;
    ah.cfg('command.tmp_env_names').forEach(function (n) { var v = ah.env.get(n); if (v && once(n, 0)) vars[n] = v; });
    while ((m = re.exec(neutral)) !== null) {
      if (!once(m[1], 1)) continue;
      var rest = code.slice(m.index + m[0].length), a = values[0].exec(rest) || values[1].exec(rest);
      var v = a === null || (a[1] === '' && a[2].indexOf(' ') >= 0) ? null : wd.expand(a[2], vars);
      if (v !== null) vars[m[1]] = v;
    }
    return vars;
  },
  // Whether the one `cd` of `code` surely ran before every later statement: a statement of its own, outside any group, loop, pipe or condition,
  // into a folder that exists or that a `mkdir` right before it made. A relative target after it is then where the words say.
  certainCd: function (code, cwd, vars) {
    var neutral = wd.neutralize(code), at = [], re = /(?<![\w$.\/{=-])cd(?=\s)/g, m;
    while ((m = re.exec(neutral)) !== null) at.push(m.index);
    if (at.length !== 1) return false;
    var before = neutral.slice(0, at[0]), stop = /;|\n|&&|\|\||\||&|$/.exec(neutral.slice(at[0]));
    var words = wd.words(code.slice(at[0], at[0] + stop.index)).words, to = words.length === 2 ? wd.expand(words[1], vars) : null;
    if (to === null || to.charAt(0) !== '/' || /[|&]$/.test(stop[0].replace('&&', '')) || new RegExp(ah.cfg('workdetect.plain_var_blockers_re')).test(before)) return false;
    var made = false, chain = before.slice(Math.max(before.lastIndexOf(';'), before.lastIndexOf('\n')) + 1).split('&&'), start = at[0] - chain.join('&&').length;
    if (chain.pop().trim() !== '') return false;
    for (var i = 0; i < chain.length; i++) {
      var w = wd.words(code.slice(start, start + chain[i].length)).words;
      start += chain[i].length + 2;
      if (w[0] !== 'mkdir') return false; // `test && cd <temp>; echo > f`: the `cd` may not run
      if (w.slice(1).some(function (a) { return wd.expand(a, vars) === to; })) made = true;
    }
    return made || ah.fs.isDir(to) || wd.segments(before).some(function (g) {
      var mk = wd.words(g).words;
      return mk[0] === 'mkdir' && mk.slice(1).some(function (a) { return wd.expand(a, vars) === to; });
    });
  },
  // Whether `text` runs a git subcommand of command.role_git_subcommands (commit, push), a dry run aside; a `sh -c` text is read too.
  roleGit: function (text, depth) {
    var subs = ah.cfg('command.role_git_subcommands'), dry = ah.cfg('command.role_git_dry_flags'), shells = ah.cfg('workdetect.shell_verbs'), level = depth || 0;
    return wd.segments(text).some(function (seg) {
      var rw = wd.words(seg), words = rw.words, at = 0;
      while (at < words.length && /^[A-Za-z_]\w*=|^(?:then|do|else|if|while|until|!)$/.test(words[at])) at++;
      return wrapperCommands(words, at, ah.cfg('workdetect.bash_wrappers'), null, rw.raws).cands.some(function (c) {
        var cw = words.slice(c.idx), i = 1;
        if (cw.length < 2) return false;
        if (shells.indexOf(wd.base(cw[0])) >= 0) {
          for (; i + 1 < cw.length; i++) if (/^-[A-Za-z]*c[A-Za-z]*$/.test(cw[i])) return level < ah.cfgNum('workdetect.shell_depth_max') && wd.roleGit(cw[i + 1], level + 1);
          return false;
        }
        if (wd.base(cw[0]) !== 'git') return false;
        for (; i < cw.length && cw[i].charAt(0) === '-'; i++) if (cw[i] === '-C' || cw[i] === '-c') i++;
        return subs.indexOf(cw[i]) >= 0 && !cw.slice(i + 1).some(function (a) { return dry.indexOf(a) >= 0; });
      });
    });
  },
  // `cp x <existing temp folder>`: the file lands in the folder under its own name, so each landing path is judged too.
  copiesIntoScratch: function (w) {
    var words = wd.words(w.seg).words, rec = ah.cfg('transcript_protect.recursive_opt_res');
    if (words.some(function (a) { return a.charAt(0) === '-' && rec.some(function (r) { return new RegExp(r).test(a); }); })) return false;
    var plain = words.slice(1).filter(function (a) { return a !== '' && a.charAt(0) !== '-'; }).slice(0, -1);
    return plain.length > 0 && plain.every(function (a) {
      var to = w.abs + '/' + a.replace(/\/+$/, '').replace(/^.*\//, '');
      return wd.scratchTarget(to) && !ah.fs.isDir(to);
    });
  },
  // A device file or one of anti-hall's own bookkeeping files: a read-only role may write it.
  roleOwnFile: function (abs) {
    return ah.cfg('workdetect.excluded_path_res').some(function (r) { return new RegExp(r).test(abs); }) || wd.re('workdetect.state_dir').test(abs);
  },
  // Whether a read-only role's Bash command commits, pushes, or writes anything but a device file, anti-hall's own bookkeeping files or a
  // scratch target. It reads shell words only: what a program does (python or node code, a script file that is run) is not seen.
  roleBlocked: function (cmd, cwd) {
    var texts = wd.roleTexts(cmd), makers = ah.cfg('command.scratch_dir_verbs'), ours = wd.roleOwnFile;
    // a command that cannot be split into its texts gets no scratch exemption
    if (texts === null) return wd.roleGit(cmd) || wd.bashWrites(cmd, { cwd: cwd, vars: {} }).some(function (w) { return w.abs === null || !ours(w.abs); });
    if (texts.some(function (t) { return wd.roleGit(t); })) return true;
    var vars = wd.certainVars(texts[0]), safe = null, cd = null;
    return texts.some(function (text, n) {
      // a substitution starts where the command stands by then: after a `cd` that is not certain, nowhere the guard can name
      var moves = n > 0 && /(?<![\w$.\/{=-])cd\s/.test(wd.neutralize(texts[0]));
      return wd.bashWrites(text, { cwd: moves ? null : cwd, vars: vars, fixed: true }).some(function (w) {
        if (w.abs === null) return true;
        if (ours(w.abs)) return false;
        if (safe === null) safe = texts.every(wd.scratchCommand);
        if (safe && w.moved && n === 0 && cd === null) cd = wd.certainCd(text, cwd, vars);
        if (!safe || (w.moved && (n > 0 || !cd)) || !wd.scratchTarget(w.abs)) return true;
        return ah.fs.isDir(w.abs) && !(w.kind === 'dest' && wd.copiesIntoScratch(w)) && makers.indexOf(wd.base(wd.words(w.seg).words[0] || '')) < 0;
      });
    });
  },
  // Whether every target of an edit tool call is a scratch target (none named, or a `..` or unresolvable one, is not).
  scratchEdit: function (paths, cwd) {
    return paths.length > 0 && paths.every(function (fp) {
      if (typeof fp !== 'string' || fp === '' || /(?:^|\/)\.\.(?:\/|$)/.test(fp)) return false;
      if (fp.charAt(0) !== '/' && !(typeof cwd === 'string' && cwd.charAt(0) === '/')) return false;
      return wd.scratchTarget(fp.charAt(0) === '/' ? ah.path.resolveAbs(fp) : ah.path.resolve(cwd, fp));
    });
  },
  // ---- the files a command writes (GH #794: the work count names real files, never command strings) ----
  // The command split into simple commands at `&&`, `||`, `;`, `|` (not the `|` of a `>|` clobber redirect), a newline, a lone `&`, a parenthesis, a backtick or `$(`, cut where the
  // quote-blanked copy shows the separator (a separator inside a quoted span is text).
  // Shell comments are left out, unless `keepComments` (a text whose heredoc bodies could not be told apart from code).
  segments: function (text, keepComments) {
    var cmd = keepComments ? text : wd.stripComments(text), n = wd.neutralize(cmd), out = [], from = 0, re = /&&|\|\||;|(?<!>)\||\n|(?<![<>&])&(?![&>])|\$\(|[()`]/g, m;
    while ((m = re.exec(n)) !== null) { out.push(cmd.slice(from, m.index)); from = m.index + m[0].length; }
    out.push(cmd.slice(from));
    return out;
  },
  // One simple command read as words with aligned raw spellings and redirect targets: {words: [text], raws: [text], redirects: [text]}. Quotes are removed, a backslash escapes
  // the next character, fd redirects (`2>&1`, `>&2`) and input redirects (`< f`, `<<EOF`) name no written file.
  words: function (seg) {
    var words = [], raws = [], redirects = [], cur = [], has = false, from = 0, i = 0, len = seg.length;
    function flush() { if (has) { words.push(cur.join('')); raws.push(seg.slice(from, i)); } cur = []; has = false; }
    function readWord() {
      while (i < len && /\s/.test(seg.charAt(i))) i++;
      var w = [], any = false;
      while (i < len && !/\s/.test(seg.charAt(i))) {
        var c = seg.charAt(i);
        if (c === "'") { i++; while (i < len && seg.charAt(i) !== "'") w.push(seg.charAt(i++)); i++; any = true; }
        else if (c === '"') { i++; while (i < len && seg.charAt(i) !== '"') { if (seg.charAt(i) === '\\' && i + 1 < len) i++; w.push(seg.charAt(i++)); } i++; any = true; }
        else if (c === '\\' && i + 1 < len) { w.push(seg.charAt(i + 1)); i += 2; any = true; }
        else if (c === '>' || c === '<') break;
        else { w.push(c); i++; any = true; }
      }
      return any ? w.join('') : null;
    }
    while (i < len) {
      var ch = seg.charAt(i);
      if (/\s/.test(ch)) { flush(); i++; continue; }
      if (ch === '>') {
        if (has && !/^(?:\d*|&)$/.test(cur.join(''))) flush(); else { cur = []; has = false; }
        i++;
        if (seg.charAt(i) === '>') i++;
        if (seg.charAt(i) === '|') i++;
        if (seg.charAt(i) === '&') { i++; readWord(); continue; }
        var t = readWord();
        if (t !== null) redirects.push(t);
        continue;
      }
      if (ch === '<') {
        flush(); i++;
        if (seg.charAt(i) === '<') { i++; if (seg.charAt(i) === '-' || seg.charAt(i) === '<') i++; }
        readWord();
        continue;
      }
      if (ch === "'" || ch === '"' || ch === '\\') { if (!has) from = i; var q = readWord(); if (q !== null) { cur.push(q); has = true; } continue; }
      if (!has) from = i;
      cur.push(ch); has = true; i++;
    }
    flush();
    return { words: words, raws: raws, redirects: redirects };
  },
  // The file arguments of a git command that changes working-tree files by name (workdetect.git_write_subcommands): `rm`/`mv`/`restore` name
  // their files; `checkout` names them after `--`, or, with no `--`, as the arguments that are existing files (a branch or ref is not one).
  // `args`: the words after `git`; `dir`: the working directory. Returns the file words (unresolved).
  gitWrites: function (args, dir, vars) {
    var table = ah.cfg('workdetect.git_write_subcommands'), sub = '', at = -1;
    for (var i = 0; i < args.length; i++) {
      if (args[i] === '-C' || args[i] === '-c') { i++; continue; }
      if (args[i].charAt(0) === '-') continue;
      sub = args[i]; at = i; break;
    }
    var mode = at >= 0 && Object.prototype.hasOwnProperty.call(table, sub) ? table[sub] : '';
    if (mode === '') return [];
    var rest = args.slice(at + 1), dashes = rest.indexOf('--'), out = [];
    // an index-only form (`git restore --staged`) changes no working-tree file (workdetect.git_readonly_flag_res)
    var ro = ah.cfg('workdetect.git_readonly_flag_res');
    if (Object.prototype.hasOwnProperty.call(ro, sub) && rest.some(function (a) { return ro[sub].some(function (re) { return new RegExp(re).test(a); }); })) return [];
    if (mode === 'dashes' && dashes >= 0) return rest.slice(dashes + 1);
    for (var j = 0; j < rest.length; j++) {
      var a = rest[j];
      if (a === '--source' || a === '-s') { j++; continue; }
      if (a === '--' || a === '' || a.charAt(0) === '-') continue;
      if (mode === 'dashes') {
        var e = wd.expand(a, vars);
        if (e === null) continue;
        var abs = e.charAt(0) === '/' ? e : (dir ? ah.path.resolve(dir, e) : '');
        if (abs === '' || ah.fs.kind(abs) !== 'file') continue;
      }
      out.push(a);
    }
    return out;
  },
  // `$NAME` / `${NAME}` and a leading `~` read against `vars` (and HOME); null when a variable is not known (the path is then not a path
  // this count can name).
  expand: function (w, vars) {
    var home = ah.home() || '', bad = false;
    var r = w.replace(/\$(?:\{([A-Za-z_]\w*)\}|([A-Za-z_]\w*))/g, function (m, a, b) {
      var k = a || b;
      if (Object.prototype.hasOwnProperty.call(vars, k)) return vars[k];
      if (k === 'HOME' && home) return home;
      bad = true; return m;
    });
    if (bad || r.indexOf('$') >= 0) return null;
    if (r === '~' || r.indexOf('~/') === 0) { if (!home) return null; r = home + r.slice(1); }
    return r;
  },
  // Whether a git command (the words after `git`) is one of the subcommands that change files without naming them (workdetect.git_unknown_subcommands).
  gitUnknown: function (args) {
    var table = ah.cfg('workdetect.git_unknown_subcommands'), sub = '', at = -1;
    for (var i = 0; i < args.length; i++) {
      if (args[i] === '-C' || args[i] === '-c') { i++; continue; }
      if (args[i].charAt(0) === '-') continue;
      sub = args[i]; at = i; break;
    }
    if (at < 0 || !Object.prototype.hasOwnProperty.call(table, sub)) return false;
    var want = table[sub], rest = args.slice(at + 1);
    // a dry run or a check (`git apply --check`, `git clean -n`) changes nothing (workdetect.git_readonly_flag_res)
    var ro = ah.cfg('workdetect.git_readonly_flag_res');
    if (Object.prototype.hasOwnProperty.call(ro, sub) && rest.some(function (a) { return ro[sub].some(function (re) { return new RegExp(re).test(a); }); })) return false;
    if (want.indexOf('*') >= 0) return true;
    if (want.indexOf('<none>') >= 0 && rest.filter(function (a) { return a !== '' && a.charAt(0) !== '-'; }).length === 0) return true;
    return rest.some(function (a) { return want.indexOf(a) >= 0; });
  },
  // The basename of a command word.
  base: function (w) { return w.slice(w.lastIndexOf('/') + 1); },
  has: function (o, k) { return Object.prototype.hasOwnProperty.call(o, k); },
  // Whether `w` is option `key`: the word itself, or (for a one-letter option `-X`) a cluster of short flags that ends in it (`-czf` is `-f`).
  optMatch: function (w, key) {
    if (w === key) return true;
    return /^-[A-Za-z]$/.test(key) && /^-[A-Za-z]+$/.test(w) && w.charAt(w.length - 1) === key.charAt(1);
  },
  // Whether a destination word names another machine (`host:path`, `user@host:path`, `rsync://host/path`): nothing local is written
  // (workdetect.remote_target_res).
  remoteTarget: function (t) {
    var res = ah.cfg('workdetect.remote_target_res');
    for (var i = 0; i < res.length; i++) if (new RegExp(res[i]).test(t)) return true;
    return false;
  },
  // An indirect runner (`xargs`, `find`, `parallel`, workdetect.indirect_verbs): a write verb is looked for only where a command STARTS, never
  // among the words that are its arguments or another command's options: the word after the runner's own options (`xargs`, `parallel`), or
  // the word after `-exec`/`-execdir`/`-ok`/`-okdir` (`find`, workdetect.indirect_exec_words). A command found there is judged by its own
  // argument list (up to workdetect.indirect_end_words): a write verb of workdetect.bash_write_verbs (`sed` only with an in-place flag among
  // ITS arguments), else the same tests as a command typed on its own (`xargs perl -pi`, `find -exec tar xzf`). `find -delete` writes files it
  // does not name. Returns what `unknownWrite` returns.
  indirectWrite: function (verb, rest, raws) {
    var verbs = ah.cfg('workdetect.bash_write_verbs'), execs = ah.cfg('workdetect.indirect_exec_words'), flags = ah.cfg('workdetect.indirect_write_flags');
    var ends = ah.cfg('workdetect.indirect_end_words'), skip = ah.cfg('workdetect.indirect_skip_words'), starts = [], found = false, unknown = false, targets = [], i;
    if (wd.has(flags, verb) && rest.some(function (a) { return flags[verb].indexOf(a) >= 0; })) return { targets: [] };
    if (wd.has(execs, verb)) {
      for (i = 0; i + 1 < rest.length; i++) if (execs[verb].indexOf(rest[i]) >= 0) starts.push(i + 1);
    } else {
      var parsed = wrapperOptionEnd([verb].concat(rest), 0, raws ? [verb].concat(raws) : null, ah.cfg('workdetect.bash_wrappers'));
      if (parsed.overflow) return { targets: [] };
      parsed.cands.forEach(function (c) { if (c.idx > 0 && c.idx <= rest.length) starts.push(c.idx - 1); });
    }
    for (var s = 0; s < starts.length; s++) {
      var end = starts[s];
      while (end < rest.length && ends.indexOf(rest[end]) < 0) end++;
      var sub = rest.slice(starts[s], end), subRaws = raws ? raws.slice(starts[s], end) : null;
      var commands = wrapperCommands(sub, 0, ah.cfg('workdetect.bash_wrappers'), null, subRaws);
      if (commands.overflow) return { targets: [] };
      for (var c = 0; c < commands.cands.length; c++) {
        var cw = sub.slice(commands.cands[c].idx);
        if (cw.length === 0) continue;
        var v = wd.base(cw[0]);
        if (!wd.has(verbs, v)) {
          var inner = wd.unknownWrite(cw, subRaws ? subRaws.slice(commands.cands[c].idx) : null);
          if (inner !== null) { found = true; if (inner.targets.length === 0) unknown = true; targets = targets.concat(inner.targets); }
          continue;
        }
        var args = cw.slice(1);
        if (verbs[v] === 'sed' && !args.some(function (a) { return /^-[A-Za-z]*i/.test(a) || a.indexOf('--in-place') === 0; })) continue;
        // `find -exec cp {} DEST \;`: the destination of a `last`-mode verb is named by the command that follows the verb
        if (verbs[v] === 'last') {
          var tail = args.filter(function (a) { return a !== '' && a.charAt(0) !== '-' && skip.indexOf(a) < 0; });
          if (tail.length > 0) { found = true; targets.push(tail[tail.length - 1]); continue; }
        }
        found = true;
        unknown = true;
      }
    }
    return found ? { targets: unknown ? [] : targets } : null;
  },
  // Whether a simple command (its words from the command word on) writes files it does not name: an indirect runner over a write verb, a
  // file-changing git subcommand, or a command of workdetect.unknown_write_res (matched case-sensitively: `-I` is not `-i`, `-C` is not `-c`),
  // minus the dry runs and listings of workdetect.unknown_write_readonly_res. A command of workdetect.old_style_option_verbs (`tar xzf`) is read
  // as if its first word had a dash. Returns null when the command writes nothing unnamed, else `{targets: [word]}`: the destination words the
  // command does name (workdetect.unknown_write_targets, or the first matching rule of workdetect.unknown_write_targets_when; `[]` when it names
  // none, so the write counts as one unknown file), judged like any other write target (a device file, a path outside the project). A
  // destination on another machine (workdetect.remote_target_res) writes nothing here: null.
  unknownWrite: function (cw, raws) {
    var verb = wd.base(cw[0]), rest = cw.slice(1);
    if (verb === 'git') return wd.gitUnknown(rest) ? { targets: [] } : null;
    if (ah.cfg('workdetect.indirect_verbs').indexOf(verb) >= 0) return wd.indirectWrite(verb, rest, raws ? raws.slice(1) : null);
    if (ah.cfg('workdetect.old_style_option_verbs').indexOf(verb) >= 0 && rest.length > 0 && /^[A-Za-z]+$/.test(rest[0])) {
      cw = [cw[0], '-' + rest[0]].concat(rest.slice(1));
      rest = cw.slice(1);
    }
    var joined = cw.join(' '), res = ah.cfg('workdetect.unknown_write_res'), hit = false, i;
    for (i = 0; i < res.length && !hit; i++) if (new RegExp(res[i]).test(joined)) hit = true;
    if (!hit) return null;
    var ro = ah.cfg('workdetect.unknown_write_readonly_res');
    for (i = 0; i < ro.length; i++) if (new RegExp(ro[i]).test(joined)) return null;
    var how = ah.cfg('workdetect.unknown_write_targets'), when = ah.cfg('workdetect.unknown_write_targets_when'), spec = null;
    if (wd.has(when, verb)) for (i = 0; i < when[verb].length && spec === null; i++) if (new RegExp(when[verb][i].re).test(joined)) spec = when[verb][i].keys;
    if (spec === null) {
      if (!wd.has(how, verb)) return { targets: [] };
      spec = how[verb];
    }
    var plain = rest.filter(function (a) { return a !== '' && a.charAt(0) !== '-' && a.indexOf('=') < 0; });
    function named(t) { return wd.remoteTarget(t) ? null : { targets: [t] }; }
    for (i = 0; i < spec.length; i++) {
      var key = spec[i];
      if (key === 'last') { if (plain.length > 1) return named(plain[plain.length - 1]); continue; }
      if (key.charAt(key.length - 1) === '=') {
        for (var a = 0; a < rest.length; a++) if (rest[a].indexOf(key) === 0) return named(rest[a].slice(key.length));
        continue;
      }
      for (var b = 0; b < rest.length - 1; b++) if (wd.optMatch(rest[b], key)) return named(rest[b + 1]);
    }
    return { targets: [] };
  },
  // The files one command writes. Returns [{abs, seg, kind}]: `abs` is the absolute path (null for one the count cannot name), `kind` is
  // `redirect` (a `>`/`>>`/`&>` target with output), `redirect_empty` (`: > f`, a bare `> f`), `tee`, `dest` (the destination of `cp`/`mv`) or `verb` (a file argument of a write
  // verb, workdetect.bash_write_verbs). A write whose target cannot be named (an unknown variable, a relative path with no working
  // directory, `patch`, `git apply`, `xargs sed -i`, `git stash pop`...) is `{abs: null, kind: 'unknown'}`: it counts as ONE unknown project
  // file, never zero (GH #794: a write the count cannot see makes the session look stale, not idle).
  // `cx.vars`: the variables known before the command; with `cx.fixed` they are the only ones read (an assignment in the command adds none).
  bashWrites: function (cmd, cx, depth) {
    var body = cmd, unsplit = false;
    if (cmd.indexOf('<<') >= 0) { var st = wd.stripHeredocBodies(cmd); if (st !== null) body = st; else unsplit = true; }
    var verbs = ah.cfg('workdetect.bash_write_verbs'), wrappers = ah.cfg('workdetect.bash_wrappers'), builtins = ah.cfg('workdetect.assign_builtins');
    var shells = ah.cfg('workdetect.shell_verbs'), emptyVerbs = ah.cfg('workdetect.empty_redirect_verbs'), out = [], vars = Object.assign({}, cx.vars), moved = false;
    var segs = wd.segments(body, unsplit), dir = cx.cwd, level = depth || 0;
    for (var i = 0; i < segs.length; i++) {
      var seg = segs[i];
      if (!seg.trim()) continue;
      var rw = wd.words(seg), words = rw.words, targets = [];
      rw.redirects.forEach(function (t) { targets.push({ t: t, kind: 'redirect' }); });
      // leading NAME=value assignments (kept for later segments of the same command; `export NAME=value` too), then wrapper words
      var at = 0;
      for (;;) {
        if (at < words.length && /^[A-Za-z_]\w*=/.test(words[at])) {
          var eq = words[at].indexOf('=');
          var val = cx.fixed ? null : wd.expand(words[at].slice(eq + 1), vars);
          if (cx.fixed) { /* wd.certainVars has read the assignments */ }
          else if (val !== null) vars[words[at].slice(0, eq)] = val;
          else if (cx.vars) delete vars[words[at].slice(0, eq)]; // a seeded variable now holds something unknown
          at++;
        } else if (at < words.length && builtins.indexOf(words[at]) >= 0) at++;
        else break;
      }
      var parsed = wrapperCommands(words, at, wrappers, null, rw.raws), beforeCd = dir, cdDirs = [];
      parsed.cands.forEach(function (c) {
        if (c.idx >= words.length || wd.base(words[c.idx]) !== 'cd') { cdDirs.push(beforeCd); return; }
        moved = true;
        var cdArg = words.slice(c.idx + 1).filter(function (a) { return a.charAt(0) !== '-' || a === '-'; })[0];
        var cdTo = cdArg === undefined ? null : wd.expand(cdArg, vars);
        if (cdTo === null || cdTo === '-') cdDirs.push(null);
        else if (cdTo.charAt(0) === '/') cdDirs.push(ah.path.resolveAbs(cdTo));
        else cdDirs.push(beforeCd ? ah.path.resolve(beforeCd, cdTo) : null);
      });
      if (parsed.overflow || cdDirs.some(function (d) { return d !== cdDirs[0]; })) dir = null;
      else if (cdDirs.length > 0) dir = cdDirs[0];
      var unknown = parsed.overflow, nested = null, nestedWrites = [];
      if (parsed.cands.every(function (c) { return c.idx >= words.length || emptyVerbs.indexOf(wd.base(words[c.idx])) >= 0; })) targets.forEach(function (x) { x.kind = 'redirect_empty'; });
      for (var candidate = 0; candidate < parsed.cands.length; candidate++) {
        at = parsed.cands[candidate].idx;
        nested = null;
        if (at < words.length && wd.base(words[at]) !== 'cd') {
          var verb = words[at].slice(words[at].lastIndexOf('/') + 1), mode = Object.prototype.hasOwnProperty.call(verbs, verb) ? verbs[verb] : '';
          var args = words.slice(at + 1);
          if (shells.indexOf(verb) >= 0) {
            // `bash -c 'cmd'`: the script is read for its own writes (down to shell_depth_max levels), else it counts as one unknown file
            var ci = -1;
            for (var q = 0; q < args.length; q++) if (/^-[A-Za-z]*c[A-Za-z]*$/.test(args[q])) { ci = q; break; }
            if (ci >= 0 && ci + 1 < args.length) {
              if (level < ah.cfgNum('workdetect.shell_depth_max')) nested = wd.bashWrites(args[ci + 1], { cwd: dir }, level + 1);
              else unknown = true;
            }
          } else if (mode === 'sed') {
            var inplace = args.some(function (a) { return /^-[A-Za-z]*i/.test(a) || a.indexOf('--in-place') === 0; });
            if (!inplace) mode = '';
            else {
              var scripted = false, rest = [];
              for (var k = 0; k < args.length; k++) {
                if (args[k] === '-e' || args[k] === '-f' || args[k] === '--expression' || args[k] === '--file') { scripted = true; k++; continue; }
                if (args[k] !== '' && (args[k].charAt(0) !== '-' || args[k] === '-')) rest.push(args[k]);
              }
              args = scripted ? rest : rest.slice(1);
              mode = 'all';
            }
          } else if (mode !== '') {
            // `cp -t DIR files`: the destination is the directory named by the option, not the last argument
            var tdir = null;
            if (mode === 'last') {
              for (var m = 0; m < args.length; m++) {
                if ((args[m] === '-t' || args[m] === '--target-directory') && m + 1 < args.length) { tdir = args[m + 1]; break; }
                if (args[m].indexOf('--target-directory=') === 0) { tdir = args[m].slice('--target-directory='.length); break; }
              }
            }
            args = args.filter(function (a) { return a !== '--' && !(a.charAt(0) === '-' && a.length > 1); });
            if (tdir !== null) {
              // each source lands in the directory under its own name: N files are N writes
              var srcs = args.filter(function (a) { return a !== tdir; }), base = tdir.replace(/\/+$/, '');
              args = srcs.length > 0 ? srcs.map(function (a) { return base + '/' + a.slice(a.lastIndexOf('/') + 1); }) : [tdir];
            }
            else if (mode === 'last') args = args.slice(-1);
            else if (mode === 'rest') args = args.slice(1);
          }
          if (mode !== '' && nested === null) {
            var destVerb = ah.cfg('workdetect.progress_dest_verbs').indexOf(verb) >= 0;
            args.forEach(function (a, idx) { targets.push({ t: a, kind: verb === 'tee' ? 'tee' : destVerb && idx === args.length - 1 ? 'dest' : 'verb' }); });
          }
          else if (verb === 'git') wd.gitWrites(args, dir, vars).forEach(function (a) { targets.push({ t: a, kind: 'verb' }); });
          else if (nested === null && mode === '') {
            var uw = wd.unknownWrite(words.slice(at), rw.raws.slice(at));
            if (uw !== null) {
              // an extraction that names no destination lands in the working directory: one that is scratch or temp space is no project work
              // (only when no destination option is present in a form the target parse did not read, e.g. `--directory=DIR` or `-CDIR`)
              var destOpts = (ah.cfg('workdetect.unknown_write_targets')[verb] || []).filter(function (k) { return k !== 'last'; });
              var destGiven = words.slice(at + 1).some(function (w) { return destOpts.some(function (o) { return w.indexOf(o) === 0; }); });
              if (uw.targets.length === 0 && dir && !destGiven && ah.cfg('workdetect.unknown_write_cwd_verbs').indexOf(verb) >= 0 && !wd.countablePath(dir + '/', cx)) { /* counts nothing */ }
              else if (uw.targets.length === 0) unknown = true;
              else uw.targets.forEach(function (a) { targets.push({ t: a, kind: 'verb' }); });
            }
          }
          if (verb === 'git' && wd.gitUnknown(args) && targets.length === rw.redirects.length) unknown = true;
        }
        if (nested !== null) nested.forEach(function (w) { if (!nestedWrites.some(function (x) { return x.abs === w.abs && x.kind === w.kind && x.seg === w.seg; })) nestedWrites.push(w); });
      }
      targets = targets.filter(function (t, idx) { return !targets.slice(0, idx).some(function (x) { return x.t === t.t && x.kind === t.kind; }); });
      var named = 0;
      for (var j = 0; j < targets.length; j++) {
        var e = wd.expand(targets[j].t, vars);
        if (e === '' || e === '-') continue;
        if (e === null) { unknown = true; continue; }
        var abs;
        if (e.charAt(0) === '/') abs = ah.path.resolveAbs(e);
        else if (dir) abs = ah.path.resolve(dir, e);
        else { ah.unable('workdetect:relative_no_cwd'); unknown = true; continue; }
        var row = { abs: abs, seg: seg.trim(), kind: targets[j].kind };
        if (moved && e.charAt(0) !== '/') row.moved = true;
        out.push(row);
        named++;
      }
      nestedWrites.forEach(function (w) { out.push(w); });
      if (unknown) out.push({ abs: null, seg: seg.trim(), kind: 'unknown', cwd: dir || null });
    }
    return out;
  },
  // Whether a written path is project work the tasklist gate counts: not the scratchpad, anti-hall's own progress/history/handover files,
  // the request's TMPDIR or a path named by the one user request (excludedWritePath), and not a device file (workdetect.excluded_path_res).
  // With a known project root (cx.root) a path outside the project and the session's directory is not project work either: all of them with
  // guards.tasklistProjectOnly on (cx.projectOnly), else those under a temp directory (workdetect.excluded_outside_res). A path inside
  // the project is never excluded by a temp pattern, so a project that lives under a temp directory keeps its own files.
  countablePath: function (abs, cx) {
    if (!abs) return false;
    var always = ah.cfg('workdetect.excluded_path_res');
    for (var i = 0; i < always.length; i++) if (new RegExp(always[i]).test(abs)) return false;
    // a path INSIDE the project is never excluded by where it lives (a project under TMPDIR, a subdirectory named `scratchpad`): only
    // anti-hall's own bookkeeping files (workdetect.state_dir) and what the one user request names are left out there
    if (cx.root && (wd.isUnder(abs, cx.root) || (cx.cwd && wd.isUnder(abs, cx.cwd)))) {
      return !(wd.inRequested(abs, cx) || wd.re('workdetect.state_dir').test(abs));
    }
    if (wd.excludedWritePath(abs, cx)) return false;
    if (!cx.root) return true;
    if (cx.projectOnly) return false;
    var outside = ah.cfg('workdetect.excluded_outside_res');
    for (var j = 0; j < outside.length; j++) if (new RegExp(outside[j]).test(abs)) return false;
    return true;
  },
  // Whether one write of `bashWrites` is project work: an unknown one is (counted as one file), a shell redirect into a log file is not
  // (workdetect.excluded_redirect_res), any other is judged by its path.
  countableWrite: function (w, cx) {
    if (w.kind === 'unknown') return true;
    if (w.kind === 'redirect' || w.kind === 'redirect_empty') {
      var logs = ah.cfg('workdetect.excluded_redirect_res');
      for (var i = 0; i < logs.length; i++) if (new RegExp(logs[i], 'i').test(w.abs)) return false;
    }
    return wd.countablePath(w.abs, cx);
  },
  // Whether a tool use writes at least one project file (the file-based count, GH #794): an Edit/Write path or a Bash command's write targets
  // (wd.bashWrites), judged by wd.countablePath. Shared by every check that asks "was there real work after time T".
  countedFiles: function (tu, cx) {
    var name = tu.name && typeof tu.name === 'string' ? tu.name : '', input = tu.input ? tu.input : null;
    if (ah.cfg('workdetect.never_work_tools').indexOf(name) >= 0) return false;
    if (ah.cfg('workdetect.mutating_tools').indexOf(name) >= 0) {
      var fp = input && typeof input.file_path === 'string' ? input.file_path : '';
      if (!fp) return false;
      if (fp.charAt(0) !== '/' && !cx.cwd) return false;
      return wd.countablePath(fp.charAt(0) === '/' ? ah.path.resolveAbs(fp) : ah.path.resolve(cx.cwd, fp), cx);
    }
    if (name !== 'Bash') return false;
    var cmd = input && typeof input.command === 'string' ? input.command : '';
    if (!cmd || wd.housekeepingOnly(cmd)) return false;
    return wd.bashWrites(cmd, cx).some(function (w) { return wd.countableWrite(w, cx); });
  },
  // `isCountedWork(tu)` for a tool-use block.
  counted: function (tu, cx) {
    var name = tu.name && typeof tu.name === 'string' ? tu.name : '';
    if (ah.cfg('workdetect.never_work_tools').indexOf(name) >= 0) return false;
    var input = tu.input ? tu.input : null;
    if (ah.cfg('workdetect.mutating_tools').indexOf(name) >= 0) {
      var fp = input && typeof input.file_path === 'string' ? input.file_path : '';
      return !wd.excludedWritePath(fp, cx);
    }
    if (name === 'Bash') {
      var cmd = input && typeof input.command === 'string' ? input.command : '';
      if (!cmd || wd.housekeepingOnly(cmd)) return false;
      var n = wd.neutralize(cmd);
      if (!wd.bashWork(n)) return false;
      // a session that only integrates (merges, cherry-picks, switches) what delegated workers committed made no edit of its own
      if (cx.skipIntegration) {
        var rest = n.replace(wd.re('workdetect.integration_work', 'ig'), ' ');
        if (rest !== n && !wd.bashWork(rest)) { cx.integrationSkipped = (cx.integrationSkipped || 0) + 1; return false; }
      }
      var scratchOnly = wd.pathHint(cmd, cx.tmp, cx) && !wd.re('workdetect.always_work', 'i').test(n) && wd.allPathsExcluded(n, cx);
      return !scratchOnly;
    }
    return false;
  },
};
