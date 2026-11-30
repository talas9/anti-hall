// check = "idle-agent-sweep" (UserPromptSubmit, advisory only). Once per user prompt, lists the agents this session's transcript shows
// finished but never stopped (Claude: named teammates; Codex: multi_agent_v1 agents never closed) and gives the exact call that ends
// each one. It fires when at least guards.idleAgentSweepCount finished agents are idle, or any one for at least guards.idleAgentSweepMin
// minutes, and never for a <task-notification> turn. The advisory goes through the emit-dedupe store (key idle-agent-sweep, the minutes
// in the text normalized away), so a queued burst of prompts yields one copy. The replay of the transcript is ah.transcript.teammates /
// ah.transcript.codexAgents; a transcript the host cannot read exactly as JavaScript would, a relative transcript path and a request
// whose HOME is unset defer to Node before anything is written. Mirrors hooks/idle-agent-sweep.js and hooks/lib/idle-agents.js.
// Keys and texts: prompt_emit.toml (idle_sweep.*).
'use strict';

function idNow() {
  if (ah.env.get(ah.cfg('idle_sweep.env_test_isolation')) === '1') {
    var raw = ah.env.get(ah.cfg('idle_sweep.env_test_now'));
    if (raw !== null && raw !== '') { var n = Number(raw); if (isFinite(n)) return n; }
  }
  return ah.clock.now();
}

function idOneLine(s, max) {
  var o = String(s).replace(new RegExp(ah.cfg('idle_sweep.re_control_chars'), 'g'), ' ').replace(/\s+/g, ' ').trim();
  if (o.length > max) o = o.slice(0, max).trimEnd() + ah.cfg('idle_sweep.ellipsis');
  return o;
}

// The id TaskStop takes for a teammate: its spawn result's idle_order.spawn_id_field (teammate_id, `name@session-xxxx`); a bare name
// and the internal agent_id are answered "No task found".
var idStopIds = {};
function idStopId(name) { return typeof idStopIds[name] === 'string' && idStopIds[name] !== '' ? idStopIds[name] : name; }
// The teammate a stop's (or a "No task found" answer's) id names: the name whose TaskStop id it is, else the part before the last
// idle_sweep.stop_id_sep of a `name@session-xxxx` id (its spawn is outside the window), else the id itself (a bare name).
function idStopName(id) {
  var names = Object.keys(idStopIds);
  for (var i = 0; i < names.length; i++) if (idStopIds[names[i]] === id) return names[i];
  var at = id.lastIndexOf(ah.cfg('idle_sweep.stop_id_sep'));
  return at > 0 ? id.slice(0, at) : id;
}

function idMessage(list, codex, now) {
  var words = ah.cfg(codex ? 'idle_sweep.words_codex' : 'idle_sweep.words_claude'), maxNamed = ah.cfgNum('idle_sweep.max_named'), labelMax = ah.cfgNum('idle_sweep.label_max');
  var shown = list.slice(0, maxNamed).map(function (a) {
    return idOneLine(a.label, labelMax) + ' (' + Math.max(0, Math.floor((now - a.idleSinceMs) / ah.cfgNum('idle_sweep.ms_per_minute'))) + 'm)';
  });
  var more = list.length > maxNamed ? text.render(ah.cfg('idle_sweep.more'), { m: list.length - maxNamed }) : '';
  var n = list.length, be = ah.cfg(n === 1 ? 'idle_sweep.be_one' : 'idle_sweep.be_many');
  var call = text.render(ah.cfg(codex ? 'idle_sweep.call_codex' : 'idle_sweep.call_claude'), { id: list[0].id, stop_id: idStopId(list[0].id) });
  return text.message('order', ah.cfg('idle_sweep.guard_name'), {
    what: text.render(ah.cfg('idle_sweep.what'), { n: n, be: be, past: words.past, shown: shown.join(', '), more: more }),
    why: text.render(ah.cfg('idle_sweep.why'), { why_head: words.why_head, past: words.past }),
    instead: text.render(ah.cfg('idle_sweep.instead'), { verb: words.verb, call: call }),
  });
}

