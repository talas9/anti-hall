// check = "tab-open-record" (PostToolUse on Bash; engine-only, no Node twin; build #1169). It never decides: it records the terminal tab
// the main session opens, so that session may close it later once it is idle (the proof (a) of the tab-close gate in command.js). A tab
// is recorded only when ALL of this holds: the switch is on; the call is not a subagent's; the harness resolves the caller to the main
// session (the Primary); the command is ONE program call by itself (one segment, no substitution) that opens a tab (tab_close.create_entries)
// with its JSON answer asked for and no remote-server flag; the session id is usable; and the command's own stdout parses as the CLI's JSON
// answer with ok = true and a handle in it. A second command in the same line (`create ...; echo '{..}'`) is never recorded, so the
// answer is the CLI's and not the agent's text. The record is {handle, title, at} in the session's own file (tab_close.record_dir, one
// atomic write, the oldest entries cut past tab_close.record_max). The handle's place in the answer is not proven against a live answer
// (tab_close.handle_paths, else the first handle-shaped string under `result`). Every word and limit: defaults/tab_close.toml.
'use strict';

function torOutput(p) {
  var r = p && p.tool_response;
  if (typeof r === 'string') return r;
  if (r !== null && typeof r === 'object' && typeof r.stdout === 'string') return r.stdout;
  return null;
}

// The words of an open command (program stripped), or null when the command is not one plain call that opens a tab with --json.
function torOpenWords(command) {
  var segs = splitSegments(command);
  if (segs.length !== 1 || extractSubstitutions(command).length > 0) return null;
  var toks = tokenizeQuoted(segs[0]);
  if (!Array.isArray(toks) || toks.length < 2 || !new RegExp(ah.cfg('tab_close.program_re')).test(basename(toks[0]).toLowerCase())) return null;
  var rest = toks.slice(1), vflags = ah.cfg('tab_close.create_value_flags'), pos = [], flags = [];
  for (var i = 0; i < rest.length; i++) {
    var w = rest[i], eq = w.indexOf('=');
    var name = w.charAt(0) === '-' && eq > 0 ? w.slice(0, eq) : w;
    if (name.charAt(0) !== '-') { pos.push(w); continue; }
    flags.push(name);
    if (eq < 0 && vflags.indexOf(name) >= 0) i++;
  }
  var ok = ah.cfg('tab_close.create_entries').some(function (e) { return e.join(' ') === pos.slice(0, e.length).join(' ') && pos.length === e.length; });
  if (!ok || flags.indexOf(ah.cfg('tab_close.create_json_flag')) < 0) return null;
  if (ah.cfg('tab_close.create_refused_flags').some(function (f) { return flags.indexOf(f) >= 0; })) return null;
  return rest;
}

// The value of the title flag (`--title X` or `--title=X`), '' when there is none.
function torTitle(words) {
  var f = ah.cfg('tab_close.create_title_flag');
  for (var i = 0; i < words.length; i++) {
    if (words[i] === f) return i + 1 < words.length ? words[i + 1] : '';
    if (words[i].indexOf(f + '=') === 0) return words[i].slice(f.length + 1);
  }
  return '';
}

function torAt(o, path) {
  var parts = path.split('.');
  for (var i = 0; i < parts.length; i++) {
    if (o === null || typeof o !== 'object') return undefined;
    o = o[parts[i]];
  }
  return o;
}

// The first handle-shaped string under `o`, depth-bounded (the answer is an object: keys in their order).
function torScan(o, depth, re) {
  if (typeof o === 'string') return re.test(o) ? o : '';
  if (depth <= 0 || o === null || typeof o !== 'object') return '';
  var keys = Object.keys(o);
  for (var i = 0; i < keys.length; i++) {
    var h = torScan(o[keys[i]], depth - 1, re);
    if (h !== '') return h;
  }
  return '';
}

function torHandle(answer) {
  var re = new RegExp(ah.cfg('tab_close.handle_re')), paths = ah.cfg('tab_close.handle_paths');
  for (var i = 0; i < paths.length; i++) {
    var v = torAt(answer, paths[i]);
    if (typeof v === 'string' && re.test(v)) return v;
  }
  return torScan(answer.result, ah.cfgNum('tab_close.scan_depth'), re);
}

