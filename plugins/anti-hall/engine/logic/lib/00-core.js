// 00-core.js: shared lib, 16 modules concatenated in file-name order (formerly lib/00-ah.js .. lib/55-wrapper-script.js). Section markers keep the old names.

// ==== 00-ah ====
// anti-hall check logic: the `ah` API every check script uses (D88). The engine installs only the raw, generic,
// read-only primitives as `ahHost`; this file shapes them. Editable like every other script here.
'use strict';
// The engine returns `undefined` for an absent optional value; the API gives `null`.
function ahNull(v) { return v === undefined ? null : v; }
// The hook payload's session id during the running check call, '' outside one or when the payload carries none. A runtime serves many
// sessions, so it is set on entry and the previous value ('' outside any entry) restored on every way out (a thrown error too).
var ahCall = { session: '' };
// The check's entry as the engine registers it (script.check_scope, script.module_entry): it only remembers the id around the call.
function ahEntry(f) {
  return function (p) {
    var sid = p && typeof p.session_id === 'string' ? p.session_id : '';
    var was = ahCall.session;
    ahCall.session = sid;
    try { return f.apply(this, arguments); } finally { ahCall.session = was; }
  };
}
// Node turns a lone surrogate into U+FFFD when it encodes a string to UTF-8 (a hash, a file write); the host cannot take one.
var ahWfRe = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g;
function ahWf(t) { return typeof t === 'string' ? t.replace(ahWfRe, '\ufffd') : t; }
// Count a case this script could not model exactly (at `site`, a short stable name such as `task-tracker.state_unsure`): a stand-in (stand_in: the script went on with a stand-in value) or, with `kind` 'abandoned', a dropped decision (abandoned). The caller applies the native decision.
function ahUnableCount(site, kind) { try { if (kind === undefined) ahHost.unable(site); else ahHost.unable(site, kind); } catch (e) { /* a lost count never changes a decision */ } }
// `req`: the `ah.request` object the memo was last checked under. The engine installs a fresh one before EVERY check call, so a new
// call re-reads `cfgGen` once (a defaults reload between calls is seen) and the rest of the call costs no host call.
var ahCfgMemo = { gen: -1, map: new Map(), req: null };
// Memo hits and misses of this call's `ah.cfg` / `ah.settings` reads: handed to the host with the next call's one `cfgGen` read (no host call of their own).
var ahCfgTally = { hit: 0, miss: 0 };
// Settings values read in this call, by kind + key: the settings chain and the request's home/env are fixed for a call (`useHome` drops them).
var ahSetMemo = { req: null, map: new Map() };
function ahSet(kind, key, read) {
  ah.cfgGen();
  if (ahSetMemo.req !== ah.request) { ahSetMemo.req = ah.request; ahSetMemo.map = new Map(); }
  var k = kind + '\u0000' + key, m = ahSetMemo.map;
  if (m.has(k)) { ahCfgTally.hit++; return m.get(k); }
  ahCfgTally.miss++;
  var v = read(key);
  m.set(k, v);
  return v;
}
// Tracker-row indexes (ah.transcript.trackedIndex) by rows array; weak, so an array nobody holds takes its index with it.
var ahTrackedIdx = new WeakMap();
var ah = {
  // Replaced before EVERY check call: authoritative dispatcher options, including --host. Never daemon-global state.
  request: {},
  // The defaults generation, read from the host once per check call (a defaults reload between calls is seen by the next one). Every memo keyed on it uses this.
  cfgGen: function () {
    var r = ah.request;
    if (ahCfgMemo.req !== r || r === undefined || r === null) {
      var h = ahCfgTally.hit, mi = ahCfgTally.miss;
      ahCfgTally.hit = 0; ahCfgTally.miss = 0;
      var g = ahHost.cfgGen(h, mi);
      if (g !== ahCfgMemo.gen) { ahCfgMemo.gen = g; ahCfgMemo.map = new Map(); }
      ahCfgMemo.req = r;
    }
    return ahCfgMemo.gen;
  },
  // Defaults entries, memoized until the engine loads a new defaults snapshot (a file edit or a plugin update).
  cfg: function (key) {
    ah.cfgGen();
    var v = ahCfgMemo.map.get(key);
    if (v === undefined) { ahCfgTally.miss++; v = JSON.parse(ahHost.cfg(key)); ahCfgMemo.map.set(key, v); } else ahCfgTally.hit++;
    return v;
  },
  cfgNum: function (key) { return ahHost.cfgNum(key); },
  unable: function (site, kind) { ahUnableCount(site, kind); },
  // Add `by` (default 1) to the registered counter `name` ([metric.<name>] in a defaults file); `labels` = {label: value} or
  // [label, value, ...]. A lost count never changes a decision.
  metric: function (name, labels, by) {
    try {
      var o = labels || {};
      if (Array.isArray(o)) { o = {}; for (var i = 0; i + 1 < labels.length; i += 2) o[String(labels[i])] = String(labels[i + 1]); }
      ahHost.metric(name, JSON.stringify(o), by === undefined ? 1 : by);
    } catch (e) { /* telemetry only */ }
  },
  // One advisory event of `kind` (flagged, asked, confirmed, injected, suppressed, jev_error) under `metric`; a lost count never changes a decision.
  // {current, top: [[rule, n]..], last}: recorded guard blocks of the session, its most frequent rules, and the latest other session's count.
  sessionBlocks: function (sid) { try { return JSON.parse(ahHost.sessionBlocks(sid)); } catch (e) { return { current: 0, top: [], last: 0 }; } },
  advisory: function (kind, metric) { try { ahHost.advisory(kind, metric); } catch (e) { /* telemetry only */ } },
  // The hook's own environment (the request's, never the daemon's); null when a variable is unset.
  env: {
    get: function (name) { return ahNull(ahHost.env(name)); },
    passwdHome: function () { return ahNull(ahHost.passwdHome()); },
  },
  // The SCOPED write: an atomic write of `text` to `rel`, a path relative to the home directory that lies under the state
  // directory (~/.anti-hall). Throws
  // for a path outside it, a link below it or a text over the cap (the check then takes its failure policy); returns false
  // when the disk refuses.
  state: {
    // `o.leaveTemp`: a failed rename leaves the temporary file behind, as the Node writers do (for a writer whose parity suite compares the directory).
    writeAtomic: function (rel, t, o) { return ahHost.writeAtomic(rel, ahWf(t), !!(o && o.leaveTemp)); },
    // The SCOPED append, same path rules; one O_APPEND write. false when the disk refuses.
    appendFile: function (rel, t) { return ahHost.appendFile(rel, ahWf(t)); },
    // The cross-process lock file `rel` (Node lock protocol) with the timings of the defaults group `group`: a handle, or null
    // when it could not be taken. A lock still held when the call ends is released by the engine.
    // `waitMs` (optional) replaces the group's wait (never past script.lock_wait_max_ms). Up to script.lock_max_held at once; take nested ones in a fixed order.
    lock: function (rel, group, waitMs) { return ahNull(ahHost.lockAcquire(rel, group, waitMs === undefined ? null : waitMs)); },
    // A kernel flock on a file no other (Node) writer locks: a handle, 'busy' (the wait ran out), 'failed' (not acquired: the file cannot be opened or is a link, or flock failed: write nothing),
    // or null (ONLY: this platform or filesystem has no flock at all; the one case a caller may use another lock instead). Release with unlock.
    flock: function (rel, group, waitMs) { var h = ahNull(ahHost.flockAcquire(rel, group, waitMs === undefined ? null : waitMs)); return h === 0 ? 'busy' : (h === -1 ? 'failed' : h); },
    unlock: function (h) { return ahHost.lockRelease(h); },
    // The fenced commit of a file guarded by the lock `h` taken in this call: `fenceSweep` (right after taking the lock, before
    // reading `rel`) removes earlier holders' staged copies `<rel><infix>*`; `writeFenced` stages, re-checks that `h` is still
    // ours, then renames; false when the lock was taken over (nothing of ours lands over the new holder's write).
    fenceSweep: function (rel, infix) { return ahHost.fenceSweep(rel, infix); },
    // `guard` (optional): [[rel, key, max], ...]; the commit is discarded when a watched number is above its bound at the rename.
    writeFenced: function (rel, t, h, infix, guard) { return ahHost.writeFenced(rel, ahWf(t), h, infix, guard === undefined || guard === null ? null : JSON.stringify(guard)); },
    // The retention sweep of the state files of one writer prefix (stale ones go; `keep` stays).
    // Scoped read of a file under the state directory (null when absent, unreadable or over the cap).
    readText: function (rel) { return ahNull(ahHost.stateRead(rel)); },
    // Delete ONE regular file under the state directory; true when removed.
    remove: function (rel) { return ahHost.stateRemove(rel); },
    // Delete up to `max` regular files of a state sub-directory whose name starts with `prefix` and that are older than `ageMs` (oldest
    // first, capped by script.sweep_max_remove). Returns the number removed.
    sweep: function (dirRel, prefix, ageMs, max) { return ahHost.stateSweep(dirRel, prefix, ageMs, max); },
    // The scoped operations under any absolute `root` (the home directory, or a project root): `rel` must start with the state
    // directory. op: 'write', 'after_reply' (atomic, landing only once the reply was delivered), 'append', 'mkdir', 'remove', 'rename' (the text is the destination, relative like `rel`).
    op: function (root, op, rel, t) { return ahHost.fileOp(root, rel, t === undefined ? '' : ahWf(t), op); },
    prune: function (prefix, keep) { ahHost.pruneState(prefix, keep === undefined ? null : keep); },
  },
  // Whether the last exec was tried and gave no answer: out of time, not started, or its output not complete (an engine without the
  // host call: false). A place macOS keeps the engine from is not one.
  execUnanswered: function () { return typeof ahHost.execUnanswered === 'function' && ahHost.execUnanswered() === true; },
  // One allow-listed program (script.exec_programs), bounded in time, output and number of runs per call, with the request's
  // environment plus `env` (an object) on top. Returns {status, stdout, stderr, truncated}, or null when it was not allowed, could
  // not start, timed out, or its output was incomplete.
  exec: function (prog, args, opts) {
    opts = opts || {};
    var pairs = [];
    if (opts.env) for (var k in opts.env) if (Object.prototype.hasOwnProperty.call(opts.env, k)) pairs.push(k, String(opts.env[k]));
    var r = ahHost.exec(prog, args || [], opts.cwd === undefined ? null : opts.cwd, pairs, opts.timeoutMs === undefined ? 0 : opts.timeoutMs);
    return r === null ? null : JSON.parse(r);
  },
  // The engine's one clock: milliseconds since the epoch (tests pin it).
  clock: {
    now: function () { return ahHost.now(); },
    // Local calendar fields of an instant: {year, month (1-12), day, hour, minute, second, weekday (0 = Sunday), offsetMinutes}.
    local: function (ms) { var r = ahHost.localTime(ms === undefined ? ahHost.now() : ms); return JSON.parse(r); },
  },
  // Call right before the first change to shared state: the time limit is lifted for the rest of the call (an interrupt after the
  // change would defer the call, and the Node hook would apply the change again).
  commit: function () { ahHost.commit(); },
  home: function () { return ahHost.home(); },
  // Mark a file under the write root (a stable launcher) executable; false when it is not a plain file there.
  markExecutable: function (rel) { return ahHost.fileExec(rel) === true; },
  // Make absolute directory `h` the home of the rest of this call (settings, skips and the scoped state reads and writes), as a Node
  // hook whose os.homedir() falls back to the passwd home sees it. false (nothing changed) for a path that is not absolute.
  useHome: function (h) { ahSetMemo.req = null; return ahHost.useHome(h); },
  pid: function () { return ahHost.pid(); },
  fnv: function (t) { return ahHost.fnv(t); },
  contentHash: function (parts) { return ahHost.contentHash(parts); },
  settings: {
    bool: function (key) { return ahSet('b', key, ahHost.settingBool); },
    enum: function (key) { return ahSet('e', key, ahHost.settingEnum); },
    str: function (key) { return ahSet('s', key, ahHost.settingStr); },
    num: function (key) { return ahSet('n', key, ahHost.settingNum); },
    // null on an engine without the host function: the caller then says nothing about where the value came from.
    numOverridden: function (key) { return typeof ahHost.settingNumOverridden === 'function' ? ahSet('o', key, ahHost.settingNumOverridden) : null; },
    // Like `num`, but a value below the entry's minimum is dropped (the next source is asked), the way the Node `settings.get` does.
    numStrict: function (key) { return ahSet('m', key, ahHost.settingNumStrict); },
    // The effective value of a free-text setting (its default when unset).
    str: function (key) { return ahSet('s', key, ahHost.settingStr); },
    skipped: function (guard) { return ahHost.skipped(guard); },
    // `get(section, key, dflt)` of the settings chain for the described entry; `dflt` undefined: the entry's own default.
    // Returns {status: 'value'|'none'|'undecidable', value}.
    get: function (key, dflt, root) {
      var r = JSON.parse(ahHost.settingGet(key, dflt === undefined ? '' : JSON.stringify(dflt), root || ''));
      return { status: ['value', 'none', 'undecidable'][r[0]], value: r[1] };
    },
  },
  fs: {
    isFile: function (p) { return ahHost.isFile(p); },
    size: function (p) { return ahNull(ahHost.fileSize(p)); },
    // {free, total} bytes of the volume `p` is on, read now, or null.
    space: function (p) { return JSON.parse(ahHost.diskSpace(p)); },
    realpath: function (p) { return ahNull(ahHost.realpath(p)); },
    // {kind: 'file'|'dir'|'link'|'other', size, mtimeMs, mode} of the path itself (links not followed), or null.
    // {kind: 'error', code} when it exists but cannot be examined; null when it does not exist.
    lstat: function (p) { return JSON.parse(ahHost.lstat(p)); },
    // {path} or {error: 'NotFound' | <other io error kind>}: the canonical path, or why there is none.
    realpathEx: function (p) { return JSON.parse(ahHost.realpathEx(p)); },
    isDir: function (p) { return ahHost.isDir(p); },
    // 'file' | 'dir' | 'link' (not followed) | null
    kind: function (p) { return ahNull(ahHost.kind(p)); },
    mtimeMs: function (p) { return ahNull(ahHost.mtimeMs(p)); },
    // File names sorted by bytes, or null.
    listDir: function (p) { return ahNull(ahHost.listDir(p)); },
    // Sorted entry names, or null (not a directory, or over the listing cap).
    readdir: function (p) { return ahNull(ahHost.readdir(p)); },
    // The target text of a symbolic link, or null.
    readlink: function (p) { return ahNull(ahHost.readlink(p)); },
    readText: function (p, max) { return ahNull(ahHost.readText(p, max === undefined ? 0 : max)); },
    // Lowercase hex SHA-256 of a regular file (links not followed), or null.
    sha256File: function (p) { return ahNull(ahHost.fileSha256(p)); },
    // The first `n` bytes of a regular file as lowercase hex, or null.
    readHeadHex: function (p, n) { return ahNull(ahHost.readHeadHex(p, n)); },
    // {place, waiting} of the guarded place (macOS privacy folder) that keeps `p` from being read, or null; waiting = the system
    // has not answered yet (a later try may work), else it refused. An engine older than these scripts has no such function:
    // nothing is reported blocked there.
    blocked: function (p) { return ahHost.fsBlocked ? JSON.parse(ahHost.fsBlocked(p) || 'null') : null; },
  },
  // The numeric user id of the engine's process (the hook runs as the same user).
  uid: function () { return ahHost.uid(); },
  path: {
    isAbsolute: function (p) { return ahHost.pathIsAbsolute(p); },
    basename: function (p) { return ahHost.pathBasename(p); },
    join: function (a, b) { return ahHost.pathJoin(a, b); },
    resolveAbs: function (p) { return ahHost.pathResolveAbs(p); },
    relative: function (a, b) { return ahHost.pathRelative(a, b); },
    resolve: function (a, b) { return ahHost.pathResolve(a, b); },
  },
  // Linear-time regex (no catastrophic backtracking): flags 'i' ignore case, 'm' multiline, 'r' engine syntax, else JavaScript syntax.
  re: {
    test: function (src, flags, text) { return ahHost.reTest(src, flags || '', text); },
    // [start, end] in UTF-16 units of the first match, or null (the host's `None` reaches JS as `undefined`; callers test `=== null`).
    find: function (src, flags, text) { return ahNull(ahHost.reFind(src, flags || '', text)); },
    findAll: function (src, flags, text) {
      var flat = ahHost.reFindAll(src, flags || '', text), out = [];
      for (var i = 0; i + 1 < flat.length; i += 2) out.push([flat[i], flat[i + 1]]);
      return out;
    },
    // The distinct finite numbers the matches of a regex spell in `text` (characters of `strip` removed from each match first), sorted
    // ascending: one native pass over megabytes of text, then a list to bisect.
    numbers: function (src, flags, text, strip) { return JSON.parse(ahHost.reNumbers(src, flags || '', text, strip || '')); },
  },
  // The effective value of a defaults key through the owner's editable layers (settings.json, config.toml, shipped default).
  cfgLive: function (key) { return JSON.parse(ahHost.cfgLive(key)); },
  // The same with the project layer of `cwd` (`<root>/.anti-hall/engine.toml`, keys listed in layers.project_settings) laid over it.
  cfgProject: function (key, cwd) { return JSON.parse(ahHost.cfgProject(key, typeof cwd === 'string' ? cwd : '')); },
  sha1: function (t) { return ahHost.sha1(ahWf(t)); },
  sha256: function (t) { return ahHost.sha256(ahWf(t)); },
  // Whether a blockedOn reason names the owner or a human (a word of dispatch_tier.owner_values): the engine's one owner matcher, the
  // same the agent tracker's hold_owner uses (GH #959).
  ownerNamed: function (t) { return typeof t === 'string' && ahHost.ownerNamed(ahWf(t)); },
  // The engine's outbound secret scrubber (the `jev.scrub_rules` of the plugin's jev.toml).
  scrub: function (t) { return ahHost.scrubSecrets(t); },
  log: function (kind, t) { ahHost.log(kind, t); },
  // Milliseconds left of the request being answered (null outside a daemon). The Jev ask itself is in lib/60-b3.js.
  jev: {
    deadlineLeftMs: function () { return ahNull(ahHost.deadlineLeftMs()); },
    // The shadow reviews due: [[id, wholeDays, decisions]] (the review state is updated as Node updates it), or null when the state cannot be worked on.
    reviewDue: function (afterDays, minDecisions) { var r = ahHost.jevReviewDue(afterDays, minDecisions); return r === null || r === undefined ? null : JSON.parse(r); },
    // Record that the review reminder named these integration ids.
    reviewShown: function (ids) { ahHost.jevReviewShown(JSON.stringify(ids)); },
    // The one-time legacy-key notice: {notice: string|null}, or {unsure: true} when only Node can say.
    // The 7-day verdict scorecard {generatedAt, integrations: [{id, calls, suggestion, reason, mode}], transports} (the jev-report data), or null
    // when it could not be built. Read-only.
    weeklyScorecard: function () { var r = ahHost.jevWeeklyScorecard(); return r === null || r === undefined ? null : JSON.parse(r); },
    keyNotice: function (jevOn, judgeOn, allowAnthropic) { return JSON.parse(ahHost.jevKeyNotice(!!jevOn, !!judgeOn, !!allowAnthropic)); },
  },
  sys: {
    // {available: bytes|null, total: bytes} of this machine; available counts reclaimable cache.
    memory: function () { return JSON.parse(ahHost.memory()); },
  },
  repo: {
    // {unsure, toplevel, root}: the checkout around a directory (root: the outermost superproject); unsure when the answer
    // depends on something the engine does not reproduce.
    // `ancestor` (default true) is the Node `missingPath: 'ancestor'` option of `resolveContext`.
    context: function (dir, ancestor) { return JSON.parse(ahHost.repoContext(dir, ancestor === undefined ? true : !!ancestor)); },
  },
  // Sleep `ms` (bounded per call and in total by hostproc.sleep_max_ms / sleep_total_max_ms; the wait is not script time).
  sleep: function (ms) { ahHost.sleep(ms); },
  // Processes (ahHost proc primitives; bounded, no rule about which process).
  proc: {
    // {rows: [{pid, ppid, cmd}]} of the process table, or null when the listing failed; the pids shown can be signalled in this call.
    list: function () { var r = ahHost.procList(); return r === null || r === undefined ? null : JSON.parse(r); },
    // {ages: {"<pid>": seconds}} (an unknown age is left out) or {unsure: true}.
    ages: function (pids) { return JSON.parse(ahHost.procAges(JSON.stringify(pids))); },
    // {platform, managed: [pids], unverifiable} (the pids the platform's service manager owns) or {unsure: true}.
    managed: function (pids) { return JSON.parse(ahHost.procManaged(JSON.stringify(pids))); },
    // Send the polite (forced false) or the forced signal to ONE pid; true when sent. Refused for a pid below hostproc.min_signal_pid,
    // the engine itself or its parent, a pid this call's own list() did not show, a forced signal not preceded by a polite one in
    // this call, and anything past hostproc.signal_max_per_call.
    signal: function (pid, forced) { return ahHost.procSignal(pid, !!forced); },
  },
  transcript: {
    // The text evidence of the last windowBytes of a transcript: null (unreadable), {unsure: true}, or {truncated, items: [[kind, text, id?]]}
    // with kind p (a user prompt), r (a tool result), a (an attachment), i (a tool call's input), t (assistant text, with the message id).
    evidence: function (p, windowBytes) { var r = ahHost.transcriptEvidence(p, windowBytes || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    // The engine walks the evidence of the last windowBytes (what `evidence` lists, merged and joined as a reply check needs) and keeps
    // the two big texts: null (unreadable), {unsure: true}, {truncated, walked: false} (no reply and no payloadText), or
    // {truncated, walked: true, lastText, toolsThisTurn, toolsAtEnd, evidenceChars, withLastChars} (lengths in UTF-16 units).
    // payloadText (a string or null): replies it already holds (NFC, white space collapsed) are left out of the evidence, and a window
    // with no reply still walks. The next two questions are about the walk this call made.
    evidenceWalk: function (p, windowBytes, payloadText) { var r = ahHost.transcriptEvidenceWalk(p, windowBytes || 0, payloadText === undefined ? null : payloadText); return r === null || r === undefined ? null : JSON.parse(r); },
    // `which` is 'evidence' or 'withLast' (the evidence and the last reply): is `needle` in that text (indexOf >= 0)?
    walkHas: function (which, needle) { return ahHost.transcriptWalkHas(which, needle); },
    // The same sorted array `ah.re.numbers(src, flags, text, strip)` gives on that text.
    walkNumbers: function (which, src, flags, strip) { return JSON.parse(ahHost.transcriptWalkNumbers(which, src, flags || '', strip || '')); },
    // The tool uses of the lines of the last windowBytes that hold one of `needles`, read in the engine (the tasklist guard's work count):
    // null (unreadable) or, in order, ['u'] (a line only JavaScript reads exactly: stop, defer), ['n'] (a line that is JSON null: stop) and
    // [timestamp (a string, else null), [[name, file_path|null, command|null]]] per entry with a string timestamp or a tool use
    // (found through the `keys` of nested objects; a non-string name is ''). Blank and invalid lines are left out.
    toolUseScan: function (p, windowBytes, needles, keys) { var r = ahHost.toolUseScan(p, windowBytes || 0, needles, keys); return r === null || r === undefined ? null : JSON.parse(r); },
    // The lines of the tail that hold a needle, each reduced to the facts a reducer reads (m: marks, r: regex captures, p: parsed paths, q: quoted pieces):
    // null or an array of {m, r, p, q?}; the engine keeps them between calls, so only the appended bytes are digested. See host_ts.rs `features`.
    features: function (p, windowBytes, spec) { var r = ahHost.transcriptFeatures(p, windowBytes, JSON.stringify(spec)); if (r === null || r === undefined) return null; var v = JSON.parse(r); return v && v.unsure ? null : v; },
    // Finished-but-not-stopped named teammates of a Claude transcript tail: null, {unsure: true} or {teammates: [{name, idleSinceMs}]}.
    teammates: function (p, tailBytes) { var r = ahHost.transcriptTeammates(p, tailBytes || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    // Finished-but-not-closed agents of a Codex rollout tail: null, {unsure: true} or {agents: [{id, label, idleSinceMs}]}.
    codexAgents: function (p, tailBytes) { var r = ahHost.transcriptCodexAgents(p, tailBytes || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    // The running agents of a transcript: null (unreadable), {unsure: true}, or {rows: [{id, description, spawnInput}]}.
    agents: function (p) { return JSON.parse(ahHost.agents(p)); },
    // The same completion/liveness rules as the agent tracker, refreshed read-only.
    trackedAgents: function (p) { return JSON.parse(ahHost.trackedAgents(p.session_id || '', p.transcript_path || '', p.cwd || '')); },
    // The tracker rows indexed once: by id and by name, with the two state lists read once. Cached per rows array (the
    // arrays are read-only to every caller), so a loop over many agents costs one pass over the rows, not one per agent.
    trackedIndex: function (rows) {
      var hit = ahTrackedIdx.get(rows);
      if (hit !== undefined && hit.n === rows.length) return hit;
      var byId = new Map(), byName = new Map();
      for (var i = 0; i < rows.length; i++) {
        var r = rows[i];
        if (!byId.has(r.id)) byId.set(r.id, []);
        byId.get(r.id).push(r);
        if (!byName.has(r.name)) byName.set(r.name, []);
        byName.get(r.name).push(r);
      }
      hit = { n: rows.length, byId: byId, byName: byName, live: ah.cfg('agent_tracker.guard_live_states'), inactive: ah.cfg('agent_tracker.guard_inactive_states') };
      ahTrackedIdx.set(rows, hit);
      return hit;
    },
    // true (a live tracker row), false (all its rows inactive) or null (no row, or unknown) for the agent `id` (an id, else a name).
    trackedLiveness: function (id, rows) {
      var ix = ah.transcript.trackedIndex(rows), matches = ix.byId.get(id);
      if (matches === undefined) matches = ix.byName.get(id);
      if (matches === undefined) return null;
      if (matches.some(function (r) { return r.known && ix.live.indexOf(r.state) >= 0; })) return true;
      return matches.every(function (r) { return ix.inactive.indexOf(r.state) >= 0; }) ? false : null;
    },
    // true when a fresh tracker row of the agent `id` (an id, else a name) is a teammate idle between turns: alive (not gone, stopped or dead),
    // waiting for its next message. Its state stays "done" (trackedLiveness false); task coverage reads this to count it as attended.
    trackedIdle: function (id, rows) {
      var ix = ah.transcript.trackedIndex(rows), matches = ix.byId.get(id);
      if (matches === undefined) matches = ix.byName.get(id);
      return matches !== undefined && matches.some(function (r) { return r.known === true && r.idle === true; });
    },
    // true when `id` is an idle teammate (trackedIdle) still inside agent_tracker.limits.idle_cover_ms of its last output: the only
    // condition task coverage reads (a teammate idle longer is still idle for the sweep, but no longer covers a task).
    trackedCovers: function (id, rows) {
      var ix = ah.transcript.trackedIndex(rows), matches = ix.byId.get(id);
      if (matches === undefined) matches = ix.byName.get(id);
      return matches !== undefined && matches.some(function (r) { return r.known === true && r.covers === true; });
    },
    // true when a tracker row of the agent `id` (an id, else a name) has a last line the tracker's false_claim signal reads as a claim of
    // running or background work (nudges.idle_wake_claims): the one condition the tracker owns for a waiting teammate.
    trackedClaim: function (id, rows) {
      var ix = ah.transcript.trackedIndex(rows), matches = ix.byId.get(id);
      if (matches === undefined) matches = ix.byName.get(id);
      return matches !== undefined && matches.some(function (r) { return r.claim === true; });
    },
    // Like `agents`, but only the default window (the Node `runningAgents`): no widening, and an empty window is an empty list.
    agentsWindow: function (p) { return JSON.parse(ahHost.agentsWindow(p)); },
    // The last lines of a file with their byte offsets: {lines: [[offset, text|null]]} (text null: over lineMax, or not UTF-8), or null.
    tailLines: function (p, windowBytes, lineMax) { var r = ahHost.tailLines(p, windowBytes || 0, lineMax || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    // False if a line is too long or unreadable, the file could not be read in full, or the visitor rejected a line.
    scanLines: function (p, each) { return ahHost.scanLines(p, each); },
    // The newest maxLines lines parsed by the engine and cut down to the `keep` paths (lists of keys, '*' = every array element):
    // {lines: [[offset, value]], dropped, droppedUnread} (older lines left out; of them over lineMax or not UTF-8), value null (over lineMax or not UTF-8), 0 (blank, or not a JSON object), the cut-down object,
    // or the line's text when the engine's parser refused it (parse it yourself); null when unreadable.
    // An incremental forward read from `from` (a `next` an earlier call returned; below 0: the last window), bounded per call and per line.
    rangeEntries: function (p, from, windowBytes, lineMax, keep, maxLines) { var r = ahHost.rangeEntries(p, from, windowBytes || 0, lineMax || 0, JSON.stringify(keep), maxLines || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    tailEntries: function (p, windowBytes, lineMax, keep, maxLines) { var r = ahHost.tailEntries(p, windowBytes || 0, lineMax || 0, JSON.stringify(keep), maxLines || 0); return r === null || r === undefined ? null : JSON.parse(r); },
    // null: no readable transcript; {hint:false}: no line can hold `hint`; {unsure:true}: a line JS might read differently;
    // {parts:[...]}: the current turn's assistant text blocks.
    turnText: function (p, maxBytes, hint) { return JSON.parse(ahHost.turnText(p, maxBytes, hint || '')); },
  },
};

// ==== 10-text ====
// Shared text helpers of the check scripts (mirror hooks/lib/block-message.js and the guard I/O shapes).
'use strict';
var text = {
  isSpace: function (c) { return /^\s$/.test(c); },
  clean: function (s) { return String(s).replace(/\s+/g, ' ').trim(); },
  // `{name}` placeholders filled from args; an unknown one is left as written; a value is never re-scanned.
  render: function (t, args) {
    return t.replace(/\{([^{}]*)\}/g, function (m, n) { return Object.prototype.hasOwnProperty.call(args, n) ? String(args[n]) : m; });
  },
  // Visible text has one leading icon and at most two lines; its limits are guardkit.limits. The order (the action) is never cut inside a
  // sentence nor swapped for a pointer: the description is shortened first and the order may run past the line bound.
  // Full context, exceptions and consent instructions belong in the saved details.
  plain: function (s) {
    return text.clean(s).replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]|[\u2300-\u27BF\uFE0F\u200D]/g, '').replace(/`/g, '').trim();
  },
  short: function (s, max) {
    if (s.length <= max) return s;
    var cut = s.slice(0, max - 1), space = cut.lastIndexOf(' ');
    // a path the cut would split is dropped whole: half a path reads as another path
    var path = space > 0 && cut.slice(space + 1).indexOf('/') >= 0;
    return (space > max / 2 || path ? cut.slice(0, space) : cut) + '…';
  },
  // The whole leading sentences of an action over `max` (at least the first one, however long): never a cut inside a sentence.
  leading: function (s, max) {
    if (s.length <= max) return s;
    var re = /[.!?] (?=[A-Z])/g, m, end = 0;
    while ((m = re.exec(s)) !== null) {
      if (end && m.index + 1 > max) break;
      end = m.index + 1;
      if (end > max) break;
    }
    return end ? s.slice(0, end) : s;
  },
  saveDetails: function (guard, p, session) {
    var home = ah.home();
    if (!home) return null;
    // whose file this is: the caller's id, else the hook payload's, else the request's environment (never another session's file)
    var who = session || (typeof ahCall === 'undefined' ? '' : ahCall.session);
    var names = who || !ah.env ? [] : ah.cfg('guardkit.details_session_env');
    for (var n = 0; !who && n < names.length; n++) who = ah.env.get(names[n]);
    var safe = String(who || ah.cfg('guardkit.details_session_default')).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, 32);
    var id = String(guard).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, 48);
    // a caller that has several refusals names which one this file describes, so one refusal never overwrites another's file
    if (typeof p.detailsKey === 'string' && p.detailsKey !== '') id += '-' + p.detailsKey.replace(/[^A-Za-z0-9_.-]/g, '_');
    var rel = ah.cfg('paths.base_dir') + '/' + ah.cfg('guardkit.details_dir') + '/' + id + '-' + safe + ah.cfg('guardkit.details_ext');
    var lines = [p.what || '', p.why || '', p.instead || '', p.allowed || ''];
    if (p.override) lines.push(ah.cfg('guardkit.msg_labels').override + (typeof p.override === 'string' ? p.override : text.render(ah.cfg('guardkit.override_human'), { guard: guard })));
    lines = lines.concat(p.extra || []);
    // #972 wave 2: the guard's whole catalog of long texts (every message it can give, by raw key, placeholders unfilled) was appended
    // to every details file. Only the entries the caller names (p.longKeys) are added now, rendered with p.longArgs.
    var catalog = ah.cfg('guardkit.long_instructions')[guard];
    if (catalog && Array.isArray(p.longKeys)) {
      var entries = text.catalogEntries(catalog);
      for (var i = 0; i < p.longKeys.length; i++) {
        var k = p.longKeys[i];
        if (Object.prototype.hasOwnProperty.call(entries, k)) lines.push(text.render(entries[k], p.longArgs || {}));
      }
    }
    try { if (!ah.state.writeAtomic(rel, lines.filter(Boolean).join('\n\n') + '\n')) return null; } catch (e) { return null; }
    return '~/' + rel;
  },
  // The entries of a long-text catalog (`key: text`, separated by a blank line) as {key: text}.
  catalogEntries: function (catalog) {
    var out = {}, re = /(?:^|\n\n)([A-Za-z0-9_]+): /g, m, marks = [];
    while ((m = re.exec(String(catalog))) !== null) marks.push({ key: m[1], start: m.index, body: re.lastIndex });
    for (var i = 0; i < marks.length; i++) out[marks[i].key] = String(catalog).slice(marks[i].body, i + 1 < marks.length ? marks[i + 1].start : undefined);
    return out;
  },
  message: function (kind, guard, p, session) {
    var icons = ah.cfg('guardkit.icons'), labels = ah.cfg('guardkit.msg_labels');
    var names = ah.cfg('guardkit.plain_names');
    var name = text.short(text.plain(names[guard] || String(guard).replace(/-/g, ' ')), 40);
    // p.keepWhat: the claim is a list whose every part matters (the session switches), so it is never shortened
    // p.keepInstead (T-1184): the action carries text the agent must paste exactly (a saved task subject), so it is neither
    // stripped of characters nor shortened, whatever its length
    var keep = p.keepInstead === true;
    var what = text.plain(p.what || ''), action = keep ? text.clean(p.instead || '') : text.plain(p.instead || '');
    // GH #764: the order form is the one single-line form of the idle orders (prompt_emit.toml idle_order.msg_*): icon, "Do now:" and
    // the action in one template, guardkit.order_form (placeholders {name}, {what}, {action}).
    var ordered = kind === 'order', form = ordered ? ah.cfg('guardkit.order_form') : '';
    var prefix = ordered ? '' : (icons[kind] || icons.tip) + ' ' + name + ': ';
    var lim_ = ah.cfg('guardkit.limits');
    var needsDetails = !!p.details || action.length > lim_.order || ah.cfg('guardkit.details_actions').indexOf(action) !== -1;
    var path = p.skipSave ? p.savedDetails : text.saveDetails(guard, p, session);
    if (!keep) action = text.leading(action, lim_.order);
    // a details file that could not be saved costs the link only, never the order
    if (needsDetails && path) action += ' (details: ' + path + ')';
    var second = action ? '\n' + labels.instead + action : '';
    var fit = function (room) { return Math.min(lim_.what, Math.max(lim_.what_min, room)); };
    if (ordered) {
      var over = text.render(form, { name: name, what: '', action: action }).length;
      return text.render(form, { name: name, what: text.short(what, fit(lim_.line - over)), action: action }).replace(/\s+$/, '');
    }
    // The order goes first into the line budget; the claim gets what is left, never under lim_.what_min.
    var room = lim_.line - prefix.length - second.length;
    // a must-keep tail of the claim (the rule that fired, the named heavy segment: GH #417, #857) outranks the generic head: the head
    // shows only when it fits whole beside the tail (a cut head reads as a stub, "this heavy…"), else the tail stands alone
    var tail = typeof p.whatTail === 'string' ? text.plain(p.whatTail) : '', lim = fit(room);
    if (tail) return prefix + (what && what.length + 1 + tail.length <= lim ? what + ' ' + tail : text.short(tail, lim)) + second;
    return prefix + (p.keepWhat === true ? what : text.short(what, lim)) + second;
  },
  detailsMessage: function (kind, guard, p, session) {
    var what = ah.cfg('guardkit.brief_what')[guard];
    var instead = ah.cfg('guardkit.brief_instead')[guard];
    // an addition to the short action (Part C of GH #800): joined to it with a comma, the original text kept whole in the saved details
    var base = instead;
    if (instead && typeof p.briefInsteadExtra === 'string' && p.briefInsteadExtra) instead = instead.replace(/[.\s]+$/, '') + ', ' + p.briefInsteadExtra;
    // Save the complete original instructions, even when the short action needs no link.
    var path = text.saveDetails(guard, p, session);
    var tail = typeof p.briefExtra === 'string' ? p.briefExtra : '';
    var out = text.message(kind, guard, { what: what || p.what, whatTail: tail, instead: instead || p.instead, savedDetails: path, skipSave: true, details: !!p.details }, session);
    // the named heavy segment outranks the action's addition when both do not fit (both stay whole in the saved details the link names)
    if (tail && base !== instead && out.indexOf(text.plain(tail)) === -1) out = text.message(kind, guard, { what: what || p.what, whatTail: tail, instead: base, savedDetails: path, skipSave: true, details: !!p.details }, session);
    return out;
  },
  // `io.blockDecision(reason)`: the JSON decision and a newline on stdout.
  blockJson: function (reason) { return JSON.stringify({ decision: 'block', reason: reason }) + '\n'; },
  advisoryJson: function (event, t) { return JSON.stringify({ hookSpecificOutput: { hookEventName: event, additionalContext: t } }); },
};

// ==== 20-spawn ====
// Shared helpers of the spawn / path context checks (mirror hooks/lib/devswarm-detect.js, companion/lib/test-home-guard.js
// and hooks/coordinator-detect.js). The home / state-home / DevSwarm tests are decisions, so they live here, not in the engine.
'use strict';
var spawn = {
  // `os.homedir()` on POSIX: HOME when it is an absolute path.
  osHome: function () {
    var h = ah.env.get(ah.cfg('env.home'));
    return h !== null && ah.path.isAbsolute(h) ? h : null;
  },
  // `resolveHome()`: {ok: home} | {guarded: true} (a test run on the real home: state unavailable) | {unknown: true}.
  stateHome: function () {
    var home = spawn.osHome();
    if (home === null) return { unknown: true };
    var set = function (k) { var v = ah.env.get(k); return v !== null && v !== ''; };
    if (set(ah.cfg('spawn_ctx.real_home_optout_env'))) return { ok: home };
    if (ah.cfg('spawn_ctx.test_markers').some(set)) {
      var real = ah.env.passwdHome();
      if (real !== null && ah.path.resolveAbs(home) === ah.path.resolveAbs(real)) return { guarded: true };
    }
    return { ok: home };
  },
  judgeChild: function () { return ah.env.get(ah.cfg('spawn_ctx.judge_child_env')) === ah.cfg('spawn_ctx.judge_child_value'); },
  devswarmActive: function () {
    if (ah.env.get(ah.cfg('spawn_ctx.devswarm_kill_env')) === ah.cfg('spawn_ctx.devswarm_kill_value')) return false;
    var mode = ah.settings.enum('spawn_ctx.supervisor_setting').trim().toLowerCase();
    if (mode === 'off') return false;
    if (mode === 'on') return true;
    return spawn.repoMarked(ah.cfg('spawn_ctx.devswarm_repo_env'));
  },
  // The harness serving this request (#1106): { child, primary, unresolved, ownerAgentLock, agentOwnerAllow, requireResolvedLookup, proofActive, identity }, or null when ah.harness is missing or no harness serves the call (a served
  // harness lists every field it declares, so an empty identity means none; a detection tie or a failed role lookup is still answered, as `unresolved`). Callers then read the
  // legacy variables, which stay readable. `primary` is neither child nor unresolved (an unresolved role is never the Primary).
  harness: function () {
    try {
      if (typeof ah.harness === 'undefined' || ah.harness === null) return null;
      var id = ah.harness.identity(), role = ah.harness.role(), unresolved = role === ah.cfg('harness.role_unresolved');
      if (!unresolved && (id === null || typeof id !== 'object' || Object.keys(id).length === 0)) return null;
      return { child: role === ah.cfg('harness.role_child'), primary: role !== ah.cfg('harness.role_child') && !unresolved, unresolved: unresolved, ownerAgentLock: ah.harness.ownerAgentLock(), agentOwnerAllow: ah.harness.agentOwnerAllow(), requireResolvedLookup: ah.harness.requireResolvedLookup(), proofActive: ah.harness.proofActive(), identity: id };
    } catch (e) { return null; }
  },
  // spawn.harness() from the workspace rows the daemon already holds (ah.harness.cached): never waits on, or starts, a role lookup on this
  // call; a missing or aged row is refreshed in the background. While the role is cold (no row held yet) `wait` decides: true answers
  // spawn.harness() itself (it may run the lookup), false answers { cold: true } and the caller decides later. Null like spawn.harness().
  harnessServed: function (wait) {
    try {
      var waited = function () { var h = spawn.harness(); if (h !== null) h.workspaceId = ah.harness.workspaceId(); return h; };
      var i = typeof ah.harness === 'undefined' || ah.harness === null || typeof ah.harness.cached !== 'function' ? null : ah.harness.cached();
      // An engine without the held-row lookup has no cold answer to give: ask the role itself, or every non-waiting caller would defer forever.
      if (i === null) return waited();
      // Waiting callers still recheck an aged non-child. Non-waiting callers can use it for advice while it refreshes.
      var stale = i !== null && i.cold !== true && i.refresh === true && i.role !== ah.cfg('harness.role_child');
      if (i === null || i.cold === true || (stale && (wait || i.role !== ah.cfg('harness.role_primary')))) {
        return wait ? waited() : { cold: true, uncacheable: i !== null && i.uncacheable === true, failed: i !== null && i.failed === true };
      }
      var id = i.identity, unresolved = i.role === ah.cfg('harness.role_unresolved');
      if (!unresolved && (id === null || typeof id !== 'object' || Object.keys(id).length === 0)) return null;
      return { cold: false, staleLead: stale, child: i.role === ah.cfg('harness.role_child'), primary: i.role !== ah.cfg('harness.role_child') && !unresolved, unresolved: unresolved, ownerAgentLock: i.ownerAgentLock === true, agentOwnerAllow: Array.isArray(i.agentOwnerAllow) ? i.agentOwnerAllow : [], requireResolvedLookup: i.requireResolvedLookup === true, proofActive: i.proofActive === true, identity: id, workspaceId: i.workspaceId === undefined ? null : i.workspaceId };
    } catch (e) { return null; }
  },
  // spawn.childWorkspace() through spawn.harnessServed(wait): true or false, or (only when `wait` is false) null while the role is cold.
  childServed: function (legacyEnv, wait) {
    var legacy = ah.env.get(legacyEnv), h = spawn.harnessServed(wait);
    if (h === null) return legacy !== null && legacy.trim() !== '';
    return h.cold === true ? null : h.child;
  },
  // Whether the caller is positively the Primary: the serving harness's role, else (no harness) the legacy variable is not a child. An unresolved role is not the Primary.
  primary: function (legacyEnv) {
    var h = spawn.harness();
    return h === null ? !spawn.childWorkspace(legacyEnv) : h.primary;
  },
  // Whether the caller is in a child workspace: the serving harness's role, else the legacy variable `legacyEnv` (non-blank after trimming).
  // A served harness decides, a whitespace-only source branch included (a child, the stricter reading shared with roles and the harness rule).
  childWorkspace: function (legacyEnv) {
    var legacy = ah.env.get(legacyEnv), h = spawn.harness();
    if (h === null) return legacy !== null && legacy.trim() !== '';
    return h.child;
  },
  // Whether the session carries a repository id: the serving harness's uniform field, else the legacy variable `legacyEnv` (non-blank after trimming).
  repoMarked: function (legacyEnv) {
    // Orca declares project_repo_id, not the DevSwarm marker. Resolving all fields here would run self.workspace on ordinary commands.
    var field = ah.cfg('harness.field_repo_id');
    if (ah.harness && typeof ah.harness.omitsIdentity === 'function' && ah.harness.omitsIdentity(field)) return false;
    var h = spawn.harness();
    if (h === null) { var v = ah.env.get(legacyEnv); return v !== null && v.trim() !== ''; }
    var r = h.identity[field];
    return typeof r === 'string' && r.trim() !== '';
  },
  // A raw identity value: the serving harness's uniform field `cfgKey` (a config key naming the field) when it holds a non-blank value, null when a
  // harness serves the call and the field is missing or blank (no DevSwarm id is invented for another harness; as roles.rs `own_id`), and the
  // legacy variable `legacyEnv` (null when unset) only when NO harness serves. A DevSwarm call maps the field to that same variable.
  ident: function (cfgKey, legacyEnv) {
    var h = spawn.harness();
    if (h === null) return ah.env.get(legacyEnv);
    var v = h.identity[ah.cfg(cfgKey)];
    return typeof v === 'string' && v.trim() !== '' ? v : null;
  },
  // The caller's OWN workspace id, the one self-identity resolver of the scripts (#1270): when a harness serves the call, its mesh identity
  // (`ah.harness.workspaceId()`: the field `[role] child_identity_field` names, e.g. Orca's `mesh_workspace_id`, else the uniform
  // `workspace_id`), which is what roles.rs `own_id`, `mesh inbox pull` and the wake watcher resolve; the legacy variable `legacyEnv` only
  // when NO harness serves. null when there is none (never a blank or whitespace-only value).
  selfId: function (legacyEnv) {
    var v = spawn.harness() === null ? ah.env.get(legacyEnv) : ah.harness.workspaceId();
    return typeof v === 'string' && v.trim() !== '' ? v : null;
  },
  // spawn.selfId() through spawn.harnessServed(true): the held workspace answer, the lookup only while the role is cold.
  selfIdServed: function (legacyEnv) {
    var h = spawn.harnessServed(true), v = h === null ? ah.env.get(legacyEnv) : h.workspaceId;
    return typeof v === 'string' && v.trim() !== '' ? v : null;
  },
  // `sanitizeSessionId`: only letters, digits, `_` and `-` survive; the unknown-session name when nothing is left.
  sanitize: function (raw) {
    var safe = String(raw).replace(/[^A-Za-z0-9_-]/g, '');
    return safe === '' ? ah.cfg('spawn_ctx.unknown_session') : safe;
  },
  // `isSubagentByPayload`: one of the agent marker keys is present and not null (a present but falsy value still counts).
  subagentByPayload: function (p) {
    return p !== null && typeof p === 'object' && !Array.isArray(p) && ah.cfg('orch_on_spawn.agent_markers').some(function (k) {
      return Object.prototype.hasOwnProperty.call(p, k) && p[k] !== null;
    });
  },
  // The orchestration marker of a session (`readMarker`): {decision, epochId, sentAt}, or null when missing or malformed.
  readMarker: function (home, sid) {
    var file = ah.path.join(ah.path.join(ah.path.join(home, ah.cfg('spawn_ctx.state_root')), ah.cfg('orch_state.dir')),
      ah.cfg('orch_state.prefix') + '-' + spawn.sanitize(sid) + '.json');
    var raw = ah.fs.readText(file);
    if (raw === null) return null;
    var v;
    try { v = JSON.parse(raw); } catch (e) { return null; }
    if (v === null || typeof v !== 'object' || Array.isArray(v)) return null;
    if (typeof v.epochId !== 'string' || v.epochId === '') return null;
    if (typeof v.decision !== 'string' || ah.cfg('orch_state.decisions').indexOf(v.decision) < 0) return null;
    if (typeof v.sentAt !== 'number' || !isFinite(v.sentAt)) return null;
    return v;
  },
};

// ==== 30-verify-first ====
// Helpers shared by the verify-first protocol checks (verify-first-subagent, verify-first-full): the plugin root Node derives
// from the real location of hooks/verify-first-core.js, the root placeholder, the DevSwarm child test.
'use strict';
var vf = {
  judgeChild: function () {
    var e = ah.cfg('verify_first.judge_child_env');
    return ah.env.get(e.name) === e.on;
  },
  childWorkspace: function () {
    return spawn.childWorkspace(ah.cfg('verify_first.child_branch_env'));
  },
  // `detectPlatform(payload) === 'codex'`: a non-empty turn_id, or a Codex rollout / `.codex` transcript path.
  codexPayload: function (p) {
    if (p === null || typeof p !== 'object' || Array.isArray(p)) return false;
    if (typeof p.turn_id === 'string' && p.turn_id !== '') return true;
    var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
    return ah.cfg('verify_first.codex_transcript_patterns').some(function (src) { return ah.re.test(src, 'r', tp); });
  },
  dirname: function (p) {
    if (p === '/') return null;
    var i = p.lastIndexOf('/');
    return i < 0 ? null : (i === 0 ? '/' : p.slice(0, i));
  },
  // The directory two levels above the real hooks/verify-first-core.js under the root the host named; null when that
  // cannot be proven (the check then answers nothing and Node decides).
  pluginRoot: function (opts) {
    var given = opts !== null && typeof opts === 'object' && typeof opts.plugin_root === 'string' ? opts.plugin_root : ah.env.get(ah.cfg('env.plugin_root'));
    if (given === null || given.charAt(0) !== '/') return null;
    var real = ah.fs.realpath(given + '/' + ah.cfg('verify_first.root_probe'));
    if (real === null) return null;
    var up = vf.dirname(real);
    return up === null ? null : vf.dirname(up);
  },
  withRoot: function (t, root) { return t.split(ah.cfg('verify_first.abs_marker')).join(root); },
  // True when the session might get the DevSwarm Primary sentence, which only Node can decide (the callers defer).
  primaryPossible: function () {
    if (ah.env.get(ah.cfg('verify_first.env_devswarm_disable')) === '1') return false;
    var mode = ah.settings.enum('verify_first.sw_supervisor_mode'), active;
    if (mode === 'off') active = false;
    else if (mode === 'on') active = true;
    else active = spawn.repoMarked(ah.cfg('verify_first.env_devswarm_repo'));
    if (!active) return false;
    if (spawn.childWorkspace(ah.cfg('verify_first.env_devswarm_source_branch'))) return false;
    return ah.settings.bool('verify_first.sw_dispatch_tier_text');
  },
  // The DevSwarm Primary dispatch-tier text gate (`primaryTierTextOn` / `noWorkspaceRepo` of hooks/lib): true = the text applies, false =
  // it is withheld, null = the answer depends on something the engine does not reproduce (an absent or relative working directory, a
  // repository layout the identity resolver cannot classify, a document over the read cap): the caller defers before writing anything.
  tierTextOn: function (p) {
    if (!vf.primaryPossible()) return false;
    var cwd = jx.isObj(p) ? p.cwd : undefined;
    if (!cwd) return null; // Node uses its own working directory
    if (typeof cwd !== 'string') return false;
    if (cwd.charAt(0) !== '/' || spawn.osHome() === null) return null;
    var r = vf.noWorkspaceRepo(ah.path.resolveAbs(cwd));
    return r === null ? null : !r;
  },
  noWorkspaceRepo: function (dir0) {
    var entries = ah.settings.str('verify_first.sw_no_ws_repos').split(',').map(function (x) { return x.trim(); }).filter(function (x) { return x !== ''; });
    if (entries.indexOf('*') >= 0) return true;
    for (var i = 0; i < entries.length; i++) {
      var e = entries[i];
      var hit = e.charAt(0) === '/' ? (dir0 === e || dir0.indexOf(e + '/') === 0) : dir0.split('/').indexOf(e) >= 0;
      if (hit) return true;
    }
    if (!ah.settings.bool('verify_first.sw_no_ws_detect')) return false;
    var ctx = ah.repo.context(dir0);
    if (ctx.unsure) return null;
    var re = ah.cfg('verify_first.no_ws_pattern'), docs = ah.cfg('verify_first.no_ws_docs'), cap = ah.cfgNum('script.read_max_bytes');
    var dir = dir0;
    for (var n = 0, levels = ah.cfgNum('verify_first.no_ws_levels'); n < levels; n++) {
      for (var j = 0; j < docs.length; j++) {
        var f = ah.path.join(dir, docs[j]), size = ah.fs.size(f);
        if (size === null) continue;
        if (size > cap) return null;
        var t = ah.fs.readText(f, cap);
        if (t !== null && ah.re.test(re, 'i', t)) return true;
      }
      if (ctx.root === dir) break;
      var up = vf.dirname(dir);
      if (up === null || up === dir) break;
      dir = up;
    }
    return false;
  },
  // What a SessionStart owes a session about a block it already served (emit on change, not every start): 'first' (send the whole text:
  // a fresh context, no record, the switch context.protocolOnce off, or a compaction or resume while context.protocolFullAfterCompact
  // is on), 'resend' (compacted or resumed since, that switch off: the short form) or 'repeat'
  // (served earlier, neither fresh nor compaction: one line). One small record per session under script.write_root/<dirKey>; any problem
  // with it means 'first', never silence. Sources: verify_first.fresh_sources / resend_sources.
  // `fullAfterCompact`: the caller's text is the protocol, sent whole again after a compaction or resume while the switch is on (#519).
  deliveryKind: function (p, dirKey, prefixKey, fullAfterCompact) {
    if (!ah.settings.bool('verify_first.setting_once')) { ah.metric('protocol_delivery', ['hook', ah.cfg(prefixKey), 'kind', ah.cfg('verify_first.metric_kind').first]); return 'first'; }
    var sid = jx.isObj(p) && typeof p.session_id === 'string' && p.session_id !== '' ? p.session_id : null;
    var home = spawn.stateHome();
    if (sid === null || home.ok === undefined) return 'first';
    var dirRel = ah.cfg('script.write_root') + '/' + ah.cfg(dirKey), prefix = ah.cfg(prefixKey);
    var rel = dirRel + '/' + prefix + '-' + spawn.sanitize(sid) + '.json';
    var seen = ah.fs.readText(ah.path.join(home.ok, rel)) !== null;
    var source = typeof p.source === 'string' ? p.source : '';
    var kind = 'first';
    if (seen && ah.cfg('verify_first.fresh_sources').indexOf(source) < 0) kind = ah.cfg('verify_first.resend_sources').indexOf(source) >= 0 ? 'resend' : 'repeat';
    // a compaction or resume buries the earlier text: the whole text again, once per such start (#519), unless switched off
    if (kind === 'resend' && fullAfterCompact === true && ah.settings.bool('verify_first.setting_full_after_compact')) kind = 'first';
    ah.metric('protocol_delivery', ['hook', prefix, 'kind', ah.cfg('verify_first.metric_kind')[kind]]);
    try { ah.state.writeAtomic(rel, JSON.stringify({ source: source, kind: kind })); } catch (e) { /* a lost write only means the next start sends the whole text */ }
    gk.pruneStale(dirRel, prefix);
    return kind;
  },
  utf8Bytes: function (t) {
    var n = 0;
    for (var i = 0; i < t.length; i++) {
      var c = t.charCodeAt(i);
      if (c < 0x80) n += 1; else if (c < 0x800) n += 2; else if (c >= 0xd800 && c < 0xdc00) { n += 4; i++; } else n += 3;
    }
    return n;
  },
  // Cut `t` to at most `max` UTF-8 bytes at the last line break that fits (0 or less = no cap).
  capBytes: function (t, max) {
    if (!(max > 0)) return t;
    var lines = t.split('\n'), out = '', i;
    for (i = 0; i < lines.length; i++) {
      var next = out === '' ? lines[i] : out + '\n' + lines[i];
      if (vf.utf8Bytes(next) > max) break;
      out = next;
    }
    return out === '' ? lines[0] : out;
  },
  // The session id as the UserPromptSubmit hooks use it (`payload.session_id` when truthy, `String(..)` of a number or true): a string,
  // null for none, or undefined for an id the engine does not spell exactly as JavaScript (an array or object): the caller defers.
  sessionOf: function (p) {
    var v = jx.isObj(p) ? p.session_id : undefined;
    if (v === undefined || v === null || v === false || v === 0 || v === '' || (typeof v === 'number' && isNaN(v))) return null;
    if (typeof v === 'string') return v;
    if (typeof v === 'number') return String(v);
    if (v === true) return 'true';
    return undefined;
  },
  // `payload.transcript_path` when a non-empty string: the path, null for none, or undefined for a relative path (Node would resolve it
  // against its own working directory, which the engine does not share: the caller defers).
  transcriptOf: function (p) {
    var v = jx.isObj(p) ? p.transcript_path : undefined;
    if (typeof v !== 'string' || v === '') return null;
    return v.charAt(0) === '/' ? v : undefined;
  },
};

// ==== 40-coordinator ====
// Main-thread detection shared by the delegation checks (mirrors hooks/coordinator-detect.js `isCoordinator`,
// `isSubagentByPayload`, `isCodexPayload`). The request's own CLAUDE_CODE_ENTRYPOINT is read, never the daemon's.
'use strict';
var coordinator = {
  own: function (p, k) { return p !== null && typeof p === 'object' && Object.prototype.hasOwnProperty.call(p, k) ? p[k] : undefined; },
  present: function (p, k) { var v = coordinator.own(p, k); return v !== undefined && v !== null; },
  // Both Codex marker fields are non-empty strings.
  payloadIsCodex: function (p) {
    return ah.cfg('coordinator_work.codex_markers').every(function (k) { var v = coordinator.own(p, k); return typeof v === 'string' && v !== ''; });
  },
  // Codex: any present, non-null marker; Claude: a truthy one.
  subagentByPayload: function (p) {
    var markers = ah.cfg('coordinator_work.agent_markers');
    return coordinator.payloadIsCodex(p) ? markers.some(function (k) { return coordinator.present(p, k); }) : markers.some(function (k) { return !!coordinator.own(p, k); });
  },
  isCodexPayload: function (p) {
    return p !== null && typeof p === 'object' && !Array.isArray(p) && (p.tool_name === ah.cfg('coordinator_work.codex_tool') || coordinator.payloadIsCodex(p));
  },
  // True when the engine names a Code Mode worker standing at the payload's cwd (ah.cmWorkerRole: verified identity, JSON `null` otherwise).
  cmWorker: function (p) {
    var cwd = p !== null && typeof p === 'object' && typeof p.cwd === 'string' ? p.cwd : '';
    if (cwd === '' || typeof ah.cmWorkerRole !== 'function') return false;
    try { return JSON.parse(ah.cmWorkerRole(cwd)) !== null; } catch (e) { return false; } // an unreadable answer is no worker: the guards stay on
  },
  // True when the session is the main thread. An absent or unknown entry point is not the main thread (the Node guards fail open).
  isCoordinator: function (p) {
    // a Code Mode worker the engine verifies (its bound agent process, never the caller's environment marker alone) is a worker on
    // its own clone: its edits, commits and builds are its job, as a DevSwarm child's are
    if (coordinator.cmWorker(p)) return false;
    // an Orca chat is judged by the lead rule alone (leadRole, lwMain in coordinator-work-guard.js), on Claude and on Codex: one decision
    // for the edit, command and work checks. A worker, or a chat without proof, is never held by any of them (T-1256)
    if (typeof leadRole !== 'undefined' && leadRole.orcaChat()) return false;
    var entry = ah.env.get(ah.cfg('coordinator_work.entrypoint_env'));
    if (entry === null) entry = '';
    if (coordinator.isCodexPayload(p)) {
      return entry === '' && !ah.cfg('coordinator_work.agent_markers').some(function (k) { return coordinator.present(p, k); });
    }
    if (coordinator.subagentByPayload(p) || entry === ah.cfg('coordinator_work.subagent_entrypoint')) return false;
    return ah.cfg('coordinator_work.main_entrypoints').indexOf(entry) >= 0 || entry.indexOf(ah.cfg('coordinator_work.main_entrypoint_prefix')) === 0;
  },
};

// ==== 50-devswarm ====
// Gate helpers of the DevSwarm prompt hooks (mirror hooks/lib/devswarm-primary-gate.js `inert`, devswarm-detect.js
// `isDevswarmActive` and devswarm-role.js `isChildWorkspace`). Keys: small_guards.toml (devswarm_prompt.*).
'use strict';
var devswarmGate = {
  nonBlank: function (v) { return v !== null && v.trim() !== ''; },
  isChild: function () { return devswarmGate.nonBlank(ah.env.get(ah.cfg('devswarm_prompt.branch_env'))); },
  // True when the Node hook for `child` (true: devswarm-child-turn, false: devswarm-parent-inbox) is provably silent in this
  // environment. Node resolves the settings file against the home directory, so a request without HOME proves nothing
  // about the files and only the environment-only conditions count.
  silent: function (child, switchKey) {
    if (ah.env.get(ah.cfg('devswarm_prompt.judge_env')) === ah.cfg('devswarm_prompt.judge_value')) return true;
    var isChild = devswarmGate.isChild();
    if ((!child && isChild) || (child && !isChild)) return true;
    if (ah.env.get(ah.cfg('devswarm_prompt.kill_env')) === ah.cfg('devswarm_prompt.kill_value')) return true;
    var home = ah.env.get(ah.cfg('env.home'));
    if (home === null || home === '') return false;
    if (!ah.settings.bool(switchKey)) return true;
    var mode = ah.settings.enum('devswarm_prompt.mode_setting');
    if (mode === 'off') return true;
    if (mode === 'on') return false;
    return !devswarmGate.nonBlank(ah.env.get(ah.cfg('devswarm_prompt.repo_env')));
  },
};

// ==== 50-posix ====
// Pure POSIX path functions with Node's `path.posix` semantics (the engine's `ah.path` covers the few the older checks needed;
// guards that normalize text paths use these). No file system access.
'use strict';
var posix = (function () {
  function normalizeString(path, allowAboveRoot) {
    var res = '', lastSegmentLength = 0, lastSlash = -1, dots = 0, code = 0;
    for (var i = 0; i <= path.length; ++i) {
      if (i < path.length) code = path.charCodeAt(i);
      else if (code === 47) break;
      else code = 47;
      if (code === 47) {
        if (lastSlash === i - 1 || dots === 1) { /* nothing */ }
        else if (dots === 2) {
          if (res.length < 2 || lastSegmentLength !== 2 || res.charCodeAt(res.length - 1) !== 46 || res.charCodeAt(res.length - 2) !== 46) {
            if (res.length > 2) {
              var li = res.lastIndexOf('/');
              if (li === -1) { res = ''; lastSegmentLength = 0; }
              else { res = res.slice(0, li); lastSegmentLength = res.length - 1 - res.lastIndexOf('/'); }
              lastSlash = i; dots = 0; continue;
            } else if (res.length !== 0) { res = ''; lastSegmentLength = 0; lastSlash = i; dots = 0; continue; }
          }
          if (allowAboveRoot) { res += res.length > 0 ? '/..' : '..'; lastSegmentLength = 2; }
        } else {
          if (res.length > 0) res += '/' + path.slice(lastSlash + 1, i); else res = path.slice(lastSlash + 1, i);
          lastSegmentLength = i - lastSlash - 1;
        }
        lastSlash = i; dots = 0;
      } else if (code === 46 && dots !== -1) { ++dots; } else { dots = -1; }
    }
    return res;
  }
  function normalize(p) {
    if (p.length === 0) return '.';
    var isAbs = p.charCodeAt(0) === 47, trailing = p.charCodeAt(p.length - 1) === 47;
    var path = normalizeString(p, !isAbs);
    if (path.length === 0) return isAbs ? '/' : (trailing ? './' : '.');
    if (trailing) path += '/';
    return isAbs ? '/' + path : path;
  }
  function dirname(p) {
    if (p.length === 0) return '.';
    var hasRoot = p.charCodeAt(0) === 47, end = -1, matched = true;
    for (var i = p.length - 1; i >= 1; --i) {
      if (p.charCodeAt(i) === 47) { if (!matched) { end = i; break; } } else matched = false;
    }
    if (end === -1) return hasRoot ? '/' : '.';
    if (hasRoot && end === 1) return '//';
    return p.slice(0, end);
  }
  function basename(p) {
    var e = p.length;
    while (e > 0 && p.charCodeAt(e - 1) === 47) e--;
    if (e === 0) return '';
    return p.slice(p.lastIndexOf('/', e - 1) + 1, e);
  }
  function join() {
    var parts = [];
    for (var i = 0; i < arguments.length; i++) if (arguments[i].length > 0) parts.push(arguments[i]);
    return parts.length === 0 ? '.' : normalize(parts.join('/'));
  }
  // `cwd` stands for process.cwd() when no argument is absolute.
  function resolveIn(cwd, args) {
    var resolved = '', abs = false;
    for (var i = args.length - 1; i >= -1 && !abs; i--) {
      var p = i >= 0 ? args[i] : cwd;
      if (p.length === 0) continue;
      resolved = p + '/' + resolved;
      abs = p.charCodeAt(0) === 47;
    }
    resolved = normalizeString(resolved, !abs);
    if (abs) return '/' + resolved;
    return resolved.length > 0 ? resolved : '.';
  }
  return { normalize: normalize, dirname: dirname, basename: basename, join: join, resolveIn: resolveIn, isAbsolute: function (p) { return p.charCodeAt(0) === 47; } };
})();

// ==== 50-roles ====
// Caller roles (owner feature 22): who is calling, which engine verbs that role may run, and the refusal text. The matrix, the
// markers and every text are in roles.toml (roles.*). Mirrors ah-engine src/roles.rs, which gates the command line.
'use strict';
var roles = {
  // 'subagent' | 'workspace' | 'codex' | 'main'; the payload tells a subagent, the environment a workspace child.
  detect: function (p, host) {
    if (coordinator.subagentByPayload(p)) return 'subagent';
    var branch = ah.env.get(ah.cfg('roles.branch_env'));
    if (branch !== null && branch !== '') return 'workspace';
    // the serving harness's own role (an Orca child carries no DevSwarm branch variable); `main` only on positive evidence
    var h = spawn.harness();
    if (h !== null && h.unresolved) return ah.cfg('harness.role_unresolved');
    if (h !== null && h.child) return 'workspace';
    return host === 'codex' || coordinator.payloadIsCodex(p) ? 'codex' : 'main';
  },
  row: function (verb) {
    var m = ah.cfg('roles.matrix');
    return Object.prototype.hasOwnProperty.call(m, verb) ? m[verb] : null;
  },
  // The row that judges this call of `role`: the matrix's own, which always wins; for a verb with no row, the shipped floor row
  // (roles.matrix_floor) when the role is not an owner role and the call is owner-level under it. Twin of roles::row_for.
  rowFor: function (role, verb, args) {
    var r = roles.row(verb), owners = ah.cfg('roles.owner_roles');
    if (r !== null || owners.indexOf(role) >= 0) return r;
    var floor = ah.cfg('roles.matrix_floor');
    if (!Object.prototype.hasOwnProperty.call(floor, verb)) return null;
    var f = floor[verb], ownerArgs = f.owner_args || [];
    var words = f.owner_first_word === true ? roles.verbCandidates(args) : args;
    var ownerLevel = words.some(function (w) { return ownerArgs.indexOf(w) >= 0; }) || f.roles.every(function (x) { return owners.indexOf(x) >= 0; });
    return ownerLevel ? f : null;
  },
  verbsFor: function (role) {
    var m = ah.cfg('roles.matrix');
    return Object.keys(m).filter(function (v) { return m[v].roles.indexOf(role) >= 0; });
  },
  // null when the role may run it, else the refusal text.
  refusal: function (role, verb, args) { return roles.judge(role, verb, args).why; },
  // A call whose only arguments are help requests (roles.help_args) is read-only: no role and no owner-verb lock refuses it.
  helpOnly: function (args) {
    var help = ah.cfg('roles.help_args');
    return args.length > 0 && args.every(function (a) { return help.indexOf(a) >= 0; });
  },
  // The roles.session_forms entry this call is, else null. One word: the first argument. Several: each word is among the arguments.
  sessionForm: function (verb, args) {
    var sf = ah.cfg('roles.session_forms');
    if (!Object.prototype.hasOwnProperty.call(sf, verb)) return null;
    var has = function (w) { return args.some(function (a) { return a === w || (w.charAt(0) === '-' && a.indexOf(w + '=') === 0); }); };
    var hit = sf[verb].filter(function (f) {
      var words = f.split(' ');
      return words.length === 1 ? args[0] === f : words.every(has);
    });
    return hit.length > 0 ? hit[0] : null;
  },
  // The refusal text of a roles.session_forms call.
  formText: function (verb, form) {
    var own = ah.cfg('roles.session_forms_msg');
    var msg = Object.prototype.hasOwnProperty.call(own, verb) ? own[verb] : ah.cfg('roles.msg_session_form');
    return text.render(msg, { verb: verb, form: form });
  },
  // The roles.session_forms refusal of a call as the shell will run it (roles.engineCalls), else null. `split`: a variable of the call
  // stands for text the shell would cut into several words. For `agents`, a call that can be the stop is also refused when the guard
  // cannot read it: a split, or a word that still holds `$`, a backtick or a brace (the chat id alone may be a plain variable).
  // Not seen: arguments xargs or a script file supplies, a variable assigned again after the call, and a chat id variable set by
  // something other than a plain assignment (`read`, a loop) to text that holds the force flag.
  builtForm: function (role, verb, args, split) {
    if (ah.cfg('roles.session_forms_deny').indexOf(role) < 0 || roles.helpOnly(args)) return null;
    var form = roles.sessionForm(verb, args);
    if (form !== null) return roles.formText(verb, form);
    var stopForm = function () { return roles.formText('agents', ah.cfg('roles.session_forms').agents[0]); };
    // a verb the shell expands from braces may be `agents stop`: braces holding a `,` or `..` (or an unread `${...}`), else the shell
    // expands nothing. A word holding blanks was quoted, so nothing in it expands (`python -c 'd = {...}'`), unless it opens like an
    // expansion, one of whose quoted items holds the blank
    if (/\$\{|\{[\s\S]*(?:,|\.\.)[\s\S]*\}/.test(String(verb)) && (!/\s/.test(verb) || /^[A-Za-z]*\{/.test(verb))) return stopForm();
    if (verb !== 'agents') return null;
    var built = function (w) { return /[$`{}]/.test(w); };
    var words = []; // where the words that are no flag and no reason text stand: the subcommand, then the chat id
    for (var i = 0; i < args.length; i++) {
      if (args[i] === '--reason') i++;
      else if (args[i].charAt(0) !== '-') words.push(i);
    }
    var head = args.slice(0, words.length > 0 ? words[0] + 1 : args.length);
    if (args.indexOf('stop') < 0 && !head.some(function (w) { return built(w) || /\s/.test(w); })) return null;
    var id = words.length > 1 && args[words[0]] === 'stop' ? words[1] : -1;
    var unread = split || args.some(function (w, at) { return built(w) && !(at === id && /^\$(?:\{[A-Za-z_]\w*\}|[A-Za-z_]\w*)$/.test(w)); });
    return unread ? stopForm() : null;
  },
  // The role check with how it allowed: `why` is the refusal text (null = allowed); `viaAllow` is true only when the owner-verb lock
  // would have refused the call and the harness's allow list alone lifted it (mirrors ah-engine roles::allowed_via_owner_allowlist, which has no runtime caller: a test twin).
  // `cmd` with the heredoc bodies no shell runs blanked (roles.self_text_*), for the self-target check only.
  selfText: function (cmd) {
    var keep, opener, runs;
    try {
      keep = new RegExp(ah.cfg('roles.self_text_keep_re'));
      opener = new RegExp(ah.cfg('roles.self_text_opener_re'));
      runs = new RegExp(ah.cfg('roles.self_text_runs_re'));
    } catch (e) { return cmd; } // without the full policy (a pinned roles.toml fallback) every body is read
    var docs = roles.quotedSpans(cmd).filter(function (q) { return q.kind === 'h'; }), skeleton = cmd, out = cmd;
    var blank = function (t, a, z) { return t.slice(0, a) + t.slice(a, z).replace(/[^\n]/g, ' ') + t.slice(z); };
    docs.forEach(function (q) { skeleton = blank(skeleton, q.b, q.e); });
    if (keep.test(skeleton)) return cmd;
    docs.forEach(function (q) {
      var from = skeleton.lastIndexOf('\n', q.s) + 1, to = skeleton.indexOf('\n', q.s), line = skeleton.slice(from, to < 0 ? skeleton.length : to);
      var body = cmd.slice(q.b, q.e);
      if (!opener.test(line) || (!q.quoted && /\$\(|`/.test(body)) || runs.test(body)) return;
      // a file the body is written to and the command names again may be run
      var file = />>?\s*([^\s<>]+)/.exec(line), rest = skeleton.slice(0, from) + skeleton.slice(from + line.length);
      if (file !== null && rest.indexOf(file[1].slice(file[1].lastIndexOf('/') + 1)) >= 0) return;
      out = blank(out, q.b, q.e);
    });
    return out;
  },
  // The value a self-target word stands for: `$NAME` alone is read through when the command surely assigns it a plain literal
  // (wd.plainVar); anything else stays as written.
  selfValue: function (cmd, word) {
    var m = /^\$(?:\{([A-Za-z_]\w*)\}|([A-Za-z_]\w*))$/.exec(word);
    if (m === null) return word;
    var body = cmd.indexOf('<<') >= 0 ? wd.stripHeredocBodies(cmd) : cmd;
    var value = body === null ? null : wd.plainVar(wd.stripComments(body), m[1] || m[2], ah.cfg('workdetect.plain_value_re'));
    return value === null ? word : value;
  },
  // `self` (engine-role-guard): {cmd, textOnly}, for the self-target check alone.
  judge: function (role, verb, args, self) {
    var res = roles.judgeRole(role, verb, args, self), read = ah.cfg('roles.read_instead');
    if (res.why !== null && Object.prototype.hasOwnProperty.call(read, verb)) res.why = read[verb] + '\n' + res.why;
    return res;
  },
  judgeRole: function (role, verb, args, self) {
    // an owner-only form for every agent under every harness (roles.agent_owner_forms, #1282 R7): every hook caller is an agent, so
    // it is refused for every role and lifted only by owner force. Mirrors ah-engine roles::agent_owner_form on the arguments; the
    // home working-directory form (roles.agent_owner_home_verbs) only the command line can judge
    if (roles.agentOwnerForm(verb, args)) return { why: text.render(ah.cfg('roles.msg_agent_owner_form'), { verb: verb }), viaAllow: false };
    // a form closed to a caller that cannot be told from its parent (roles.session_forms)
    var form = ah.cfg('roles.session_forms_deny').indexOf(role) >= 0 ? roles.sessionForm(verb, args) : null;
    if (form !== null && !roles.helpOnly(args)) return { why: roles.formText(verb, form), viaAllow: false };
    var r = roles.rowFor(role, verb, args);
    if (r === null || roles.helpOnly(args)) return { why: null, viaAllow: false };
    // the owner's standing yes (roles.standing_forms, switch roles.sw_standing): mirrors ah-engine roles::standing_lift
    if (roles.standingLift(role, verb, args, r, spawn.harness())) return { why: null, viaAllow: false };
    var ownerRoles = ah.cfg('roles.owner_roles');
    var ownerArgs = r.owner_args || [];
    // the verb as each executor reads it for an owner_first_word row (roles.verbCandidates, the twin of roles::verb_candidates)
    var words = (r.owner_first_word === true ? roles.verbCandidates(args) : args).filter(function (w) { return ownerArgs.indexOf(w) >= 0; });
    // a self form (`self_owner_args`) of a self-only role is not owner-level: the self check below holds it to the caller's own id
    // (mirrors roles::self_owner_form)
    var selfArgs = r.self_owner_args || [];
    var selfForm = (r.self_only || []).indexOf(role) >= 0 && words.length > 0 && words.every(function (w) { return selfArgs.indexOf(w) >= 0; });
    var owner = words.length > 0 && !selfForm;
    // the owner-verb lock below judges the call itself, not the role (as roles::lock_applies): a self form is still owner-level there
    var ownerCall = words.length > 0;
    // a harness that locks owner-level verbs against agents (Orca: only the daemon's hardened process proof lifts it, for listed forms): every hook caller is an agent
    var h = spawn.harness();
    // `agentOwnerAllow` lists the "verb arg" owner forms a Primary may still run (every owner argument present must be listed). Mirrors ah-engine
    // roles::allowed_via_owner_allowlist: under an active lineage proof (`proofActive`, #1141) the list is `[role] proven_primary_verbs` and any
    // caller that is neither a child nor unresolved passes here, since the hook cannot run the daemon's process proof and the command line
    // does (an unproven caller is refused there); otherwise the role lookup must have resolved the Primary (`require_resolved_lookup`). An
    // unresolved caller is never lifted: its forced call is a refused one and needs the owner's grant like any other
    var allowed = false;
    var mayLift = h !== null && (h.proofActive === true ? h.child !== true && h.unresolved !== true : h.primary === true && h.requireResolvedLookup === true);
    if (mayLift && ownerCall && ownerArgs.length > 0) {
      var present = ownerArgs.filter(function (o) { return args.indexOf(o) >= 0; });
      allowed = present.length > 0 && present.every(function (o) { return h.agentOwnerAllow.indexOf(verb + ' ' + o) >= 0; });
    }
    var lockable = h !== null && h.ownerAgentLock === true && (ownerCall || r.roles.every(function (x) { return ownerRoles.indexOf(x) >= 0; }));
    // a harness child's own archive (roles.selfFormOfChild): the hook cannot run the process proof, so the call goes on to the command
    // line, which runs it only for a session proven to be that workspace's; it is no Primary lift, so it never mints a grant (viaAllow)
    if (lockable && selfForm && roles.selfFormOfChild(args, selfArgs, h)) lockable = false;
    if (lockable && !allowed) return { why: text.render(ah.cfg('mesh_write.roles_msg_agent_owner_lock'), { verb: verb }), viaAllow: false };
    var lifted = lockable && allowed;
    // a listed read-only form (`form_roles`: form -> roles) is the call's one argument ('' when it has none): it admits its extra roles and nothing else
    // (mirrors ah-engine roles::check_for `form_ok`, so the PreToolUse guard and the command line agree on `doctor --install-check`)
    var forms = r.form_roles || {}, form = args.length > 0 ? args[0] : '';
    var formOk = args.length <= 1 && Object.prototype.hasOwnProperty.call(forms, form) && forms[form].indexOf(role) >= 0;
    // a listed subcommand (`sub_roles`: subcommand -> roles) is the call's first argument: its extra roles, never owner-level (mirrors roles::check_for `sub_ok`)
    var subs = r.sub_roles || {};
    var subOk = !owner && args.length > 0 && Object.prototype.hasOwnProperty.call(subs, args[0]) && subs[args[0]].indexOf(role) >= 0;
    if ((r.roles.indexOf(role) < 0 && !formOk && !subOk) || (owner && ownerRoles.indexOf(role) < 0)) {
      var pool = owner ? r.roles.filter(function (x) { return ownerRoles.indexOf(x) >= 0; }) : r.roles;
      return { why: text.render(ah.cfg('roles.msg_refuse'), {
        verb: verb, role: role, allowed: pool.join(', '),
        why: ah.cfg(owner ? 'roles.msg_why_owner' : 'roles.msg_why_other'),
      }), viaAllow: false };
    }
    if ((r.self_only || []).indexOf(role) >= 0 && !(self && self.textOnly)) {
      var read = function (w) { return self ? roles.selfValue(self.cmd, w) : w; };
      // the caller's own id from the one resolver (#1270: an Orca child has no DevSwarm builder variable; its id is the harness's mesh identity)
      var me = spawn.selfId(ah.cfg('roles.builder_env')) || '';
      var flags = ah.cfg('roles.self_flags');
      for (var i = 0; i < args.length; i++) {
        // `--id ws-2` and `--id=ws-2`
        var eq = args[i].indexOf('='), named = null;
        if (eq > 0 && flags.indexOf(args[i].slice(0, eq)) >= 0) named = args[i].slice(eq + 1);
        else if (flags.indexOf(args[i]) >= 0 && i + 1 < args.length) named = args[i + 1];
        if (named !== null && (named = read(named)) !== me) {
          return { why: text.render(ah.cfg('roles.msg_refuse_self'), { verb: verb, target: named, self: me }), viaAllow: false };
        }
      }
      // the same check for a workspace id given as a bare word (`mesh read ws-2`)
      var bare = roles.bareTargets(verb, args);
      for (var j = 0; j < bare.length; j++) {
        if (read(bare[j]) !== me) return { why: text.render(ah.cfg('roles.msg_refuse_self'), { verb: verb, target: bare[j], self: me }), viaAllow: false };
      }
    }
    return { why: null, viaAllow: lifted };
  },
  // Whether the call is exactly a self verb and the child's own id (the JSON flag aside), under a harness whose process proof runs.
  // Mirrors roles::child_self_form; `selfForm` in judge already held the role to a self-only one (never a subagent).
  selfFormOfChild: function (args, selfArgs, h) {
    if (h.child !== true || h.unresolved === true || h.proofActive !== true) return false;
    var json = ah.cfg('mesh_write.roles_json_flag'), me = spawn.selfId(ah.cfg('roles.builder_env'));
    var words = args.filter(function (a) { return a !== json; });
    return me !== null && words.length === 2 && selfArgs.indexOf(words[0]) >= 0 && words[1] === me;
  },
  // Whether `args` carry `flag` (`--flag` or `--flag=value`).
  carries: function (args, flag) { return args.some(function (a) { return a === flag || a.indexOf(flag + '=') === 0; }); },
  // Whether the call is a roles.standing_forms form (every `require` argument, no `refuse` one) and the standing yes is on.
  standingForm: function (verb, args) {
    if (!ah.settings.bool('roles.sw_standing')) return false;
    var forms = ah.cfg('roles.standing_forms');
    if (!Object.prototype.hasOwnProperty.call(forms, verb)) return false;
    var req = forms[verb].require || [], refuse = forms[verb].refuse || [];
    return req.length > 0 && req.every(function (f) { return roles.carries(args, f); }) && !refuse.some(function (f) { return roles.carries(args, f); });
  },
  // Whether the standing yes lifts this call of a locking harness (mirrors ah-engine roles::standing_lift). The hook cannot run the
  // daemon's process proof: under an active proof an owner role, or a role the cwd lookup could not place (`unresolved`: the call may
  // run in a scratch clone), passes here and the command line proves the calling session; otherwise the lookup must have resolved the
  // Primary. A child, a subagent and a workspace child are never lifted.
  standingLift: function (role, verb, args, r, h) {
    if (h === null || h.ownerAgentLock !== true || h.child === true) return false;
    var ownerRoles = ah.cfg('roles.owner_roles');
    var owner = ownerRoles.indexOf(role) >= 0 && r.roles.indexOf(role) >= 0;
    var who = h.proofActive === true ? (owner || role === ah.cfg('harness.role_unresolved')) : (owner && h.primary === true && h.requireResolvedLookup === true);
    return who && roles.standingForm(verb, args);
  },
  // Whether one of the verb's roles.agent_owner_forms arguments is present (`--flag` or `--flag=value`).
  agentOwnerForm: function (verb, args) {
    // the key lives in roles_owner.toml, which the pristine copy carries, so it is always readable (no fallback needed here)
    var forms = ah.cfg('roles.agent_owner_forms');
    if (!Object.prototype.hasOwnProperty.call(forms, verb)) return false;
    var flags = forms[verb];
    return args.some(function (a) { return flags.some(function (f) { return a === f || a.indexOf(f + '=') === 0; }); });
  },
  // The words an owner_first_word row judges as the verb (mirrors roles::verb_candidates in roles.rs): the store reader and the workspace
  // front take the first word once --json and a bare `--` are set aside, the mesh front the first word once every flag has taken its
  // value (bareWords); each reading's first word counts, and the word after a help verb too.
  verbCandidates: function (args) {
    var json = ah.cfg('mesh_write.roles_json_flag'), help = ah.cfg('mesh_write.verb_help');
    var out = [];
    [args.filter(function (a) { return a !== json && a !== '--'; }), roles.bareWords(args)].forEach(function (words) {
      out = out.concat(words.slice(0, words[0] === help ? 2 : 1));
    });
    return out;
  },
  // The words that are not flags, split as the mesh command line splits them (mesh_write.value_required_flags / boolean_only_flags;
  // mirrors roles::mesh_tokens, the splitter the mesh front's parser uses).
  bareWords: function (args) {
    var required = ah.cfg('mesh_write.value_required_flags'), boolean = ah.cfg('mesh_write.boolean_only_flags');
    var words = [];
    for (var i = 0; i < args.length; i++) {
      if (args[i].indexOf('--') === 0) {
        var name = args[i].slice(2);
        if (name.indexOf('=') < 0 && boolean.indexOf(name) < 0 && i + 1 < args.length && (required.indexOf(name) >= 0 || args[i + 1].indexOf('--') !== 0)) i++;
      } else words.push(args[i]);
    }
    return words;
  },
  // The workspace ids `args` name as a bare word for `verb` (mesh_write.roles_self_positional); the store reader's words also read the
  // second word whatever flags precede it, so both readings are returned. Mirrors positional_targets in roles.rs.
  bareTargets: function (verb, args) {
    var table = ah.cfg('mesh_write.roles_self_positional');
    if (!Object.prototype.hasOwnProperty.call(table, verb)) return [];
    var words = roles.bareWords(args);
    if (words.length === 0 || !Object.prototype.hasOwnProperty.call(table[verb], words[0])) return [];
    var found = [];
    var at = table[verb][words[0]];
    if (at < words.length) found.push(words[at]);
    // the reader sees the command line with the JSON flag removed (`mesh read --json ws-2`)
    var json = ah.cfg('mesh_write.roles_json_flag');
    var seen = args.filter(function (a) { return a !== json; });
    if (ah.cfg('mesh.store_reader_verbs').indexOf(words[0]) >= 0 && seen.length > 1 && seen[1].indexOf('-') !== 0) found.push(seen[1]);
    return found;
  },
  // The quoted spans of a Bash command as { s, e, kind } (kind "'" or '"', s the opening quote, e one past the closing one or
  // the end of the text). A heredoc body is a span of kind "h" (`quoted`: its delimiter is quoted, so nothing in it is expanded):
  // it is text for `cat`/`tee` to the owner-force normalisation (heredocRuns); the role guard reads every heredoc as a candidate (quotedText).
  quotedSpans: function (cmd) {
    var spans = [];
    roles.scanQuoted(cmd, 0, false, spans);
    return spans;
  },
  // Scans cmd from `from`, pushing spans; with `inSubst` it stops after the `)` that closes a `$(` (depth 0) and returns the index
  // after it. A double-quoted span recurses into its `$( ... )` so a heredoc or quote inside the substitution is read as shell code,
  // not as the end of the outer span (the `git commit -m "$(cat <<'EOF' ... EOF)"` shape).
  scanQuoted: function (cmd, from, inSubst, spans) {
    var n = cmd.length, j = from, depth = 0, skip = null;
    while (j < n) {
      // the body of a heredoc whose opener line was read as code: jump over it at the newline that starts it
      if (skip !== null && j >= skip.from) { j = Math.max(skip.to, j); skip = null; continue; }
      var c = cmd[j];
      if (c === '\\') { j += 2; continue; }
      if (inSubst && c === '(') { depth++; j++; continue; }
      if (inSubst && c === ')') { if (depth === 0) return j + 1; depth--; j++; continue; }
      // a comment (`#` at the start of a word) is text to the end of its line: no quote or heredoc opens in it
      if (c === '#' && shellScan.commentAt(cmd, j)) { var eol = cmd.indexOf('\n', j); if (eol < 0) return n; j = eol; continue; }
      if (c === '<' && cmd[j + 1] === '<') {
        var h = shellScan.parseHeredocAt(cmd, j);
        if (h) {
          // `b` is where the body starts (the newline ending the opener line); the rest of the opener line is code, scanned on
          var b = h.lineEnd === undefined ? h.end : h.lineEnd;
          spans.push({ s: j, e: h.end, b: b, o: h.openerEnd, kind: 'h', quoted: h.quoted });
          skip = skip === null ? { from: b, to: h.end } : { from: skip.from, to: Math.max(skip.to, h.end) };
          j = Math.max(h.openerEnd, j + 2); continue;
        }
        j += 2; continue;
      }
      if (c === "'" || c === '"') {
        var k = j + 1, mine = { s: j, e: n, kind: c }, inner = [];
        spans.push(mine);
        while (k < n && cmd[k] !== c) {
          if (c === '"' && cmd[k] === '\\') { k += 2; continue; }
          if (c === '"' && cmd[k] === '$' && cmd[k + 1] === '(') { k = roles.scanQuoted(cmd, k + 2, true, inner); continue; }
          k++;
        }
        mine.e = Math.min(k + 1, n);
        for (var q = 0; q < inner.length; q++) spans.push(inner[q]);
        j = k + 1; continue;
      }
      j++;
    }
    return n;
  },
  // The text of `cmd` before span `q` with every quoted span that closed before it replaced by one placeholder word.
  blankClosed: function (cmd, q) {
    var spans = roles.quotedSpans(cmd).filter(function (x) { return x.e <= q.s; }).sort(function (a, b) { return a.s - b.s; });
    var out = '', pos = 0;
    for (var i = 0; i < spans.length; i++) {
      if (spans[i].s < pos) continue; // nested in a span already blanked
      out += cmd.slice(pos, spans[i].s) + 'Q';
      pos = spans[i].e;
    }
    return out + cmd.slice(pos, q.s);
  },
  // Whether a heredoc body `q` runs (roles.engineCalls, roles.heredocJudged): a shell or roles.script_words word, or a
  // guardkit.heredoc_stdin_words program, reads it as a script, or the file it is written to is run later in the command; any other heredoc is text (`cat > notes.md <<'EOF'`). Looked for in:
  // the heredoc's own simple command; what its opener line pipes it into (`cat <<EOF | sh`, `> >(sh)`, a trailing `|` carries on
  // after the body); the command around a `$(...)` or `<(...)` that holds it (`bash -c "$(cat <<EOF`); and the group or loop it
  // closes (`(bash) <<EOF`, `(` ... `) | sh`), from its own opener on. A body read into a variable that a later eval or shell is given
  // runs too (roles.heredocVar). A doubt counts as running: the body is then judged as commands.
  // `end`: where the last body of the heredocs sharing q's opener line ends (roles.heredocGroups). `tail`: the text after it with the
  // later text bodies already taken out, so a later note that names a file runs nothing. `memo`: an object shared by every heredoc of
  // one command, for what is read from the whole of it (roles.heredocRead).
  heredocRuns: function (cmd, q, end, tail, memo) {
    end = end || q.e;
    tail = tail === undefined ? cmd.slice(end) : tail;
    var shells = shellScan.shellVerbs(), extra = ah.cfg('roles.script_words').concat(ah.cfg('lane_waste.shells')), stdin = ah.cfg('guardkit.heredoc_stdin_words');
    // the program words of `seg`, after its wrappers and assignments
    var programs = function (seg) {
      return laneWaste.commandAt(seg.words, seg.raws).cands.map(function (c) { return seg.words[c.idx]; }).filter(Boolean);
    };
    var shell = function (w) { var b = shellScan.basename(w); return shells.has(b) || extra.indexOf(b) >= 0; };
    // a shell anywhere in `t`; a stdin reader (`source`, `.`, `ssh`) only as a program, since `.` is mostly an argument
    var runs = function (t) {
      return t.split(/[\s;&|()<>{}"'`$]+/).some(shell) ||
        laneWaste.split(t).some(function (s) { return programs(s).some(function (w) { return stdin.indexOf(shellScan.basename(w)) >= 0; }); });
    };
    // the opener line up to the operator, continuation lines joined, and its descriptor redirects (`2>&1`, `&>f`) removed
    var opened = roles.heredocOwn(cmd, q), head = opened.head, line = opened.line, own = opened.own;
    if (runs(own)) return true;
    // the heredoc's own command is a closer (`done <<EOF`, `) <<EOF`): the loop or group is read from its own opener on, and
    // whatever ran before that opener is another command; with no opener found, everything before counts
    var ownCloser = /^\s*(?:\)|\}|(?:done|fi|esac)\b)/.test(own), lineCloser = /(\)|\}|\bdone|\bfi|\besac)\s*$/.test(line);
    var from = ownCloser || lineCloser ? roles.heredocOpener(cmd, q.s) : null;
    if (from !== null) {
      if (runs(cmd.slice(from, q.s).replace(/\\\n/g, ' ').replace(/[0-9]*[<>]&[0-9-]*|&>+/g, ' '))) return true;
    } else {
      if (ownCloser && runs(head)) return true;
      if ((/[$<]\(|`/.test(line) || lineCloser) && runs(line)) return true;
    }
    var after = roles.heredocAfter(cmd, q, tail, memo);
    if (roles.heredocVar(cmd, q, after) !== '') return true;
    var rest = cmd.slice(q.o, q.b), bare = rest.replace(/\\.|'[^']*'|"(?:\\.|[^"\\])*"/g, ' ').replace(/\|\|/g, ';').replace(/>\|/g, '>');
    if (runs(own + ' ' + rest.split(/[;&|]/)[0])) return true;
    // a group or loop around the heredoc piped on a later line (`(` ... `) | sh`)
    var closers = cmd.slice(end).match(/^[ \t]*(\)|\}|done\b|fi\b|esac\b)[^\n]*\|[^\n]*/gm);
    if (closers && closers.some(runs)) return true;
    if (/\||>\(/.test(bare)) {
      if (runs(rest)) return true;
      if (/\|&?\s*(\\\s*)?$/.test(bare) && runs(cmd.slice(end).split('\n')[0])) return true;
    }
    return roles.heredocFile(cmd, q, after, memo);
  },
  // The text before the operator of `q` (`head`), its opener line up to the operator (`line`) and its own simple command (`own`).
  heredocOwn: function (cmd, q) {
    var head = cmd.slice(0, q.s).replace(/\\\n/g, ' ');
    var line = head.slice(head.lastIndexOf('\n') + 1).replace(/[0-9]*[<>]&[0-9-]*|&>+/g, ' ');
    var cut = Math.max(line.lastIndexOf(';'), line.lastIndexOf('&'), line.lastIndexOf('|'), line.lastIndexOf('('));
    return { head: head, line: line, own: line.slice(cut + 1) };
  },
  // `cat > x.sh <<EOF` ... `bash x.sh`: whether a file this heredoc writes (a `>` target, a `tee` argument) is run in `after`.
  heredocFile: function (cmd, q, after, memo) {
    var opener = roles.heredocOwn(cmd, q).own + ' ' + cmd.slice(q.o, q.b), written = [], m, re = />>?\|?\s*["']?([^\s;&|<>()"']+)/g;
    while ((m = re.exec(opener)) !== null) written.push(m[1]);
    laneWaste.split(opener).forEach(function (s) {
      if (shellScan.basename(s.words[0]) === 'tee') written = written.concat(s.words.slice(1));
    });
    return written.length > 0 && roles.runsWritten(cmd, after, written, memo);
  },
  // Whether heredoc `q` sits inside a `$( ... )`, where its body is part of one word of the command around it.
  heredocInSubst: function (cmd, q) {
    var at = -1;
    while ((at = cmd.indexOf('$(', at + 1)) >= 0 && at < q.s) {
      var end = roles.scanQuoted(cmd, at + 2, true, []) - 1;
      if (end > q.s && cmd.charAt(end) === ')') return true;
    }
    return false;
  },
  // What follows heredoc `q`: the rest of its opener line, then `tail`, with the `)"` that closes each quoted `$(` holding it taken
  // out. Read on its own, that quote would open a string instead of closing one and swallow every command after it.
  heredocAfter: function (cmd, q, tail, memo) {
    memo = memo || {};
    var spans = memo.spans || (memo.spans = roles.quotedSpans(cmd));
    var held = spans.filter(function (x) { return x.kind === '"' && x.s < q.s && x.e > q.e; });
    if (held.length === 0) return cmd.slice(q.o, q.b) + '\n' + tail;
    var from = Math.min.apply(null, held.map(function (x) { return x.s; }));
    // the line up to the body, the operators of its heredocs blanked (their bodies are gone from it)
    var line = cmd.slice(from, q.b);
    spans.forEach(function (x) {
      if (x.kind !== 'h' || x.b !== q.b || x.s < from) return;
      line = line.slice(0, x.s - from) + ' '.repeat(x.o - x.s) + line.slice(x.o - from);
    });
    var text = line + '\n' + tail, n = text.length, opens = [], cuts = [], at = -1;
    while ((at = text.indexOf('$(', at + 1)) >= 0 && at < q.s - from) {
      var end = roles.scanQuoted(text, at + 2, true, []) - 1;
      if (end > q.s - from && text.charAt(end) === ')') opens.push({ at: at, close: end });
    }
    held.forEach(function (x) {
      var open = opens.filter(function (o) { return o.at > x.s - from; })[0];
      if (open === undefined) return;
      var k = open.close + 1;
      while (k < n && text[k] !== '"') {
        if (text[k] === '\\') k += 2;
        else if (text[k] === '$' && text[k + 1] === '(') k = roles.scanQuoted(text, k + 2, true, []);
        else k++;
      }
      cuts.push([open.close, Math.min(k + 1, n)]);
    });
    cuts.forEach(function (c) { text = text.slice(0, c[0]) + '\n' + ' '.repeat(c[1] - c[0] - 1) + text.slice(c[1]); });
    return text.slice(q.o - from);
  },
  // Whether a command of `after` runs one of the `written` files: named as the program, or as the script operand of a shell, `source`
  // or `.` (the first word that is no flag, and what `<` feeds it); never a later argument or a redirect target. Variables are read
  // as `cmd` assigns them (heredoc bodies left out); a word still unresolved names only a target spelled the same way.
  runsWritten: function (cmd, after, written, memo) {
    var outline = roles.heredocRead(cmd, memo || {});
    // a copy: a loop variable set below is this file's own
    var vars = Object.assign({}, outline.vars);
    var read = function (w) { return roles.expandVars(String(w).replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}/g, '$$$1'), vars); };
    var files = written.map(read), name = shellScan.basename;
    var target = function (w) { var b = w === undefined ? '' : name(read(w)); return !!b && files.some(function (t) { return name(t) === b; }); };
    // a program named without a path is a PATH lookup
    var byPath = function (w) { return target(w) && (read(w).indexOf('/') >= 0 || files.indexOf(read(w)) >= 0); };
    // `for f in x.sh y.sh`: the loop variable may be the written file
    outline.segs.forEach(function (seg) {
      if (seg.words[0] !== 'for' || seg.words[2] !== 'in') return;
      var hit = seg.words.slice(3).filter(target);
      // `for f in /tmp/d/*.sh`: a glob that matches a written file, in the same directory when both name one
      seg.words.slice(3).forEach(function (w) {
        var glob = read(w);
        if (!/[*?]/.test(glob)) return;
        var re = new RegExp('^' + name(glob).replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.') + '$');
        var dir = function (p) { return p.slice(0, p.lastIndexOf('/') + 1); };
        // a bare `*` says nothing about the name, so its directory has to be the file's own
        var bare = name(glob).replace(/[*?]/g, '') === '';
        hit = hit.concat(files.filter(function (f) { return re.test(name(f)) && (dir(f) === dir(glob) || (!bare && (!dir(f) || !dir(glob)))); }));
      });
      if (hit.length > 0) vars[seg.words[1]] = read(hit[0]);
    });
    var shells = shellScan.shellVerbs(), extra = ah.cfg('roles.script_words').concat(ah.cfg('lane_waste.shells'));
    var evals = ah.cfg('lane_waste.eval_words'), sourcing = ah.cfg('git.script_run_verbs'), remote = ah.cfg('guardkit.heredoc_remote_words');
    var flags = ah.cfg('guardkit.script_value_flags'), flagRe = ah.cfg('lane_waste.script_flag_re');
    var launchers = ah.cfg('guardkit.script_launchers'), wrapperRe = ah.cfg('guardkit.heredoc_wrapper_re');
    var redirect = /^[0-9]*(<{1,3}|>{1,2}[|&]?|&>{1,2})([\s\S]*)$/;
    // the script operand of the words from `at` on (`-c` has none: laneWaste.commands reads its string as commands)
    var operand = function (words, at) {
      var stdinOnly = false;
      for (var j = at; j < words.length; j++) {
        var a = words[j], r = redirect.exec(a);
        if (r !== null) { var v = r[2] !== '' ? r[2] : words[++j]; if (r[1] === '<') return v; continue; }
        if (stdinOnly) continue;
        if (ah.re.test(flagRe, 'r', a)) return undefined;
        if (a === '--') return words[j + 1];
        if (/^[-+]./.test(a)) { stdinOnly = /^-[A-Za-z]*s[A-Za-z]*$/.test(a); if (flags.shell.indexOf(a) >= 0) j++; continue; }
        return a;
      }
      return undefined;
    };
    var ran = function (c) {
      var w = c.words, program = name(w[0]);
      if (byPath(w[0])) return true;
      if (sourcing.indexOf(program) >= 0 && target(operand(w, 1))) return true;
      if (remote.indexOf(program) >= 0) {
        // `ssh host 'bash -s' < x.sh` feeds the file; the words after the host are the command the other side runs
        var host = -1, there = [];
        for (var j = 1; j < w.length; j++) {
          var r = redirect.exec(w[j]);
          if (r !== null) { var v = r[2] !== '' ? r[2] : w[++j]; if (r[1] === '<' && target(v)) return true; continue; }
          if (host >= 0) there.push(w[j]);
          else if (w[j].charAt(0) !== '-') host = j;
          else if (flags.remote.indexOf(w[j]) >= 0) j++;
        }
        return laneWaste.commands(there.join(' '), 0).some(ran);
      }
      // a shell as the program, or one a launcher (`xargs`, `find -exec`) starts. A script, shell or interpreter may also run a later
      // `bash x.sh` pair of its own words (`bash guard.sh log bash x.sh`); after any other program a shell's name starts nothing
      var wraps = function () { var own = name(read(w[0])); return shells.has(own) || extra.indexOf(own) >= 0 || ah.re.test(wrapperRe, 'r', own); };
      return w.some(function (x, k) {
        var b = name(x), shell = (shells.has(b) || extra.indexOf(b) >= 0) && evals.indexOf(b) < 0;
        if (k > 0 && (shell || sourcing.indexOf(x) >= 0) && wraps()) return target(operand(w, k + 1));
        return shell && (k === 0 || launchers.programs.indexOf(program) >= 0 || launchers.exec_flags.indexOf(w[k - 1]) >= 0) && target(operand(w, k + 1));
      });
    };
    return laneWaste.commands(after, 0).some(ran);
  },
  // What a written file is looked for with, read once per command: its simple commands and the variables they assign, the heredoc
  // bodies dropped.
  heredocRead: function (cmd, memo) {
    if (memo.outline !== undefined) return memo.outline;
    var parts = [], at = 0;
    roles.heredocGroups(cmd).reverse().forEach(function (g) {
      if (g.end <= at) return;
      parts.push(cmd.slice(at, Math.max(at, g.b)));
      at = g.end;
    });
    parts.push(cmd.slice(at));
    var text = parts.join('\n');
    memo.outline = { segs: laneWaste.split(text), vars: roles.assignedVars(text, {}) };
    return memo.outline;
  },
  // How the body of heredoc `q` is put into a variable a later eval or shell is given by that name: 'subst' (`S=$(cat <<EOF`),
  // 'read' (`read -r S <<EOF`), or '' (it is not).
  heredocVar: function (cmd, q, after) {
    var head = cmd.slice(0, q.s).replace(/\\\n/g, ' '), line = head.slice(head.lastIndexOf('\n') + 1);
    var names = [], how = '', m = /(?:^|[\s;&|(])([A-Za-z_][A-Za-z0-9_]*)\+?=["']?\$\(\s*[^;&|()]*$/.exec(line);
    if (m !== null) { names = [m[1]]; how = 'subst'; }
    else {
      var segs = laneWaste.split(line), last = segs[segs.length - 1], readers = ah.cfg('guardkit.heredoc_var_read_words');
      if (last) laneWaste.commandAt(last.words, last.raws).cands.forEach(function (c) {
        if (readers.indexOf(last.words[c.idx]) < 0) return;
        names = last.words.slice(c.idx + 1).filter(function (w) { return /^[A-Za-z_][A-Za-z0-9_]*$/.test(w); });
        how = 'read';
      });
    }
    if (names.length === 0) return '';
    var use = new RegExp('\\$\\{?(?:' + names.join('|') + ')(?![A-Za-z0-9_])');
    var shells = shellScan.shellVerbs(), extra = ah.cfg('roles.script_words').concat(ah.cfg('lane_waste.shells')), stdin = ah.cfg('guardkit.heredoc_stdin_words');
    var evals = ah.cfg('lane_waste.eval_words'), launchers = ah.cfg('guardkit.script_launchers');
    // `c` reads its standard input as a script: a shell (as the program or behind a launcher), `source`, `.` or `ssh`
    var runner = function (c) {
      if (!c) return false;
      var program = shellScan.basename(c.words[0]);
      return stdin.indexOf(program) >= 0 || c.words.some(function (w, k) {
        var b = shellScan.basename(w);
        return (shells.has(b) || extra.indexOf(b) >= 0) && (k === 0 || launchers.programs.indexOf(program) >= 0 || launchers.exec_flags.indexOf(c.words[k - 1]) >= 0);
      });
    };
    var used = function (w) { return use.test(w); };
    var cs = laneWaste.commands(after, 0);
    return cs.some(function (c, i) {
      var w = c.words, program = shellScan.basename(w[0]);
      if (!w.some(used)) return false;
      // the variable is the command itself (also the string of `bash -c "$S"`), or what `eval`, `source` or `ssh h` is given
      if (used(w[0]) || evals.indexOf(program) >= 0 || stdin.indexOf(program) >= 0) return true;
      // `<<< "$S"` feeds a shell; as any other argument of a script it is only data
      if (runner(c) && w.some(function (x, k) { return x.indexOf('<<<') >= 0 && used(x.slice(-3) === '<<<' ? String(w[k + 1]) : x); })) return true;
      for (var j = i; j < cs.length && (cs[j].next === '|' || cs[j].next === '|&'); j++) if (runner(cs[j + 1])) return true;
      return false;
    }) ? how : '';
  },
  // Where the loop or group opens that the last closer before position `upto` closes (`done`, `fi`, `esac`, `}`, `)`), or null when
  // there is none to match or it closes a substitution. Words in quotes, comments and heredoc bodies are no keywords.
  heredocOpener: function (cmd, upto) {
    var text = cmd.slice(0, upto);
    var blank = function (a, z) { z = Math.min(z, upto); if (z > a) text = text.slice(0, a) + text.slice(a, z).replace(/[^\n]/g, 'q') + text.slice(z); };
    roles.quotedSpans(cmd).forEach(function (x) { if (x.s < upto) { if (x.kind === 'h') blank(x.b + 1, x.e); else blank(x.s + 1, x.e - 1); } });
    var tokens = /#|\\[\s\S]|\$\(|[<>]\(|[();&|\n]|[^\s;&|()<>\\#][^\s;&|()<>\\]*|[<>]+/g, m;
    var closers = ah.cfg('guardkit.block_openers'), carry = ah.cfg('lane_waste.prefix_words');
    var ends = Object.keys(closers).map(function (k) { return closers[k]; });
    var open = [], last = null, first = true;
    while ((m = tokens.exec(text)) !== null) {
      var t = m[0];
      if (t === '#') {
        if (shellScan.commentAt(text, m.index)) { var eol = text.indexOf('\n', m.index); tokens.lastIndex = eol < 0 ? text.length : eol; }
        continue;
      }
      if (t === '$(' || t === '<(' || t === '>(' || t === '(') { open.push({ end: ')', at: m.index, subst: t !== '(' }); first = true; continue; }
      if (t === ')') {
        // a `)` with no `(` open ends a case pattern
        if (open.length > 0 && open[open.length - 1].end === ')') last = open.pop();
        first = true; continue;
      }
      if (/^[;&|\n]$/.test(t)) { first = true; continue; }
      if (first) {
        if (Object.prototype.hasOwnProperty.call(closers, t)) open.push({ end: closers[t], at: m.index, subst: false });
        else if (ends.indexOf(t) >= 0) {
          for (var k = open.length - 1; k >= 0; k--) if (open[k].end === t) { last = open[k]; open.length = k; break; }
        }
      }
      first = first && carry.indexOf(t) >= 0;
    }
    // a substitution still open holds the loop or group, and the command around it counts too
    return last === null || last.subst || open.some(function (o) { return o.subst; }) ? null : last.at;
  },
  // `cmd` with the bodies of `groups` blanked, same length, newlines kept (joined once: many heredocs would else copy the text each).
  blankBodies: function (cmd, groups) {
    var parts = [], at = 0, list = groups.slice().sort(function (x, y) { return x.b - y.b; });
    list.forEach(function (g) {
      if (g.end <= at) return;
      var from = Math.max(at, g.b);
      parts.push(cmd.slice(at, from), cmd.slice(from, g.end).replace(/[^\n]/g, ' '));
      at = g.end;
    });
    parts.push(cmd.slice(at));
    return parts.join('');
  },
  // The heredoc spans of `cmd` grouped by the opener line they share (their bodies follow one another), last group first:
  // { b: where the first body starts, end: where the last one ends, spans: by body end }.
  heredocGroups: function (cmd) {
    var groups = [], at = {};
    roles.quotedSpans(cmd).forEach(function (q) {
      if (q.kind !== 'h') return;
      var g = at[q.b];
      if (g === undefined) { g = at[q.b] = { b: q.b, end: q.e, spans: [] }; groups.push(g); }
      g.end = Math.max(g.end, q.e);
      g.spans.push(q);
    });
    groups.forEach(function (g) { g.spans.sort(function (x, y) { return x.e - y.e || x.s - y.s; }); });
    return groups.sort(function (x, y) { return y.b - x.b; });
  },
  // `cmd` as the command guards judge it (laneWaste.commandsRun): the body of a heredoc that is only text is dropped, with its
  // operator, keeping the `$(...)` substitutions of an unquoted one; a body that runs stays where it is, its own heredocs read the same way.
  heredocJudged: function (cmd, depth) {
    if (cmd.indexOf('<<') < 0 || depth > ah.cfgNum('lane_waste.max_depth')) return cmd;
    var groups = roles.heredocGroups(cmd), out = cmd, done = cmd.length, held = [], memo = {};
    for (var i = 0; i < groups.length; i++) {
      var g = groups[i];
      if (g.end > done || cmd.charAt(g.b) !== '\n' || g.b >= g.end) continue;
      // one heredoc of the line runs: every body of the line stays
      var tail = out.slice(g.end), runs = g.spans.some(function (q) { return roles.heredocRuns(cmd, q, g.end, tail, memo); }), kept;
      if (runs) {
        kept = roles.heredocJudged(cmd.slice(g.b + 1, g.end), depth + 1);
        // inside `$(...)` the body is one word of the line: a shell given `$S`, or the file it writes and that is run, reads it as
        // commands, so it is judged once more on its own
        var hidden = g.spans.some(function (q) {
          var after = roles.heredocAfter(cmd, q, tail, memo);
          return roles.heredocVar(cmd, q, after) === 'subst' || (roles.heredocInSubst(cmd, q) && roles.heredocFile(cmd, q, after, memo));
        });
        if (hidden) held.push(kept);
      } else {
        var from = g.b + 1, subs = [];
        g.spans.forEach(function (q) {
          if (!q.quoted) subs = subs.concat(ahHost.shellSubstitutions(cmd.slice(from, q.e)));
          from = Math.max(from, q.e);
        });
        kept = subs.join('\n');
      }
      // the text after the closing word starts on its own line
      out = out.slice(0, g.b + 1) + kept + (kept === '' || kept.charAt(kept.length - 1) === '\n' ? '' : '\n') + out.slice(g.end);
      var spans = g.spans.slice().sort(function (x, y) { return y.s - x.s; });
      if (!runs) spans.forEach(function (q) { out = out.slice(0, q.s) + ' ' + out.slice(q.o); });
      done = spans[spans.length - 1].s;
    }
    return held.length > 0 ? out + '\n' + held.join('\n') : out;
  },
  // #1289: whether the engine name inside quoted span `q` is only text. An allowlist that fails closed: the quote must be a text
  // argument of a plain, known text-taking program (roles.text_programs; for a program of roles.text_flags, the value of one of its
  // subcommand's text flags) on a command line with no heredoc, here-string, pipe, redirect or command substitution, and every other
  // simple command on it a plain program of roles.text_programs or roles.text_chain_programs. Anything else is a candidate engine call.
  quotedText: function (cmd, q) {
    var spans = roles.quotedSpans(cmd);
    if (q.kind === 'h' || spans.some(function (x) { return x.kind === 'h' || (x.s < q.s && q.s < x.e); })) return false;
    // `$'...'` (ANSI-C quoting) ends a span at an escaped quote the span scan and the word split do not read: void the exemption
    if (cmd.indexOf("$'") >= 0) return false;
    var bare = roles.blankClosed(cmd, { s: cmd.length });
    // a file-descriptor duplication (`2>&1`, `>&2`, `2>&-`) opens no file and runs nothing: it is no redirect here (end-anchored: `>&1x` writes a file named 1x)
    if (/[|<>`]|\$\(/.test(bare.replace(/\|\|/g, '').replace(/[0-9]*[<>]&(?:[0-9]+|-)(?=[\s;&|)]|$)/g, ''))) return false;
    if (spans.some(function (x) { return x.kind === '"' && /\$\(|`/.test(cmd.slice(x.s + 1, x.e)); })) return false;
    // The released roles fallback predates these exemptions. Without the full
    // policy, keep judging the candidate call under the pinned role matrix.
    var progs, chain, flags;
    try {
      progs = ah.cfg('roles.text_programs');
      chain = ah.cfg('roles.text_chain_programs');
      flags = ah.cfg('roles.text_flags');
    } catch (e) { return false; }
    var has = function (obj, key) { return Object.prototype.hasOwnProperty.call(obj, key); };
    var program = function (w) { return progs.indexOf(w[0]) >= 0 ? shellScan.basename(w[0]) : w[0]; };
    var subs = function (w) {
      var prog = program(w);
      if (!has(flags, prog)) return [];
      var byName = flags[prog], pair = w.slice(1, 3).join(' ');
      if (has(byName, pair)) return byName[pair];
      return has(byName, w[1]) ? byName[w[1]] : null;
    };
    var plain = function (seg) {
      var r = seg.raws[0], w = seg.words, prog = program(w);
      if (prog !== w[0]) {
        if (r !== w[0] && r !== "'" + w[0] + "'" && r !== '"' + w[0] + '"') return false;
      } else if (roles.dynamicWord(r) || /['"\\]/.test(r)) return false;
      return chain.indexOf(prog) >= 0 || (progs.indexOf(prog) >= 0 && subs(w) !== null);
    };
    if (!laneWaste.split(cmd).every(plain)) return false;
    // the quote's own simple command: the word it sits in (glued to the word before it, `'it'\\''s ...` or `--body="..."`, or a new word)
    var head = roles.blankClosed(cmd, q);
    if (/(?:^|[;&(\n])\s*$/.test(head)) return false;
    var segs = laneWaste.split(cmd.slice(0, q.s)), seg = segs[segs.length - 1], glued = !/\s$/.test(head);
    var w = seg ? seg.words : [], at = glued ? w.length - 1 : w.length;
    if (!seg || at < 1 || progs.indexOf(program(w)) < 0) return false;
    var allowed = subs(w);
    if (!has(flags, program(w))) return true;
    if (allowed === null) return false;
    // a text flag, or a bundle of single-letter flags ending in a listed one (`-am`, `-qm`: the last letter takes the value)
    var textFlag = function (f) {
      return allowed.indexOf(f) >= 0 || (/^-[A-Za-z]+$/.test(f) && f.length > 2 && allowed.indexOf('-' + f.slice(-1)) >= 0);
    };
    if (glued && /^-[^=]*=$/.test(w[at]) && allowed.indexOf(w[at].slice(0, -1)) >= 0) return true;
    // glued short form: `-m"..."`
    if (glued && at >= 2 && textFlag(w[at])) return true;
    return at >= 3 && textFlag(w[at - 1]);
  },
  // Whether the match starting at `from` is only a backticked name in Python prose (roles.prose_heredoc_*): a backtick, in the body of
  // a quoted-delimiter heredoc that is a plain python command's program, the body starting no program and nothing on the rest of the
  // line able to run what python prints or writes through a shell.
  proseMention: function (cmd, q, spans, from) {
    if (q.kind !== 'h' || !q.quoted || cmd.charAt(from) !== '`') return false;
    var opener, blocker, launch;
    try {
      opener = new RegExp(ah.cfg('roles.prose_heredoc_opener_re'));
      blocker = new RegExp(ah.cfg('roles.prose_heredoc_blocker_re'));
      launch = new RegExp(ah.cfg('roles.prose_heredoc_launch_re'));
    } catch (e) { return false; } // without the full policy the match is judged
    if (spans.some(function (x) { return x !== q && x.s < q.s && q.s < x.e; })) return false;
    if (!opener.test(cmd.slice(cmd.lastIndexOf('\n', q.s) + 1, q.b)) || launch.test(cmd.slice(q.b, q.e))) return false;
    var rest = cmd;
    spans.forEach(function (x) { if (x.kind === 'h') rest = rest.slice(0, x.b) + rest.slice(x.b, x.e).replace(/[^\n]/g, ' ') + rest.slice(x.e); });
    return !blocker.test(rest);
  },
  // The words of an engine call's argument text the way the shell splits them (#844 item 9): a quoted run is one word with its
  // quotes removed (so `--text "a rule"` gives the word `a rule`, never a bare `rule`), a backslash escapes the next character, and
  // the call ends at the first unquoted ; & | newline ) or backtick.
  argWords: function (rest) {
    var words = [], cur = [], has = false, i = 0, n = rest.length;
    while (i < n) {
      var c = rest.charAt(i);
      if (c === '\\' && i + 1 < n) { cur.push(rest.charAt(i + 1)); has = true; i += 2; continue; }
      if (c === "'" || c === '"') {
        var j = i + 1;
        while (j < n && rest.charAt(j) !== c) { if (c === '"' && rest.charAt(j) === '\\' && j + 1 < n) j++; j++; }
        var body = rest.slice(i + 1, j);
        cur.push(c === '"' ? body.replace(/\\([$`"\\])/g, '$1') : body); has = true; i = j + 1; continue;
      }
      if (/[;&|\n)`]/.test(c)) break;
      // a redirection is the shell's, not an argument: `2>&1`, `>/dev/null`, `< in` (a bare fd number before it goes with it)
      if (c === '>' || c === '<') {
        var w = cur.join('');
        if (has && !/^[0-9]+$/.test(w)) words.push(w);
        cur = []; has = false; i++;
        while (i < n && /[<>]/.test(rest.charAt(i))) i++;
        if (i < n && rest.charAt(i) === '&') { i++; while (i < n && /[0-9-]/.test(rest.charAt(i))) i++; continue; }
        while (i < n && /[ \t]/.test(rest.charAt(i))) i++;
        while (i < n && !/[\s;&|)`]/.test(rest.charAt(i))) i++;
        continue;
      }
      if (/\s/.test(c)) { if (has) words.push(cur.join('')); cur = []; has = false; i++; continue; }
      cur.push(c); has = true; i++;
    }
    if (has) words.push(cur.join(''));
    return words.filter(function (w) { return w !== ''; });
  },
  // The first guarded variable (`mesh_write.roles_guarded_env`: a name, or a prefix ending in `*`) a Bash command assigns or unsets, else null:
  // `NAME=value`, `export NAME=value`, `env NAME=value`, `unset NAME`, `env -u NAME`. These change what the role and harness lookups see.
  guardedEnvUse: function (cmd) {
    var guarded = ah.cfg('mesh_write.roles_guarded_env');
    var hit = function (name) {
      return guarded.some(function (g) { return g.charAt(g.length - 1) === '*' ? name.indexOf(g.slice(0, -1)) === 0 : name === g; });
    };
    var sets = /(?:^|[\s;&|(`'"])([A-Za-z_][A-Za-z0-9_]*)=/g, unsets = /(?:^|[\s;&|(`'"])(?:unset|-u)\s+([A-Za-z_][A-Za-z0-9_]*)/g, m;
    while ((m = sets.exec(cmd)) !== null) if (hit(m[1])) return m[1];
    while ((m = unsets.exec(cmd)) !== null) if (hit(m[1])) return m[1];
    return null;
  },
  // The first guarded engine flag (`mesh_write.roles_guarded_flags`, e.g. --plugin-root) a Bash command carries as a word of its own or
  // as `--flag=value`, else null. Read on the whole command (a leading flag is set aside before the verb is picked). A text check only,
  // defence in depth: a quote-split or variable spelling passes it; the role gate reading the installed plugin (#1282) is the fix.
  guardedFlagUse: function (cmd) {
    var flags = ah.cfg('mesh_write.roles_guarded_flags');
    for (var i = 0; i < flags.length; i++) {
      var esc = flags[i].replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      if (new RegExp('(?:^|[\\s;&|(`\'"])' + esc + '(?=$|[\\s=;&|)`\'"])').test(cmd)) return flags[i];
    }
    return null;
  },
  // Every engine invocation in a Bash command as { verb, args }, leading flags such as --json skipped. An engine name inside
  // quoted text counts unless it is a known program's text argument (quotedText).
  // Owner force (owner_force.toml owner_force.*): the flag, a call's arguments without it, the refusal hint with the flag and window filled in,
  // and the one-shot grants the daemon mints for one command's exact forced calls of the payload's session (never the environment's).
  forceFlag: function () { return ah.cfg('owner_force.flag'); },
  forceStrip: function (args) { var f = roles.forceFlag(); return args.filter(function (a) { return a !== f; }); },
  forceText: function (key) {
    var minutes = Math.floor(ah.cfgNum('owner_force.prompt_window_ms') / Math.max(1, ah.cfgNum('owner_force.ms_per_minute')));
    return text.render(ah.cfg(key), { flag: roles.forceFlag(), minutes: String(minutes) });
  },
  // One agent command's forced calls ({ verb, args } each, the flag removed) minted together: a grant for each, all or none, spending
  // ONE consent (one prompt, one owner command). An engine binary without the batch host function mints nothing (fail closed).
  forceMintBatch: function (p, calls) {
    if (!ah.settings.bool('owner_force.sw_main') || typeof ahHost === 'undefined' || typeof ahHost.ownerForceMintBatch !== 'function') return false;
    var session = p && typeof p.session_id === 'string' ? p.session_id : '', cwd = p && typeof p.cwd === 'string' ? p.cwd : '';
    if (session === '' || cwd === '' || calls.length === 0) return false;
    var list = calls.map(function (c) { return [c.verb, c.args]; });
    try { return ahHost.ownerForceMintBatch(session, JSON.stringify(list), cwd) === true; } catch (e) { return false; }
  },
  // Whether an engine flag in front of the verb takes the next word as its value (owner_force.value_flags; `--flag=value` is one word).
  takesValue: function (word) { return ah.cfg('owner_force.value_flags').indexOf(word) >= 0; },
  // The union of calls over every reading of the command (shellScan.readings); a call a later reading adds is judged like any other.
  invocations: function (cmd) {
    return roles.unionCalls(shellScan.readings(cmd).map(function (r) { return roles.invocationsOf(r); }));
  },
  // The lists joined: the first in full (duplicates kept: the caller counts them), each later one adding only calls not yet seen.
  unionCalls: function (lists) {
    var out = lists[0].slice(), seen = {};
    out.forEach(function (c) { seen[JSON.stringify([c.verb, c.args, c.program, c.hook, c.dynamic])] = true; });
    for (var l = 1; l < lists.length; l++) {
      lists[l].forEach(function (c) { var k = JSON.stringify([c.verb, c.args, c.program, c.hook, c.dynamic]); if (!seen[k]) { seen[k] = true; out.push(c); } });
    }
    return out;
  },
  invocationsOf: function (cmd) {
    var out = [], hits = ah.re.findAll(ah.cfg('roles.bash_re'), 'r', cmd), spans = null, progs = ah.cfg('owner_force.engine_programs');
    for (var i = 0; i < hits.length; i++) {
      // where the program name of this match starts (`ah-engine`, or `ah-hook` which runs it)
      var at = -1;
      for (var pi = 0; pi < progs.length; pi++) { var a = cmd.lastIndexOf(progs[pi], hits[i][1]); if (a >= hits[i][0] && a > at) at = a; }
      if (spans === null) spans = roles.quotedSpans(cmd);
      var q = null;
      for (var si = 0; si < spans.length; si++) { var x = spans[si], xs = x.kind === 'h' ? x.b : x.s; if (at > xs && at < x.e && (q === null || xs >= (q.kind === 'h' ? q.b : q.s))) q = x; }
      if (q && (roles.quotedText(cmd, q) || roles.proseMention(cmd, q, spans, hits[i][0]))) continue;
      // an engine call inside the quote it ran in (`sh -c "ah-engine stop"`) ends at that quote's closing mark
      var end = cmd.length;
      if (q && q.kind !== 'h') end = cmd.charAt(q.e - 1) === q.kind && q.e - 1 >= hits[i][1] ? q.e - 1 : q.e;
      var toks = roles.argWords(cmd.slice(hits[i][1], end));
      // flags in front of the verb, and the value of one that takes a value (`--plugin-root <dir> install`: the verb is `install`)
      while (toks.length > 0 && toks[0].charAt(0) === '-') if (roles.takesValue(toks.shift())) toks.shift();
      if (toks.length > 0) out.push({ verb: toks[0], args: toks.slice(1) });
    }
    return out;
  },
  // ---- Owner force, review P0-1: engine calls after shell normalisation, never on literal text. `invocations` above keys the grant
  // (its words match the command line's argv for the plain spellings); `engineCalls` reads what the shell will run: quotes and
  // backslashes removed (laneWaste.split), wrappers, keywords and assignments in front skipped, `sh -c`, `eval` and `$(...)` bodies
  // read as commands, a heredoc fed to a shell read as its script (any other heredoc is text), and variables the command assigns
  // (`x=engine; ah-$x`, `export ev=...`) resolved. Lists: owner_force.engine_programs, owner_force.assign_words, lane_waste.*.
  isEngineProgram: function (word) { return ah.cfg('owner_force.engine_programs').indexOf(shellScan.basename(word)) >= 0; },
  // A word the shell still builds at run time: an unresolved variable or a substitution.
  dynamicWord: function (w) { return /[$`]/.test(w); },
  // `w` with every `$NAME` / `${NAME}` of `vars` replaced by its value; any other expansion is kept (the word stays dynamic).
  expandVars: function (w, vars) {
    return String(w).replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)/g, function (m, a, b) {
      var k = a || b;
      return Object.prototype.hasOwnProperty.call(vars, k) ? vars[k] : m;
    });
  },
  // The variables `cmd` assigns as plain NAME=value words (a list element of assignments, the assignments in front of a command, or the
  // arguments of an owner_force.assign_words builtin), each value resolved with what was assigned before it. More than the shell keeps
  // (a prefix assignment is the command's environment only): reading more variables can only find more calls.
  assignedVars: function (cmd, vars) {
    var segs = laneWaste.split(cmd), aw = ah.cfg('owner_force.assign_words');
    for (var s = 0; s < segs.length; s++) {
      var w = segs[s].words, i = w.length > 0 && aw.indexOf(w[0]) >= 0 ? 1 : 0;
      for (; i < w.length; i++) {
        if (i > 0 && aw.indexOf(w[0]) >= 0 && w[i].charAt(0) === '-') continue;
        var m = /^([A-Za-z_][A-Za-z0-9_]*)=([\s\S]*)$/.exec(w[i]);
        if (!m) break;
        vars[m[1]] = roles.expandVars(m[2], vars);
      }
    }
    return vars;
  },
  // `cmd` with every heredoc span blanked (its body is text for `cat`, `tee`, a commit message), and the bodies that run: those fed to a
  // shell or script word (roles.heredocRuns), and the `$(...)` substitutions of an unquoted one.
  heredocSplit: function (cmd) {
    var spans = roles.quotedSpans(cmd), text = cmd, runs = [], ran = {}, idle = [], seen = cmd, memo = {};
    // last group first, so each is judged against what follows with the later text bodies blanked
    roles.heredocGroups(cmd).forEach(function (g) {
      var tail = seen.slice(g.end), any = false;
      g.spans.forEach(function (x) { ran[x.s] = roles.heredocRuns(cmd, x, g.end, tail, memo); any = any || ran[x.s]; });
      if (!any) { idle.push(g); seen = roles.blankBodies(cmd, idle); }
    });
    for (var i = 0; i < spans.length; i++) {
      var q = spans[i];
      if (q.kind !== 'h') continue;
      var nl = q.b, body = cmd.charAt(nl) === '\n' && nl < q.e ? cmd.slice(nl + 1, q.e) : '';
      if (ran[q.s]) runs.push(body);
      else if (!q.quoted) { var subs = ahHost.shellSubstitutions(body); for (var j = 0; j < subs.length; j++) runs.push(subs[j]); }
      var blank = function (t, a, z) { return t.slice(0, a) + t.slice(a, z).replace(/[^\n]/g, ' ') + t.slice(z); };
      text = blank(blank(text, q.s, q.o), q.b, q.e); // the `<<WORD` operator and the body are not commands; the rest of the opener line is
    }
    return { text: text, runs: runs };
  },
  // `words` (the command's words with variables read, `raw` as written) with every word up to the engine's verb cut at its blanks when
  // a variable filled it, the way a shell reads it unquoted: `P="ah-engine agents"; $P stop`, `C="agents stop x"; ah-engine $C`. A
  // word that names the engine as it stands (a path with a blank) stays, and so do the words after the verb.
  cutLead: function (raw, words) {
    var out = [], at = 0, program = false;
    var cut = function (j) { return words[j] !== raw[j] && /\s/.test(words[j]) && !roles.dynamicWord(words[j]) && !roles.isEngineProgram(words[j]) ? words[j].trim().split(/\s+/) : [words[j]]; };
    var queue = [];
    for (; at < words.length; at++) {
      queue = cut(at);
      while (queue.length > 0) {
        var w = queue.shift();
        out.push(w);
        if (!program) { program = true; continue; }
        if (w.charAt(0) === '-') {
          if (roles.takesValue(w)) { if (queue.length > 0) out.push(queue.shift()); else if (at + 1 < words.length) out.push(words[++at]); }
          continue;
        }
        return out.concat(queue, words.slice(at + 1));
      }
    }
    return out;
  },
  // Every engine call `cmd` runs as { program, verb, args, hook, dynamic }, and every command whose program the shell builds at run time
  // (dynamic, verb null). `hook`: the call feeds a hook event (`ah-engine hook ...`, or the launcher with a first word that is no verb).
  // `dynamic` on an engine call: its verb is built at run time. A program path whose last component names the engine counts as the engine.
  engineCalls: function (cmd) {
    var out = [], maxDepth = ah.cfgNum('lane_waste.max_depth');
    var launcher = ah.cfg('owner_force.launcher_program'), verbRe = ah.cfg('owner_force.launcher_verb_re'), hookVerb = ah.cfg('owner_force.hook_verb');
    var shells = ah.cfg('lane_waste.shells'), evals = ah.cfg('lane_waste.eval_words'), flagRe = ah.cfg('lane_waste.script_flag_re');
    var visit = function (raw, depth, vars) {
      if (depth > maxDepth || typeof raw !== 'string' || raw.trim() === '') return;
      // every reading of this text (a nested body too) is followed; calls any reading finds count
      shellScan.readings(raw).forEach(function (r) { visitOne(r, depth, vars); });
    };
    var visitOne = function (raw, depth, vars) {
      var hd = roles.heredocSplit(raw), text = hd.text;
      vars = roles.assignedVars(text, vars);
      var cmds = laneWaste.commands(text, 0);
      for (var i = 0; i < cmds.length; i++) {
        // a script a shell or eval runs (laneWaste.commands lists its commands right after) assigns variables its commands read
        var w0 = shellScan.basename(cmds[i].words[0] || '');
        if (evals.indexOf(w0) >= 0) roles.assignedVars(cmds[i].words.slice(1).join(' '), vars);
        if (shells.indexOf(w0) >= 0) {
          for (var a = 1; a + 1 < cmds[i].words.length; a++) if (ah.re.test(flagRe, 'r', cmds[i].words[a])) roles.assignedVars(cmds[i].words[a + 1], vars);
        }
        var words = cmds[i].words.map(function (w) { return roles.expandVars(w, vars); });
        if (words.length === 0) continue;
        // a word a variable fills with blanks is one word here, and several to a shell that reads it unquoted
        var split = cmds[i].words.some(function (w, at) { return words[at] !== w && /\s/.test(words[at]); });
        if (split) words = roles.cutLead(cmds[i].words, words);
        var prog = words[0], base = shellScan.basename(prog);
        var engine = roles.isEngineProgram(prog) && !roles.dynamicWord(base);
        // a repository script that wraps one engine verb (roles.engine_scripts) is judged as that call
        var wrapped = engine ? null : roles.scriptCall(words, shells, flagRe);
        if (wrapped !== null) { out.push(wrapped); continue; }
        if (!engine) {
          if (roles.dynamicWord(prog)) out.push({ program: prog, verb: null, args: words.slice(1), hook: false, dynamic: true, split: split });
          continue;
        }
        var rest = laneWaste.stripRedirects(words.slice(1));
        var k = 0;
        while (k < rest.length && rest[k].charAt(0) === '-') k += roles.takesValue(rest[k]) ? 2 : 1;
        var verb = k < rest.length ? rest[k] : '';
        var launcherEvent = base === launcher && (k >= rest.length || !ah.re.test(verbRe, 'r', verb)) && !(depth === 0 && roles.flagsOnly(cmd, cmds[i].words));
        out.push({ program: prog, verb: verb, args: rest.slice(k + 1), hook: launcherEvent || verb === hookVerb, dynamic: roles.dynamicWord(verb), split: split });
      }
      var subs = ahHost.shellSubstitutions(text).concat(hd.runs);
      for (var j = 0; j < subs.length; j++) visit(subs[j], depth + 1, vars);
    };
    visit(cmd, 0, {});
    return out;
  },
  // A launcher call that carries only the flags of owner_force.launcher_info_flags (a version or help request) and reads nothing: no hook
  // event. `words` are the call's words; `cmd` the whole command. Proven only for a call written out as its own simple command: no
  // input redirection or heredoc anywhere in `cmd`, and no pipe into it (a wrapper, a group, `sh -c` or a variable stays refused).
  flagsOnly: function (cmd, words) {
    var flags = ah.cfg('owner_force.launcher_info_flags'), args = laneWaste.stripRedirects(words.slice(1));
    if (args.length === 0 || !args.every(function (a) { return flags.indexOf(a) >= 0; }) || cmd.indexOf('<') >= 0) return false;
    var segs = laneWaste.split(cmd), pipes = ah.cfg('owner_force.pipe_operators'), key = JSON.stringify(words), found = false;
    for (var i = 0; i < segs.length; i++) {
      if (JSON.stringify(segs[i].words) !== key) continue;
      if (i > 0 && pipes.indexOf(segs[i - 1].next) >= 0) return false;
      found = true;
    }
    return found;
  },
  // The engine call a command's words stand for when they run a roles.engine_scripts script (as the program, or as the script of a
  // listed shell; `sh -c` bodies are read as commands elsewhere), else null. Its path may still hold a variable: the file name decides.
  scriptCall: function (words, shells, flagRe) {
    var scripts = ah.cfg('roles.engine_scripts'), at = 0;
    if (shells.indexOf(shellScan.basename(words[0])) >= 0) {
      for (at = 1; at < words.length && words[at].charAt(0) === '-'; at++) if (ah.re.test(flagRe, 'r', words[at])) return null;
    }
    if (at >= words.length) return null;
    var name = shellScan.basename(words[at]);
    if (!Object.prototype.hasOwnProperty.call(scripts, name)) return null;
    var s = scripts[name], modes = s.modes || {}, pass = s.pass || [], args = [];
    laneWaste.stripRedirects(words.slice(at + 1)).forEach(function (w) {
      if (Object.prototype.hasOwnProperty.call(modes, w)) args = args.concat(modes[w]);
      else if (pass.indexOf(w) >= 0) args.push(w);
    });
    return { program: words[at], verb: s.verb, args: args, hook: false, dynamic: false };
  },
  // Whether the words of a command built at run time make it an owner-force or hook call: the force flag, the hook verb, a hook event
  // name or one of owner_force.dynamic_markers (also as `--marker=value`).
  forceRelevant: function (words) {
    var marks = [roles.forceFlag(), ah.cfg('owner_force.hook_verb')].concat(ah.cfg('owner_force.dynamic_markers'), ah.cfg('owner_force.hook_events'));
    return words.some(function (w) { return marks.some(function (m) { return w === m || w.indexOf(m + '=') === 0; }); });
  },
};

// ==== 50-task ====
// Shared helpers of the task checks (mirror hooks/lib/handover-find.js `repoRoot`, companion/lib/identity.js `toplevel`, and the
// ledger text rules of hooks/task-lifecycle-log.js). Patterns and limits: engine/defaults/task_guards.toml (taskkit.*).
'use strict';
var task = {
  // The session id as a file-name part (`sanitizeSessionId`): unsafe characters removed, an empty result is the unknown id.
  sessionPathId: function (raw) {
    var safe = String(raw).replace(new RegExp(ah.cfg('taskkit.session_id_unsafe'), 'g'), '');
    return safe === '' ? ah.cfg('taskkit.unknown_session') : safe;
  },
  // `sanitizeText(s, max)`: a non-string is empty; control characters become spaces, white space collapses, the text is trimmed
  // and cut to `max` UTF-16 units with an ellipsis. null when the cut would split a surrogate pair (the engine cannot hold a
  // lone half, so the Node hook decides).
  sanitizeText: function (s, max) {
    if (typeof s !== 'string') return '';
    // Only a prefix long enough to hold `max` + 2 normalized characters is scanned: the cut text cannot depend on the rest.
    var ctl = new RegExp(ah.cfg('taskkit.control_chars'), 'g'), norm = function (x) { return x.replace(ctl, ' ').replace(/\s+/g, ' '); };
    for (var n = Math.max(max * 8, 4096); ; n *= 4) {
      var whole = n >= s.length, out = norm(whole ? s : s.slice(0, n));
      if (whole) {
        out = out.trim();
      } else {
        out = out.replace(/^\s+/, '');
        if (out.length < max + 2) continue;
      }
      if (out.length > max) {
        var hi = out.charCodeAt(max - 1), lo = out.charCodeAt(max);
        if (hi >= 0xD800 && hi <= 0xDBFF && lo >= 0xDC00 && lo <= 0xDFFF) return null;
        return out.slice(0, max) + ah.cfg('taskkit.ellipsis');
      }
      return out;
    }
  },
  under: function (child, parent) { return child === parent || (child.indexOf(parent) === 0 && child.charAt(parent.length) === '/'); },
  parent: function (d) {
    if (d === '/') return null;
    var i = d.lastIndexOf('/');
    return i <= 0 ? '/' : d.slice(0, i);
  },
  // The nearest ancestor of `dir` (inclusive) holding a `.git` entry of any kind.
  nearestDotGit: function (dir) {
    var name = ah.cfg('taskkit.git_entry');
    for (var d = dir; d !== null; d = task.parent(d)) if (ah.fs.kind((d === '/' ? '' : d) + '/' + name) !== null) return d;
    return null;
  },
  // The git directory behind `<top>/.git`: its real path, or null when the entry cannot be classified.
  gitDirOf: function (top) {
    var dot = (top === '/' ? '' : top) + '/' + ah.cfg('taskkit.git_entry'), k = ah.fs.kind(dot);
    if (k === null) return null;
    if (k === 'dir') return ah.fs.realpath(dot);
    var text = ah.fs.readText(dot);
    if (text === null) return null;
    var m = new RegExp(ah.cfg('taskkit.gitdir_line'), 'm').exec(text);
    if (!m || m[1] === undefined || m[1] === '') return null;
    var joined = ah.path.isAbsolute(m[1]) ? m[1] : top + '/' + m[1];
    var g = ah.fs.realpath(ah.path.resolveAbs(joined));
    return g !== null && ah.fs.isDir(g) ? g : null;
  },
  realHome: function (home) { var r = ah.fs.realpath(home); return r === null ? home : r; },
  // `repoRoot(cwd)`: the checkout that owns an absolute `cwd`, else `cwd` itself. null: the answer would depend on the Node
  // process's own directory (a relative cwd) or on an unknown home; the caller defers.
  repoRoot: function (cwd, home) {
    if (cwd === '' || !ah.path.isAbsolute(cwd) || home === '') return null;
    var real = ah.fs.realpath(ah.path.resolveAbs(cwd));
    if (real === null) return cwd;
    var top = task.nearestDotGit(real);
    if (top === null) return cwd;
    var g = task.gitDirOf(top);
    if (g === null) return cwd;
    if (task.under(real, g)) return cwd;
    return top === task.realHome(home) ? cwd : top;
  },
  // True when the first `[core]` section of a git config holds a `worktree = <value>` line.
  coreNamesWorktree: function (cfg) {
    var lines = cfg.split('\n').map(function (l) { return l.replace(/\r+$/, ''); }), i = 0;
    for (; i < lines.length; i++) if (lines[i].trim() === '[core]') break;
    if (i >= lines.length) return false;
    for (i++; i < lines.length; i++) {
      var t = lines[i].trim();
      if (t.charAt(0) === '[') break;
      if (t.indexOf('worktree') === 0) {
        var rest = t.slice('worktree'.length).trim();
        if (rest.charAt(0) === '=' && rest.slice(1).trim() !== '') return true;
      }
    }
    return false;
  },
  commonDirNamesWorktree: function (g) {
    var c = ah.fs.readText(g + '/commondir');
    c = c === null ? '' : c.trim();
    if (c === '') return false;
    var common = ah.fs.realpath(ah.path.resolveAbs(g + '/' + c));
    if (common === null) common = g;
    var cfg = ah.fs.readText(common + '/config');
    return cfg !== null && task.coreNamesWorktree(cfg);
  },
  // `sessionProjectRoot(cwd)`: the outermost superproject's work tree. null where the checkout sits inside another one (a
  // submodule or nested repository) or names a work tree: only git can classify those, so the caller defers.
  sessionProjectRoot: function (cwd, home) {
    if (cwd === '' || !ah.path.isAbsolute(cwd) || home === '') return null;
    var real = ah.fs.realpath(ah.path.resolveAbs(cwd));
    if (real === null) return cwd;
    var top = task.nearestDotGit(real);
    if (top === null) return cwd;
    var g = task.gitDirOf(top);
    if (g === null) return cwd;
    if (task.under(real, g)) return cwd;
    var dotKind = ah.fs.kind((top === '/' ? '' : top) + '/' + ah.cfg('taskkit.git_entry'));
    var up = task.parent(top);
    if ((up !== null && task.nearestDotGit(up) !== null) || (dotKind !== 'dir' && task.commonDirNamesWorktree(g))) return null;
    return top === task.realHome(home) ? cwd : top;
  },
};

// ==== 51-shell-scan ====
// Shared shell-text primitives (mirror hooks/lib/shell-scan.js): the heredoc opener parser and the arithmetic-context scan,
// the cross-platform basename and the shell-interpreter verb set. Pure: no file system or process access.
'use strict';
var shellScan = (function () {
  // <<[-]WORD, <<'WORD', <<"WORD", <<WORD: the dash (tab-stripping mode) and the terminator word (quoted or bare).
  var HEREDOC_RE = /^<<(-)?\s*("([^"]*)"|'([^']*)'|([A-Za-z_][A-Za-z0-9_]*))/;
  var verbs = null, verbsGen = -1;
  function shellVerbs() {
    var g = ah.cfgGen();
    if (verbs === null || g !== verbsGen) { verbs = new Set(ah.cfg('git.shell_verbs')); verbsGen = g; }
    return verbs;
  }
  function basename(p) {
    if (!p) return p;
    var parts = p.split(/[\\/]/);
    return parts[parts.length - 1];
  }

  // The scan state resumes from where the last call for this exact `cmd` left off (calls come at non-decreasing positions).
  var scanState = null;

  // true when text[from, to) (the rest of a heredoc opener line) ends inside a quote, `$(` or backtick, or with a backslash that continues the line.
  function openerLineOpen(cmd, from, to) {
    var stack = [], j = from;
    while (j < to) {
      var c = cmd[j], top = stack[stack.length - 1];
      if (top === 'S') { if (c === "'") stack.pop(); j++; continue; }
      if (c === '\\') { if (j + 1 >= to) return true; j += 2; continue; }
      if (top === 'D') {
        if (c === '"') stack.pop();
        else if (c === '$' && cmd[j + 1] === '(') { stack.push('C'); j += 2; continue; }
        else if (c === '`') stack.push('B');
        j++; continue;
      }
      if (c === '#' && commentAt(cmd, j)) { j = to; break; }
      if (c === "'") stack.push('S');
      else if (c === '"') stack.push('D');
      else if (c === '$' && cmd[j + 1] === '(') { stack.push('C'); j += 2; continue; }
      else if (c === '$' && cmd[j + 1] === "'") { var k = j + 2; while (k < to && cmd[k] !== "'") k += cmd[k] === '\\' ? 2 : 1; if (k >= to) return true; j = k + 1; continue; }
      else if (c === '`') { if (top === 'B') stack.pop(); else stack.push('B'); }
      else if (c === ')' && top === 'C') stack.pop();
      j++;
    }
    return stack.length > 0;
  }

  function parseHeredocRaw(cmd, i) {
    var n = cmd.length;
    if (cmd[i] !== '<' || cmd[i + 1] !== '<') return null;
    // `<<<` is a here-STRING (no body): neither of its `<` opens a heredoc.
    if (cmd[i + 2] === '<' || (i > 0 && cmd[i - 1] === '<')) return null;
    var m = HEREDOC_RE.exec(cmd.slice(i));
    if (!m) return null;
    var dashStrip = !!m[1];
    // The delimiter is the FULL shell word with quote removal, as bash reads it; a word that cannot be modelled exactly
    // (unquoted `$` or backtick, unterminated quote, backslash-newline) returns null: no body is skipped, the strict fallback.
    var j = i + m[0].length - m[2].length, word = [], quoted = false;
    while (j < n && !/[ \t\r\n;&|<>()]/.test(cmd[j])) {
      var ch = cmd[j];
      if (ch === '$' || ch === '`') return null;
      if (ch === "'") {
        var close = cmd.indexOf("'", j + 1);
        if (close === -1) return null;
        word.push(cmd.slice(j + 1, close)); quoted = true; j = close + 1; continue;
      }
      if (ch === '"') {
        var k = j + 1;
        while (k < n && cmd[k] !== '"') {
          if (cmd[k] === '$' || cmd[k] === '`') return null;
          if (cmd[k] === '\\' && k + 1 < n && '\\"'.indexOf(cmd[k + 1]) >= 0) { word.push(cmd[k + 1]); k += 2; continue; }
          word.push(cmd[k]); k++;
        }
        if (k >= n) return null;
        quoted = true; j = k + 1; continue;
      }
      if (ch === '\\') {
        if (j + 1 >= n || cmd[j + 1] === '\n' || cmd[j + 1] === '\r') return null;
        word.push(cmd[j + 1]); quoted = true; j += 2; continue;
      }
      word.push(ch); j++;
    }
    if (!word.join('')) return null;
    var openerEnd = j, lineEnd = cmd.indexOf('\n', openerEnd);
    // the shell deletes a backslash-newline before it reads the line, so a continued opener line (`cat <<'EOF' \<NL>> notes.md`) is one
    // line and the body starts after the LAST of its physical lines (bash: the next line is the redirect, the body follows it)
    while (lineEnd > 0) {
      var bs = 0;
      while (lineEnd - 1 - bs >= openerEnd && cmd[lineEnd - 1 - bs] === '\\') bs++;
      if (bs % 2 === 0) break;
      lineEnd = cmd.indexOf('\n', lineEnd + 1);
    }
    // a quote, `$(` or backtick the rest of the opener line leaves open runs the command on into the next line: where the body starts
    // cannot be told, so no body is skipped (fail closed)
    if (lineEnd !== -1 && openerLineOpen(cmd, openerEnd, lineEnd)) return null;
    if (lineEnd === -1) return { end: n, openerText: cmd.slice(i, n), openerEnd: openerEnd, word: word.join(''), quoted: quoted, dashStrip: dashStrip, body: '', terminated: false };
    var openerText = cmd.slice(i, lineEnd), idx = lineEnd + 1, bodyLines = [], terminated = false;
    while (idx <= n) {
      var nextNl = cmd.indexOf('\n', idx);
      var lineRaw = nextNl === -1 ? cmd.slice(idx) : cmd.slice(idx, nextNl);
      var line = dashStrip ? lineRaw.replace(/^\t+/, '') : lineRaw;
      if (line === word.join('')) { terminated = true; idx = nextNl === -1 ? n : nextNl + 1; break; }
      bodyLines.push(line);
      if (nextNl === -1) { idx = n; break; }
      idx = nextNl + 1;
    }
    return { end: idx, openerText: openerText, openerEnd: openerEnd, lineEnd: lineEnd, word: word.join(''), quoted: quoted, dashStrip: dashStrip, body: bodyLines.join('\n'), terminated: terminated };
  }

  // true when the `#` at `at` starts a shell comment: it begins a word (start of text, or a character of command.comment_prev_re before it) and
  // that previous character is not itself escaped (`a\ #b` is one word). The one reading of a comment start; push-cadence reads it too.
  function commentAt(cmd, at) {
    if (cmd.charAt(at) !== '#') return false;
    // the shell deletes every unescaped backslash-newline before parsing, so step back over those pairs first (`a \<NL># x` is `a # x`);
    // several callers still pass raw text
    function escapedAt(p) { var k = 0; while (p - 1 - k >= 0 && cmd.charAt(p - 1 - k) === '\\') k++; return k % 2 === 1; }
    var p = at;
    while (p >= 2 && cmd.charAt(p - 1) === '\n' && cmd.charAt(p - 2) === '\\' && !escapedAt(p - 2)) p -= 2;
    if (p === 0) return true;
    if (escapedAt(p - 1)) return false;
    // the character before is a whole code point: half of a surrogate pair cannot cross into the host (it is not valid text there)
    var prev = cmd.charAt(p - 1), cu = prev.charCodeAt(0);
    if (cu >= 0xD800 && cu <= 0xDFFF) {
      var pair = cu >= 0xDC00 && p >= 2 ? cmd.slice(p - 2, p) : '';
      var hi = pair.length === 2 ? pair.charCodeAt(0) : 0;
      if (hi < 0xD800 || hi > 0xDBFF) return false;
      prev = pair;
    }
    return ah.re.test(ah.cfg('command.comment_prev_re'), '', prev);
  }

  // true when `pos` lies inside an open `$((`, `((` or `$[` whose innermost enclosing context is arithmetic.
  function inArithmeticAt(cmd, pos) {
    var n = cmd.length, st = scanState;
    if (!st || st.cmd !== cmd || st.j > pos) st = scanState = { cmd: cmd, j: 0, stack: [], inSingle: false, inDouble: false, quoteDepth: 0, skipFrom: -1, skipTo: -1 };
    while (st.j < pos) {
      if (st.skipFrom !== -1 && st.j >= st.skipFrom) {
        if (st.skipTo > pos) return false;
        st.j = st.skipTo; st.skipFrom = -1; continue;
      }
      var j = st.j, c = cmd[j], c2 = cmd[j + 1], stack = st.stack, top = stack[stack.length - 1];
      if (st.inSingle) { if (c === "'") st.inSingle = false; st.j = j + 1; continue; }
      if (c === '\\') { st.j = j + 2; continue; }
      if (!st.inDouble && c === '$' && c2 === "'") {
        var k = j + 2;
        while (k < n && cmd[k] !== "'") k += cmd[k] === '\\' ? 2 : 1;
        st.j = k + 1; continue;
      }
      if (!st.inDouble && c === "'") { st.inSingle = true; st.j = j + 1; continue; }
      // a comment is text to its line end: a `((` in it opens nothing (arithmetic has no comments)
      if (!st.inDouble && top !== 'A' && top !== 'B' && commentAt(cmd, j)) { var eol = cmd.indexOf('\n', j); st.j = eol < 0 ? n : eol; continue; }
      if (c === '"') { if (!st.inDouble) st.quoteDepth = stack.length; st.inDouble = !st.inDouble; st.j = j + 1; continue; }
      if (c === '$' && c2 === '(' && cmd[j + 2] === '(') { stack.push('A'); st.j = j + 3; continue; }
      if (c === '$' && c2 === '[') { stack.push('B'); st.j = j + 2; continue; }
      if (c === '$' && c2 === '(') { stack.push('C'); st.j = j + 2; continue; }
      // parentheses in the text of a double-quoted string (no substitution opened since its quote) are text: `"a(b((c"` opens nothing
      if (st.inDouble && (c === '(' || c === ')') && stack.length <= st.quoteDepth) { st.j = j + 1; continue; }
      if (c === '(' && c2 === '(' && top !== 'A' && top !== 'B') { stack.push('A'); st.j = j + 2; continue; }
      if (c === '(') { stack.push('P'); st.j = j + 1; continue; }
      if (c === ')') {
        if (top === 'A' && c2 === ')') { stack.pop(); st.j = j + 2; continue; }
        if (top === 'C' || top === 'P') stack.pop();
        st.j = j + 1; continue;
      }
      if (c === '[' && (top === 'B' || top === 'Q')) { stack.push('Q'); st.j = j + 1; continue; }
      if (c === ']') { if (top === 'B' || top === 'Q') stack.pop(); st.j = j + 1; continue; }
      if (!st.inDouble && c === '<' && c2 === '<' && top !== 'A' && top !== 'B') {
        var h = parseHeredocRaw(cmd, j);
        if (h) {
          var bodyStart = j + h.openerText.length;
          if (bodyStart < h.end && (st.skipFrom === -1 || bodyStart < st.skipFrom)) { st.skipFrom = bodyStart; st.skipTo = h.end; }
        }
        st.j = j + 2; continue;
      }
      st.j = j + 1;
    }
    var t = st.stack[st.stack.length - 1];
    return t === 'A' || t === 'B';
  }

  function parseHeredocAt(cmd, i) {
    if (inArithmeticAt(cmd, i)) return null;
    return parseHeredocRaw(cmd, i);
  }

  // The command text as the shell tokenizes it: every unescaped backslash-newline pair is deleted, except inside single quotes (and
  // `$'...'`), a comment, and a heredoc body (read verbatim; a body a shell runs is normalised again where it is read as a script).
  // One walk, so no scanner reads a line continuation itself. A heredoc whose delimiter or terminator cannot be placed exactly keeps no
  // body: its text is normalised like code (fail closed).
  function normalize(cmd) {
    if (typeof cmd !== 'string' || cmd.indexOf('\\\n') < 0) return cmd;
    var n = cmd.length, acc = '', parts = [], i = 0, stack = [], pend = [];
    // the text so far, built from pieces (QuickJS copies a whole string on every `+=`); read only where the scanner needs it as one string
    function cur() { if (parts.length) { acc += parts.join(''); parts = []; } return acc; }
    while (i < n) {
      var c = cmd[i], c2 = cmd[i + 1], top = stack[stack.length - 1], e;
      if (c === '\\') {
        if (c2 === '\n') { i += 2; continue; }
        parts.push(c2 === undefined ? c : c + c2); i += 2; continue;
      }
      if (top === 'D') {
        if (c === '"') stack.pop();
        else if (c === '$' && c2 === '(') { stack.push('C'); parts.push('$('); i += 2; continue; }
        parts.push(c); i++; continue;
      }
      if (c === "'") { e = cmd.indexOf("'", i + 1); e = e < 0 ? n : e + 1; parts.push(cmd.slice(i, e)); i = e; continue; }
      if (c === '$' && c2 === "'") {
        var k = i + 2;
        while (k < n && cmd[k] !== "'") k += cmd[k] === '\\' ? 2 : 1;
        e = Math.min(k + 1, n); parts.push(cmd.slice(i, e)); i = e; continue;
      }
      if (c === '"') { stack.push('D'); parts.push(c); i++; continue; }
      if (c === '$' && c2 === '(') { stack.push('C'); parts.push('$('); i += 2; continue; }
      if (c === '(') { stack.push('C'); parts.push(c); i++; continue; }
      if (c === ')') { if (top === 'C') stack.pop(); parts.push(c); i++; continue; }
      if (c === '#' && commentAt(cur() + '#', cur().length)) {
        e = cmd.indexOf('\n', i); e = e < 0 ? n : e; parts.push(cmd.slice(i, e)); i = e; continue;
      }
      if (c === '<' && c2 === '<' && !inArithmeticAt(cur(), cur().length)) {
        var h = parseHeredocRaw(cmd, i);
        if (h) { pend.push({ word: h.word, dash: h.dashStrip }); parts.push(cmd.slice(i, h.openerEnd)); i = h.openerEnd; continue; }
        parts.push('<<'); i += 2; continue;
      }
      if (c === '\n' && pend.length > 0) {
        parts.push(c); i++;
        for (var p = 0; p < pend.length && i < n; p++) {
          var idx = i, end = -1;
          while (idx <= n) {
            var nl = cmd.indexOf('\n', idx), raw = nl === -1 ? cmd.slice(idx) : cmd.slice(idx, nl);
            if ((pend[p].dash ? raw.replace(/^\t+/, '') : raw) === pend[p].word) { end = nl === -1 ? n : nl + 1; break; }
            if (nl === -1) break;
            idx = nl + 1;
          }
          if (end === -1) break; // no terminator: not a body we can place, so it stays code
          parts.push(cmd.slice(i, end)); i = end;
        }
        pend = []; continue;
      }
      parts.push(c); i++;
    }
    return cur();
  }

  // The texts a guard that decides a hold or deny reads: a fail-closed UNION OF READINGS, so a context the scanner misjudges in one reading
  // cannot hide a command from all of them (each reading only ADDS holds). (a) normalize(cmd). (b) every backslash-newline deleted with no
  // context tracking (over-approximates the shell). (d) see below. (c) with a heredoc AND a continuation, no delimiter quoted: the heredoc operators removed so every body is read as CODE
  // (a false hold on prose is acceptable there). A command with no backslash-newline and no heredoc has one reading.
  function readings(cmd) {
    if (typeof cmd !== 'string') return [cmd];
    var a = normalize(cmd), hasNl = cmd.indexOf('\\\n') >= 0, hasHd = /<<(?!<)/.test(cmd);
    if (!hasNl && !hasHd) return [a];
    var out = [a];
    var add = function (t) { if (out.indexOf(t) < 0) out.push(t); };
    var b = hasNl ? cmd.replace(/\\\n/g, '') : cmd;
    add(b);
    // (d) with a continuation next to a construct whose quoting the scanners model weakly (a backtick or the word `case`, outside single
    // quotes in reading (a)): every quote character removed, so a quote opened in a pattern hides nothing. `#` and `(` are not gates: a
    // conventional-commit title or a `#12` ref is ordinary text. A command with a continuation and none of those keeps its quotes
    // (`echo 'ah-eng\<NL>ine stop'` is text).
    if (hasNl && /`|\bcase\b/.test(a.replace(/'[^']*'/g, ''))) add(b.replace(/['"]/g, ''));
    // (c) only where a continuation and a heredoc meet (the scanners' models can disagree there) and no delimiter is quoted: a quoted body
    // is literal text for the shell, never code (`cat <<'EOF'` prose that names a verb stays allowed)
    if (hasHd && hasNl && !/<<-?\s*['"\\]/.test(cmd)) {
      var code = function (t) { return t.replace(/(^|[^<])<<(?!<)/g, '$1  '); };
      add(code(b)); add(code(a));
    }
    return out;
  }

  return { readings: readings, HEREDOC_RE: HEREDOC_RE, basename: basename, shellVerbs: shellVerbs, parseHeredocAt: parseHeredocAt, parseHeredocRaw: parseHeredocRaw, inArithmeticAt: inArithmeticAt, commentAt: commentAt, normalize: normalize,
    // a fresh call starts from a clean scan state
    reset: function () { scanState = null; } };
})();

// ==== 52-lane-waste ====
// Shared command reader of the token-waste guards (lane-test-guard, queued-wait-guard): splits a Bash command into its simple
// commands, removes the wrappers in front of each (nice, lockf <file>, env X=1, timeout 5) and follows `sh -c '...'` scripts.
// Quoted text stays inside one word, so a commit message that says "cargo test" is not a cargo command. Lists and limits:
// lane_waste.* in lane_waste.toml. Pure: no file system or process access.
'use strict';
// Shared by command.js and the weekly launch check. A flag consumed as a value is never an option.
function hostGuardIsFlag(t) { return t.length > 1 && t[0] === '-'; }
// The index after the flags (and the values of the value-taking ones) starting at i.
function hostGuardSkipFlags(toks, i, valueFlags) {
  while (i < toks.length && hostGuardIsFlag(toks[i]) && toks[i] !== '--') i += 1 + (toks[i].indexOf('=') < 0 && valueFlags.indexOf(toks[i]) >= 0 && toks[i + 1] !== '--' ? 1 : 0);
  return i;
}
function hostGuardPhrase(toks, pos, valueFlags) {
  let i = 0;
  for (const w of pos) {
    i = hostGuardSkipFlags(toks, i, valueFlags);
    if (i >= toks.length || toks[i].toLowerCase() !== w.toLowerCase()) return false;
    i++;
  }
  return true;
}
function hostGuardHasFlag(toks, flag, valueFlags) {
  const off = ah.cfg('command.hostcmd_false_values');
  for (let i = 0; i < toks.length; i++) {
    const t = toks[i];
    if (t === '--') return false;
    if (!hostGuardIsFlag(t)) continue;
    const eq = t.indexOf('=');
    if (eq < 0) { if (t === flag) return true; if (valueFlags.indexOf(t) >= 0 && toks[i + 1] !== '--') i++; continue; }
    if (t.slice(0, eq) === flag && off.indexOf(t.slice(eq + 1).toLowerCase()) < 0) return true;
  }
  return false;
}
function hostGuardValue(toks, flags, valueFlags) {
  for (let i = 0; i < toks.length && toks[i] !== '--'; i++) {
    const t = toks[i], eq = t.indexOf('='), name = eq < 0 ? t : t.slice(0, eq);
    if (flags.indexOf(name) >= 0) return eq < 0 ? toks[i + 1] || '' : t.slice(eq + 1);
    if (eq < 0 && valueFlags.indexOf(name) >= 0 && toks[i + 1] !== '--') i++;
  }
  return null;
}

var laneWaste = {
  // Simple commands of `cmd` as { words, inLoop, poll }: `words` start at the command that really runs (wrappers, assignments and shell
  // keywords removed); `inLoop` says a while/until/for loop encloses it; `poll` says one of the enclosing loops runs until a condition
  // holds (lane_waste.poll_openers: while, until), so its length is unknown, unlike a `for` over a list; `pre` is the wrapper words removed in front (and, for a
  // command inside `sh -c '...'`, those of the shell too); `bound` is the part of `pre` a caller may read as a `timeout N` limit.
  // `det` says a detach token sits inside the timeout-wrapped segment (see laneWaste.segDetach), so no wrapper bounds that command;
  // whether the limit really holds is the caller's call (queued-wait-guard).
  // `commands` over every reading of `cmd` (shellScan.readings), a command a later reading adds appended once: for a guard that decides a hold.
  commandsAll: function (cmd, depth, view) {
    var rs = shellScan.readings(cmd);
    if (view) rs = rs.map(function (r) { return view(r, 0); });
    var out = laneWaste.commands(rs[0], depth), seen = {};
    out.forEach(function (c) { seen[JSON.stringify(c)] = true; });
    for (var r = 1; r < rs.length; r++) {
      var more = laneWaste.commands(rs[r], depth);
      out.overflow = out.overflow || more.overflow;
      more.forEach(function (c) { var k = JSON.stringify(c); if (!seen[k]) { seen[k] = true; out.push(c); } });
    }
    return out;
  },
  // `commandsAll` over what really runs: heredoc text is not commands (roles.heredocJudged).
  commandsRun: function (cmd, depth) { return laneWaste.commandsAll(cmd, depth, roles.heredocJudged); },
  commands: function (cmd, depth) {
    var out = [];
    if (depth > ah.cfgNum('lane_waste.max_depth') || typeof cmd !== 'string' || cmd.trim() === '') return out;
    var segs = laneWaste.split(cmd);
    var shells = ah.cfg('lane_waste.shells'), flagRe = ah.cfg('lane_waste.script_flag_re');
    for (var s = 0; s < segs.length; s++) {
      var parsed = laneWaste.commandAt(segs[s].words, segs[s].raws);
      out.overflow = out.overflow || parsed.overflow;
      for (var candidate = 0; candidate < parsed.cands.length; candidate++) {
        var at = parsed.cands[candidate].idx;
        if (at >= segs[s].words.length) continue;
        var words = segs[s].words.slice(at), pre = segs[s].words.slice(0, at);
        // a wrapper inside a loop bounds one iteration only, so it does not count
        var ownOk = !segs[s].inLoop;
        var det = laneWaste.segDetach(segs[s], pre, words, depth);
        out.push({ words: words, raws: segs[s].raws.slice(at), inLoop: segs[s].inLoop, poll: segs[s].poll, pre: pre, bound: ownOk ? pre : [], det: det, next: segs[s].next });
        // `eval 'script'` runs its words as a script: read it like `sh -c`, the eval word standing for the shell
        if (ah.cfg('lane_waste.eval_words').indexOf(shellScan.basename(words[0])) >= 0 && words.length > 1) {
          var ev = laneWaste.commands(words.slice(1).join(' '), depth + 1);
          out.overflow = out.overflow || ev.overflow;
          for (var e = 0; e < ev.length; e++) {
            ev[e].bound = !ownOk ? [] : pre.concat(words.slice(0, 1), ev[e].bound);
            ev[e].inLoop = ev[e].inLoop || segs[s].inLoop;
            ev[e].poll = ev[e].poll || segs[s].poll;
            ev[e].det = ev[e].det || det;
            ev[e].pre = pre.concat(words.slice(0, 1), ev[e].pre);
            out.push(ev[e]);
          }
        }
        if (shells.indexOf(shellScan.basename(words[0])) >= 0) {
          for (var a = 1; a + 1 < words.length; a++) {
            if (ah.re.test(flagRe, 'r', words[a])) {
              var inner = laneWaste.commands(words[a + 1], depth + 1);
              out.overflow = out.overflow || inner.overflow;
              for (var k = 0; k < inner.length; k++) {
                inner[k].bound = !ownOk ? [] : pre.concat(words.slice(0, a + 1), inner[k].bound);
                inner[k].inLoop = inner[k].inLoop || segs[s].inLoop;
                inner[k].poll = inner[k].poll || segs[s].poll;
                inner[k].det = inner[k].det || det;
                inner[k].pre = pre.concat(words.slice(0, a + 1), inner[k].pre);
                out.push(inner[k]);
              }
            }
          }
        }
      }
    }
    // inside a script a timeout wraps (depth > 0) the whole script is the wrapped segment: one detach anywhere in it taints all of it
    if (depth > 0) {
      var any = false;
      for (var t = 0; t < out.length; t++) any = any || out[t].det;
      if (any) for (var u = 0; u < out.length; u++) out[u].det = true;
    }
    return out;
  },
  // True when one simple command detaches work that can outlive a `timeout` around it (lane_waste.detach_words): its list element ends
  // in a lone `&` (seg.amp), it holds a process substitution `<(` `>(` (seg.proc), a detach word is its command word or a wrapper word
  // in front of it (nohup, setsid, coproc, disown; never a substring of a path or an argument), or a `$( ... )` in it detaches.
  // Quoted text is inert here: only a shell interpreter's or eval's script is read (laneWaste.commands recurses into it).
  segDetach: function (seg, pre, words, depth) {
    if (seg.amp || seg.proc) return true;
    var dw = ah.cfg('lane_waste.detach_words'), all = pre.concat(words.slice(0, 1));
    for (var i = 0; i < all.length; i++) if (dw.indexOf(shellScan.basename(all[i])) >= 0) return true;
    for (var j = 0; j < seg.words.length; j++) {
      var w = seg.words[j], at = w.indexOf('$(');
      if (at < 0) continue;
      var inner = laneWaste.commands(w.slice(at + 2, w.lastIndexOf(')') > at ? w.lastIndexOf(')') : w.length), depth + 1);
      for (var k = 0; k < inner.length; k++) if (inner[k].det) return true;
    }
    return false;
  },
  // `cmd` cut at ; & | newline into { words, inLoop, poll }. A word keeps its quotes removed; a $( ... ) stays in its word.
  split: function (cmd) {
    cmd = shellScan.normalize(cmd);
    var segs = [], words = [], raws = [], cur = [], has = false, rawStart = 0, i = 0, n = cmd.length, loops = [], listStart = 0, procNext = false;
    var openers = ah.cfg('lane_waste.loop_openers'), closer = ah.cfg('lane_waste.loop_closer'), polls = ah.cfg('lane_waste.poll_openers');
    function polling() { for (var p = 0; p < loops.length; p++) if (polls.indexOf(loops[p]) >= 0) return true; return false; }
    function beginWord() { if (!has) rawStart = i; has = true; }
    function endWord() { if (has) { words.push(cur.join('')); raws.push(cmd.slice(rawStart, i)); } cur = []; has = false; }
    function endSeg(op) {
      endWord();
      if (words.length > 0) {
        var first = words[0];
        if (first === closer && loops.length > 0) loops.pop();
        if (openers.indexOf(first) >= 0) loops.push(first);
        segs.push({ words: words, raws: raws, inLoop: loops.length > 0, poll: polling(), amp: false, proc: procNext, next: typeof op === 'string' ? op : '' });
      }
      words = []; raws = []; procNext = false;
    }
    function skipQuote(from, q) {
      var k = from + 1;
      while (k < n && cmd[k] !== q) k += q === '"' && cmd[k] === '\\' ? 2 : 1;
      return k;
    }
    while (i < n) {
      var c = cmd[i];
      if (c === '\\') {
        if (i + 1 < n) { cur.push(cmd[i + 1]); beginWord(); }
        i += 2; continue;
      }
      if (c === "'") { var e1 = skipQuote(i, "'"); cur.push(cmd.slice(i + 1, e1)); beginWord(); i = e1 + 1; continue; }
      if (c === '"') { var e2 = skipQuote(i, '"'); cur.push(cmd.slice(i + 1, e2).replace(/\\([$`"\\])/g, '$1')); beginWord(); i = e2 + 1; continue; }
      if (c === '$' && cmd[i + 1] === '(') {
        var depth = 0, k2 = i + 1;
        while (k2 < n) {
          if (cmd[k2] === '(') depth++;
          else if (cmd[k2] === ')') { depth--; if (depth === 0) break; }
          k2++;
        }
        cur.push(cmd.slice(i, Math.min(k2 + 1, n))); beginWord(); i = k2 + 1; continue;
      }
      if (c === '#' && !has) { var nl = cmd.indexOf('\n', i); i = nl < 0 ? n : nl; continue; }
      if (c === '(' || c === ')' || c === ';' || c === '\n') {
        if (c === '(' && (cmd[i - 1] === '<' || cmd[i - 1] === '>')) procNext = true;
        endSeg(c); listStart = segs.length; i++; continue;
      }
      if (c === '&') {
        if (cmd[i - 1] === '>' || cmd[i - 1] === '<' || cmd[i + 1] === '>') { cur.push(c); beginWord(); i++; continue; }
        endSeg(cmd[i + 1] === '&' ? '&&' : '&');
        // a lone & sends the whole list element (and-or chain, pipeline) to the background
        if (cmd[i + 1] !== '&') {
          // `( ... ) &` and `{ ...; } &`: the group closed just before, so the last segment stands for it
          for (var m = Math.min(listStart, segs.length - 1); m >= 0 && m < segs.length; m++) segs[m].amp = true;
          listStart = segs.length;
        }
        i += cmd[i + 1] === '&' ? 2 : 1; continue;
      }
      if (c === '|') { endSeg(cmd[i + 1] === '|' ? '||' : cmd[i + 1] === '&' ? '|&' : '|'); i += cmd[i + 1] === '|' || cmd[i + 1] === '&' ? 2 : 1; continue; }
      if (c === ' ' || c === '\t' || c === '\r') { endWord(); i++; continue; }
      cur.push(c); beginWord(); i++;
    }
    endSeg();
    return segs;
  },
  // Every possible command after the lane's wrappers, assignments and keywords.
  commandAt: function (words, raws) {
    var names = ah.cfg('lane_waste.wrapper_words'), kw = ah.cfg('lane_waste.prefix_words');
    // `coproc NAME { ...; }`: preserve its shell-only name operand.
    var copy = words.slice();
    for (var i = 0; i + 2 < copy.length; i++) {
      if (ah.cfg('lane_waste.coproc_words').indexOf(shellScan.basename(copy[i])) >= 0 && copy[i + 2] === ah.cfg('lane_waste.group_opener')) copy[i + 1] = ah.cfg('lane_waste.group_opener');
    }
    var parsed = wrapperCommands(copy, 0, names, kw, raws);
    return parsed;
  },
  // ---- wait-duration readers shared by queued-wait-guard and cache-ttl-wait-guard (lists and units: queued_wait.* in lane_waste.toml) ----
  // The seconds a `sleep` argument list spells (each argument a number with an optional s/m/h/d suffix, or an infinity word), or null
  // when one is not. A caller that judges a sleep treats null as an UNBOUNDED wait (fail closed), never as "not a wait".
  sleepSeconds: function (args) {
    var units = ah.cfg('queued_wait.duration_unit_s'), inf = ah.cfg('queued_wait.duration_infinity_words'), total = 0, seen = false;
    var start = args.length > 0 && args[0] === '--' ? 1 : 0; // `--` ends the options: the operands follow
    for (var i = start; i < args.length; i++) {
      if (inf.indexOf(String(args[i]).toLowerCase()) >= 0) { total = Infinity; seen = true; continue; }
      // a decimal (5, 5., .5, 0.5), optionally with an exponent (1e1), then an optional unit suffix
      var m = /^(\d+\.?\d*(?:[eE][+-]?\d+)?|\.\d+(?:[eE][+-]?\d+)?)([a-z]?)$/.exec(args[i]);
      if (m === null) return null;
      var mult = m[2] === '' ? 1 : (Object.prototype.hasOwnProperty.call(units, m[2]) ? units[m[2]] : null);
      if (mult === null) return null;
      total += parseFloat(m[1]) * mult; seen = true;
    }
    return seen ? total : null;
  },
  // The words of `args` without shell redirections (`>/dev/null`, `2>&1`, `&>f`, a bare `>` with the file after it, and a redirection
  // attached to a word: `60>/dev/null`, `60&>x`, `60<x` keep the `60`).
  stripRedirects: function (args) {
    var out = [];
    for (var i = 0; i < args.length; i++) {
      var a = String(args[i]), at = a.search(/[<>]/);
      if (at < 0) { out.push(a); continue; }
      var head = a.slice(0, at).replace(/&$/, '');
      // a lone 0/1/2 before the operator is the shell's fd number (`2>&1`), not a duration; any other attached word is kept
      if (/^[012]$/.test(head)) head = '';
      if (head !== '') out.push(head);
      if (/^[^<>]*[<>]+&?$/.test(a)) i++;
    }
    return out;
  },
  // True when the `timeout -s` value names a signal that does not terminate (queued_wait.timeout_silent_signals; SIG prefix and case ignored).
  silentSignal: function (v) {
    var t = String(v).toUpperCase().replace(/^SIG/, ''), list = ah.cfg('queued_wait.timeout_silent_signals');
    return list.indexOf(t) >= 0;
  },
  // The seconds of the tightest `timeout [flags] N` (N above 0) among the wrapper words `pre` that bound a command, or null when none does.
  timeoutSeconds: function (pre) {
    var names = ah.cfg('queued_wait.timeout_commands'), best = null;
    for (var i = 0; i < pre.length; i++) {
      if (names.indexOf(shellScan.basename(pre[i])) < 0) continue;
      var parsed = wrapperOptionEnd(pre, i, null, []), agreed;
      if (parsed.overflow) return null;
      var sigFlags = ah.cfg('queued_wait.timeout_signal_flags'), killFlags = ah.cfg('queued_wait.timeout_kill_flags');
      for (var c = 0; c < parsed.cands.length; c++) {
        var cand = parsed.cands[c], silent = false, killSecs = 0;
        for (var o = 0; o < cand.opts.length; o++) {
          var opt = cand.opts[o], val = opt.attached !== null ? opt.attached : opt.valIdx !== null ? pre[opt.valIdx] : null;
          if (sigFlags.indexOf(opt.name) >= 0 && val !== null && laneWaste.silentSignal(val)) silent = true;
          if (killFlags.indexOf(opt.name) >= 0 && val !== null) { var ks = laneWaste.sleepSeconds([val]); killSecs = ks !== null && ks > 0 ? ks : 0; }
        }
        var secs = cand.pos.length > 0 ? laneWaste.sleepSeconds([pre[cand.pos[0]]]) : null;
        if (secs === null || secs <= 0 || (silent && killSecs <= 0)) secs = null;
        else if (silent) secs += Math.max(0, killSecs - ah.cfgNum('queued_wait.kill_after_grace_s'));
        if (c === 0) agreed = secs;
        else if (agreed !== secs) return null;
      }
      if (agreed !== undefined && agreed !== null && (best === null || agreed < best)) best = agreed;
    }
    return best;
  },
  // The command as a user would read it: the words joined by a space, cut at lane_waste.cmd_max characters.
  shown: function (words) {
    var t = text.clean(words.join(' ')), max = ah.cfgNum('lane_waste.cmd_max');
    return t.length > max ? t.slice(0, max) + '...' : t;
  },
};

// ==== 53-advisor ====
// Shared reader of the advisor rules (GH #404): is the advisor tool present in this session, where its calls and the last owner
// message sit in the transcript, the main model, and the per-agent state. Offsets are transcript byte offsets (monotonic), so
// "called since X" is an offset comparison. Phase 3: a subagent is read from its OWN transcript (never the main one), and what a
// scan saw is folded into the state (fold), so "advisor seen" and the newest offsets survive past the tail window. Every name,
// size and pattern: advisor.* in advisor.toml. Reads fail open (null).
'use strict';
// Who sent a prompt: the one test for "this is not the owner typing" (notice_turn.non_owner_prompt_res, notice_turn.orca_mail_res).
var promptFrom = {
  orcaMail: function (t) { return typeof t === 'string' && ah.cfg('notice_turn.orca_mail_res').some(function (r) { return ah.re.test(r, 'i', t); }); },
  notOwner: function (t) { return typeof t === 'string' && (promptFrom.orcaMail(t) || ah.cfg('notice_turn.non_owner_prompt_res').some(function (r) { return ah.re.test(r, 'i', t); })); },
};

var advisorKit = {
  // The tool names in `p`'s tool-list fields.
  payloadTools: function (p) {
    var out = [], keys = ah.cfg('advisor.payload_tool_keys');
    for (var i = 0; i < keys.length; i++) {
      var v = p[keys[i]];
      if (!Array.isArray(v)) continue;
      for (var j = 0; j < v.length; j++) {
        if (typeof v[j] === 'string') out.push(v[j]);
        else if (jx.isObj(v[j]) && typeof v[j].name === 'string') out.push(v[j].name);
      }
    }
    return out;
  },
  // The transcript this hook call belongs to: the main session's, or a subagent's own (payload field, else advisor.agent_transcript_tpl).
  // '' when a subagent's own transcript cannot be found: its rules then stay silent rather than read the main thread's.
  // A hook inside a subagent carries `agent_id` and the MAIN session's transcript_path (SubagentStop alone adds agent_transcript_path).
  // Claude Code keeps the subagent's own transcript at <dir>/<session>/subagents/[<subdir>/]agent-<agent_id>.jsonl (workflow agents
  // one level down, advisor.agent_subdirs) and writes `agentId` on its first line. In order: a payload field naming it, the template,
  // then the subdirectories. A missing file or a head naming another agent is silent: the main transcript is never a subagent's.
  transcript: function (p) {
    var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
    if (typeof p.agent_id !== 'string' || p.agent_id === '') return tp;
    var own = '', keys = ah.cfg('advisor.agent_transcript_keys');
    for (var i = 0; i < keys.length && own === ''; i++) if (typeof p[keys[i]] === 'string' && p[keys[i]] !== '') own = p[keys[i]];
    var ext = ah.cfg('advisor.transcript_ext'), cut = tp.lastIndexOf('/');
    if (own === '' && tp !== '' && cut >= 0 && tp.slice(-ext.length) === ext) {
      own = text.render(ah.cfg('advisor.agent_transcript_tpl'), { dir: tp.slice(0, cut), session: tp.slice(cut + 1, tp.length - ext.length), agent: p.agent_id });
      if (!ah.fs.isFile(own)) own = advisorKit.inSubdirs(own, text.render(ah.cfg('advisor.agent_file_tpl'), { agent: p.agent_id }) + ext);
    }
    if (own === '' || !ah.fs.isFile(own)) { advisorKit.silence('no_agent_transcript'); return ''; }
    var head = ah.fs.readText(own, ah.cfgNum('advisor.agent_head_bytes'));
    var m = typeof head === 'string' ? ah.re.find(ah.cfg('advisor.agent_id_re'), 'r', head) : null;
    if (Array.isArray(m) && m.length >= 2) {
      var hit = head.slice(m[0], m[1]), q = hit.lastIndexOf('"', hit.length - 2);
      if (hit.slice(q + 1, hit.length - 1) !== p.agent_id) { advisorKit.silence('agent_mismatch'); return ''; }
    }
    return own;
  },
  // The agent's file one level below the subagents directory of `own` (advisor.agent_subdirs/<any>/<file>), else ''.
  inSubdirs: function (own, file) {
    var base = own.slice(0, own.lastIndexOf('/')), subs = ah.cfg('advisor.agent_subdirs');
    for (var i = 0; i < subs.length; i++) {
      var d = base + '/' + subs[i], kids = ah.fs.readdir(d);
      if (!Array.isArray(kids)) continue;
      for (var k = 0; k < kids.length; k++) if (ah.fs.isFile(d + '/' + kids[k] + '/' + file)) return d + '/' + kids[k] + '/' + file;
    }
    return '';
  },
  // Run `fn` holding this agent's state lock (advisor.lock_*), so the rules that share the state file (advisor-guard and the review
  // rule in model-routing) never interleave a read-modify-write. `busy` is returned when the lock cannot be taken (fail open).
  locked: function (p, fn, busy) {
    var h = null;
    try { h = ah.state.lock(advisorKit.stateRel(p) + ah.cfg('advisor.lock_suffix'), 'advisor'); } catch (e) { h = null; }
    if (h === null) { advisorKit.silence('lock_busy'); return busy; }
    try { return fn(); } finally { ah.state.unlock(h); }
  },
  // A rule stayed silent for `why` (a key of advisor.silence_metrics): counted, so "the agent never asks" can be told apart from
  // "anti-hall could not tell the advisor is there".
  silence: function (why) { var n = ah.cfg('advisor.silence_metrics')[why]; if (typeof n === 'string') advisorKit.raw('advisor.kind_availability', n); },
  // Is a user entry the owner typing (not harness text, a reminder, a task notification or a peer)?
  owner: function (e) { return advisorKit.typed(e, false); },
  // Does a user entry start a turn for the advisor rules: the owner typing, or the engine's prompt that starts a cleared session
  // (advisor.turn_start_res; a new session with that prompt alone would have no turn). The owner's voice stays `owner`.
  startsTurn: function (e) { return advisorKit.typed(e, true); },
  typed: function (e, engine) {
    if (e[ah.cfg('advisor.owner_skip_meta')] === true) return false;
    if (jx.isObj(e.origin) && typeof e.origin.kind === 'string' && ah.cfg('advisor.owner_origin_kinds').indexOf(e.origin.kind) < 0) return false;
    var c = e.message.content, skip = ah.cfg('advisor.non_owner_text_re'), starts = engine ? ah.cfg('advisor.turn_start_res') : [];
    var own = function (t) { return !ah.re.test(skip, 'r', t) && (!promptFrom.notOwner(t) || starts.some(function (r) { return ah.re.test(r, 'i', t); })); };
    if (typeof c === 'string') return c !== '' && own(c);
    if (!Array.isArray(c)) return false;
    for (var k = 0; k < c.length; k++) if (jx.isObj(c[k]) && c[k].type === 'text' && typeof c[k].text === 'string' && own(c[k].text)) return true;
    return false;
  },
  ts: function (e) { var t = typeof e.timestamp === 'string' ? Date.parse(e.timestamp) : NaN; return isFinite(t) ? t : -1; },
  // Was the file at `tp` rewritten since the fold `tx` read it? Its first bytes changed, or the last line the fold read is no longer
  // at its offset with the same content (a rewrite that kept the head). One line is read (bounded by advisor.line_max_bytes).
  rewritten: function (tp, tx, keep) {
    if (typeof tx.head === 'string' && tx.head !== '' && ah.fs.readHeadHex(tp, tx.head.length / 2) !== tx.head) return true;
    if (typeof tx.lastOff !== 'number' || typeof tx.lastSig !== 'string') return false;
    var size = ah.fs.size(tp);
    if (typeof size !== 'number' || size - tx.lastOff > ah.cfgNum('advisor.window_bytes')) return false; // a jump follows: handled there
    var r = ah.transcript.rangeEntries(tp, tx.lastOff, ah.cfgNum('advisor.window_bytes'), ah.cfgNum('advisor.line_max_bytes'), keep, 1);
    if (r === null || !Array.isArray(r.lines) || r.lines.length !== 1) return true;
    return r.lines[0][0] !== tx.lastOff || ah.sha1(JSON.stringify(r.lines[0][1])) !== tx.lastSig;
  },
  // A fold of transcript `tp` that has read nothing yet.
  freshTx: function (tp) { return { path: tp, pos: -1, full: false, lastAdvisor: -1, lastUser: -1, userTs: -1, seen: false, avail: null, model: null, sayAt: -1, advisorModel: null, mainModel: null }; },
  // THE discard rule (GH #500), in one place: the main model and the advisor model of a decision come ONLY from entries positively
  // read in the current read window. Any discarded input (a gap skipped, a line over advisor.line_max_bytes, an unparsable line, a
  // truncated tail) makes both unknown (the guard stays on) until a fresh usable entry is read.
  forget: function (tx) { tx.mainModel = null; tx.advisorModel = null; },
  // The transcript read INCREMENTALLY into the per-agent state `st` (st.tx): only the bytes appended since the last call (from
  // st.tx.pos, at most advisor.window_bytes per call, a line over advisor.line_max_bytes skipped without being buffered), folded
  // into the newest owner message, advisor call, main model, advisor announcement and advisor_tool attachment. A first read of a
  // transcript longer than the window, or a gap past it, reads the last window (`full` false: the head was not read). Another path
  // or a shorter file (rewritten) starts afresh. Returns {lastAdvisor, lastUser, seen, avail, full, model, sayAt, scan: {calls (new
  // this call), size, read, peak}} or null when the transcript is unreadable.
  fold: function (p, st) {
    var tp = advisorKit.transcript(p);
    if (!tp || !ah.path.isAbsolute(tp)) return null;
    var keep = [['type'], ['uuid'], ['isMeta'], ['origin', 'kind'], ['timestamp'], ['message', 'model'], ['message', 'content'], ['message', 'content', '*', 'type'],
      ['message', 'content', '*', 'name'], ['message', 'content', '*', 'text']];
    var att = ah.cfg('advisor.attachment');
    keep.push([att.field, 'type'], [att.field, att.available_key], [att.field, att.change_key], [att.field, att.model_key], [ah.cfg('advisor.sidechain_key')]);
    var tx = jx.isObj(st.tx) && st.tx.path === tp && typeof st.tx.pos === 'number' && typeof st.tx.full === 'boolean' ? st.tx : advisorKit.freshTx(tp);
    // the same path rewritten (shorter or LONGER): its first bytes differ from the ones the fold started on, so start afresh
    if (tx.pos >= 0 && advisorKit.rewritten(tp, tx, keep)) { tx = advisorKit.freshTx(tp); advisorKit.silence('rotated'); }
    var read = function (from) { return ah.transcript.rangeEntries(tp, from, ah.cfgNum('advisor.window_bytes'), ah.cfgNum('advisor.line_max_bytes'), keep, ah.cfgNum('advisor.max_lines')); };
    var r = read(tx.pos);
    if (r !== null && r.shrunk === true) { tx = advisorKit.freshTx(tp); r = read(-1); }
    if (r === null || !Array.isArray(r.lines)) return null;
    if (tx.pos < 0) tx.full = r.start === 0;
    if (typeof tx.head !== 'string' || tx.head === '') { var hh = ah.fs.readHeadHex(tp, ah.cfgNum('advisor.fingerprint_bytes')); tx.head = typeof hh === 'string' ? hh : ''; }
    else if (r.jumped === true) { tx.full = false; tx.avail = null; tx.seen = false; advisorKit.silence('gap_skipped'); } // unread bytes may hold an "off" attachment: only the window decides
    // a jump over unread bytes is a discard even on a state with no head fingerprint yet
    if (r.jumped === true) advisorKit.forget(tx);
    var names = ah.cfg('advisor.tool_names'), types = ah.cfg('advisor.block_types'), results = ah.cfg('advisor.result_types');
    var flag = ah.cfg('advisor.flagship_model_re'), known = ah.cfg('advisor.known_model_re'), say = ah.cfg('advisor.say_do_re');
    var calls = [];
    for (var i = 0; i < r.lines.length; i++) {
      var off = r.lines[i][0], e = r.lines[i][1];
      if (e === null) { advisorKit.forget(tx); advisorKit.silence('line_discarded'); continue; } // a line over advisor.line_max_bytes (or not UTF-8) was skipped unread
      if (typeof e === 'string') { try { e = JSON.parse(e); } catch (x) { advisorKit.forget(tx); advisorKit.silence('line_discarded'); continue; } } // an unparsable line
      if (!jx.isObj(e)) continue;
      var a = e[att.field];
      if (e.type === att.entry_type && jx.isObj(a) && a.type === att.type) { // the harness put the advisor tool in (or took it out of) the prompt
        var ch = a[att.change_key];
        tx.avail = a[att.available_key] !== false && (typeof ch !== 'string' || att.change_on.indexOf(ch) >= 0);
        // the NEWEST non-sidechain attachment decides the advisor model (a subagent's own attachment never does): one with no usable
        // model string clears it (unknown: the guard stays on); an older attachment's model never carries over
        if (e[ah.cfg('advisor.sidechain_key')] !== true) tx.advisorModel = typeof a[att.model_key] === 'string' && a[att.model_key] !== '' ? a[att.model_key] : null;
        continue;
      }
      if (e.type === 'assistant' && !jx.isObj(e.message)) { if (e[ah.cfg('advisor.sidechain_key')] !== true) tx.mainModel = null; continue; } // a malformed sidechain row never touches the main model
      if (!jx.isObj(e.message)) continue;
      var c = e.message.content;
      if (e.type === 'user') {
        if (advisorKit.startsTurn(e) && off > tx.lastUser) { tx.lastUser = off; tx.userTs = advisorKit.ts(e); tx.sayAt = -1; }
      } else if (e.type === 'assistant') {
        var m = e.message.model;
        // the LATEST main-thread assistant entry only (never an earlier one's model, never a sidechain entry's): rank rule
        if (e[ah.cfg('advisor.sidechain_key')] !== true) tx.mainModel = typeof m === 'string' && m !== '' ? m : null;
        if (typeof m === 'string' && m !== '' && (ah.re.test(known, 'r', m) || ah.re.test(flag, 'r', m))) tx.model = m;
        if (!Array.isArray(c)) continue;
        for (var b = 0; b < c.length; b++) {
          var blk = c[b];
          if (!jx.isObj(blk)) continue;
          if (types.indexOf(blk.type) >= 0 && names.indexOf(blk.name) >= 0) {
            tx.seen = true; calls.push({ off: off, ts: advisorKit.ts(e), userTs: tx.userTs });
            if (off > tx.lastAdvisor) tx.lastAdvisor = off;
          } else if (results.indexOf(blk.type) >= 0) {
            tx.seen = true;
            if (off > tx.lastAdvisor) tx.lastAdvisor = off;
          } else if (blk.type === 'text' && typeof blk.text === 'string' && ah.re.test(say, 'r', blk.text)) {
            if (off > tx.sayAt) tx.sayAt = off;
          }
        }
      }
    }
    // a last line still being written (unread bytes remain though the read was not cut by max_lines): nothing derived is trusted yet
    if (typeof r.next === 'number' && typeof r.size === 'number' && r.next < r.size && r.lines.length < ah.cfgNum('advisor.max_lines')) { advisorKit.forget(tx); advisorKit.silence('line_discarded'); }
    // the read stopped at advisor.max_lines with bytes left (GH #558): what it saw is not the end of the transcript, so present() is false (silent, counted) for this call
    var behind = typeof r.next === 'number' && typeof r.size === 'number' && r.next < r.size && r.lines.length >= ah.cfgNum('advisor.max_lines');
    tx.pos = typeof r.next === 'number' ? r.next : tx.pos;
    if (r.lines.length > 0) { var last = r.lines[r.lines.length - 1]; tx.lastOff = last[0]; tx.lastSig = ah.sha1(JSON.stringify(last[1])); }
    tx.read = r.read; tx.peak = r.peak; // the last read's bytes and largest line buffer: the latency test reads them
    st.tx = tx;
    advisorKit.consults(st, { calls: calls }); // counted where read: a call is read once, by whichever rule folds first
    return { lastAdvisor: tx.lastAdvisor, lastUser: tx.lastUser, seen: tx.seen, avail: tx.avail, full: tx.full, behind: behind, model: tx.model, mainModel: typeof tx.mainModel === 'string' ? tx.mainModel : null, sayAt: tx.sayAt, advisorModel: typeof tx.advisorModel === 'string' ? tx.advisorModel : null,
      scan: { calls: calls, size: r.size, read: r.read, peak: r.peak } };
  },
  // Does the session have an advisor tool? Signals that need no earlier advisor use come first: the payload's tool list, then the
  // newest advisor_tool attachment of this agent's own transcript (the harness's record of the tool entering the prompt: an explicit
  // "off" is silent). Then an advisor call, result or announcement seen. Last, when the head of the transcript was never read (so a
  // missing attachment proves nothing), an advisor model configured in the Claude Code settings (advisor.settings_files). Else
  // unknown: silent (fail open), counted.
  present: function (p, scan, view) {
    // a read cut at advisor.max_lines saw a stale model and owner message: nothing decides on it, whatever the payload's tool list says
    if (view && view.behind === true) { advisorKit.silence('behind'); return false; }
    var names = ah.cfg('advisor.tool_names'), listed = advisorKit.payloadTools(p);
    for (var i = 0; i < listed.length; i++) if (names.indexOf(listed[i]) >= 0) return true;
    if (!view) { advisorKit.silence('unknown'); return false; }
    if (view.avail === false) { advisorKit.silence('off'); return false; }
    if (view.avail === true || view.seen) return true;
    if (!view.full && advisorKit.configured(p)) { advisorKit.silence('settings_only'); return true; }
    advisorKit.silence('unknown');
    return false;
  },
  // Rank rule (GH #500), asked only where a plan or a retry re-edit would be blocked (never inside present(), so the review rule and
  // the phase-3 rules are untouched). True = skip the block: the MAIN session's model ranks equal or higher than the advisor model.
  // Off (advisor.sw_rank), a subagent (payload agent_id: it has no main model of its own), or an unknown main or advisor model = false
  // (the guard applies as today). The models are the ones the fold read this call (view.mainModel, view.advisorModel), so a main that
  // switched down is ranked again at every call. Counted (advisor.rank_metrics). Sets view.rankKind/rankArgs for what().
  rankSkip: function (p, view) {
    if (!ah.settings.bool('advisor.sw_rank')) return false;
    var m = ah.cfg('advisor.rank_metrics'), unk = ah.cfg('advisor.rank_unknown_label');
    if (typeof p.agent_id === 'string' && p.agent_id !== '') { advisorKit.rankCount(m.applied_subagent, 'applied_subagent'); return false; }
    var mm = view.mainModel, am = view.advisorModel;
    var mr = advisorKit.modelRank(mm), ar = advisorKit.modelRank(am);
    var args = { model: typeof mm === 'string' && mm !== '' ? mm : unk, advisor: typeof am === 'string' && am !== '' ? am : unk };
    if (mr === null || ar === null) { view.rankKind = 'unknown'; view.rankArgs = args; advisorKit.rankCount(m.applied_unknown, 'applied_unknown'); return false; }
    if (mr >= ar) { advisorKit.rankCount(m.skipped, 'skipped'); return true; }
    view.rankKind = 'lower'; view.rankArgs = args;
    advisorKit.rankCount(m.applied, 'applied');
    return false;
  },
  // One rank verdict: the advisory kind counter (name) and the engine metric advisor_rank{result}.
  rankCount: function (name, result) {
    advisorKit.raw('advisor.kind_rank', name);
    ah.metric('advisor_rank', ['result', result]);
  },
  // The block text of a rule: the ranked variant (names the models) when the rank rule ran, else the plain one. The three texts
  // are passed in (advisor.msg_<rule>_what, _what_lower, _what_unknown); `extra` holds the rule's own placeholders.
  what: function (view, plain, lower, unknown, extra) {
    if (!jx.isObj(view) || !view.rankKind) return text.render(plain, extra);
    var args = { model: view.rankArgs.model, advisor: view.rankArgs.advisor };
    for (var k in extra) args[k] = extra[k];
    return text.render(view.rankKind === 'lower' ? lower : unknown, args);
  },
  // The rank of a model id (advisor.model_ranks, substring, case-insensitive), null when none matches or more than one family does.
  modelRank: function (model) {
    if (typeof model !== 'string' || model === '') return null;
    var low = model.toLowerCase(), t = ah.cfg('advisor.model_ranks'), hit = null;
    for (var i = 0; i < t.length; i++) {
      if (!jx.isObj(t[i]) || typeof t[i].match !== 'string' || low.indexOf(t[i].match) < 0) continue;
      if (hit !== null) return null; // names more than one family (sonnet-opus): ambiguous = unknown
      hit = t[i].rank;
    }
    return hit;
  },
  // Is an advisor model set in one of the Claude Code settings files (advisor.settings_files: {root: home|cwd|abs, path})?
  configured: function (p) {
    var files = ah.cfg('advisor.settings_files'), key = ah.cfg('advisor.settings_key'), max = ah.cfgNum('advisor.settings_read_max_bytes');
    for (var i = 0; i < files.length; i++) {
      var f = files[i];
      if (!jx.isObj(f) || typeof f.path !== 'string') continue;
      var base = f.root === 'home' ? ah.home() : f.root === 'cwd' ? (typeof p.cwd === 'string' ? p.cwd : '') : '';
      var full = base === '' ? f.path : base + '/' + f.path;
      if (!ah.path.isAbsolute(full)) continue;
      var t = ah.fs.readText(full, max), o = null;
      if (typeof t !== 'string' || t === '') continue;
      try { o = JSON.parse(t); } catch (x) { continue; }
      if (jx.isObj(o) && typeof o[key] === 'string' && o[key] !== '') return true;
    }
    return false;
  },
  // Is the main model a flagship? null when no known model was seen (the phase-3 rules are then silent).
  flagship: function (model) {
    if (typeof model !== 'string' || model === '') return null;
    return ah.re.test(ah.cfg('advisor.flagship_model_re'), 'r', model);
  },
  // Block once per trigger: the advisory layer's hash gate (an unchanged trigger is held back) and per-kind cap, with its counters.
  gate: function (kindKey, p, trigger) {
    return adv.gate(ah.cfg(kindKey), advisorKit.scope(p), trigger);
  },
  block: function (what, instead, why) {
    var reason = text.message('block', ah.cfg('advisor.guard_name'), { what: what, why: why || ah.cfg('advisor.msg_why'), instead: instead, override: '' });
    return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
  },
  advise: function (event, t) { return { exact: { code: 0, out: text.advisoryJson(event, t) + '\n', err: '' } }; },
  stopping: function (p) { return p.stop_hook_active === true; },
  // The state owner: the session, or the subagent inside it (a payload with an agent_id): subagents never share the main thread's state.
  scope: function (p) {
    var sid = typeof p.session_id === 'string' ? p.session_id : '';
    return typeof p.agent_id === 'string' && p.agent_id !== '' ? sid + '.' + p.agent_id : sid;
  },
  stateRel: function (p) {
    var safe = String(advisorKit.scope(p) || 'nosession').replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, ah.cfgNum('advisor.session_safe_max'));
    return ah.cfg('paths.base_dir') + '/' + ah.cfg('advisor.state_prefix') + '-' + safe + ah.cfg('advisor.state_ext');
  },
  // {fail: null | {advisorAt, files: [edited before the failure]}, edits: {file: n}, tx, tasks, fixes, sayDo, nudge}; anything
  // unreadable is a fresh state.
  load: function (p) {
    var raw = null;
    try { raw = ah.state.readText(advisorKit.stateRel(p)); } catch (e) { raw = null; }
    if (raw !== null) {
      var r = jx.parse(raw);
      if (!r.unsure && !r.invalid && jx.isObj(r.v) && jx.isObj(r.v.edits)) return r.v;
    }
    return { fail: null, edits: {} };
  },
  // Adherence monitoring (GH #404 phase 2): count one event of `name` in the session's own tally and in the engine-wide advisory
  // counters (kind `kindKey`, metric `metric`, a key of advisory.metric_names).
  bump: function (st, name, kindKey, metric) {
    if (!jx.isObj(st.stats)) st.stats = {};
    st.stats[name] = (typeof st.stats[name] === 'number' ? st.stats[name] : 0) + 1;
    adv.metric(ah.cfg(kindKey), metric);
  },
  // A counter whose name is built from a template of advisor.toml (a thinking type, a latency bucket): bounded by those lists.
  raw: function (kindKey, name) { ah.advisory(ah.cfg(kindKey), name); },
  // Count the advisor calls the transcript scan shows that were not counted yet (offsets past st.counted), once each: nudged (a
  // phase-3 nudge or block was pending) or spontaneous, and the time from the owner's message to the call, bucketed.
  // Returns true when the state changed.
  consults: function (st, scan) {
    if (scan === null || scan === undefined || !Array.isArray(scan.calls)) return false;
    var done = typeof st.counted === 'number' ? st.counted : -1, top = done;
    for (var i = 0; i < scan.calls.length; i++) {
      var call = scan.calls[i];
      if (call.off <= done) continue;
      advisorKit.bump(st, 'consults', 'advisor.kind_consult', 'consult');
      if (jx.isObj(st.nudge) && st.nudge.at < call.off) { advisorKit.bump(st, 'nudged', 'advisor.kind_consult', 'consult_nudged'); st.nudge = null; }
      else advisorKit.bump(st, 'spontaneous', 'advisor.kind_consult', 'consult_spontaneous');
      if (call.ts >= 0 && call.userTs >= 0 && call.ts >= call.userTs) advisorKit.raw('advisor.kind_consult', advisorKit.bucket((call.ts - call.userTs) / 1000));
      if (call.off > top) top = call.off;
    }
    st.counted = top;
    return top !== done;
  },
  bucket: function (secs) {
    var b = ah.cfg('advisor.latency_buckets_s');
    for (var i = 0; i < b.length; i++) if (secs <= b[i]) return text.render(ah.cfg('advisor.metric_latency_le_tpl'), { s: b[i] });
    return text.render(ah.cfg('advisor.metric_latency_gt_tpl'), { s: b[b.length - 1] });
  },
  // Keep at most advisor.tasks_max keys of map `m` (the numerically or insertion oldest go first).
  trim: function (m) {
    var keys = Object.keys(m), max = ah.cfgNum('advisor.tasks_max');
    for (var i = 0; i < keys.length - max; i++) delete m[keys[i]];
  },
  // Save the state, then return `verdict`; anything but allow falls back to allow when the save failed (the once-per-task cap lives in
  // that state: unpersisted, the same block would repeat on every call). Counted.
  keep: function (p, st, verdict) {
    if (advisorKit.save(p, st) || verdict === 'allow') return verdict;
    advisorKit.silence('state_unwritable');
    return 'allow';
  },
  // Persist the state; false when it could not be written (a block then falls back to allow: an unpersisted cap is no cap).
  save: function (p, st) { try { return ah.state.writeAtomic(advisorKit.stateRel(p), JSON.stringify(st)) === true; } catch (e) { return false; } },
};

// ==== 54-command-rx ====
// The regular expressions command.js (the command check and the classifier coordinator-work-guard builds on) uses inside functions,
// compiled once: the interpreter compiles a literal each time it is evaluated. Kept here, not in command.js, because that file is
// near the plugin directory's per-file size limit (ah-engine/tests/plugin-dir-limits.toml). Globals of the shared context, like the
// other lib files; only command.js refers to them.
'use strict';

var RX0 = /stack|memory|interrupt/i;
var RX1 = /^\(\?i\)/;
var RX2 = /--ack-as-owner\b|--ack\b/i;
var RX3 = /--peek\b|--seq\b/i;
var RX4 = /--ack\b/i;
var RX5 = /^[A-Za-z0-9-]+$/;
var RX6 = /^[A-Za-z0-9._-]+$/;
var RX7 = /^\s*gitdir:\s*(.+?)\s*$/m;
var RX8 = /\/+$/;
var RX9 = /\$$/;
var RX10 = /\\\$$/;
var RX11 = /^\^(?:[A-Za-z0-9_\/-]|\\\.)+(?: |\$$)/;
var RX12 = /^\{\d*,\}/;
var RX13 = / |\\s/;
var RX14 = /\\s|\\W|\\D| /;
var RX15 = /(^|[^\\])\.|\\[sWD]|\[\^| /;
var RX16 = /^[A-Za-z]:/;
var RX17 = /^[*/]+$/;
var RX18 = /[.*+?^${}()|[\]\\]/;
var RX19 = /[:,]/;
var RX20 = /(^|[\\/])(plugins|scripts|hooks|companion|statusline|tests)[\\/]/i;
var RX21 = /\.(js|mjs|cjs|jsx|ts|tsx|py|sh|go|rs|c|h|cpp|java|rb)$/i;
var RX22 = /(handover|handoff|compact.*(?:handover|handoff|prep))/i;
var RX23 = /\.md$/i;
var RX24 = /^(?:CONTINUE-HERE\.md|[^/]*\.continue-here\.md)$/;
var RX25 = /^--[A-Za-z-]+=/;
var RX26 = /^--message=/;
var RX27 = /[ \t\n;&|]/;
var RX28 = /\s+/;
var RX29 = /^[A-Za-z_][A-Za-z0-9_]*=/;
var RX30 = /\s/;
var RX31 = /</;
var RX32 = /^[a-z][a-z0-9-]*$/;
var RX33 = /^--[a-z][a-z0-9-]*=/;
var RX34 = /^--flags-file=/;
var RX35 = /(^|[^\\])\s+2>&1\s*$/;
var RX36 = /^(?:firebase|gcloud|aws|az|kubectl|helm|terraform|pulumi|vercel|netlify|heroku|serverless)\s/i;
var RX37 = /[\n\r]/;
var RX38 = /\s+2>(?:&1|\/dev\/null)$/;
var RX39 = /^-(?:\d+|[nc]\+?\d+)$/;
var RX40 = /^\+?\d+$/;
var RX41 = /^-[lcwm]$/;
var RX42 = /^\d+$/;
var RX43 = /^-[EFGivwxnHhoa]+$/;
var RX44 = /^\/?graphql$/i;
var RX45 = /[$`]/;
var RX46 = /\bmutation\b/i;
var RX47 = /^query[\s{(]/;
var RX48 = /^-[fF]./;
var RX49 = /^--(field|raw-field|input)=/;
var RX50 = /^node$/;
var RX51 = /\.(?:js|mjs|cjs)$/i;
var RX52 = /\.py$/i;
var RX53 = /^-[a-z]*c$/;
var RX54 = /^python[0-9.]*$/;
var RX55 = /^-/;
var RX56 = /^\d+[smhd]?$/;
var RX57 = /[$`'"~*?[\]{}\\<>();&|]/;
var RX58 = /[$`\\]|<\(|>\(/;
var RX59 = /(^|\s)-fsyntax-only(?=\s|$)/;
var RX60 = /^python3\s+-m\s+pytest\s+-q\s+(\S+)$/;
var RX61 = /[*?\[\]]/;
var RX62 = /\.(?:m?js|cjs|ts)$/i;
var RX63 = /[*?\[\]$`\\]/;
var RX64 = /^.+\.(?:test|spec)\.[mc]?[jt]sx?$/i;
var RX65 = /^ctest\s+-R\s+\S+$/;
var RX66 = /[$`~*?[\]{}]/;
var RX67 = /^git\s+clone\s+--depth\s+1\s+(https:\/\/\S+)\s+(\S+)$/;
var RX68 = /(^|\s)-c(?=\s|$)/;
var RX69 = /(^|\s)-m\s*\d+(?=\s|$)/;
var RX70 = /^command\s+/;
var RX71 = />/;
var RX72 = /^(?:-[a-zA-Z]*o|--output|--compress-program)/;
var RX73 = /^(?:(?:\d+|\$)(?:,(?:\d+|\$))?|\/[^\/\\]+\/)p$/;
var RX74 = /^-f|^--file|^-i|^--include|^-e|^--source/;
var RX75 = /system|getline|close|ENVIRON|fflush|[|>]/;
var RX76 = /\$\(|`|<\(|>\(|\$\{/;
var RX77 = /[()]/;
var RX78 = /^(?:!\s*)?(?:for|while|until|if|then|do|else|elif|case|select|function|time|\{)\b/;
var RX79 = /^\{/;
var RX80 = /^(?:done|fi|esac|\})$/;
var RX81 = /^&\d*$/;
var RX82 = /#/;
var RX83 = /^-|[$`~*?[\]{}\\]/;
var RX84 = />&/;
var RX85 = /[$`\\]|[<>]\(/;
var RX86 = /^git\s+add\b/i;
var RX87 = /^git\s+commit\b/i;
var RX88 = /^refs\/heads\//;
var RX89 = /^[0-9a-f]{7,40}$/i;
var RX90 = /[ \t]+>>?[ \t]*([^\s<>&|;'"`$\\]+)((?:[ \t]+2>&1)?)[ \t]*$/;
var RX91 = /^cd\b/i;
var RX92 = /^-[A-Za-z]*f/;
var RX93 = /^--file(?:=|$)/;
var RX94 = /[{}\[\]]/;
var RX95 = /^https:\/\/([^/?#:]*)/;
var RX96 = /^[A-Za-z0-9.-]+$/;
var RX97 = /^:([^/?#]*)/;
var RX98 = /^\d*$/;
var RX99 = /^0+/;
var RX100 = /^[\d.]+$/;
var RX101 = /[`\\]|[<>]\(/;
var RX102 = /[$`\\]/;
var RX103 = /^https:\/\/[^\s$`\\@]+$/;
var RX104 = /\$/;
var RX105 = /^(?:--dry-run|-[A-Za-z]*n[A-Za-z]*)$/;
var RX106 = /^--apply$/;
var RX107 = /^--(?:check|stat|numstat|summary)$/;
var RX108 = /^(?:-[cC]|--create|--force-create)(?:=|$)/;
var RX109 = /^-[cC]\S/;
var RX110 = /^(?:-[bB]|--orphan)(?:=|$)/;
var RX111 = /^-[bB]\S/;
var RX112 = /^(?:-[A-Za-z]*[Df][A-Za-z]*|--force)$/;
var RX113 = /^(?:-d|--delete)$/;
var RX114 = /[;|&<>()]/;
var RX115 = /[<>]/;
var RX116 = /\(\(|\[\[/;
var RX117 = /[;&|(!\n]/;
var RX118 = /[A-Za-z]/;
var RX119 = /[\s;&|)<>]|^$/;
var RX120 = /^\/dev\//;
var RX121 = /^--(?:expression|file)=/;
var RX122 = /^--in-place(?:=|$)/;
var RX123 = /^-[A-Za-z]/;
var RX124 = /^-[^-]/;
var RX125 = /^--target-directory=/;
var RX126 = /^-t./;
var RX127 = /[$`*?[\]{}~]/;
var RX128 = /^[-+]/;
var RX129 = /`|\$\(/;
var RX130 = /^\/(?:bin|sbin|Applications)\//;
var RX131 = /^\/(?:usr|opt)\//;
var RX132 = /(?:^|\/)node_modules\/\.bin\//;
var RX133 = /(?:^|\/)(?:\.venv|venv|\.virtualenv)\/bin\//;
var RX134 = /^[rwaxbt+]{1,4}$/;
var RX135 = /[wax+]/;
var RX136 = /[$`*?[\]{}]/;
var RX137 = /[<>]\(/;
var RX138 = /^(\s*cd\s+[^;&|\n]+?)\s*;/;

// ==== 54-wide-walk ====
// Depth-bound reader of the wide-search guard (wide-search-guard.js): the depth limit of a find/bfs/rg/fd command, read by ALLOWLIST.
// The limit counts only when every word of the command is understood: the tool name, a flag listed in the command's
// wide_search.commands.<name>.safe_flags (each with how it takes its value), the depth flag itself, or a plain positional (a pattern or
// a path). Any other flag, an unknown cluster letter, an unlisted `=` form, `--`, or a stray word after a find expression voids the
// limit (null: the search is judged as if it had none). Lists and forms: lane_waste.toml (wide_search.*). Pure: no file system access.
'use strict';
var wideWalk = {
  // The limit (a number) of `words` (words[0] the command) per `spec`, or null when it carries none or any word is not allow-listed.
  // The last depth flag wins, as the tools do. A depth value that is not a plain number is no limit.
  depth: function (words, spec, raws) {
    var depthFlags = spec.depth_flags, safe = spec.safe_flags, n = words.length, last = null, seenFlag = false, i, j;
    if (!depthFlags || depthFlags.length === 0 || !safe) return null;
    var numRe = ah.cfg('wide_search.depth_value_re'), exprStart = ah.cfg('wide_search.expr_start');
    for (i = 1; i < n; i++) {
      var w = words[i];
      // a redirection (`>/dev/null`, `2>&1`, or `>` with its target word next) is no argument of the search
      var rw = raws && typeof raws[i] === 'string' ? raws[i] : w; // a redirection is read as written: a quoted `>` is a plain word
      if (ah.re.test(ah.cfg('wide_search.redirect_re'), 'r', rw)) { if (ah.re.test(ah.cfg('wide_search.redirect_bare_re'), 'r', rw)) i++; continue; }
      if (w.charAt(0) !== '-' || w.length < 2) {
        // a positional: a pattern or a path; a find-style command takes none after its expression starts
        if (spec.style === 'paths-first' && (seenFlag || exprStart.indexOf(w) >= 0)) return null;
        continue;
      }
      seenFlag = true;
      var v = null, isDepth = false;
      for (j = 0; j < depthFlags.length && !isDepth; j++) {
        if (w === depthFlags[j]) {
          if (i + 1 >= n) return null;
          v = words[++i]; isDepth = true;
        } else if (depthFlags[j].indexOf('--') === 0 && w.indexOf(depthFlags[j] + '=') === 0) {
          v = w.slice(depthFlags[j].length + 1); isDepth = true;
        }
      }
      if (isDepth) { last = ah.re.test(numRe, 'r', v) ? parseInt(v, 10) : null; continue; }
      var step = wideWalk.safeStep(w, safe);
      if (step < 0) return null;
      if (step === 1) { if (i + 1 >= n) return null; i++; }
    }
    return last;
  },
  // The depth limit of a find-style command (style paths-first) whatever its other flags are, for the small limits of
  // wide_search.depth_any_max: the last depth flag's value, or null when there is none, it is no plain number, the command runs
  // another command or writes a file (wide_search.depth_any_blocked_flags), or a word after the expression belongs to no flag. The words
  // that follow a flag of wide_search.depth_any_value_flags are values, never flags.
  depthAny: function (words, spec, raws) {
    var depthFlags = spec.depth_flags, n = words.length, last = null, inExpr = false, i;
    if (spec.style !== 'paths-first' || !depthFlags || depthFlags.length === 0) return null;
    var numRe = ah.cfg('wide_search.depth_value_re'), blocked = ah.cfg('wide_search.depth_any_blocked_flags'), valued = ah.cfg('wide_search.depth_any_value_flags');
    var exprStart = ah.cfg('wide_search.expr_start'), leading = spec.skip_flags || [];
    for (i = 1; i < n; i++) {
      var w = words[i];
      var rw = raws && typeof raws[i] === 'string' ? raws[i] : w; // a redirection is read as written: a quoted `>` is a plain word
      if (ah.re.test(ah.cfg('wide_search.redirect_re'), 'r', rw)) { if (ah.re.test(ah.cfg('wide_search.redirect_bare_re'), 'r', rw)) i++; continue; }
      if (blocked.indexOf(w) >= 0) return null;
      if (depthFlags.indexOf(w) >= 0) {
        if (i + 1 >= n) return null;
        last = ah.re.test(numRe, 'r', words[++i]) ? parseInt(words[i], 10) : null;
        inExpr = true;
        continue;
      }
      if (valued.indexOf(w) >= 0) i++;
      else if (exprStart.indexOf(w) < 0 && w.charAt(0) !== '-') { if (inExpr) return null; continue; } // a path, or a stray word
      if (leading.indexOf(w) < 0) inExpr = true;
    }
    return last;
  },
  // How the allow-listed flag word `w` consumes words: 0 = alone (or its value is inside it), 1 = the NEXT word is its value,
  // -1 = not allow-listed (the caller voids the limit).
  safeStep: function (w, safe) {
    var has = Object.prototype.hasOwnProperty, e, forms, k;
    if (has.call(safe, w)) {
      e = safe[w];
      if (e === '0') return 0;
      return e.split('+').indexOf('sep') >= 0 ? 1 : -1;
    }
    if (w.charAt(1) === '-') {
      k = w.indexOf('=');
      if (k > 0 && has.call(safe, w.slice(0, k)) && safe[w.slice(0, k)].split('+').indexOf('eq') >= 0) return 0;
      return -1;
    }
    // short flags: `-td` (a value flag with its value attached), or a cluster whose every letter is a flag without a value
    if (w.length > 2 && has.call(safe, w.slice(0, 2)) && safe[w.slice(0, 2)] !== '0') {
      forms = safe[w.slice(0, 2)].split('+');
      return forms.indexOf('att') >= 0 ? 0 : -1;
    }
    for (k = 1; k < w.length; k++) if (!has.call(safe, '-' + w.charAt(k)) || safe['-' + w.charAt(k)] !== '0') return -1;
    return w.length > 2 ? 0 : -1;
  },
};

// ==== 55-command-parts ====
// Helpers command.js (the command check, and the classifier coordinator-work-guard builds on) calls: shell-text scanners, token and
// segment walks and the tables they use. Moved out of command.js unchanged because that file must stay under the plugin directory's
// per-file size limit (ah-engine/tests/plugin-dir-limits.toml). Globals of the shared context, like the other lib files.
'use strict';

// The xargs adapter preserves every reading and its replacement strings using the shared grammar.
function xargsOptionEnd(words) {
  const parsed = wrapperOptionEnd(['xargs'].concat(words), 0, null, [], null, false, true);
  return { cands: parsed.cands.map(function (cand) {
    return { idx: Math.max(0, cand.idx - 1), repls: cand.repls };
  }), overflow: parsed.overflow };
}
// The shared wrapper-option grammar (`shell.wrapper_grammar`, cap `shell.wrapper_grammar_max_cands`): the twin of ah-shellwords'
// `wrapper_option_end`, which reads the same table. `words` are the caller's dequoted words, `raws` the same words as written
// (default: the same), `i` the index of a wrapper word. Returns {cands, overflow}; every index points into `words`. See the
// Rust fn for the rules; the conformance rows in host_seat.rs hold the two equal.
var wgCache = { gen: -1, g: null };
// ASCII-only lower case, as the Rust twin folds (toLowerCase would read U+212A as `k`).
function wgFold(s) { return s.replace(/[A-Z]/g, function (c) { return c.toLowerCase(); }); }
function wgGrammar() {
  const gen = ah.cfgGen();
  if (wgCache.gen === gen && wgCache.g !== null) return wgCache.g;
  const rows = ah.cfg('shell.wrapper_grammar'), g = { splitAppend: ah.cfg('shell.wrapper_split_append'), rows: new Map(), max: ah.cfgNum('shell.wrapper_grammar_max_cands'), maxDepth: ah.cfgNum('shell.wrapper_grammar_max_depth') };
  Object.keys(rows).forEach(function (n) { g.rows.set(wgFold(n), rows[n]); });
  wgCache = { gen: gen, g: g };
  return g;
}
function wgBase(w) { const k = w.lastIndexOf('/'); return k < 0 ? w : w.slice(k + 1); }
// A redirection is read from the word as written: a quoted or escaped `>` is a plain word.
function wgIsRedir(word) {
  let w = word.replace(/^[0-9]+/, '');
  if (w.startsWith('&>')) w = w.slice(1);
  return (w.startsWith('<') || w.startsWith('>')) && w.charAt(1) !== '(';
}
// The target of a redirection written in its own word, '' when it is the next word (`> /tmp/x`).
function wgRedirTarget(word) {
  const digits = word.length - word.replace(/^[0-9]+/, '').length;
  let at = digits + (word.startsWith('&>', digits) ? 1 : 0);
  while (at < word.length && (word.charAt(at) === '<' || word.charAt(at) === '>')) at++;
  if (word.charAt(at) === '&' || word.charAt(at) === '|') at++;
  return word.slice(at);
}
// The index of the next word that is not a redirection, from `i` (`rw` are the words as written).
function wgSkipRedirs(rw, i) {
  while (i < rw.length && wgIsRedir(rw[i])) i += 1 + (wgRedirTarget(rw[i]) === '' ? 1 : 0);
  return i;
}
function wgIsAssign(w) { return /^[A-Za-z_][A-Za-z0-9_]*=/.test(w); }
function wgLetterClass(r, c) {
  if (r.short_flag.indexOf(c) >= 0) return 'flag';
  if (r.short_req.indexOf(c) >= 0) return 'req';
  if (r.short_opt.indexOf(c) >= 0) return 'opt';
  if (r.short_split.indexOf(c) >= 0) return 'split';
  if (r.short_amb.indexOf(c) >= 0) return 'amb';
  return null;
}
// An exact long name first, then a unique prefix (abbrev, at least abbrev_min letters) among `names` ([[class, [names]], ...]):
// {cls, full}, {amb: true} for a prefix of two or more, null for none.
function wgLong(r, names, name) {
  if (name === '') return null;
  let k, j;
  for (k = 0; k < names.length; k++) { j = names[k][1].indexOf(name); if (j >= 0) return { cls: names[k][0], full: name }; }
  if (!r.abbrev || Array.from(name).length < r.abbrev_min) return null;
  const hits = [];
  for (k = 0; k < names.length; k++) {
    for (j = 0; j < names[k][1].length; j++) {
      const x = names[k][1][j];
      if (x.startsWith(name) && !hits.some(function (h) { return h.full === x; })) hits.push({ cls: names[k][0], full: x });
    }
  }
  return hits.length === 0 ? null : hits.length === 1 ? hits[0] : { amb: true };
}

// env splits its -S text itself, on space, tab, newline, VT, FF and CR (more than the shell does): those outside env's quotes and
// escapes become spaces, so the command is judged on the words env runs. `\_` separates words outside quotes and is a space inside
// double quotes; `\t \n \v \f \r` put that character inside a word (measured with printf, macOS and GNU env).
const ENV_ESCAPES = { t: '\t', n: '\n', v: '\v', f: '\f', r: '\r' };
function envBlanks(text) {
  const out = [];
  let q = '';
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '\\' && i + 1 < text.length) {
      const e = text[++i];
      if (q !== "'" && e === '_') out.push(' ');
      else if (q !== "'" && Object.prototype.hasOwnProperty.call(ENV_ESCAPES, e)) out.push(q ? ENV_ESCAPES[e] : '"' + ENV_ESCAPES[e] + '"');
      else out.push(c, e);
      continue;
    }
    if (q) { if (c === q) q = ''; out.push(c); continue; }
    if (c === "'" || c === '"') q = c;
    out.push(c === '\t' || c === '\n' || c === '\v' || c === '\f' || c === '\r' ? ' ' : c);
  }
  return out.join('');
}

function wgLongNames(r) { return [['flag', r.long_flag], ['req', r.long_req], ['opt', r.long_opt], ['split', r.long_split], ['amb', r.long_amb]]; }
function wgClone(st) {
  const a = st.acc;
  return { i: st.i, optsDone: st.optsDone, posLeft: st.posLeft, name: st.name, acc: { idx: a.idx, wrapper: a.wrapper, chain: a.chain.slice(), opts: a.opts.map(function (o) { return { name: o.name, valIdx: o.valIdx, attached: o.attached }; }), assigns: a.assigns.slice(), pos: a.pos.slice(), splits: a.splits.slice(), repls: a.repls.slice() } };
}
function wrapperOptionEnd(words, i, raws, wrapperNames, prefixes, stopAtSplit, denyOptional) {
  const g = wgGrammar(), ws = words, rw = raws || words, out = { cands: [], overflow: false };
  let pending = 0;
  if (i < 0 || i >= ws.length || i + 1 >= ws.length) return out;
  const emit = function (st, idx) {
    if (out.cands.length >= g.max) { out.overflow = true; return; }
    const c = wgClone(st).acc; c.idx = idx; out.cands.push(c);
  };
  // The command word is at `idx`: a wrapper with a row is walked through too, in place, up to maxDepth wrappers (deeper: overflow).
  // 'entered' (state moved into the nested wrapper), 'stop' (overflow) or 'no'.
  const nest = function (st, idx) {
    if (stopAtSplit && st.acc.splits.length) return 'no';
    if (!(idx < ws.length && idx + 1 < ws.length)) return 'no';
    const n = wgFold(wgBase(ws[idx]));
    if (wrapperNames ? wrapperNames.indexOf(n) < 0 : !g.rows.has(n)) return 'no';
    if (st.acc.chain.length >= g.maxDepth) { out.overflow = true; return 'stop'; }
    st.acc.chain.push(n);
    st.posLeft = g.rows.has(n) ? g.rows.get(n).positional : 0;
    st.name = n;
    st.i = idx + 1;
    st.optsDone = false;
    return 'entered';
  };
  // The value of option `name` (class `k`) ended at word `at`: the rest attached, else the next word that is not a redirection; an option in `repl` declares it as a replacement.
  const take = function (st, row, key, name, k, rest, at) {
    if (rest === '') rest = null;
    let valIdx = null, attached = null, next = at + 1, value = null;
    if (rest !== null && (k === 'flag' || k === 'opt' || k === 'amb')) { attached = rest; value = rest; }
    else if (rest !== null) { attached = rest; value = rest; if (k === 'split') st.acc.splits.push(rest); }
    else if (k === 'req' || k === 'split') {
      const vi = wgSkipRedirs(rw, at + 1);
      if (vi < ws.length) { valIdx = vi; value = ws[vi]; if (k === 'split') st.acc.splits.push(rw[vi]); next = vi + 1; }
      else next = Math.max(vi, at + 2);
    }
    if (row.repl.indexOf(key) >= 0) st.acc.repls.push(value !== null && value !== '' ? value : row.repl_default);
    st.acc.opts.push({ name: name, valIdx: valIdx, attached: attached });
    st.i = next;
  };
  // 'done' (state advanced), 'notopt', or an unsure option's name (letters before it are already recorded).
  const option = function (st, row) {
    const w = ws[st.i];
    if (w === '-') {
      if (row.dash_alone === 'flag') { st.acc.opts.push({ name: '-', valIdx: null, attached: null }); st.i++; return { r: 'done' }; }
      return row.dash_alone === 'amb' ? { r: 'unsure', name: '-' } : { r: 'notopt' };
    }
    if (w.charAt(0) !== '-') return { r: 'notopt' };
    if (w.startsWith('--')) {
      const body = w.slice(2), q = body.indexOf('='), name = q < 0 ? body : body.slice(0, q), eq = q < 0 ? null : body.slice(q + 1);
      const f = wgLong(row, wgLongNames(row), name);
      if (f === null || f.amb) return { r: 'unsure', name: '--' + name };
      const opt = '--' + f.full;
      if (eq === null && f.cls === 'amb') return { r: 'unsure', name: opt };
      if (eq !== null) {
        if (f.cls === 'split') st.acc.splits.push(eq);
        if (row.repl.indexOf(f.full) >= 0) st.acc.repls.push(eq === '' ? row.repl_default : eq);
        st.acc.opts.push({ name: opt, valIdx: null, attached: eq });
        st.i++;
      } else take(st, row, f.full, opt, f.cls, null, st.i);
      return { r: 'done' };
    }
    if (row.num_opt && w.length > 1 && /^[0-9]+$/.test(w.slice(1))) { st.acc.opts.push({ name: w, valIdx: null, attached: null }); st.i++; return { r: 'done' }; }
    const cs = Array.from(w);
    for (let k = 1; k < cs.length; k++) {
      const c = cs[k], rest = cs.slice(k + 1).join(''), opt = '-' + c, cls = wgLetterClass(row, c);
      if (cls === null) return { r: 'unsure', name: opt };
      if (cls === 'flag') { st.acc.opts.push({ name: opt, valIdx: null, attached: null }); continue; }
      if ((cls === 'amb' || (denyOptional && (cls === 'opt' || cls === 'req') && (row.repl_optional || '').indexOf(c) >= 0)) && rest === '') return { r: 'unsure', name: opt };
      take(st, row, c, opt, cls, rest, st.i);
      return { r: 'done' };
    }
    st.i++;
    return { r: 'done' };
  };
  // The split options still read after an operand (`flock /tmp/l -c cmd`, `--command=cmd`, `--comm cmd`). true when the parse must stop:
  // a long word that is an ambiguous prefix of two split options is neither absent (the word is the command) nor one option: overflow.
  const postSplit = function (st, row) {
    const longs = row.post_split.filter(function (s) { return Array.from(s).length !== 1; });
    const shorts = row.post_split.filter(function (s) { return Array.from(s).length === 1; }).join('');
    for (;;) {
      st.i = wgSkipRedirs(rw, st.i);
      if (st.i >= ws.length) return false;
      const w = ws[st.i];
      if (w.startsWith('--')) {
        const body = w.slice(2), q = body.indexOf('='), name = q < 0 ? body : body.slice(0, q);
        const f = wgLong(row, [['split', longs]], name);
        if (f === null) return false;
        if (f.amb) { out.overflow = true; return true; }
        if (q >= 0) { st.acc.splits.push(body.slice(q + 1)); st.acc.opts.push({ name: '--' + f.full, valIdx: null, attached: body.slice(q + 1) }); st.i++; }
        else take(st, row, f.full, '--' + f.full, 'split', null, st.i);
        continue;
      }
      if (w.charAt(0) !== '-' || w.length < 2) return false;
      const cs = Array.from(w);
      let k, found = -1;
      for (k = 1; k < cs.length; k++) {
        if (shorts.indexOf(cs[k]) >= 0) { found = k; break; }
        if (row.short_flag.indexOf(cs[k]) < 0) return false;
      }
      if (found < 0) return false;
      for (k = 1; k < found; k++) st.acc.opts.push({ name: '-' + cs[k], valIdx: null, attached: null });
      take(st, row, cs[found], '-' + cs[found], 'split', cs.slice(found + 1).join(''), st.i);
    }
  };
  // The command word is at `at`: nest or emit. true = the walk is over, false = go on in the nested wrapper.
  const finish = function (st, at) {
    while (at < ws.length && prefixes && prefixes.indexOf(ws[at]) >= 0 && (!wrapperNames || wrapperNames.indexOf(wgFold(wgBase(ws[at]))) < 0)) at++;
    const n = nest(st, at);
    if (n === 'entered') return false;
    if (n === 'no') emit(st, at);
    return true;
  };
  const walk = function (st) {
    for (;;) {
      if (out.overflow) return;
      const row = g.rows.has(st.name) ? g.rows.get(st.name) : null;
      st.i = wgSkipRedirs(rw, st.i);
      if (stopAtSplit && g.splitAppend.indexOf(st.name) >= 0 && st.acc.splits.length) { emit(st, st.i); return; }
      if (st.i >= ws.length) { if (finish(st, ws.length)) return; continue; }
      const w = ws[st.i];
      if (!st.optsDone) {
        if (w === '--') { st.optsDone = true; st.i++; continue; }
        if (row === null) {
          // a wrapper with no row: a dash word is skipped and takes no value
          if (w.charAt(0) === '-' && w.length > 1) { st.i++; continue; }
          if (finish(st, st.i)) return;
          continue;
        }
        const s = option(st, row);
        if (s.r === 'done') {
          continue;
        }
        if (s.r === 'unsure') {
          const at = st.i;
          // the pending forks are bounded before this one descends: the readings already out plus the suspended parents plus this one must fit the cap
          if (out.cands.length + pending + 1 > g.max) { out.overflow = true; return; }
          const key = s.name.startsWith('--') ? s.name.slice(2) : s.name.slice(1);
          // The generic PR A projection keeps its original unsure-option metadata.
          // Site-aware reads additionally retain the replacement semantics needed by deny guards.
          const replacement = wrapperNames !== undefined && wrapperNames !== null && row.repl.indexOf(key) >= 0;
          const a = wgClone(st);
          a.acc.opts.push({ name: s.name, valIdx: null, attached: null });
          if (replacement) a.acc.repls.push(row.repl_default);
          a.i = at + 1;
          const vi = wgSkipRedirs(rw, at + 1);
          pending++;
          walk(a);
          pending--;
          if (vi < ws.length) {
            st.acc.opts.push({ name: s.name, valIdx: vi, attached: null });
            if (replacement) st.acc.repls.push(ws[vi] || row.repl_default);
            st.i = vi + 1;
            continue;
          }
          return;
        }
      }
      if (row === null) { if (finish(st, st.i)) return; continue; }
      st.optsDone = true;
      if (row.assign && wgIsAssign(w)) { st.acc.assigns.push(st.i); st.i++; if (postSplit(st, row)) return; continue; }
      if (st.posLeft > 0) { st.posLeft--; st.acc.pos.push(st.i); st.i++; if (postSplit(st, row)) return; continue; }
      if (finish(st, st.i)) return;
    }
  };
  const name = wgFold(wgBase(ws[i]));
  walk({ i: i + 1, optsDone: false, posLeft: g.rows.has(name) ? g.rows.get(name).positional : 0, name: name, acc: { idx: 0, wrapper: name, chain: [name], opts: [], assigns: [], pos: [], splits: [], repls: [] } });
  return out;
}
// Resolve only the wrapper names owned by the caller, retaining all unsure candidates.
function wrapperCommands(words, from, names, prefixes, raws, stopAtSplit) {
  var i = from, kw = prefixes || [];
  for (;;) {
    i = wgSkipRedirs(raws || words, i);
    if (i >= words.length || !((kw.indexOf(words[i]) >= 0 && names.indexOf(wgFold(wgBase(words[i]))) < 0) || wgIsAssign(words[i]))) break;
    i++;
  }
  if (i >= words.length) return { cands: [], overflow: false };
  if (names.indexOf(wgFold(wgBase(words[i]))) >= 0) return wrapperOptionEnd(words, i, raws, names, kw, stopAtSplit, true);
  return { cands: [{ idx: i, wrapper: '', chain: [], opts: [], assigns: [], pos: [], splits: [], repls: [] }], overflow: false };
}
function cmdSet(k) { return new Set(ah.cfg(k)); }

function cmdRe(src, flags) {
  var f = flags || '';
  if (src.slice(0, 4) === '(?i)') { src = src.slice(4); f += 'i'; }
  return new RegExp(src, f);
}

function cmdEsc(s) { return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'); }

// The defaults entries that describe the settings the script reads.
var SETTING_KEYS = [
  'command.allow_subagent_mailbox_setting', 'command.stash_guard_setting', 'command.inbox_cmd_setting', 'command.setting_allow_read_only_verify',
  'command.setting_allow_read_only_verify_scripts', 'command.setting_project_command_allow', 'command.setting_allow_plain_push',
  'command.setting_allow_bg_scratch', 'command.setting_allow_gcloud_reads', 'command.setting_bash_edit_parity', 'command.setting_project_edit_allow',
  'command.eg_allow_setting', 'command.tier_repos_setting', 'command.tier_detect_setting', 'command.tier_text_setting',
  'coordinator_work.command_guard_setting', 'edit_guard.setting',
];

function cmdBuildTables() {
  var t = {};
  t.maxLen = ah.cfg('command.max_classify_len'); t.maxDepth = ah.cfg('command.max_depth');
  t.heavyVerbs = cmdSet('command.heavy_verbs'); t.heavyPatterns = ah.cfg('command.heavy_patterns').map(function (s) { return cmdRe(s); });
  t.light = ah.cfg('command.light_exceptions').map(function (s) { return cmdRe(s); }).concat(ah.cfg('command.light_exceptions_neg').map(function (n) {
    return cmdRe(n.head + '\\b(?![^\\n]*' + n.not_after.replace(RX1, '') + ')');
  }));
  t.devswarmVerbs = cmdSet('command.devswarm_cli_verbs');
  var alt = '(?:' + ah.cfg('command.devswarm_cli_verbs').join('|') + ')';
  var hv = function (w) { return new RegExp('\\b' + alt + '\\s+(?:-\\S+\\s+)*workspace\\s+(?:-\\S+\\s+)*' + w + '\\b', 'i'); };
  t.hcMonitor = hv('monitor'); t.hcReadMessages = hv('read-messages'); t.hcMessageChild = hv('message-child'); t.hcMessageParent = hv('message-parent');
  var fskip = ah.cfg('command.mailbox_flag_skip'), pre = ah.cfg('command.mailbox_js_prefix');
  var mailboxAlt = '(?:inbox\\s+' + fskip + '(?:pull|ack|read-primary|drain-primary-legacy|read|tick)\\b|heartbeat\\b|reap-orphans\\b|register(?!-)\\b|archive(?!-)\\b)';
  var mb = function (tail) { return new RegExp('\\b' + pre + '\\s+' + fskip + tail, 'i'); };
  t.mbMailbox = mb(mailboxAlt); t.mbInbox = mb('inbox\\s+' + fskip + 'messages\\b'); t.mbMesh = mb('mesh\\s+' + fskip + 'read\\b'); t.mbRoster = mb('roster\\b');
  t.ackFlag = RX2; t.meshSafe = RX3; t.rosterAck = RX4;
  t.stashGlobalValue = cmdSet('command.stash_global_value_opts'); t.stashPushValue = cmdSet('command.stash_push_value_flags');
  t.fileReadVerbs = cmdSet('command.file_read_verbs'); t.patternFirstVerbs = cmdSet('command.pattern_first_verbs');
  t.wrappers = cmdSet('command.wrappers');
  t.shellVerbs = cmdSet('command.shell_verbs'); t.testKeywords = cmdSet('command.test_keywords');
  t.nodeEvalFlags = cmdSet('command.node_eval_flags'); t.nodeEvalDeny = ah.cfg('command.node_eval_deny').map(function (s) { return cmdRe(s); });
  t.nodeSafeBracket = new RegExp(ah.cfg('command.node_eval_safe_bracket'), 'g'); t.nodeFsCall = new RegExp(ah.cfg('command.node_fs_method_call'), 'g'); t.nodeFsRead = cmdSet('command.node_fs_read_allowlist');
  t.fetchDangerous = cmdSet('command.git_fetch_dangerous_flags'); t.gitGlobalValue = cmdSet('command.git_global_value_opts'); t.gitGlobalFlag = cmdSet('command.git_global_flag_opts');
  t.gitHeavySubs = cmdSet('command.git_heavy_subs');
  t.sqliteDangerous = cmdRe(ah.cfg('command.sqlite_dangerous'));
  t.gcloudRefused = cmdRe(ah.cfg('command.gcloud_refused_path')); t.gcloudBool = cmdSet('command.gcloud_boolean_flags'); t.gcloudValue = cmdSet('command.gcloud_value_flags');
  t.gcloudInspect = cmdSet('command.gcloud_inspect_verbs'); t.gcloudLogging = ah.cfg('command.gcloud_logging_group');
  t.cloudBinaries = cmdSet('command.cloud_binaries'); t.cloudReadonly = cmdSet('command.cloud_readonly_verbs'); t.cloudMutating = cmdSet('command.cloud_mutating_verbs');
  t.wholeClis = ah.cfg('command.whole_command_clis');
  t.versionCli = new RegExp('^(?:' + t.wholeClis.map(cmdEsc).join('|') + ')\\s+(?:--version|-V)$', 'i');
  t.wholeCliStart = new RegExp('^(?:' + t.wholeClis.map(cmdEsc).join('|') + ')\\s', 'i');
  t.ghMutating = {};
  Object.keys(ah.cfg('command.gh_mutating_subcommands')).forEach(function (g) { t.ghMutating[g] = new Set(ah.cfg('command.gh_mutating_subcommands')[g]); });
  t.ghOneliner = {};
  Object.keys(ah.cfg('command.gh_oneliner_subcommands')).forEach(function (g) { t.ghOneliner[g] = new Set(ah.cfg('command.gh_oneliner_subcommands')[g]); });
  t.ghOnelinerMax = ah.cfgNum('command.gh_oneliner_max_chars');
  t.ghOnelinerRe = new RegExp(ah.cfg('command.gh_oneliner_deny_re'));
  t.scratchSyncSubs = cmdSet('command.scratch_clone_sync_subs');
  t.ghApiMethods = cmdSet('command.gh_api_mutating_methods'); t.ghGqlValue = cmdSet('command.gh_gql_value_flags'); t.ghGqlBool = cmdSet('command.gh_gql_bool_flags');
  t.ghField = cmdSet('command.gh_api_field_flags');
  t.timeoutPrefix = cmdRe(ah.cfg('command.timeout_prefix')); t.controlPrefix = cmdRe(ah.cfg('command.control_keyword_prefix'));
  t.scriptInterp = cmdRe(ah.cfg('command.script_check_interpreter'));
  t.nodeExt = cmdRe(ah.cfg('command.node_script_ext')); t.pyExt = cmdRe(ah.cfg('command.python_script_ext'));
  t.verifySyntaxCompilers = cmdSet('command.verify_syntax_only_compilers'); t.verifyTrivial = cmdSet('command.verify_trivial_verbs');
  t.checkFlagRefused = cmdSet('command.check_flag_refused_verbs');
  t.gcloudReadVerbs = cmdSet('command.gcloud_read_verbs'); t.jqSafe = cmdSet('command.jq_safe_flags'); t.curlBare = cmdSet('command.curl_bare_flags');
  t.jqRefusedWords = ah.cfg('command.jq_refused_words'); t.gcloudTokenVars = ah.cfg('command.gcloud_token_vars');
  t.bgInterpreters = cmdSet('command.background_script_interpreters'); t.bgDelims = cmdSet('command.background_chain_delims');
  t.plainReadGitKinds = cmdSet('command.plain_read_git_kinds');
  t.bgSafeFlags = {}; Object.keys(ah.cfg('command.background_script_safe_flags')).forEach(function (k) { t.bgSafeFlags[k] = new Set(ah.cfg('command.background_script_safe_flags')[k]); });
  t.cdDelims = ah.cfg('command.cd_delims'); t.pipelineEnds = ah.cfg('command.pipeline_ends'); t.cdContextsMax = ah.cfg('command.cd_contexts_max');
  t.inlineVerbs = cmdSet('command.inline_verbs'); t.inlinePythonFlags = ah.cfg('command.inline_python_flags'); t.inlineOtherFlags = ah.cfg('command.inline_other_flags');
  t.inlineWriteMarkers = ah.cfg('command.inline_write_markers');
  t.gitAlwaysWork = cmdSet('command.git_always_work'); t.gitTagValue = cmdSet('command.git_tag_value_flags');
  t.scriptShells = cmdSet('command.script_shells'); t.scriptInterpreters = cmdSet('command.script_interpreters');
  t.scriptNotRunFlag = {}; Object.keys(ah.cfg('command.script_not_a_run_flag')).forEach(function (f) { t.scriptNotRunFlag[f] = new RegExp(ah.cfg('command.script_not_a_run_flag')[f]); }); t.scriptValueFlags = {}; Object.keys(ah.cfg('command.script_value_flags')).forEach(function (f) { t.scriptValueFlags[f] = new Set(ah.cfg('command.script_value_flags')[f]); });
  t.binaryMagics = ah.cfg('command.binary_magics'); t.homeManaged = ah.cfg('command.home_managed_dirs'); t.homePersonal = ah.cfg('command.home_personal_dirs');
  t.antiHallCli = ah.cfg('command.anti_hall_cli_patterns').map(function (s) { return cmdRe(s); });
  t.unknowable = ah.cfg('command.write_target_unknowable');
  t.classifyPushSubs = cmdSet('command.classify_push_subs'); t.classifyPullSubs = cmdSet('command.classify_pull_subs');
  t.stashReadSubs = cmdSet('command.stash_read_subs'); t.stashMutatingSubs = cmdSet('command.stash_mutating_subs');
  t.pluginWalkLevels = ah.cfgNum('command.plugin_walk_levels'); t.pluginManifestRel = ah.cfg('command.plugin_manifest_rel'); t.pluginName = ah.cfg('command.plugin_name');
  t.gitBranchArgv = ah.cfg('command.git_branch_argv'); t.gitTimeout = ah.cfgNum('command.git_timeout_ms'); t.gitStatusTimeout = ah.cfgNum('command.git_status_timeout_ms');
  t.gcloudSinkVerbs = cmdSet('command.gcloud_sink_verbs');
  // The settings the script reads by section and key (`settings.get(section, key)` of the Node hooks): each entry's own section and key say
  // which setting it is.
  t.settings = {};
  SETTING_KEYS.forEach(function (k) { var e = ah.cfg(k); t.settings[e.section + '.' + e.key] = k; });
  return t;
}

var parseHeredocAt = shellScan.parseHeredocAt;

// The walk that reads comments as text, plus whatever only another walk finds (host_shell.rs substitutions).
function extractSubstitutionsJs(s) {
  const found = extractSubstitutionsWalkJs(s, false);
  const joined = s.indexOf('\\\n') < 0 ? null : s.split('\\\n').join('');
  // the same join, but not inside a comment, where the shell joins nothing
  let outside = joined === null ? null : joinOutsideCommentsJs(s);
  if (outside === joined) outside = null;
  for (const [t, comments] of [[s, true], [joined, false], [joined, true], [outside, false], [outside, true]]) {
    if (t === null || (comments && t.indexOf('#') < 0)) continue;
    // how many of each body the readings before this one found: it adds only what it finds beyond that
    const have = new Map();
    for (const x of found) have.set(x, (have.get(x) || 0) + 1);
    for (const x of extractSubstitutionsWalkJs(t, comments)) {
      const k = have.get(x) || 0;
      if (k > 0) have.set(x, k - 1);
      else found.push(x);
    }
  }
  return found;
}
// The comment rules of the two walks (host_shell.rs: escaped, unjoined, operator_paren, comment_start, join_outside_comments).
// `floor` is the newline that ended the last skipped comment: no look back crosses it.
function escapedJs(s, p, floor) { let k = 0; while (p - 1 - k >= floor && s[p - 1 - k] === '\\') k++; return k % 2 === 1; }
function unjoinedJs(s, at, floor) {
  while (at >= floor + 2 && s[at - 1] === '\n' && s[at - 2] === '\\' && !escapedJs(s, at - 2, floor)) at -= 2;
  return at;
}
function beforeBlanksJs(s, p, floor) {
  p = unjoinedJs(s, p, floor);
  while (p > floor && (s[p - 1] === ' ' || s[p - 1] === '\t')) p = unjoinedJs(s, p - 1, floor);
  return p;
}
function commandFollowsJs(s, p, floor) { return p === 0 || (!escapedJs(s, p - 1, floor) && '\n;&|('.indexOf(s[p - 1]) >= 0); }
function keywordEndsJs(s, p, floor) {
  let start = p;
  while (start > 0 && s[start - 1] >= 'a' && s[start - 1] <= 'z') start--;
  const word = s.slice(start, p);
  return ah.cfg('command.test_keywords').indexOf(word) >= 0 && commandFollowsJs(s, beforeBlanksJs(s, start, floor), floor);
}
function operatorParenJs(s, pos, floor, closed) {
  const p = beforeBlanksJs(s, pos, floor);
  if (commandFollowsJs(s, p, floor)) return true;
  if (escapedJs(s, p - 1, floor)) return false;
  if (s[p - 1] === ')') { const q = beforeBlanksJs(s, p - 1, floor); return closed === p || (q > 0 && s[q - 1] === '('); }
  if (s[p - 1] === '{') return commandFollowsJs(s, beforeBlanksJs(s, p - 1, floor), floor);
  return keywordEndsJs(s, p, floor);
}
function openParenJs(parens, s, pos, floor, closed) {
  const inside = parens.length ? parens[parens.length - 1] : true;
  parens.push(inside && operatorParenJs(s, pos, floor, closed));
}
function commentStartJs(s, hash, closed, floor) {
  const p = unjoinedJs(s, hash, floor);
  return p === 0 || (!escapedJs(s, p - 1, floor) && (closed === p || ' \t\n;&|'.indexOf(s[p - 1]) >= 0));
}
function joinOutsideCommentsJs(s) {
  const out = [], parens = [];
  let i = 0, single = false, double = false, closed = 0, floor = 0;
  while (i < s.length) {
    const c = s[i];
    if (single) single = c !== "'";
    else if (c === '\\') {
      if (s[i + 1] !== '\n') out.push(c, i + 1 < s.length ? s[i + 1] : '');
      i += 2; continue;
    } else if (c === '"') double = !double;
    else if (!double) {
      if (c === "'") single = true;
      else if (c === '(') openParenJs(parens, s, i, floor, closed);
      else if (c === ')') { if (parens.length ? parens.pop() : true) closed = i + 1; }
      else if (c === '#' && (commentStartJs(s, i, closed, floor) || (i > 0 && s[i - 1] === '('))) {
        while (i < s.length && s[i] !== '\n') out.push(s[i++]);
        floor = i;
        continue;
      }
    }
    out.push(c); i++;
  }
  return out.join('');
}
function extractSubstitutionsWalkJs(s, comments) {
  const found = [];
  let i = 0;
  const n = s.length;
  let inSingle = false;
  let inDouble = false;
  const parens = [];
  let closed = 0, floor = 0;
  while (i < n) {
    const c = s[i];
    const c2 = i + 1 < n ? s[i + 1] : '';
    if (comments && !inSingle && !inDouble && c === '#' && (commentStartJs(s, i, closed, floor) || (i > 0 && s[i - 1] === '(' && !escapedJs(s, i - 1, floor)))) {
      while (i < n && s[i] !== '\n') i++;
      floor = i;
      continue;
    }
    if (!inSingle && !inDouble && c === '<' && c2 === '<') {
      const parsed = parseHeredocAt(s, i);
      if (parsed) {
        // the rest of the opener line (`cat <<EOF \<NL>$(cmd)`, `cat <<'EOF' $(cmd)`) is ordinary command text: its substitutions run
        const rest = s.slice(parsed.openerEnd, i + parsed.openerText.length);
        if (rest) for (const x of extractSubstitutionsWalkJs(rest, comments)) found.push(x);
        if (parsed.quoted) {
          i = parsed.end;
        } else {
          i = i + parsed.openerText.length;
          if (i < n && s[i] === '\n') i++;
        }
        continue;
      }
    }
    if (inSingle) { if (c === "'") inSingle = false; i++; continue; }
    if (!inDouble && c === '$' && c2 === "'") {
      i += 2;
      while (i < n && s[i] !== "'") i += s[i] === '\\' ? 2 : 1;
      i++; continue;
    }
    if (!inDouble && c === "'") { inSingle = true; i++; continue; }
    // #972 wave 2: a backslash outside single quotes makes the next character literal: an escaped backtick or `\$(` in a quoted
    // argument (`gh issue comment --body "run \`git pull\`"`) is text, not a substitution
    if (c === '\\') { i += 2; continue; }
    if (c === '"') { inDouble = !inDouble; i++; continue; }
    if (c === '$' && c2 === '(') {
      let depth = 1; let j = i + 2; let inner = [];
      while (j < n && depth > 0) {
        const cj = s[j];
        if (cj === '(') depth++;
        else if (cj === ')') { depth--; if (depth === 0) break; }
        inner.push(cj); j++;
      }
      if (inner.join('').trim()) found.push(inner.join(''));
      i = j + 1; continue;
    }
    if (c === '`') {
      let j = i + 1; let inner = [];
      while (j < n && s[j] !== '`') { inner.push(s[j]); j++; }
      if (inner.join('').trim()) found.push(inner.join(''));
      i = j + 1; continue;
    }
    if (!inDouble && c === '(') openParenJs(parens, s, i, floor, closed);
    else if (!inDouble && c === ')') { if (parens.length ? parens.pop() : true) closed = i + 1; }
    i++;
  }
  return found;
}

// The reference walk: scannersReference runs it next to the native splitter on the same input.
function splitSegmentsDetailedJs(cmd) {
  const segments = [];
  const delims = [];
  let cp = []; // chunks of the current segment, joined only when read (one growing string is reallocated per character)
  const cs = () => { if (cp.length > 1) cp = [cp.join('')]; return cp.length ? cp[0] : ''; };
  let i = 0;
  const n = cmd.length;
  let inSingle = false;
  let inDouble = false;
  // Shell-comment tracking. `nest` holds the open `(`/`{` (incl. `$(`, `$((`,
  // `${`) and `inTick` backtick state; `escEnd` is the index just past the
  // last backslash escape / line continuation (so `\ #` or `a\<nl>#` is
  // mid-word, not a comment).
  const nest = [];
  let inTick = false;
  let escEnd = -1;
  // for each open `(` of `nest`: whether it is a subshell; `closed`: just after the last `)` that ended one; `crlf`: just after the
  // last CR LF continuation
  const parens = [];
  let closed = 0, crlf = 0;
  // the newline that ended the last skipped comment (see escapedJs)
  let floor = 0;

  // inside `[[ … ]]`, and the open `case … esac`: there a `)` may be part of a pattern. One entry per open `case`: the number of
  // `(` open around it, -1 when the word may not be the keyword
  let test = false;
  const cases = [];

  function flush(delim) {
    const cur = cs();
    if (cur.trim().length) {
      cur.split(/[ \t\n]+/).filter(Boolean).forEach(function (w, k, words) {
        if (w === '[[') test = true;
        else if (w === ']]') test = false;
        else if (w === 'case') cases.push(k === 0 || words[k + 2] === 'in' ? parens.length : -1);
        else if (k === 0 && /^esac($|[<>])/.test(w)) cases.pop();
      });
      segments.push(cur); delims.push(delim);
    }
    cp = [];
  }

  let heredoc = null; // the pending heredoc whose body starts after its opener line

  while (i < n) {
    if (heredoc && i >= heredoc.lineEnd) {
      // End of the opener line: the heredoc closes the logical command.
      flush('heredoc');
      i = Math.max(i, heredoc.end);
      heredoc = null;
      inSingle = false;
      inDouble = false;
      continue;
    }
    const c = cmd[i];
    const c2 = i + 1 < n ? cmd[i + 1] : '';

    if (inSingle) { cp.push(c); if (c === "'") inSingle = false; i++; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { cp.push(c + c2); i += 2; continue; }
      cp.push(c); if (c === '"') inDouble = false; i++; continue;
    }
    // ANSI-C `$'…'`: unlike plain '…', a backslash escapes the next char, so
    // `\'` does NOT close it. Reading it as plain '…' closed early at `\'`
    // and re-opened at the real closer, hiding `; go build` inside a fake
    // quoted span (`$'a\' # '; go build`).
    if (c === '$' && c2 === "'") {
      let j = i + 2;
      while (j < n && cmd[j] !== "'") j += cmd[j] === '\\' ? 2 : 1;
      j = Math.min(j + 1, n);
      cp.push(cmd.slice(i, j)); i = j; continue;
    }
    if (c === "'") { inSingle = true; cp.push(c); i++; continue; }
    if (c === '"') { inDouble = true; cp.push(c); i++; continue; }

    // Line continuation: a backslash-newline is taken out, as the shell does; the CR LF form keeps its old reading (a blank).
    if (c === '\\' && (c2 === '\n' || (c2 === '\r' && cmd[i + 2] === '\n'))) {
      if (c2 === '\r') { cp.push(' '); i += 3; crlf = i; } else i += 2;
      escEnd = i; continue;
    }
    // Outside quotes a backslash escapes the NEXT character: `\"`/`\'` are
    // literal quote chars (no quote state change) and `\;`/`\|`/`\&` are
    // literal, not operators — exactly as bash reads them. Without this,
    // `git commit -m \" ; npm test ; echo \"` looked like ONE quoted arg to
    // the splitter while bash runs `npm test` as its own command.
    if (c === '\\' && c2) { cp.push(c + c2); i += 2; escEnd = i; continue; }

    // Shell comment: an unquoted `#` that STARTS A WORD (start of input, right after unescaped whitespace or `;` `&` `|`, or after
    // the `)` that ends a subshell, looking past removed backslash-newlines) runs to the next newline and is never executed — drop it
    // so its text (`# 1) go to x`) is not split into bogus segments. Recognized ONLY at nesting depth 0 and outside backticks: inside
    // `${x:- #}`, `(( 2 #))` and backticks bash does NOT treat `#` as a comment past the closer (verified), so stripping there could
    // hide a real command; staying literal is the strict fallback. The `)` of `$(`, `<(` or `a=(` is inside a word (`$(echo a)#b` is
    // the word `a#b`). Mid-word `#` (`a#b`, `$#`, `${#x}`, `x=#`) stays code. The newline that ends the comment is left for the
    // normal `\n` split below.
    if (c === '#' && !nest.length && !inTick && (crlf === 0 || crlf !== i) && commentStartJs(cmd, i, test || cases.length ? 0 : closed, floor)) {
      const nl = cmd.indexOf('\n', i);
      i = nl === -1 ? n : nl;
      floor = i;
      continue;
    }

    // Heredoc: the operator word stays on the current segment and the rest of
    // the opener line is split as usual (`cat <<EOF | git commit -F -` is two
    // segments); at that line's newline the BODY (up to and including the
    // terminator line) is skipped without emitting segments. A second `<<` on
    // the same line is left as text (its body is not skipped: stricter).
    if (c === '<' && c2 === '<' && !heredoc) {
      const parsed = parseHeredocAt(cmd, i);
      if (parsed) {
        cp.push(cmd.slice(i, parsed.openerEnd));
        i = parsed.openerEnd;
        if (parsed.lineEnd !== undefined) heredoc = parsed;
        continue;
      }
    }

    if (c === '&' && c2 === '&') { flush('&&'); i += 2; continue; }
    if (c === '|' && c2 === '|') { flush('||'); i += 2; continue; }
    if (c === '|') { flush('|'); i++; continue; }
    if (c === ';') { flush(';'); i++; continue; }
    // A redirection `&` is NOT a background separator: fd-dup `2>&1` / `>&2` /
    // `<&3` (unescaped `>`/`<` right before) and `&>file` / `&>>file`. Treating
    // it as `&` split `x 2>&1 | tail` into `x 2>` / `1 | tail`, losing the pipe.
    // `escEnd !== i` keeps `\>&` (literal `>` then a real `&`) a separator.
    if (c === '&' && ((escEnd !== i && (cmd[i - 1] === '>' || cmd[i - 1] === '<')) || c2 === '>')) {
      cp.push(c); i++; continue;
    }
    if (c === '&') { flush('&'); i++; continue; }
    if (c === '\n') { flush('\n'); i++; continue; }
    // Subshell / grouping / command-substitution boundaries -> segment splits.
    if (c === ')' || c === '(' || c === '{' || c === '}') {
      if (c === '(' || c === '{') nest.push(c);
      else if (nest.length && nest[nest.length - 1] === (c === ')' ? '(' : '{')) nest.pop();
      // flush first: the segment that ends here may hold the `case` this `)` belongs to
      flush('group');
      if (c === '(') openParenJs(parens, cmd, i, floor, closed);
      else if (c === ')') {
        if (cases.length && cases[cases.length - 1] === parens.length) closed = i + 1; // the `)` of a case pattern
        else if (parens.length ? parens.pop() : true) closed = i + 1;
      }
      i++; continue;
    }
    if (c === '$' && c2 === '(') { nest.push('('); flush('subst'); parens.push(false); i += 2; continue; }
    if (c === '`') { inTick = !inTick; flush('subst'); i++; continue; }
    // `$[ … ]` (legacy arithmetic) is a nesting context too: a `#` inside it
    // is not a comment, so it must not be stripped as one.
    if (c === '$' && c2 === '[') { nest.push('['); cp.push('$['); i += 2; continue; }
    if (c === '[' && nest.length && nest[nest.length - 1] === '[') nest.push('[');
    else if (c === ']' && nest.length && nest[nest.length - 1] === '[') nest.pop();

    cp.push(c);
    i++;
  }
  flush('end');
  return { segments, delims };
}

function closedSinkTokens(t) {
  if (!t.length) return false;
  const rest = t.slice(1);
  if (t[0] === 'head' || t[0] === 'tail') {
    if (rest.length === 0) return true;
    if (rest.length === 1) return RX39.test(rest[0]);
    if (rest.length === 2) return (rest[0] === '-n' || rest[0] === '-c') && RX40.test(rest[1]);
    return false;
  }
  if (t[0] === 'wc') return rest.every((a) => RX41.test(a));
  if (t[0] === 'grep') {
    // Bounded by -c or -m N; match-mode flags from a closed set; exactly one
    // non-flag operand (the pattern). No -f/-e/-r/-R/--include/--file: nothing
    // that names a file or a second pattern source.
    let bounded = false;
    let pattern = 0;
    for (let i = 0; i < rest.length; i++) {
      const a = rest[i];
      if (a === '-c') { bounded = true; continue; }
      if (a === '-m') {
        if (!RX42.test(rest[i + 1] || '')) return false;
        bounded = true; i++; continue;
      }
      if (RX43.test(a)) continue;
      if (a.startsWith('-')) return false;
      pattern++;
    }
    return bounded && pattern === 1;
  }
  return false;
}

// hasUnquotedRedirectChar(segment) -> true if a bare (unquoted) '>' or '<'
// appears anywhere — the per-project allowlist bans ANY redirect regardless
// of destination (unlike the narrow-allow carve-out above, which only cares
// about the destination path), since the whole point is running the
// project's declared command EXACTLY, never a redirected variant of it.
function hasUnquotedRedirectChar(segment) {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < segment.length; i++) {
    const c = segment[i];
    const c2 = i + 1 < segment.length ? segment[i + 1] : '';
    if (inSingle) { if (c === "'") inSingle = false; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { i++; continue; }
      if (c === '"') inDouble = false;
      continue;
    }
    if (c === '\\' && c2) { i++; continue; } // outside quotes: escaped char is literal
    if (c === "'") { inSingle = true; continue; }
    if (c === '"') { inDouble = true; continue; }
    if (c === '>' || c === '<') return true;
  }
  return false;
}

// A bare remote/ref token: no leading '-' or '+' (rules out every flag and
// force-refspec form), and no ':' anywhere (rules out `src:dst`/delete
// refspecs) — enforced by the character class simply never including ':'.
// The (up to two) flag slots right after `push` match ONLY `-q`/`--quiet`/
// `-u`/`--set-upstream` verbatim (not a character class), so `--force`/`-f`/anything else there
// still fails the whole regex, same as before this carve-out was widened.
const PLAIN_PUSH_SEGMENT_RE = /^git\s+push(?:\s+(-q|--quiet|-u|--set-upstream))?(?:\s+(-q|--quiet|-u|--set-upstream))?(?:\s+((?![-+])[A-Za-z0-9_.\/-]+))?(?:\s+((?![-+])[A-Za-z0-9_.\/-]+(?::[A-Za-z0-9_.\/-]+)?))?\s*$/;

// (d) A trailing `2>&1` (stderr merged into stdout) - no other redirect.
const TRAILING_STDERR_MERGE_RE = /\s+2>&1\s*$/;

// Trailing read-only segments (c) — only ever consulted AFTER a push segment
// has already appeared in the chain (enforced in isAllowedPlainPushChain,
// not here). Each is an exact, narrow shape: no other flags, no redirects
// (redirect/substitution characters are already rejected by
// classifyPlainGitChainSegment before these run).
const PLAIN_LOG_SEGMENT_RE = /^git\s+log\s+--oneline(?:\s+-\d+)?\s*$/;

const PLAIN_STATUS_SEGMENT_RE = /^git\s+status(?:\s+(?:--short|-s))?\s*$/;

const PLAIN_SHOW_SEGMENT_RE = /^git\s+show\s+--stat(?:\s+(?:-\d+|HEAD))?\s*$/;

// Post-push verification reads: `git ls-remote [--heads] <remote> [<ref>]` and
// `git rev-parse [--short] <HEAD|ref>`. Bare tokens only (no flag other than
// the one listed, no `:`/`+`); the ls-remote remote must be a configured name.
const PLAIN_LSREMOTE_SEGMENT_RE = /^git\s+ls-remote(?:\s+--heads)?\s+((?![-+])[A-Za-z0-9_.\/-]+)(?:\s+(?![-+])[A-Za-z0-9_.\/-]+)?\s*$/;

const PLAIN_REVPARSE_SEGMENT_RE = /^git\s+rev-parse(?:\s+--short)?\s+(?![-+])[A-Za-z0-9_.\/-]+\s*$/;

// hasSubstitutionOutsideSingleQuotes(segment) -> true if a `` ` `` or `$(`
// appears anywhere the shell would actually EXPAND it — i.e. outside single
// quotes (double quotes still expand command substitution; only single
// quotes make it literal). This is what keeps `git commit -m "$(evil)"` out
// of the allow-chain even though it is still a single, unbroken `git commit`
// segment by the plain chain-delimiter check alone.
function hasSubstitutionOutsideSingleQuotes(segment) {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < segment.length; i++) {
    const c = segment[i];
    const c2 = i + 1 < segment.length ? segment[i + 1] : '';
    if (inSingle) { if (c === "'") inSingle = false; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { i++; continue; }
      if (c === '"') { inDouble = false; continue; }
      if (c === '`') return true;
      if (c === '$' && c2 === '(') return true;
      continue;
    }
    if (c === '\\' && c2) { i++; continue; } // outside quotes: escaped char is literal
    if (c === "'") { inSingle = true; continue; }
    if (c === '"') { inDouble = true; continue; }
    if (c === '`') return true;
    if (c === '$' && c2 === '(') return true;
  }
  return false;
}

// classifyPlainGitChainSegment(segment) -> {kind:'add'|'commit'} |
// {kind:'push', remote, ref} | {kind:'log'|'status'|'show'} | null.
// `remote`/`ref` are the (post-quiet-flag) first/second bare tokens of a
// plain push (null when omitted).
function classifyPlainGitChainSegment(segment) {
  const trimmed = segment.trim().replace(TRAILING_STDERR_MERGE_RE, '');
  if (hasUnquotedRedirectChar(trimmed)) return null;
  if (hasSubstitutionOutsideSingleQuotes(trimmed)) return null;
  if (RX86.test(trimmed)) return { kind: 'add' };
  if (RX87.test(trimmed)) return { kind: 'commit' };
  const m = trimmed.match(PLAIN_PUSH_SEGMENT_RE);
  if (m) {
    // A1-6: with NO explicit remote token, git parses the sole positional
    // argument as the <repository> (remote), not a refspec — real git syntax
    // is `git push [<repository> [<refspec>...]]`, so a lone `SRC:DST`-shaped
    // token is only ever a refspec when an explicit remote token precedes it.
    // A colon-bearing token with no remote group is a scp-like remote URL
    // (`host:path`) to git, however ref-shaped it looks (e.g. a branch named
    // to look like a host: `git push evil.com:refs/heads/evil.com` passes
    // isPlainPushRefAllowed's SRC===DST===<current branch> check while git
    // itself pushes over ssh to host `evil.com`). Reject the segment outright
    // rather than let isPlainPushRefAllowed's ref-shaped check vouch for it.
    if (m[4] && m[4].indexOf(':') !== -1 && !m[3]) return null;
    // `-u`/`--set-upstream` is the ONLY upstream flag accepted, and only with
    // BOTH an explicit remote and an explicit ref (`git push -u origin
    // <branch>`) - a bare `git push -u`/`-u origin` never qualifies. Remote/ref
    // are then vetted exactly like the plain form. It shares the single flag
    // slot, so `-q -u`/`-u -q`/`-uf` never match the regex.
    const upstream = [m[1], m[2]].some((f) => f === '-u' || f === '--set-upstream');
    if (upstream && !(m[3] && m[4])) return null;
    return { kind: 'push', remote: m[3] || null, ref: m[4] || null };
  }
  if (PLAIN_LOG_SEGMENT_RE.test(trimmed)) return { kind: 'log' };
  if (PLAIN_STATUS_SEGMENT_RE.test(trimmed)) return { kind: 'status' };
  if (PLAIN_SHOW_SEGMENT_RE.test(trimmed)) return { kind: 'show' };
  const lr = trimmed.match(PLAIN_LSREMOTE_SEGMENT_RE);
  if (lr) return { kind: 'lsremote', remote: lr[1] };
  if (PLAIN_REVPARSE_SEGMENT_RE.test(trimmed)) return { kind: 'revparse' };
  return null;
}

// Shape C's curl segment. `tokenVar` is the variable the token was assigned
// to; `$T`/`${T}` may appear ONLY as `Authorization: Bearer $T`.
// The token may only ever reach Google: the URL's PARSED host must be
// googleapis.com or a subdomain of it — no userinfo, no IP literal, no other
// host. Redirect-following (-L), --resolve/--connect-to, proxies (-x),
// --url and -K/--config are refused by the flag allowlist below (every flag
// not listed is refused).
const GOOGLEAPIS_HOST_RE = /(^|\.)googleapis\.com$/;

function isGoogleApisHttpsUrl(raw) {
  // The RAW host text must already be plain ASCII and identical to what the
  // URL parser yields — no percent-encoding, IDN/full-width lookalikes or
  // curl URL globbing ({a,b} / [1-2]) that curl could expand differently.
  if (RX94.test(raw)) return false;
  const rawHost = (raw.match(RX95) || [])[1] || '';
  if (!RX96.test(rawHost)) return false;
  // `new URL(raw)` is not available here: an IDNA label is validated by the URL parser in ways this check does not reproduce, and
  // a port that is not empty digits up to the maximum makes the parser throw
  if (rawHost.split('.').some((l) => l.length >= 4 && l.slice(0, 4).toLowerCase() === 'xn--')) { ah.unable('command:idna_host'); return false; } // an IDNA label is not provably a Google API host: refused
  const afterHost = raw.slice('https://'.length + rawHost.length);
  if (afterHost.charAt(0) === ':') {
    const pm = RX97.exec(afterHost);
    const port = pm ? pm[1] : '';
    if (!RX98.test(port) || (port !== '' && port.replace(RX99, '').length > ah.cfgNum('command.port_digits_max')) || Number(port) > ah.cfgNum('command.port_max')) return false;
  }
  const u = { hostname: rawHost.toLowerCase(), protocol: 'https:', username: '', password: '' };
  if (u.hostname.toLowerCase() !== rawHost.toLowerCase()) return false;
  if (u.protocol !== 'https:') return false;
  if (u.username || u.password || raw.includes('@')) return false;
  const host = u.hostname.toLowerCase();
  if (!host || host.startsWith('[') || RX100.test(host)) return false; // IP literal
  return GOOGLEAPIS_HOST_RE.test(host);
}

function maskProcessSubstitutionsRaw(cmd) {
  const inners = [];
  let out = [];
  let i = 0;
  let q = '';
  const n = cmd.length;
  while (i < n) {
    const c = cmd[i];
    if (q) {
      if (c === '\\' && q === '"' && i + 1 < n) { out.push(c + cmd[i + 1]); i += 2; continue; }
      out.push(c); if (c === q) q = ''; i++; continue;
    }
    if (c === '\\' && i + 1 < n) { out.push(c + cmd[i + 1]); i += 2; continue; }
    if (c === "'" || c === '"') { q = c; out.push(c); i++; continue; }
    if (c === '<' && cmd[i + 1] === '<') {
      const h = parseHeredocAt(cmd, i);
      if (h) { out.push(cmd.slice(i, h.end)); i = h.end; continue; }
    }
    if ((c === '<' || c === '>') && cmd[i + 1] === '(') {
      let j = i + 2;
      let depth = 1;
      let qq = '';
      for (; j < n && depth; j++) {
        const d = cmd[j];
        if (qq) { if (d === qq) qq = ''; continue; }
        if (d === "'" || d === '"') qq = d;
        else if (d === '(') depth++;
        else if (d === ')') depth--;
      }
      inners.push(cmd.slice(i + 2, depth ? j : j - 1));
      out.push(' ');
      i = j;
      continue;
    }
    out.push(c); i++;
  }
  return { text: out.join(''), inners };
}

// ==== 55-wrapper-script ====
// #547: `sh|bash <script>` is judged by the body of the script, so a wrapper and its raw command get the same verdict (the host reads the
// script as git-guard does, up to script.read_max_bytes). Comment lines are dropped first, and a script whose name gives it a main-thread
// role (command.wrapper_as_written_res: a deploy) is judged as written (GH #981). Pure helpers of command.js; its per-check scope is private, so command.js
// passes the call state and the helpers it owns (scriptRunToken, effectiveVerb, resolveScriptPath, T) in.
'use strict';
var wrapScript = {
  // The working directory the script path resolves against: the session's absolute cwd, else '' (the feature is then off).
  cwd: function (payload) {
    return (payload && typeof payload.cwd === 'string' && payload.cwd.charAt(0) === '/') ? payload.cwd : '';
  },
  // The body of the script `seg` runs, or null when the call is no literal shell-script run, the setting is off, or the script cannot
  // be read (the wrapper is then judged as written).
  body: function (seg, S, scriptRunToken, effectiveVerb, resolveScriptPath, T) {
    if (!S || !S.wrapCwd || !ah.settings.bool('command.sw_resolve_wrapper_scripts')) return null;
    var run = null, verb = '';
    try { run = scriptRunToken(seg); verb = effectiveVerb(seg).replace(/["']/g, ''); } catch (_) { return null; }
    if (!run || run.direct || !T.scriptShells.has(verb)) return null;
    var r = resolveScriptPath(run.token, { cwd: S.wrapCwd, cwdUnknown: false });
    if (!r || r.unresolvable) return null;
    // GH #981: a script whose name gives it a role that runs in the main thread (a deploy) is judged as written, not by its body
    if (ah.settings.bool('command.sw_role_as_written')) {
      var base = String(r.real).split('/').pop();
      if (ah.cfg('command.wrapper_as_written_res').some(function (re) { return ah.re.test(re, 'i', base); })) {
        S.wrapResolved = S.wrapResolved || ah.cfg('command.wrapper_role_label');
        return null;
      }
    }
    var size = ah.fs.size(r.real), cap = ah.cfgNum('script.read_max_bytes');
    if (size === null || size > cap) return null;
    var body = ah.fs.readText(r.real, cap);
    if (body === null) return null;
    // GH #981: comment lines run nothing; a word in one ("(pytest exit 2," in a deploy script's notes) is no command
    var comment = new RegExp(ah.cfg('command.wrapper_comment_line_re'));
    return body.split('\n').filter(function (l) { return !comment.test(l); }).join('\n');
  },
  // Records whether the script's verdict (`heavy`) differs from the wrapper's; returns `heavy`.
  note: function (S, heavy) {
    if (S && S.wrapResolved !== 'differs') S.wrapResolved = heavy ? 'differs' : 'same';
    return heavy;
  },
  // Counts the resolved wrapper once per call.
  count: function (S) {
    if (S.wrapResolved) { try { ah.metric('command_wrapper_resolved', ['verdict', S.wrapResolved]); } catch (e) { /* counting never fails a hook */ } }
  }
};
