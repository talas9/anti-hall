// check = "switch-notice" (UserPromptSubmit and PreToolUse, engine-only dispatch row). Tells
// the agent ONE short line when the set of session-wide switches changes: the spawn-usage stop, limit conserve, and a guard skip set
// or just expired in ~/.anti-hall/skip.json. Main thread only: subagents share the parent's session id, and telling both would make
// every alternating call look like a change. Only session-wide state is told (no spawn ceiling, no per-task routing refusal). The line is a state table of the advisory layer (lib/73-state.js (79-advisory)), so the same state
// is never told twice and a change (including back to normal) is told once, at whichever of the two events comes first.
// Keys and texts: session_switches.toml (upfront.*, standdown.*).
'use strict';

// The guard skips {live: [names], expired: [names]} of the skip file; an entry that expired longer ago than upfront.expired_window_ms is history.
function snSkips(home, sid) {
  var out = { live: [], expired: [] };
  var rel = home + '/' + ah.cfg('guardkit.skip_file'), size = ah.fs.size(rel);
  if (size === null || size > ah.cfgNum('script.read_max_bytes')) return out;
  var o;
  try { o = JSON.parse(ah.fs.readText(rel)); } catch (e) { return out; }
  if (!o || typeof o !== 'object' || Array.isArray(o)) return out;
  var now = ah.clock.now(), win = ah.cfgNum('upfront.expired_window_ms');
  Object.keys(o).sort().forEach(function (k) {
    var t = o[k], sep = ah.cfg('guardkit.skip_session_separator'), at = k.indexOf(sep);
    if (at >= 0) {
      if (k.slice(at + sep.length) !== sid) return;
      k = k.slice(0, at);
    }
    if (typeof t !== 'number' || !isFinite(t)) return;
    if (t > now) out.live.push(k);
    else if (now - t <= win) out.expired.push(k);
  });
  return out;
}

function decide(p, opts, event) {
  if (!jx.isObj(p) || !ah.settings.bool('upfront.setting')) return 'allow';
  if (ah.cfg('upfront.events').indexOf(event) < 0) return 'allow';
  var sid = typeof p.session_id === 'string' ? p.session_id : '';
  if (sid === '' || coordinator.subagentByPayload(p)) return 'allow';
  var home = hookProc.home(p);
  if (home === null) return 'allow';
  var lines = [], availability = sd.can_spawn(p, { sessionOnly: true }), stop = availability.stop, conserve = lcSessionConserving(p, { w: null }), skips = snSkips(home, sid), join = ah.cfg('upfront.guards_join');
  if (stop !== null) lines.push(text.render(ah.cfg('upfront.msg_spawn_stop'), { reason: sd.reason(stop) }));
  if (conserve !== null) lines.push(text.render(ah.cfg('upfront.msg_conserve'), { reason: conserve.reason }));
  if (skips.live.length) lines.push(text.render(ah.cfg('upfront.msg_skip_set'), { guards: skips.live.join(join) }));
  if (skips.expired.length) lines.push(text.render(ah.cfg('upfront.msg_skip_expired'), { guards: skips.expired.join(join) }));
  var kind = ah.cfg('upfront.kind'), content = lines.join(ah.cfg('upfront.join'));
  // What makes a new state: which switches are on, not the percentages and times their lines carry ('' when none is on).
  var state = lines.length ? JSON.stringify([stop && [stop.kind, stop.name || stop.host || ''], conserve && conserve.reason, skips.live, skips.expired]) : '';
  // The usage-source notice has its own once-per-state memory (usage.notice), apart from the switch lines: its text carries an age.
  var pend = { w: null }, usageNote = usage.notice(sid, home, p, pend), out = [];
  var d = adv.decide(kind, sid, state);
  // nothing active and nothing was ever told: silent; nothing active after a told state: the all-clear line, once
  var told = !(content === '' && d.e.n === 0) && d.emit;
  if (!told && usageNote === '') { if (pend.w) pend.w(); return 'allow'; } // nothing shown: nothing to lose to a cut
  ah.commit();
  if (pend.w) pend.w(); // after the commit: a cut before it must not leave a notice saved as told that was never shown
  if (told) {
    adv.commit(d);
    out.push(text.message('tip', ah.cfg('upfront.guard_name'), { what: content === '' ? ah.cfg('upfront.msg_clear') : content, keepWhat: true }));
  }
  // not text.message: its claim is cut at 115 characters, and this one must name the source files whole
  if (usageNote !== '') out.push(text.render(ah.cfg('usage_state.msg_form'), { icon: ah.cfg('guardkit.icons').warn, name: ah.cfg('usage_state.guard_name'), what: usageNote, why: ah.cfg('usage_state.msg_why') }));
  return { advisory: text.advisoryJson(event, out.join(ah.cfg('usage_state.line_join'))) };
}