function decide(p) {
  if (p && p.hook_event_name === 'PostToolUse') {
    try {
      var receipt = torWorker(p);
      if (receipt) return receipt;
    } catch (e) { ah.unable('tab-open-record:external', 'abandoned'); }
  }
  if (!ah.settings.bool('tab_close.sw_main') || !p || typeof p !== 'object') return 'allow';
  var command = p.tool_input && typeof p.tool_input.command === 'string' ? p.tool_input.command : '';
  var session = typeof p.session_id === 'string' ? p.session_id : '';
  if (command === '' || session === '' || !new RegExp(ah.cfg('tab_close.session_re')).test(session)) return 'allow';
  var out = torOutput(p);
  if (out === null) return 'allow';
  var words = torOpenWords(command);
  if (words === null || LIB['./coordinator-detect.js'].isSubagentByPayload(p)) return 'allow';
  var r = jx.parse(out.trim());
  if (r.unsure || r.invalid || !jx.isObj(r.v) || r.v.ok !== true) return 'allow';
  var handle = torHandle(r.v);
  if (handle === '' || guarded(function () { return ah.harness.role(); }) !== ah.cfg('harness.role_primary')) return 'allow';
  var home = spawn.osHome();
  if (home === null) return 'allow';
  var rel = tcRecordRel(session), now = ah.clock.now(), ttl = ah.cfgNum('tab_close.record_ttl_ms');
  var kept = tcReadRecords(session).filter(function (e) { return e.handle !== handle && now - e.at <= ttl; });
  kept.push({ handle: handle, title: torTitle(words), at: Math.floor(now) });
  kept = kept.slice(-ah.cfgNum('tab_close.record_max'));
  try { ah.state.writeAtomic(rel, JSON.stringify(kept)); } catch (e) { ah.unable('tab-open-record:write_refused', 'abandoned'); }
  return 'allow';
}

// Separate from tab ownership. Only one local CLI invocation with a JSON answer counts.
// Use the same native shell scanner as torOpenWords, including on Codex's cmd input.
function torWorker(p) {
  var input = p.tool_input || {}, cmd = input.command || input.cmd;
  if (typeof cmd !== 'string' || cmd.indexOf('worker-start') < 0 || /[<>]/.test(cmd)) return null;
  var mode = ah.settings.enum('external_work.receipts');
  if (mode === 'off' || splitSegments(cmd).length !== 1 || extractSubstitutions(cmd).length) return null;
  var words = tokenizeQuoted(cmd);
  if (basename(words[0]) !== ah.cfg('external_work.program') || words[1] !== 'orchestration' ||
      words[2] !== 'worker-start' || words.indexOf('--json') < 0) return null;
  var flags = Object.create(null);
  for (var i = 3; i < words.length; i++) {
    var pair = words[i].split('='), key = pair.shift();
    if (key.indexOf('--') !== 0 || key === '--pairing-code' || key === '--help' || key === '--from') return null;
    var value = pair.length ? pair.join('=') : words[i + 1] && words[i + 1].indexOf('--') !== 0 ? words[++i] : '';
    if (key === '--environment' && value !== 'local') return null;
    flags[key] = value;
  }
  var scope = externalJobs.scope(p, externalJobs.lead(p)), chat = leadRole.canLead(p);
  if (!scope && chat === null) return null;
  var r = p.tool_response == null ? p.tool_output : p.tool_response;
  if (!r || p.tool_error || p.is_error || r.is_error || r.interrupted ||
      (r.exit_code != null && r.exit_code !== 0) || (r.exitCode != null && r.exitCode !== 0)) return null;
  var raw = typeof r === 'string' ? r : r.stdout || r.output;
  var answer = typeof raw === 'string' ? JSON.parse(raw.trim()) : r;
  var result = answer.ok === true && answer.result;
  var failed = ah.cfg('external_work.failed');
  if (!result || result.ok === false || result.failedStage ||
      [result.stage, result.status, result.state].some(function (v) { return failed.indexOf(v) >= 0; })) return null;
  var d = result.dispatch || {}, id = result.dispatchId || d.id;
  if (!externalJobs.valid(id) || (d.id && d.id !== id)) return null;
  if (!scope) { leadRole.mark(chat, 'lead', 'start'); return null; } // a lane lead keeps no receipts: the start itself proves that it leads
  var rel = scope.dir + '/' + id + '.json';
  if (ah.state.readText(rel) !== null || ah.state.readText(externalJobs.archived(scope, id)) !== null) return null; // a replay cannot refresh or recreate a receipt
  var job = { project: scope.project, chatId: scope.chat, sessionId: p.session_id, dispatchId: id, startedAt: ah.clock.now(),
    runId: result.runId || d.runId || (result.run && result.run.id), taskId: result.taskId || d.taskId || (result.task && result.task.id),
    provider: flags['--agent'], handle: result.terminal || result.agentTerminalHandle || d.agentTerminalHandle || flags['--terminal'],
    worktree: result.workspace || flags['--worktree'], specFile: flags['--spec-file'] };
  var saved = ah.state.writeAtomic(rel, JSON.stringify(job));
  if (!saved) ah.unable('tab-open-record:external_write', 'abandoned');
  if (saved && !externalJobs.archive(scope)) return { advisory: text.advisoryJson(p.hook_event_name, ah.cfg('external_work.manual')) };
  if (mode !== 'warn') return null;
  var line = saved ? text.render(ah.cfg('external_work.received'), { dispatch: id }) : ah.cfg('external_work.unrecorded');
  return { advisory: text.advisoryJson(p.hook_event_name, line) };
}