// GH #744: the open tasks of this session that have an owner, as {owners: [{owner, subject}], store}, or null when the list cannot be read.
// `store` is true only when the session's own task store answered. GH #764: a resume order is given from the store alone: tk.tasksOf
// reads a listable store, empty or not, as the list; the transcript still holds tasks the store has since dropped, so an owner it
// names is never trusted for an order.
function idOpenOwners(p, tp, home) {
  var sid = typeof p.session_id === 'string' ? p.session_id : '';
  var r = tk.tasksOf(home, sid, tp, 'state', true); // strict: a store file the read dropped is an unknown state, no order
  if (r.unsure || r.unreadable) return null;
  var out = [];
  (r.tasks || []).forEach(function (t) { if (tk.isOpen(t) && typeof t.owner === 'string' && t.owner !== '') out.push({ owner: t.owner, subject: idOneLine(typeof t.content === 'string' ? t.content : '', ah.cfgNum('idle_order.task_max')) }); });
  return { owners: out, store: r.store === true };
}

// GH #764: the first open task the named agent owns, or null.
function idTaskOf(owners, name) {
  for (var i = 0; i < owners.length; i++) if (owners[i].owner === name) return owners[i];
  return null;
}

// GH #744: a teammate that went idle saying it waits on its own background work (an idle_notification with no idleReason), still idle
// after idle_order.waiting_after_min, with no later send or stop naming it: [{id, label, idleSinceMs}]. Read from the transcript tail.
function idWaiting(tp, now, finished) {
  var tag = ah.cfg('idle_order.idle_marker'), spawnTag = ah.cfg('idle_sweep.spawned_status'), resultField = ah.cfg('idle_order.spawn_result_field'), nameField = ah.cfg('idle_order.spawn_name_field'), idField = ah.cfg('idle_order.spawn_id_field');
  var pStatus = resultField + '.status', pName = resultField + '.' + nameField, pId = resultField + '.' + idField, pContent = 'message.content';
  // the engine digests each line once (marks, regex captures, the few parsed fields) and keeps the facts between calls (#953): this reducer
  // folds small facts of the window, never megabytes of text through the interpreter
  var feats = ah.transcript.features(tp, ah.cfgNum('idle_sweep.scan_bytes'), {
    needles: ah.cfg('idle_order.scan_needles').concat([tag]), marks: [tag, spawnTag], parseIf: [0, 1], quotedIf: [0], quoteMax: ah.cfgNum('idle_order.quote_max'),
    res: [{ src: ah.cfg('idle_order.re_retask'), flags: '' }, { src: ah.cfg('idle_order.re_stop'), flags: '' }, { src: ah.cfg('idle_order.re_gone'), flags: '' }, { src: ah.cfg('idle_order.re_task_id'), flags: '' }],
    paths: [pContent, pStatus, pName, pId], lineMax: ah.cfgNum('idle_order.line_max'),
  });
  if (feats === null || !Array.isArray(feats)) return [];
  var jsonRe = jx.re('idle_order.re_idle_json'), state = {}, ended = {};
  feats.forEach(function (f) {
    if (f.m[0]) {
      var c = typeof f.p[pContent] === 'string' ? f.p[pContent] : '';
      var m = jsonRe.exec(c), o = null;
      try { o = m ? JSON.parse(m[0]) : null; } catch (y) { o = null; }
      if (o && o.type === tag && typeof o.from === 'string') {
        var ts = typeof o.timestamp === 'string' ? Date.parse(o.timestamp) : NaN;
        // a stopped or removed teammate stays gone: its last idle notice can land after the stop and must not list it again
        if (isFinite(ts) && ended[o.from] !== true) state[o.from] = { ms: ts, reason: typeof o.idleReason === 'string' ? o.idleReason : '' };
      }
      return;
    }
    // a teammate spawned again under a stopped name is a new one
    if (f.m[1] && f.p[pStatus] === spawnTag && typeof f.p[pName] === 'string') {
      delete ended[f.p[pName]];
      var sid = f.p[pId];
      if (typeof sid === 'string' && sid !== '') idStopIds[f.p[pName]] = sid;
    }
    var gone = f.r[2];
    if (gone && typeof gone[1] === 'string') { var gn = idStopName(gone[1]); ended[gn] = true; delete state[gn]; }
    var stopped = f.r[1] !== null;
    if (stopped) {
      // the teammate a stop names (task_id), seen or not yet idle
      var tid = f.r[3];
      if (tid) { var sn = idStopName(tid[1]); ended[sn] = true; delete state[sn]; }
    }
    var quoted = f.q || [];
    // a message to a stopped teammate resumes it: it may idle (and be listed) again
    if (f.r[0] !== null && !stopped) Object.keys(ended).forEach(function (n) { if (quoted.indexOf(n) >= 0) delete ended[n]; });
    if (f.r[0] !== null) Object.keys(state).forEach(function (n) { if (quoted.indexOf(n) >= 0) delete state[n]; });
  });
  var after = ah.cfgNum('idle_order.waiting_after_min') * ah.cfgNum('idle_order.ms_per_minute'), stale = ah.cfgNum('idle_sweep.stale_minutes') * ah.cfgNum('idle_sweep.ms_per_minute');
  var out = [];
  Object.keys(state).forEach(function (n) {
    var st = state[n], idle = now - st.ms;
    if (st.reason !== '' || finished.indexOf(n) >= 0 || idle < after || idle >= stale) return;
    out.push({ id: n, label: n, idleSinceMs: st.ms });
  });
  return out;
}

