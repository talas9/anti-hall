// check = "tasklist-guard" (Stop; mirrors hooks/tasklist-guard.js). Blocks a Stop when real work was done and was not tracked as tasks,
// a task is stalled in progress, or the per-session progress file is missing or stale. Answers every Stop as Node does: the quiet
// ones with the file effects Node has there (the progress directory made, the progress and history indexes kept, the one
// resume-verification nudge and its marker), the plan-mode advisory, and the block itself with its loop state, dedupe and cap,
// handover advisories, stop-policy budget, acknowledgement and Jev consult. The task part of the transcript pass is the engine's
// (ah.transcript.tasks, variant scan); the work counting is wd (lib/60-guards.js (72-workdetect)). Nothing is handed back to Node: a case this
// script cannot model exactly (a form only V8 reads, a cut through a surrogate pair, a relative working directory) is counted
// (native_unable at `tasklist-guard.*`) and decided natively before the first effect, towards the same block or a stricter one when
// the unreadable part is the evidence for a block, and towards a quiet Stop when it is the evidence of a stall. The fixed stderr notes
// pass the advisory gate (once per session, again after N calls). Keys and texts: task_guards.toml and agent_controls.toml
// (tasklist_guard.*, workdetect.*, taskkit.*), advisory.toml.
'use strict';

function tlN(k) { return ah.cfgNum('tasklist_guard.' + k); }
function tlT(k) { return ah.cfg('tasklist_guard.' + k); }

// `sanitizeReason(s)`: controls become spaces (newlines survive), runs of blanks collapse, blanks around a newline go, the text is
// trimmed and cut with an ellipsis; a cut through a surrogate pair drops the half pair.
function tlSanitize(s) {
  var t = s.replace(/[\x00-\x09\x0b-\x1f\x7f-\x9f]/g, ' ').replace(/[ \t]+/g, ' ').replace(/ ?\n ?/g, '\n').trim();
  var max = tlN('reason_max');
  if (t.length > max) {
    var cut = t.slice(0, max), last = cut.charCodeAt(cut.length - 1);
    if (last >= 0xd800 && last <= 0xdbff) { ah.unable('tasklist-guard:sanitize_pair_cut'); cut = cut.slice(0, -1); }
    return cut.replace(/\s+$/, '') + '…';
  }
  return t;
}

function tlJoin(root, segs) { return root + '/' + segs.join('/'); }

// `maintainSessionIndex(root, date, sid, kind)`: one line per session in <root>/.anti-hall/<kind>/INDEX.md, unless the index already
// mentions the session.
function tlIndex(root, date, sid, kind) {
  var rel = ah.cfg('paths.base_dir') + '/' + kind + '/' + ah.cfg('task_lifecycle_log.index_file');
  var f = jx.read(root + '/' + rel);
  if (f.text !== undefined && f.text.indexOf(sid) >= 0) return;
  if (f.big || f.unreadable) return; // an index that could not be read may name the session already
  var sep = ah.cfg('task_lifecycle_log.separator');
  try { ah.state.op(root, 'append', rel, '- ' + date + sep + sid + sep + '[' + kind + '](../' + date + '/' + sid + '.md)\n'); } catch (e) { /* every failure stops quietly */ }
}

// `sessionProjectRoot(cwd)` for a checkout the cheap resolver cannot classify (nested in another repository, a submodule, a work tree set
// by core.worktree): the outermost superproject work tree, else the checkout itself; the home itself is never a project. null when the
// full resolver cannot answer exactly either.
function tlSessionRoot(cwd, home) {
  if (cwd.charAt(0) !== '/') return null;
  var c = ah.repo.context(cwd, true);
  if (c.unsure) return null;
  var top = typeof c.root === 'string' && c.root !== '' ? c.root : null, realHome = ah.fs.realpath(home);
  return top !== null && top !== (realHome === null ? home : realHome) ? top : cwd;
}

function tlFresh(ts, lastWork, freshMs, now) {
  if (!isFinite(ts) || ts <= 0) return false;
  if (lastWork > 0) return lastWork <= ts + tlN('fresh_grace_ms');
  return now - ts <= freshMs;
}

// The tool uses inside an entry (`collectToolUses`).
function tlToolUses(node, out) {
  if (node === null || typeof node !== 'object' || Array.isArray(node)) return;
  if (node.type === 'tool_use' && node.name) out.push(node);
  var keys = ah.cfg('taskstate.tools_collect_keys');
  for (var i = 0; i < keys.length; i++) {
    var v = node[keys[i]];
    if (Array.isArray(v)) v.forEach(function (it) { tlToolUses(it, out); });
    else if (v !== null && typeof v === 'object') tlToolUses(v, out);
  }
}

// Remember what one counted action touched (the project-relative path of a file, or a task's id and subject) so the block can name it;
// only the first few are kept. A label over the cap keeps its END (the file name), behind the ellipsis.
function tlName(out, label, tail) {
  if (!out.names) out.names = [];
  out.nameTotal = (out.nameTotal || 0) + 1;
  if (out.names.length >= tlN('counted_max')) return;
  out.names.push(tlLabel(label, tlN('counted_label_max'), tail));
}

function tlLabel(label, max, tail) {
  var l = String(label).replace(/\s+/g, ' ').trim(), el = tlT('counted_ellipsis');
  if (l.length <= max) return l;
  return tail ? el + l.slice(l.length - max) : l.slice(0, max) + el;
}

