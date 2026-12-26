// check = "agent-reminders" (UserPromptSubmit and PostToolUse; engine-only, no Node twin). The agent tracker (ah-engine, job
// agent_tick) queues reminders and advisories in <state>/agent-tracker/reminders/<agent or session id>.ndjson. This check puts the
// ones not yet taken in front of the agent that owns the queue, at its next hook event, and records the delivery so the tracker can
// measure whether reminders work. A queue is append-only for the tracker; this check only advances a line cursor beside it.
// Every name, limit and text is a setting (agent_tracker.toml), read through ah.cfg. It fails open: a problem delivers nothing.
'use strict';

function arSafe(id) {
  var max = ah.cfg('agent_reminders.key_max'), out = [];
  for (var i = 0; i < id.length && i < max; i++) out.push(/[A-Za-z0-9._-]/.test(id.charAt(i)) ? id.charAt(i) : '_');
  return out.join('');
}

// The ids of the agents whose completion opens this prompt: the first task id of each notice with an ending status after it.
function arEnded(prompt) {
  var out = {};
  if (typeof prompt !== 'string' || !ah.re.test(ah.cfg('notice_turn.kinds').notification, 'r', prompt)) return out;
  var ends = ah.cfg('transcript.terminal_statuses').split(' ');
  var inner = function (src, t) {
    var at = ah.re.find(src, 'r', t);
    return at === null ? null : { text: t.slice(t.indexOf('>', at[0]) + 1, t.lastIndexOf('<', at[1])).trim(), end: at[1] };
  };
  ah.re.findAll(ah.cfg('agent_scan.re_notification_block'), 'r', prompt).forEach(function (b) {
    var body = prompt.slice(b[0], b[1]), id = inner(ah.cfg('agent_scan.re_task_id'), body);
    var status = id === null ? null : inner(ah.cfg('agent_scan.re_status'), body.slice(id.end));
    if (status !== null && ends.indexOf(status.text.toLowerCase()) >= 0) out['#' + id.text] = true;
  });
  return out;
}

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  var f = ah.cfg('agent_reminders.fields'), event = typeof p[f.event] === 'string' ? p[f.event] : '';
  if (ah.cfg('agent_reminders.events').indexOf(event) < 0) return 'allow';
  if (!ah.settings.bool('agent_tracker.remind_setting') || ah.settings.skipped(ah.cfg('agent_reminders.guard_name'))) return 'allow';
  var key = typeof p[f.agent] === 'string' && p[f.agent] !== '' ? p[f.agent] : (typeof p[f.session] === 'string' ? p[f.session] : '');
  if (key === '') return 'allow';
  var home = ah.env.get(ah.cfg('env.home'));
  if (home === null) home = ah.env.get(ah.cfg('env.home_alt'));
  if (!home) return 'allow';
  var paths = ah.cfg('agent_tracker.paths');
  var dir = ah.cfg('paths.base_dir') + '/' + paths.dir, name = arSafe(key);
  var queue = dir + '/' + paths.reminders + '/' + name + paths.queue_ext, cursor = queue + paths.cursor_ext;
  var size = ah.fs.size(ah.path.join(home, queue));
  if (size === null || size === 0) return 'allow';
  var raw = ah.fs.readText(ah.path.join(home, queue));
  if (raw === null) return 'allow';
  var lines = raw.split('\n').filter(function (l) { return l !== ''; });
  var taken = 0, cur = ah.fs.readText(ah.path.join(home, cursor));
  if (cur !== null && /^\s*[0-9]+\s*$/.test(cur)) taken = parseInt(cur, 10);
  if (taken >= lines.length) return 'allow';
  var session = typeof p[f.session] === 'string' ? p[f.session] : '';
  var liveWatcher = sess.wakeWatchLive(home, session, ah.clock.now());
  var ended = arEnded(p[f.prompt]), nags = ah.cfg('agent_reminders.done_signals');
  var limit = ah.cfg('agent_tracker.spam').max_per_delivery, items = [], rows = [];
  // A reminder to start agents contradicts a guard that refuses every spawn right now. Asked once, only when such a row is queued. The routing
  // stop refuses one kind of task (read here from the prompt), not every spawn.
  var spawns = ah.cfg('agent_reminders.spawn_signals'), stop;
  for (var i = taken; i < lines.length && items.length < limit; i++) {
    taken = i + 1;
    var r;
    try { r = JSON.parse(lines[i]); } catch (e) { continue; }
    if (r === null || typeof r !== 'object' || typeof r.text !== 'string') continue;
    // A queued re-arm order can outlive the missing watcher. Consume only this obsolete nag; real events still deliver.
    if (r.signal === ah.cfg('agent_reminders.monitor_signal') && liveWatcher) continue;
    // T-1170: the child's completion is in this very prompt, so a nag to stop, message or snooze it is out of date.
    if (r.agent !== key && ended['#' + r.agent] === true && nags.indexOf(r.signal) >= 0) continue;
    if (spawns.indexOf(r.signal) >= 0) {
      if (stop === undefined) { try { stop = sd.can_spawn(p).stop; } catch (e) { stop = null; } }
      if (stop !== null && stop.kind !== 'routing') continue;
    }
    items.push(r.text);
    rows.push(JSON.stringify({ id: r.id, key: name, signal: r.signal, agent: r.agent, ts: Date.now() }));
  }
  if (!ah.state.writeAtomic(cursor, String(taken))) return 'allow';
  if (items.length === 0) return 'allow';
  ah.state.appendFile(dir + '/' + paths.delivered, rows.join('\n') + '\n');
  // The advisory is the hook's stdout line, so it is the JSON object the host reads (context for the model on these events). Plain
  // text here could not be combined with the other hooks' answers of the event (dispatch_conflict, 17 times on live20.1).
  var text = ah.cfg('agent_reminders.header') + '\n' + items.join('\n');
  return { advisory: JSON.stringify({ hookSpecificOutput: { hookEventName: event, additionalContext: text } }) };
}