// GH #744: the orders for agents idle past guards.idleOrderAfterMin, on the escalating schedule. Returns null when orders are not in
// effect (off, no session to keep a record for, or a Codex session: Codex has no task-owner concept (no owner field on a plan item
// or a spawned agent, see codex/README.md), so there is no owned task to resume and no source to tell an owned agent from an idle one;
// it gets no order of either kind and the plain advisory speaks as before). Otherwise {plans, text, handled}: `handled` are the agents the order path
// owns (idle past the threshold), so the plain advisory never speaks for them - a suppressed order (open task, inside the interval,
// cap spent, task state unreadable) is silence, never the unfiltered "stop each finished agent" tip.
function idOrder(p, tp, agents, codex, now) {
  if (!idleOrder.enabled() || typeof p.session_id !== 'string' || p.session_id === '' || codex) return null;
  var home = spawn.osHome();
  if (home === null) return null;
  var kind = ah.cfg('idle_order.kind_teammate'), after = idleOrder.afterMs(), handled = {};
  agents.forEach(function (a) { if (now - a.idleSinceMs >= after) handled[a.id] = true; });
  var read = idOpenOwners(p, tp, home), owners = read === null ? null : read.owners;
  if (owners === null) { // unknown task state: no order (an owned agent must never be told to stop)
    ah.unable('idle-agent-sweep:tasks_unknown');
    Object.keys(handled).forEach(function () { idleOrder.skip(kind, 'unknown_state'); });
    return { plans: [], text: '', handled: handled };
  }
  var cands = [], keep = [], oc = [];
  agents.forEach(function (a) {
    if (!handled[a.id]) return;
    var held = idTaskOf(owners, a.id);
    if (held !== null && !read.store) { idleOrder.skip(kind, 'unknown_state'); return; } // owner named only by the transcript: no order of any kind
    if (held !== null) { oc.push({ id: a.id, label: a.id, task: held.subject, idleMs: now - a.idleSinceMs }); return; } // GH #764: idle but owns open work: resume order
    cands.push({ id: a.id, label: idOneLine(a.label, ah.cfgNum('idle_sweep.label_max')), idleMs: now - a.idleSinceMs });
  });
  var plans = [], texts = [];
  var plan = idleOrder.plan(kind, p.session_id, cands, now, keep);
  plans.push(plan);
  if (plan.due.length > 0) texts.push(text.render(ah.cfg('idle_order.msg_teammate'), { n: plan.due.length, list: idleOrder.list(plan.due, 'idle_order.item_mate'), id: plan.due[0].id, stop_id: idStopId(plan.due[0].id) }));
  // teammates that said they wait on background work and went quiet: check them, with the same owner check and a live-row check
  var waitKind = ah.cfg('idle_order.kind_waiting'), waiting = idWaiting(tp, now, agents.map(function (a) { return a.id; })), wc = [], wk = [];
  if (waiting.length > 0) {
    var rows = ah.transcript.trackedAgents(p);
    waiting.forEach(function (a) {
      var heldTask = idTaskOf(owners, a.id);
      if (ah.transcript.trackedLiveness(a.id, rows) === true) { idleOrder.skip(waitKind, 'running'); wk.push(a.id); return; }
      // one signal per condition: a teammate the tracker follows that said it waits on background work is the tracker's false_claim (it
      // reads the hand-off line, and stands down while the teammate's background job still runs); the sweep's waiting order speaks for a
      // teammate whose line the tracker's claim does not match, or when the tracker is not following agents (or its idle-wake signal is off)
      if (rows.length > 0 && ah.settings.bool('agent_tracker.idle_wake_sw') && ah.transcript.trackedClaim(a.id, rows)) { idleOrder.skip(waitKind, 'tracker_owns'); return; }
      if (rows.length > 0 && !ah.transcript.trackedIdle(a.id, rows)) { idleOrder.skip(waitKind, 'not_idle'); return; } // removed, stopped, dead or unknown to the tracker: nothing to order
      if (heldTask !== null && !read.store) { idleOrder.skip(waitKind, 'unknown_state'); return; }
      if (heldTask !== null) { oc.push({ id: a.id, label: a.id, task: heldTask.subject, idleMs: now - a.idleSinceMs }); return; } // GH #764
      wc.push({ id: a.id, label: idOneLine(a.label, ah.cfgNum('idle_sweep.label_max')), idleMs: now - a.idleSinceMs });
    });
  }
  var wplan = idleOrder.plan(waitKind, p.session_id, wc, now, wk);
  plans.push(wplan);
  if (wplan.due.length > 0) texts.push(text.render(ah.cfg('idle_order.msg_waiting'), { n: wplan.due.length, list: idleOrder.list(wplan.due, 'idle_order.item_mate'), id: wplan.due[0].id, stop_id: idStopId(wplan.due[0].id) }));
  // GH #764: agents that are idle past the threshold while they still own an open task: the coordinator is ordered to resume or reassign it
  var openKind = ah.cfg('idle_order.kind_open_task'), oplan = idleOrder.plan(openKind, p.session_id, oc, now, []);
  plans.push(oplan);
  if (oplan.due.length > 0) texts.push(text.render(ah.cfg('idle_order.msg_open_task'), { n: oplan.due.length, list: idleOrder.list(oplan.due, 'idle_order.item_task', 'idle_order.task_joiner'), id: oplan.due[0].id }));
  return { plans: plans, text: texts.join('\n'), handled: handled };
}