// `commandWritesToPath(cmd, target)`: a redirect whose target is exactly `target`, or a tee, cp or mv whose last argument is.
function tlWritesTo(cmd, target) {
  if (!target) return false;
  var m = /(?<![0-9&])>{1,2}(?!&)\s*("[^"]*"|'[^']*'|\S+)/.exec(cmd);
  if (m) {
    var raw = m[1].replace(/^["']/, '').replace(/["']$/, '');
    if (raw === target) return true;
  }
  var t = /\b(?:tee|cp|mv)\b[^;&|\n]*/.exec(cmd);
  if (!t) return false;
  var parts = t[0].split(/\s+/).filter(function (x) { return x && x.charAt(0) !== '-'; });
  return parts.length > 0 && parts[parts.length - 1] === target;
}

// The work count with guards.tasklistCountFiles off (the count before GH #794): every Edit/Write counts, and so does every Bash command
// that looks like a file change (wd.counted), named by the command segment.
function tlCountUseLegacy(tu, ts, out, progressAbs, cx) {
  var name = typeof tu.name === 'string' ? tu.name : '';
  if (ah.cfg('workdetect.mutating_tools').indexOf(name) >= 0) {
    var fp = tu.input && typeof tu.input.file_path === 'string' ? tu.input.file_path : '';
    if (wd.counted(tu, cx)) { out.work++; tlName(out, fp.slice(fp.lastIndexOf('/') + 1), false); if (ts !== null && ts > out.lastWork) out.lastWork = ts; }
    if (progressAbs && ts !== null && fp === progressAbs && ts > out.lastProgressWrite) out.lastProgressWrite = ts;
  } else if (name === 'Bash') {
    var cmd = tu.input && typeof tu.input.command === 'string' ? tu.input.command : '';
    if (wd.counted(tu, cx)) { out.work++; tlName(out, wd.workSegment(cmd), false); if (ts !== null && ts > out.lastWork) out.lastWork = ts; }
    if (progressAbs && ts !== null && cmd && wd.bashWork(wd.neutralize(cmd)) && tlWritesTo(cmd, progressAbs) && ts > out.lastProgressWrite) out.lastProgressWrite = ts;
  }
}

// The file a tool use writes, as an absolute path: null when it names none or a relative one has no working directory.
function tlAbs(fp, cx) {
  if (!fp) return null;
  if (fp.charAt(0) === '/') return ah.path.resolveAbs(fp);
  if (!cx.cwd) { ah.unable('workdetect:relative_no_cwd'); return null; }
  return ah.path.resolve(cx.cwd, fp);
}

// One counted file: the work count is the number of DISTINCT project files written (GH #794), the time of the newest write is kept.
function tlNote(out, abs, ts, cx) {
  if (ts !== null && ts > out.lastWork) out.lastWork = ts;
  if (!out.seen) out.seen = Object.create(null);
  if (out.seen[abs] === true) return;
  out.seen[abs] = true;
  out.work++;
  tlName(out, cx.root && wd.isUnder(abs, cx.root) && abs !== cx.root ? abs.slice(cx.root.length + 1) : abs, true);
}

// One write the count cannot name (`patch`, `git apply`, an unknown variable): ONE unknown project file per command segment that runs, never
// merged with an earlier identical one (the same `git stash pop` run twice changed files twice), named by the command.
function tlNoteUnknown(out, seg, ts) {
  if (ts !== null && ts > out.lastWork) out.lastWork = ts;
  out.work++;
  tlName(out, tlUnknownLabel(seg), false);
}

// What the block calls a write the count cannot name: the command word (and a git subcommand), never the raw command string, which can hold
// paths, flags and secrets and is not a file.
function tlUnknownLabel(seg) {
  var words = wd.words(seg).words, i = 0;
  while (i < words.length && /^[A-Za-z_]\w*=/.test(words[i])) i++;
  var verb = i < words.length ? words[i].slice(words[i].lastIndexOf('/') + 1) : '';
  if (verb === 'git' && i + 1 < words.length) verb = [verb, words[i + 1]].join(' ');
  return text.render(tlT('counted_unknown'), { verb: verb === '' ? tlT('counted_unknown_verb') : verb });
}

// One tool use of the work count: `tu` is {name, input: {file_path, command}} (the fields the count reads), `ts` its entry's time in ms
// or null; updates `out` ({work, lastWork, lastProgressWrite}). Only a file path written inside the project counts: an Edit/Write path,
// a shell redirect target or the file arguments of a write verb (wd.bashWrites). A command that names no file (git commit, mkdir, a
// build) counts nothing; the scratchpad, the progress/history/handover files and temp directories never count (wd.countablePath).
function tlCountUse(tu, ts, out, progressAbs, cx) {
  if (!cx.countFiles) return tlCountUseLegacy(tu, ts, out, progressAbs, cx);
  var name = typeof tu.name === 'string' ? tu.name : '';
  if (ah.cfg('workdetect.never_work_tools').indexOf(name) >= 0) return;
  if (ah.cfg('workdetect.mutating_tools').indexOf(name) >= 0) {
    var fp = tu.input && typeof tu.input.file_path === 'string' ? tu.input.file_path : '';
    var abs = tlAbs(fp, cx);
    if (abs !== null && wd.countablePath(abs, cx)) tlNote(out, abs, ts, cx);
    if (progressAbs && ts !== null && abs === progressAbs && ts > out.lastProgressWrite) out.lastProgressWrite = ts;
  } else if (name === 'Bash') {
    var cmd = tu.input && typeof tu.input.command === 'string' ? tu.input.command : '';
    if (!cmd || wd.housekeepingOnly(cmd)) return;
    var writes = wd.bashWrites(cmd, cx), wroteProgress = false;
    for (var i = 0; i < writes.length; i++) {
      var w = writes[i];
      if (w.kind === 'unknown') { tlNoteUnknown(out, w.seg, ts); continue; }
      // only a redirect with output (`>`, `>>`), a tee or the destination of a `cp`/`mv` is a progress update: `rm`, `mv`, `chmod`, `touch` and `: >` write no content
      if (progressAbs && w.abs === progressAbs && (w.kind === 'redirect' || w.kind === 'tee' || w.kind === 'dest')) wroteProgress = true;
      if (wd.countableWrite(w, cx)) tlNote(out, w.abs, ts, cx);
    }
    // a shell append or redirect to the session's progress file is a progress update like an Edit of it (the file must also hold content
    // after the turn: see the freshness check)
    if (wroteProgress && ts !== null && ts > out.lastProgressWrite) out.lastProgressWrite = ts;
  }
}

// An entry's `timestamp` in ms: null when it is not a string, spells no time, or is a form only V8 could read (counted).
function tlEntryTime(timestamp) {
  if (typeof timestamp !== 'string') return null;
  var ms = jx.isoMs(timestamp);
  if (ms === undefined) { ah.unable('tasklist-guard:entry_ts_form'); return null; }
  return isNaN(ms) ? null : ms;
}

// The lines the work count reads: those that hold a tool use (or an escape that could spell one) or a null.
var TL_NEEDLES = ['tool_use', '\\u', 'null'];

// The work counting of a transcript bigger than the window: the host reads the lines of the window that hold a needle and cuts each
// entry down to its timestamp and tool uses (ah.transcript.toolUseScan); the script never sees or parses those lines. Only a window
// that holds the whole transcript can name the requested paths, so here there are none (wd.requestedPaths answers [] for it too).
function tlScanHost(path, progressAbs, cx) {
  var out = { work: 0, lastWork: 0, lastProgressWrite: 0 };
  var items = ah.transcript.toolUseScan(path, tlN('window_bytes'), TL_NEEDLES, ah.cfg('taskstate.tools_collect_keys'));
  if (items === null) return out;
  cx.requested = [];
  for (var i = 0; i < items.length; i++) {
    var it = items[i];
    if (it.length === 1) { if (it[0] === 'n') return 'quiet'; ah.unable('tasklist-guard:scan_line_unsure'); continue; } // a line only JavaScript reads exactly is skipped
    var ts = tlEntryTime(it[0]);
    var uses = it[1];
    for (var u = 0; u < uses.length; u++) tlCountUse({ name: uses[u][0], input: { file_path: uses[u][1], command: uses[u][2] } }, ts, out, progressAbs, cx);
  }
  return out;
}

// The work counting of the transcript pass: {work, lastWork, lastProgressWrite} or 'quiet' (a JSON null entry makes the Node hook
// throw, so it decides nothing).
function tlScanWork(path, progressAbs, cx) {
  var out = { work: 0, lastWork: 0, lastProgressWrite: 0 };
  // a session with ONE user request: a write under a path that request names is the requested output (workdetect.request_path_re);
  // that needs every user entry, and only a window that holds the whole transcript counts, so only then are all lines read here.
  // Any other window is the host's to read (tlScanHost).
  var size = ah.fs.size(path);
  var complete = size !== null && size <= tlN('window_bytes');
  if (!complete) return tlScanHost(path, progressAbs, cx);
  var lines = rp.lines(path, tlN('window_bytes'));
  if (lines === null) return out;
  cx.requested = wd.requestedPaths(lines, cx, complete);
  for (var i = 0; i < lines.length; i++) {
    // only an entry that holds a tool use (or an escape that could spell one), and a bare `null`, can matter to the work count
    var raw = lines[i];
    if (raw.indexOf('tool_use') < 0 && raw.indexOf('\\u') < 0 && raw.indexOf('null') < 0) continue;
    var t = raw.trim();
    if (!t) continue;
    var r = jx.parse(t);
    if (r.unsure) { ah.unable('tasklist-guard:work_line_unsure'); continue; }
    if (r.invalid) continue;
    var entry = r.v;
    if (entry === null) return 'quiet';
    var ts = entry !== undefined ? tlEntryTime(entry.timestamp) : null;
    var uses = [];
    tlToolUses(entry, uses);
    for (var u = 0; u < uses.length; u++) tlCountUse(uses[u], ts, out, progressAbs, cx);
  }
  return out;
}

// `checkResumeVerification`: the nudge text when a resumed handover was never verified, after recording that it was sent. A marker or
// handover file over the read cap or one the script cannot parse exactly sends no nudge (counted).
// A state stamp lands only once the reply was delivered (an undelivered nudge/block stays unsent and is sent again).
function tlStamp(home, rel, text) { return ah.state.op(home, 'after_reply', rel, text); }

// {text, file (as the short line names it)} or null. Asked at the first Stop after the resume, whatever the work count.
function tlResume(home, sid, now) {
  if (!home || !sid) return null;
  var base = ah.cfg('paths.base_dir');
  var f = jx.read(home + '/' + base + '/' + tlT('resume_marker_prefix') + sid + '.json');
  if (f.big) { ah.unable('tasklist-guard:resume_marker_big'); return null; }
  if (f.text === undefined) return null;
  var m = jx.parse(f.text);
  if (m.unsure) { ah.unable('tasklist-guard:resume_marker_unsure'); return null; }
  if (m.invalid || !m.v || typeof m.v.handoverFile !== 'string' || !m.v.handoverFile) return null;
  var h = jx.read(m.v.handoverFile);
  if (h.text === undefined) { if (h.big) ah.unable('tasklist-guard:resume_handover_big'); return null; }
  if (new RegExp(tlT('resume_verified_re'), 'm').test(h.text)) return null;
  var firedRel = base + '/' + tlT('resume_nudged_prefix') + sid + '.json';
  if (ah.fs.kind(home + '/' + firedRel) !== null) return null;
  if (!tlStamp(home, firedRel, JSON.stringify({ nudged: true, ts: now }))) return null;
  var file = m.v.handoverFile;
  return { text: text.render(tlT('resume_text'), { file: file }), file: file.indexOf(home + '/') === 0 ? '~' + file.slice(home.length) : file };
}

function tlSafe(s) { return s.replace(/[^A-Za-z0-9_.-]/g, '_'); }

function tlAckPath(home, session) {
  var dir = tlT('ack_dir');
  return home + '/' + ah.cfg('paths.base_dir') + '/' + dir + '/' + dir + '-' + tlSafe(session).slice(0, tlN('ack_session_max')) + tlT('state_ext');
}

// The details file of a block (the long instructions the short message points at): {abs, rel (relative to the home)}.
function tlDetailsPath(home, session) {
  var rel = ah.cfg('paths.base_dir') + '/' + tlT('details_dir') + '/' + tlT('guard_name') + '-' + tlSafe(session).slice(0, 32) + tlT('details_ext');
  return { abs: home + '/' + rel, rel: rel };
}

// `entryIsEvidence(entry)` of lib/task-tool-evidence.js.
function tlEvidenceEntry(e) {
  if (!jx.isObj(e)) return false;
  var names = tlT('task_tool_names');
  if (e.type === 'assistant') {
    var c = e.message ? e.message.content : undefined;
    return Array.isArray(c) && c.some(function (b) { return !!b && b.type === 'tool_use' && names.indexOf(b.name) >= 0; });
  }
  if (e.type === 'attachment') {
    var a = e.attachment;
    if (a === null || typeof a !== 'object') return false;
    if (a.type === tlT('evidence_reminder')) return true;
    if (typeof a.type === 'string' && a.type.indexOf(tlT('evidence_deferred_prefix')) === 0) return Array.isArray(a.addedNames) && a.addedNames.indexOf(tlT('evidence_tool')) >= 0;
  }
  return false;
}

// `hasEvidence(transcriptPath)`: some line of the last 16 MB proves the session has task tools (a tail the script cannot read exactly
// counts as proof: the fuller nag form). The host picks the lines
// that name a task tool (a 16 MB window is far past the script's time limit line by line); the entries are read here.
function tlHasEvidence(path) {
  var pre = tlT('evidence_names');
  var g = ah.transcript.grep(path, tlN('wide_window_bytes'), [], pre.map(function (p) { return p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'); }).join('|'), '');
  if (g === null) return false;
  if (g.unsure) { ah.unable('tasklist-guard:evidence_unsure'); return true; }
  for (var i = 0; i < g.lines.length; i++) {
    var r = jx.parse(g.lines[i].trim());
    if (r.unsure) { ah.unable('tasklist-guard:evidence_line_unsure'); return true; }
    if (!r.invalid && tlEvidenceEntry(r.v)) return true;
  }
  return false;
}

// `nagForm`: 'full', 'reduced' or 'skip'. A setting the chain cannot decide exactly gives the full form (counted).
function tlNagForm(f) {
  var full = tlT('form_full'), unset = '\u0000';
  var s = ah.settings.get('tasklist_guard.no_task_tools_setting', unset, f.pluginRoot);
  if (s.status === 'undecidable') { ah.unable('tasklist-guard:nag_setting_undecidable'); return full; }
  var explicit = !(s.status === 'value' && s.value === unset);
  var v = explicit ? (s.status === 'value' && typeof s.value === 'string' ? s.value : '') : tlT('form_reduced');
  if (!explicit) {
    var level = ah.settings.get('tasklist_guard.protocol_setting', undefined, f.pluginRoot);
    if (level.status === 'undecidable') { ah.unable('tasklist-guard:protocol_undecidable'); return full; }
    if (level.status === 'value' && level.value === full) return full;
  }
  var cfg = v === full ? full : (v === tlT('form_skip') ? tlT('form_skip') : tlT('form_reduced'));
  if (cfg === full || !f.codex) return full;
  return tlHasEvidence(f.transcript) ? full : cfg;
}

// {hash, blocks, started} of the loop-state file; a file over the read cap or one the script cannot parse exactly reads as no earlier
// block (counted).
function tlReadState(path) {
  var out = { hash: '', blocks: 0, started: '' };
  var f = jx.read(path);
  if (f.big) { ah.unable('tasklist-guard:state_big'); return out; }
  if (f.text === undefined) return out;
  var raw = f.text.trim();
  if (!raw) return out;
  var r = jx.parse(raw);
  if (r.unsure) { ah.unable('tasklist-guard:state_unsure'); return out; }
  if (r.invalid || r.v === null || typeof r.v !== 'object') return out;
  out = Object.assign({}, r.v, out);
  if (typeof r.v.hash === 'string') out.hash = r.v.hash;
  if (typeof r.v.blocks === 'number' && isFinite(r.v.blocks)) out.blocks = r.v.blocks;
  if (typeof r.v.started === 'string') {
    var ms = jx.isoMs(r.v.started);
    if (ms === undefined) ah.unable('tasklist-guard:state_started_form');
    else if (!isNaN(ms)) out.started = r.v.started;
  }
  return out;
}

// `firstTranscriptIso(path)`: the first timestamped entry of the transcript head, as ISO text; '' when none (a line the script cannot
// read exactly is skipped, counted).
function tlFirstIso(path) {
  var head = ah.fs.readText(path, tlN('head_bytes'));
  if (head === null) return '';
  var lines = head.split('\n');
  for (var i = 0; i < lines.length; i++) {
    if (!lines[i].trim()) continue;
    var r = jx.parse(lines[i].trim());
    if (r.unsure) { ah.unable('tasklist-guard:head_line_unsure'); continue; }
    if (r.invalid || !r.v || typeof r.v.timestamp !== 'string') continue;
    var ms = jx.isoMs(r.v.timestamp);
    if (ms === undefined) { ah.unable('tasklist-guard:head_ts_form'); continue; }
    if (!isNaN(ms)) return new Date(ms).toISOString();
  }
  return '';
}

// ---- an OMC autonomous loop (omc-detect.js isOmcLoopActive) ----

function tlOmcState(path, sid, now) {
  var size = ah.fs.size(path);
  if (size === null || size > tlN('omc_max_bytes')) return false;
  var f = jx.read(path);
  if (f.text === undefined) return false;
  var r = jx.parse(f.text);
  if (r.unsure) { ah.unable('tasklist-guard:omc_state_unsure'); return false; }
  if (r.invalid || r.v === null || typeof r.v !== 'object' || r.v.active !== true) return false;
  var keys = tlT('omc_ts_keys'), found = false;
  for (var i = 0; i < keys.length && !found; i++) {
    var v = r.v[keys[i]], n = 0;
    if (typeof v === 'number') n = v;
    else if (typeof v === 'string') { n = jx.isoMs(v); if (n === undefined) { ah.unable('tasklist-guard:omc_ts_form'); n = 0; } }
    if (!isFinite(n)) n = 0;
    if (n > 0 && now - n <= tlN('omc_fresh_ms')) found = true;
  }
  if (!found) return false;
  var s = r.v.session_id;
  if (s === undefined || s === null) return true;
  if (!sid) return false;
  return String(s) === sid;
}

function tlOmcActive(p, home, now) {
  if (ah.env.get(tlT('omc_kill_env')) === '1') return false;
  var skip = ah.env.get(tlT('omc_skip_env'));
  if (skip !== null && skip.split(',').some(function (x) { return x.trim() === tlT('omc_skip_token'); })) return false;
  var cwd = typeof p.cwd === 'string' && p.cwd ? p.cwd : null;
  var files = tlT('omc_settings_files');
  var sources = [home + '/' + files[0]];
  if (cwd) files.forEach(function (fl) { sources.push(cwd + '/' + fl); });
  var enabled = false;
  for (var i = 0; i < sources.length && !enabled; i++) {
    var size = ah.fs.size(sources[i]);
    if (size === null || size > tlN('omc_settings_max_bytes')) continue;
    var f = jx.read(sources[i]);
    if (f.text === undefined) continue;
    var r = jx.parse(f.text);
    if (r.unsure) { ah.unable('tasklist-guard:omc_settings_unsure'); continue; }
    if (r.invalid || r.v === null || typeof r.v !== 'object') continue;
    var pl = r.v.enabledPlugins;
    if (pl && pl[tlT('omc_plugin')] === true) enabled = true;
  }
  if (!enabled) return false;
  var rel = tlT('omc_state_dir').join('/');
  var root = cwd && ah.fs.isDir(cwd + '/' + rel) ? cwd + '/' + rel : home + '/' + rel;
  var sid = p.session_id ? String(p.session_id) : null;
  var names = tlT('omc_state_files');
  for (var k = 0; k < names.length; k++) {
    if (tlOmcState(root + '/' + names[k], sid, now)) return true;
  }
  return false;
}

// The newest handover state file another session left today (local or UTC day folder), as a path relative to the root.
function tlPriorState(root, days, sid) {
  var best = null, bestM = -1;
  for (var d = 0; d < days.length; d++) {
    var relDay = tlT('handovers_dir').concat([days[d]]).join('/'), day = root + '/' + relDay;
    var names = ah.fs.listDir(day) || [];
    for (var i = 0; i < names.length; i++) {
      var n = names[i];
      if (n === sid || ah.fs.kind(day + '/' + n) !== 'dir') continue;
      var st = ah.fs.lstat(day + '/' + n + '/' + tlT('handover_state_file'));
      if (!st || st.kind !== 'file') continue;
      if (st.mtimeMs > bestM) { bestM = st.mtimeMs; best = relDay + '/' + n + '/' + tlT('handover_state_file'); }
    }
  }
  return best;
}

// The progress file this session already keeps under an earlier date (a session that crossed midnight): its path segments, or null
// when today's file exists, no earlier one does, or the directory cannot be read.
function tlCarriedProgress(root, date, sid) {
  var base = root + '/' + tlT('progress_dir').join('/');
  var own = ah.fs.lstat(base + '/' + date + '/' + sid + '.md');
  if (own && own.kind === 'file') return null;
  var days = ah.fs.listDir(base);
  if (days === null) return null;
  var best = null;
  for (var i = 0; i < days.length; i++) {
    var d = days[i];
    if (!new RegExp(tlT('date_dir_re')).test(d) || d >= date) continue;
    var st = ah.fs.lstat(base + '/' + d + '/' + sid + '.md');
    if (st && st.kind === 'file' && (best === null || d > best)) best = d;
  }
  return best === null ? null : tlT('progress_dir').concat([best, sid + '.md']);
}

// Whether the handover this session resumed (another session's) is still fresh news: its file exists and the resume marker is younger
// than tasklist_guard.resume_quiet_ms. Such a session has a saved handover, so nobody is told that none was saved.
function tlJustResumed(f) {
  var quiet = tlN('resume_quiet_ms');
  var m = jx.read(f.home + '/' + ah.cfg('paths.base_dir') + '/' + tlT('resume_marker_prefix') + f.sid + '.json');
  if (quiet <= 0 || m.text === undefined) return false;
  var p = jx.parse(m.text);
  return !p.unsure && !p.invalid && jx.isObj(p.v) && typeof p.v.handoverFile === 'string' && typeof p.v.ts === 'number' && f.now - p.v.ts < quiet && ah.fs.kind(p.v.handoverFile) === 'file';
}

// The handover advisory that rides this block, if one is due: {marker (relative to the home), body, text} or null (none).
function tlHandover(f, state, safe, reason) {
  var ext = tlT('state_ext');
  var dirs = f.days.map(function (d) { return f.root + '/' + tlT('handovers_dir').concat([d, f.sid]).join('/'); }).filter(function (d) { return ah.fs.isDir(d); });
  if (dirs.length === 0) {
    if (tlJustResumed(f)) return null; // nothing is stamped: the advisory can still come after the quiet time
    var marker = ah.cfg('paths.base_dir') + '/' + tlT('advisory_prefix') + safe + ext;
    if (ah.fs.kind(f.home + '/' + marker) !== null) return null;
    return { marker: marker, body: tlT('advisory_body'), text: reason, reminder: tlT('advisory_text') };
  }
  var newest = 0, re = new RegExp(tlT('handover_file_re'));
  dirs.forEach(function (dir) {
    (ah.fs.listDir(dir) || []).forEach(function (n) {
      if (!re.test(n)) return;
      var m = ah.fs.mtimeMs(dir + '/' + n);
      if (m !== null) newest = Math.max(newest, m);
    });
  });
  var last = isFinite(f.scan.lastWork) ? f.scan.lastWork : 0;
  if (newest <= 0 || last <= 0 || last <= newest + tlN('handover_grace_ms')) return null;
  var smarker = ah.cfg('paths.base_dir') + '/' + tlT('stale_prefix') + safe + ext;
  if (ah.fs.kind(f.home + '/' + smarker) !== null) return null;
  return { marker: smarker, body: tlT('stale_body'), text: reason, reminder: tlT('stale_text') };
}

// The newest real user entry's uuid in the policy window (stop-policy.js promptKey): a string or '' (none); a line the script cannot
// parse exactly is skipped (counted).
function tlPromptKey(f) {
  var pid = f.p.prompt_id;
  if (typeof pid === 'string' && pid) return pid;
  // only the lines that hold the user marker are read below, so only those are fetched
  var lines = ah.fs.tailLines(f.transcript, tlN('policy_tail_bytes'), false, [tlT('policy_user_marker')]);
  if (lines === null) return '';
  for (var i = lines.length - 1; i >= 0; i--) {
    var t = lines[i].trim();
    if (!t || t.indexOf(tlT('policy_user_marker')) < 0) continue;
    var r = jx.parse(t);
    if (r.unsure) { ah.unable('tasklist-guard:prompt_line_unsure'); continue; }
    if (r.invalid || !jx.isObj(r.v)) continue;
    var e = r.v;
    if (e.type !== 'user' || e.isMeta === true || e.isSidechain === true) continue;
    if (typeof e.uuid !== 'string' || !e.uuid) continue;
    var c = e.message ? e.message.content : undefined, real = false;
    if (typeof c === 'string') real = c.trim() !== '';
    else if (Array.isArray(c)) real = c.some(function (b) { return !!b && b.type !== 'tool_result'; });
    if (real) return e.uuid;
  }
  return '';
}

// The Jev consult (`tasklistTrivial`, relax-block): true when Jev, in `on` mode, confidently judged the session trivial.
function tlJev(f, jevState) {
  var r = ah.jev.ask({
    id: tlT('jev_id'), relax: true, sync: true, trust: 'relax_block', baseline: true, state: jevState,
    sessionId: f.rawSid ? f.rawSid : undefined, turnRefFrom: f.transcript,
    question: { type: 'noul', instructions: tlT('jev_instructions'), criteria: [['true', tlT('jev_true')], ['false', tlT('jev_false')]] },
  });
  return r === false;
}

// True when EVERY in-progress task has its own owner among THIS session's own tracker rows (by id or launch name, case-insensitive; `dord.ownRows`:
// the session's launched agents by parent, never another session's rows of the same cwd) in a state that is not finished or gone: each owner
// may be working. A task with no owner is never excused, and one task's live owner never excuses another's. A row whose liveness is unknown
// counts as alive (a stall is never blocked on missing evidence); `waiting` is alive (the tracker's own live_states list it: an idle agent
// still holding the task). GH #794. An owner that names an Orca worker of this chat which has not finished counts too (tk.workerAttended).
function tlOwnerAlive(f) {
  var tasks = f.scan.inProgress;
  if (!Array.isArray(tasks) || tasks.length === 0) return false;
  var rows = dord.ownRows(f.p), dead = ah.cfg('agent_tracker.guard_inactive_states');
  if (!Array.isArray(rows)) rows = [];
  var live = rows.filter(function (r) { return dead.indexOf(r.state) < 0; });
  return tasks.every(function (t) {
    var o = String(t.owner || '').trim().toLowerCase();
    if (o === '') return false;
    return live.some(function (r) { return String(r.id || '').toLowerCase() === o || String(r.name || '').toLowerCase() === o; }) || tk.workerAttended(t.owner, f.transcript, f.rawSid);
  });
}

// The counted list of a stalled-tasks block: the in-progress tasks as `#<id> <subject>`, not the files or commands of the work count.
function tlTaskNames(tasks) {
  return tasks.map(function (t) {
    return tlLabel(text.render(tlT('counted_task_label'), { id: t.id, subject: tlLabel(t.content, tlN('counted_task_subject_max'), false) }), tlN('counted_task_label_max'), false);
  });
}

function tlFire(f) {
  var home = f.home, p = f.p;
  if (!ah.env.get(ah.cfg('env.home'))) ah.unable('tasklist-guard:no_home_env'); // Node falls back to the passwd home; ah.home() already did
  var stale = false;
  if (f.needsAgents) {
    var ag = ah.transcript.agents(f.transcript);
    if (ag !== null && ag.unsure) { ah.unable('tasklist-guard:agents_unsure'); ag = null; } // an agent list read inexactly shows no stall
    stale = ag !== null && ag.rows.length === 0;
    // the transcript shows no running agent, but a task's owner can still be one the tracker has running (a teammate, a workflow or
    // background agent, one launched before the transcript window): never a stall while an in-progress task's owner is alive (GH #794)
    if (stale && tlOwnerAlive(f)) stale = false;
  }
  var scan = f.scan;
  if (scan.sawTaskActivity && !stale && f.progressFresh) return 'allow';
  var form = tlNagForm(f);
  if (form === tlT('form_skip')) return 'allow';
  var reduced = form === tlT('form_reduced');
  var work = scan.work;
  var jevState = text.render(tlT('jev_state'), { work: work, threshold: String(f.threshold), saw: String(scan.sawTaskActivity), stale: String(stale), fresh: String(f.progressFresh), open: scan.openTaskIds.length });

  // loop state
  var session = f.rawSid ? f.rawSid : ah.sha1(f.transcript).slice(0, tlN('session_hash_len'));
  var safe = tlSafe(session);
  var stateDirRel = ah.cfg('paths.base_dir'), ext = tlT('state_ext');
  var stateRel = stateDirRel + '/' + tlT('state_prefix') + '-' + safe + ext;
  var bucket = Math.min(Math.floor(work / f.threshold), tlN('work_bucket_max'));
  var ids = scan.openTaskIds.slice().sort();
  var openHash = ah.sha1(ids.join(tlT('open_ids_sep'))).slice(0, tlN('open_hash_len'));
  var bit = function (b) { return b ? '1' : '0'; };
  var signal = [String(bucket), bit(scan.sawTaskActivity), bit(stale), bit(f.progressFresh), openHash].join(tlT('signal_sep'));
  var hash = ah.sha1(signal);
  var prior = tlReadState(home + '/' + stateRel);
  var cap = blockCap.open(prior, f.transcript, 'tasklist_guard.cap_scope', home, stateRel);
  prior = cap.state;
  if (hash === prior.hash || prior.blocks >= tlN('max_blocks')) { tlJev(f, jevState); return 'allow'; }

  // everything below is read or computed before the first effect
  var started = prior.started;
  if (!started) {
    var first = tlFirstIso(f.transcript);
    started = first ? first : new Date(f.now).toISOString();
  }
  var guard = ah.homeGuard();
  if (guard.status === 'unknown') ah.unable('tasklist-guard:home_unknown'); // no usable home: no ack, policy or version state; the block itself stands
  var hm = guard.status === 'ok' ? guard.home : null;
  var versionStale = false;
  if (hm !== null && ah.settings.bool('tasklist_guard.version_setting')) {
    var v = f.pluginRoot ? ah.plugin.versions(f.pluginRoot) : { unsure: true };
    if (v.unsure) ah.unable('tasklist-guard:version_unsure'); // the plugin versions cannot be read exactly: not stale
    else versionStale = !!(v.registered && v.running && jx.isSemver(v.registered) && jx.isSemver(v.running) && jx.cmpVersions(v.running, v.registered) < 0);
  }
  var sig = ah.sha1(hash).slice(0, tlN('ack_sig_len'));
  var ackKey = tlT('guard_name') + ':' + sig;
  var acked = false;
  if (hm !== null && ah.settings.bool('tasklist_guard.ack_setting')) {
    var a = jx.read(tlAckPath(hm, session));
    if (a.big) ah.unable('tasklist-guard:ack_big');
    else if (a.text !== undefined) {
      var ar = jx.parse(a.text);
      if (ar.unsure) ah.unable('tasklist-guard:ack_unsure');
      else acked = !ar.invalid && jx.isObj(ar.v) && typeof ar.v[ackKey] === 'number' && isFinite(ar.v[ackKey]) && ar.v[ackKey] > 0;
    }
  }
  var codex = p.tool_name === tlT('codex_tool') || tlT('codex_fields').every(function (k) { return typeof p[k] === 'string' && p[k] !== ''; });
  var progressPath = f.progressAbs ? f.progressAbs : f.progressRel;
  var historyPath = f.historyAbs ? f.historyAbs : f.historyRel;
  var header = text.render(tlT('header'), { session: f.rawSid ? f.rawSid : ah.cfg('taskkit.unknown_session'), started: started });
  var what, why, priorPath = null;
  if (!scan.sawTaskActivity && scan.taskStoreReset) { what = tlT('what_reset'); why = tlT('why_reset'); }
  else if (!scan.sawTaskActivity) {
    what = text.render(tlT('what_no_tasks'), { n: String(work) });
    why = tlT('why_no_tasks');
    var prior2 = f.root ? tlPriorState(f.root, f.days, f.sid) : null;
    if (prior2) { why += text.render(tlT('prior_snapshot'), { path: prior2 }); priorPath = prior2; }
  } else if (stale) { what = text.render(tlT('what_stalled'), { n: String(scan.inProgressCount) }); why = tlT('why_stalled'); }
  else { what = text.render(tlT('what_progress'), { n: String(work), path: progressPath }); why = tlT('why_progress'); }
  // the block names what it counted: the in-progress tasks when it is about a stall, else the files written
  var named = scan.names, namedTotal = scan.nameTotal;
  if (stale && scan.sawTaskActivity) { var tn = tlTaskNames(scan.inProgress); named = tn.slice(0, tlN('counted_max')); namedTotal = tn.length; }
  var counted = '';
  if (named.length > 0 && ah.settings.bool('tasklist_guard.name_counted_setting')) {
    var more = namedTotal > named.length ? text.render(tlT('counted_more'), { n: String(namedTotal - named.length) }) : '';
    counted = text.render(tlT('counted_text'), { list: named.join(tlT('counted_sep')), more: more });
    what += counted;
  }
  var instead;
  if (reduced) {
    if (!scan.taskStoreReset) { what = text.render(tlT('what_reduced'), { n: String(work) }); why = tlT('why_reduced'); }
    instead = text.render(tlT('instead_reduced'), { progress: progressPath, history: historyPath });
  } else {
    if (!scan.sawTaskActivity && scan.taskStoreReset) instead = codex ? tlT('instead_reset_codex') : tlT('instead_reset');
    else if (stale && scan.sawTaskActivity) instead = tlT('instead_stalled');
    else if (scan.sawTaskActivity) instead = text.render(tlT('instead_progress'), { path: f.progressRel });
    else instead = codex ? tlT('instead_capture_codex') : tlT('instead_capture');
  }
  // the long instructions (file paths, header, ledger rules, the mechanical override) go to a details file the short message points at
  var details = null, detailsPath = null;
  if (!reduced && hm !== null) {
    var dp = tlDetailsPath(hm, session);
    var dbody = tlT('details_head') + '\n\n' + text.render(tlT('instead_files'), { progress: progressPath, header: header, history: historyPath, append: codex ? tlT('append_codex') : tlT('append_claude') });
    if (priorPath) dbody += '\n\n' + text.render(tlT('prior_detail'), { path: priorPath });
    if (counted) dbody += '\n\n' + counted.trim(); // the short message has a length bound and may cut the list
    dbody += '\n\n' + tlT('ack_human') + '\n\n' + text.render(tlT('ack_hint'), { key: ackKey, now: String(ah.clock.now()), path: tlAckPath(hm, session) }) + '\n';
    details = { rel: dp.rel, body: dbody };
    if (scan.sawTaskActivity && !stale) detailsPath = '~/' + dp.rel;
  }
  // the progress order names a long path: kept whole past the line bound, or it would cut the headline
  var keep = !reduced && scan.sawTaskActivity && !stale;
  var base = text.message('block', tlT('guard_name'), { what: what, why: why, instead: instead, keepInstead: keep, override: tlT('ack_human'), skipSave: !!details, savedDetails: detailsPath, details: !!detailsPath }, session);
  var reason = tlSanitize(base);
  var omc = tlOmcActive(p, home, f.now);
  var advisory = null;
  if (f.root && !reduced) advisory = tlHandover(f, stateDirRel, safe, reason);
  // the stop-policy state for this Stop, read before anything is written
  var policy = null;
  if (hm !== null) {
    var bv = ah.settings.num('tasklist_guard.budget_setting'), budget = isFinite(bv) && bv > 0 ? Math.floor(bv) : 0;
    var promptKey = '';
    if (budget > 0) promptKey = tlPromptKey(f);
    if (promptKey || reduced) {
      var prel = stateDirRel + '/' + tlT('policy_dir').join('/') + '/' + safe + ext, buckets = {};
      var pf = jx.read(hm + '/' + prel);
      if (pf.big) ah.unable('tasklist-guard:policy_big');
      else if (pf.text !== undefined) {
        var pr = jx.parse(pf.text);
        if (pr.unsure) ah.unable('tasklist-guard:policy_unsure');
        else if (!pr.invalid && jx.isObj(pr.v)) buckets = pr.v;
      }
      policy = { rel: prel, buckets: buckets, budget: budget, key: promptKey };
    } else policy = { rel: null, buckets: {}, budget: 0, key: '' };
  }
  var finalReason = advisory ? advisory.text : reason;
  var out = JSON.stringify({ decision: 'block', reason: finalReason }) + '\n';

  // effects, in Node order
  var relaxed = tlJev(f, jevState);
  if (relaxed || versionStale || acked) return 'allow';
  // the advisories go to stderr: stdout stays empty or ONE JSON object, which the dispatcher can merge with another Stop hook's JSON
  if (omc) return { exact: { code: 0, out: '', err: adv.gate(ah.cfg('advisory.kind_tasklist_omc'), session) ? tlT('omc_text') : '' } };
  if (!cap.backup()) return 'allow';
  if (advisory) { try { tlStamp(home, advisory.marker, advisory.body); } catch (e) { /* best-effort cap */ } }
  if (details && advisory) details.body += '\n' + advisory.reminder;
  if (details) { try { tlStamp(home, details.rel, details.body); } catch (e) { /* the message still stands without its details file */ } }
  if (policy !== null && policy.rel !== null) {
    var now = ah.clock.now(), bk = function (kind) { return safe + '|' + tlT('guard_name') + '|' + kind; };
    var spent = false;
    if (policy.key) {
      var k = bk(tlT('policy_prompt_kind')), b = policy.buckets[k];
      var count = b !== null && typeof b === 'object' && b.promptKey === policy.key && typeof b.count === 'number' && isFinite(b.count) ? b.count : 0;
      if (count >= policy.budget) spent = true;
      else {
        policy.buckets[k] = { promptKey: policy.key, count: count + 1, lastAt: now };
        spent = !tlStamp(home, policy.rel, JSON.stringify(policy.buckets));
      }
    }
    if (spent) return 'allow';
    if (reduced) {
      var rk = bk(tlT('policy_reduced_kind')), rb = policy.buckets[rk];
      var rc = rb !== null && typeof rb === 'object' && typeof rb.count === 'number' && isFinite(rb.count) ? rb.count : 0;
      if (rc >= tlN('policy_reduced_cap')) return 'allow';
      policy.buckets[rk] = { count: rc + 1, lastAt: now };
      if (!tlStamp(home, policy.rel, JSON.stringify(policy.buckets))) return 'allow';
    }
  }
  if (!tlStamp(home, stateRel, JSON.stringify(Object.assign({}, cap.blocked(), { hash: hash, blocks: prior.blocks + 1, started: started })))) return 'allow';
  ah.state.prune(tlT('state_prefix'), stateRel.slice(stateRel.lastIndexOf('/') + 1));
  return { exact: { code: 0, out: out, err: '' } };
}

function decide(p, opts) {
  if (ah.env.get(ah.cfg('task_guard.judge_child_env')) === '1') return 'allow';
  if (!ah.settings.bool('tasklist_guard.setting') || ah.settings.skipped(tlT('guard_name'))) return 'allow';
  if (p === null || typeof p !== 'object') p = {};
  if (p.hook_event_name === 'Stop' && cb.clearing(p)) return 'allow'; // the handover is saved: the open tasks go on in the next context (GH #1442)
  if (typeof p.permission_mode === 'string' && p.permission_mode.toLowerCase() === tlT('plan_mode_value')) {
    var planSession = p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
    return { exact: { code: 0, out: '', err: adv.gate(ah.cfg('advisory.kind_tasklist_plan_mode'), planSession) ? tlT('plan_mode_text') : '' } };
  }
  var transcript = p.transcript_path;
  if (!transcript || typeof transcript !== 'string') return 'allow';
  // HOME unset: Node's os.homedir() is the passwd home, and state, settings and skips live under it (adopted for the call, as the other guards do)
  if (ah.env.get(ah.cfg('env.home')) === null) {
    var nh = hookProc.nodeHome();
    if (nh.home === undefined) { ah.unable('tasklist-guard:no_home', 'abandoned'); return 'allow'; }
    if (hookProc.testGuarded(nh.home)) { ah.unable('tasklist-guard:home_test_guard', 'abandoned'); return 'allow'; } // the real home under a test marker is never touched
    ah.useHome(nh.home);
  }
  var home = ah.home();
  if (!home) { ah.unable('tasklist-guard:no_home', 'abandoned'); return 'allow'; } // no home: no state, ledgers or progress files to judge
  var rawSid = p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
  var sid = rawSid.replace(new RegExp(ah.cfg('taskkit.session_id_unsafe'), 'g'), '') || ah.cfg('taskkit.unknown_session');
  var now = ah.clock.now();
  // agents name a day folder by local time, the engine's own writers by UTC: both are read, a file nobody wrote yet is named by local time
  var days = ho.dayNames(), date = days[0];
  var cwd = typeof p.cwd === 'string' && p.cwd ? p.cwd : null;
  var root = null;
  if (cwd !== null) {
    root = ah.project.root(cwd);
    if (root === null) root = tlSessionRoot(cwd, home); // a checkout inside another one: the full resolver decides, as Node's sessionProjectRoot does
    if (root === null) ah.unable('tasklist-guard:no_project_root'); // still no project root: no progress or history ledgers
  }
  var pday = root !== null ? ho.dayOf(tlJoin(root, tlT('progress_dir')), sid + '.md', days) : null;
  var hday = root !== null ? ho.dayOf(tlJoin(root, tlT('history_dir')), sid + '.md', days) : null;
  var progressSegs = tlT('progress_dir').concat([pday !== null ? pday : date, sid + '.md']), historySegs = tlT('history_dir').concat([hday !== null ? hday : date, sid + '.md']);
  var progressAbs = root !== null ? tlJoin(root, progressSegs) : null, historyAbs = root !== null ? tlJoin(root, historySegs) : null;
  var codexPlat = typeof p.turn_id === 'string' && p.turn_id !== '' || new RegExp(ah.cfg('taskkit.codex_rollout')).test(transcript) || new RegExp(ah.cfg('taskkit.codex_dir')).test(transcript);
  // a session that crossed midnight keeps its progress file under the date it started: use that one, not a new file under today's date
  if (root !== null && pday === null && ah.settings.bool('tasklist_guard.carry_setting')) {
    var carried = tlCarriedProgress(root, date, sid);
    if (carried !== null) { progressSegs = carried; progressAbs = tlJoin(root, progressSegs); ah.advisory('suppressed', 'tasklist_progress_carried'); }
  }
  var cx = { tmp: wd.tmpdir(), cwd: cwd !== null && cwd.charAt(0) === '/' ? cwd : null, skipIntegration: ah.settings.bool('tasklist_guard.integration_skip_setting'), integrationSkipped: 0, root: null, projectOnly: false, countFiles: ah.settings.bool('tasklist_guard.file_count_setting') };
  // a write to `"$VAR/..."` is judged where it lands when the variable names a directory the request carries (tasklist_guard.env_path_vars)
  cx.vars = {};
  tlT('env_path_vars').forEach(function (n) { var v = ah.env.get(n); if (v) cx.vars[n] = v; });
  // with a known project, only a file inside it (its root, or the session directory) counts as work (guards.tasklistProjectOnly)
  if (root !== null) { cx.root = root; cx.projectOnly = ah.settings.bool('tasklist_guard.project_only_setting'); }
  var work;
  work = tlScanWork(transcript, progressAbs, cx);
  if (work === 'quiet') return 'allow';
  var t = ah.transcript.tasks(transcript, 'scan', tlN('window_bytes'), tlN('wide_window_bytes'));
  if (t.unsure) ah.unable('tasklist-guard:tasks_unsure'); // keep known work and task facts when a line cannot be reconstructed
  if (t.quiet) return 'allow';
  var stored = tk.storeScan(home, rawSid); // the session's task store, when it has one, is the list; the transcript only says whether tasks were used
  if (stored !== null) { t.openTaskIds = stored.openTaskIds; t.inProgressCount = stored.inProgressCount; }
  var inProgress = stored !== null ? stored.inProgress : [];
  var scan = {
    work: work.work, lastWork: work.lastWork, lastProgressWrite: work.lastProgressWrite,
    names: work.names || [], nameTotal: work.nameTotal || 0,
    sawTaskActivity: !!t.sawTaskActivity, taskStoreReset: !!t.taskStoreReset, inProgressCount: t.inProgressCount || 0, openTaskIds: t.openTaskIds || [], inProgress: inProgress,
  };
  var needsAgents = scan.inProgressCount > 1 && !codexPlat;
  var threshold = ah.settings.num('tasklist_guard.threshold_setting');
  var freshMs = ah.settings.num('tasklist_guard.fresh_setting');

  // progress-file freshness (fail-open layering: an unreadable cwd or progress directory never blocks)
  var progressFresh = true;
  if (cwd !== null && root !== null) {
    if (cwd.charAt(0) !== '/') ah.unable('tasklist-guard:relative_cwd'); // Node resolves it against its own directory; the progress file is not judged
    else if (ah.fs.isDir(cwd)) {
      var dirRel = progressSegs.slice(0, -1).join('/');
      if (ah.state.op(root, 'mkdir', dirRel)) {
        var ps = ah.fs.lstat(progressAbs);
        if (ps && ps.kind === 'file') { tlIndex(root, progressSegs[progressSegs.length - 2], sid, 'progress'); progressFresh = ps.size > 0 && tlFresh(ps.mtimeMs, scan.lastWork, freshMs, now); } // an empty file (a `touch`) is no update, however fresh its mtime
        else progressFresh = false;
      }
    }
  }
  // a progress write the transcript shows counts only while the file exists and holds content (a later `rm`, or an empty file, is no update)
  var pnow = progressAbs ? ah.fs.lstat(progressAbs) : null;
  var progressHasContent = pnow !== null && pnow.kind === 'file' && pnow.size > 0;
  if (!progressFresh && progressHasContent && isFinite(scan.lastProgressWrite) && scan.lastProgressWrite > 0 && tlFresh(scan.lastProgressWrite, scan.lastWork, freshMs, now)) progressFresh = true;
  // the history index is kept whenever the session's own history file exists
  if (root !== null) days.forEach(function (d) { var hs = ah.fs.lstat(tlJoin(root, tlT('history_dir').concat([d, sid + '.md']))); if (hs && hs.kind === 'file') tlIndex(root, d, sid, 'history'); });
  // the resume-verification nudge: independent of the block decision below
  var resume = tlResume(home, sid, now);
  if (resume) {
    // keepInstead: the line to add and the file are pasted as they stand, never swapped for the pointer to the details file
    var rr = text.message('block', tlT('guard_name'), { what: tlT('resume_what'), instead: text.render(tlT('resume_instead'), { file: resume.file }), keepInstead: true, extra: [resume.text], details: true }, sid);
    return { exact: { code: 0, out: JSON.stringify({ decision: 'block', reason: rr }) + '\n', err: '' } };
  }
  if (scan.work < threshold) {
    if (scan.work + cx.integrationSkipped >= threshold) ah.advisory('suppressed', 'tasklist_integration_skipped'); // the integration commands alone would have reached the threshold
    return 'allow';
  }
  // two or more tasks in progress on a Claude session are stalled only when no agent is running, which the block path finds out
  if (!needsAgents && scan.sawTaskActivity && progressFresh) return 'allow';
  var pluginRoot = opts !== null && typeof opts === 'object' && typeof opts.plugin_root === 'string' ? opts.plugin_root : ah.env.get(ah.cfg('env.plugin_root')) || '';
  var f = {
    p: p, home: home, pluginRoot: pluginRoot, transcript: transcript, rawSid: rawSid, sid: sid, days: days, root: root, now: now,
    progressRel: progressSegs.join('/'), historyRel: historySegs.join('/'), progressAbs: progressAbs, historyAbs: historyAbs,
    scan: scan, needsAgents: needsAgents, progressFresh: progressFresh, threshold: threshold, codex: codexPlat,
  };
  return tlFire(f);
}