var idPlans = [];

// The advisory text, '' for nothing to say (a transcript the scan cannot read exactly counts as nothing to say).
function idAdvisory(p, now) {
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
  if (!tp) return '';
  var prompt = typeof p.prompt === 'string' ? p.prompt.trimStart() : '';
  if (prompt.indexOf(ah.cfg('idle_sweep.notification_tag')) === 0) return '';
  tp = hookProc.open(p, tp);
  var codex = cb.codexPayload(p), found, agents;
  if (codex) {
    found = ah.transcript.codexAgents(tp, ah.cfgNum('idle_sweep.scan_bytes'));
    if (found === null) return '';
    if (found.unsure) { ah.unable('idle-agent-sweep:codex_scan_unsure'); return ''; }
    agents = found.agents.map(function (a) { return { id: a.id, label: a.label, idleSinceMs: a.idleSinceMs }; });
  } else {
    found = ah.transcript.teammates(tp, ah.cfgNum('idle_sweep.scan_bytes'));
    if (found === null) return '';
    if (found.unsure) { ah.unable('idle-agent-sweep:teammates_scan_unsure'); return ''; }
    idStopIds = {};
    found.teammates.forEach(function (f) { if (typeof f.stopId === 'string') idStopIds[f.name] = f.stopId; });
    agents = found.teammates.map(function (f) { return { id: f.name, label: f.name, idleSinceMs: f.idleSinceMs }; });
  }
  // An agent idle past the stale bound is long gone (its stop may have failed as "No task found"), not idle: it drops out.
  var staleMs = ah.cfgNum('idle_sweep.stale_minutes') * ah.cfgNum('idle_sweep.ms_per_minute');
  agents = agents.filter(function (a) { return now - a.idleSinceMs < staleMs; });
  // Only a teammate the tracker shows alive between turns is named or ordered: with the tracker following agents, one it has no row for
  // (gone, removed) or knows as stopped (TaskStop; an approved shutdown leaves the team roster) or dead is not idle. A tracker with no
  // rows (not running, or unreadable) proves nothing either way: the transcript's finding stands.
  if (!codex && agents.length > 0) {
    var tracked = [];
    try { tracked = ah.transcript.trackedAgents(p); } catch (e) { tracked = []; }
    if (!Array.isArray(tracked)) tracked = [];
    agents = agents.filter(function (a) {
      var alive = tracked.length === 0 || ah.transcript.trackedIdle(a.id, tracked);
      if (!alive) idleOrder.skip(ah.cfg('idle_order.kind_teammate'), 'not_idle');
      return alive;
    });
  }
  agents.sort(function (a, b) { return a.idleSinceMs - b.idleSinceMs; });
  var order = idOrder(p, tp, agents, codex, now);
  if (order !== null) {
    idPlans = order.plans;
    if (order.text !== '') return order.text;
    agents = agents.filter(function (a) { return !order.handled[a.id]; });
  }
  var count = ah.settings.num('idle_sweep.num_count'), minutes = ah.settings.num('idle_sweep.num_minutes');
  var fire = agents.length > 0 && (agents.length >= count || agents.some(function (a) { return now - a.idleSinceMs >= minutes * ah.cfgNum('idle_sweep.ms_per_minute'); }));
  return fire ? idMessage(agents, codex, now) : '';
}

// Delivered turns before the same advisory is sent again (a changed set of idle agents is a new advisory and is sent at once); a
// repeat the model already holds is counted as suppressed (only when the interval is on: with 0 the dedupe is the old pending-only one, not this fix).
function idRepeatEvery() {
  var every = ah.settings.num('idle_sweep.num_repeat_every');
  return isFinite(every) && every > 0 ? every : 0;
}

function decide(p) {
  if (ah.env.get(ah.cfg('prompt_emit.judge_child_env')) === '1') return 'allow';
  if (spawn.osHome() === null) { ah.unable('idle-agent-sweep:no_home', 'abandoned'); return 'allow'; } // no absolute HOME: no dedupe state to keep
  if (!ah.settings.bool('idle_sweep.sw_enabled') || p === null || typeof p !== 'object' || ah.settings.skipped(ah.cfg('idle_sweep.skip_name'))) return 'allow';
  idPlans = [];
  var t = idAdvisory(p, idNow());
  if (idPlans.length > 0) {
    ah.commit();
    var due = false;
    idPlans.forEach(function (pl) { idleOrder.apply(pl); if (pl.due.length > 0) due = true; });
    if (due) return { advisory: text.advisoryJson(ah.cfg('idle_sweep.event'), t) }; // the schedule is the repeat control
  }
  if (t === '') return 'allow';
  var emit = true, home = spawn.stateHome();
  if (home.guarded !== true) {
    emit = dedupe.shouldEmit({
      sessionId: p.session_id, transcriptPath: p.transcript_path, key: ah.cfg('idle_sweep.dedupe_key'), content: t,
      keepaliveTurns: idRepeatEvery(),
      normalize: function (x) { return x.replace(new RegExp(ah.cfg('idle_sweep.re_minutes'), 'g'), ''); },
    });
  }
  if (!emit && idRepeatEvery() > 0) ah.metric('misfire_suppressed', ['guard', 'idle-agent-sweep', 'reason', 'repeat_delivered']);
  return emit ? { advisory: text.advisoryJson(ah.cfg('idle_sweep.event'), t) } : 'allow';
}
