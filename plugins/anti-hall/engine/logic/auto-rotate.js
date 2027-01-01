// check = "auto-rotate" (Stop, Claude and Codex). The decision half of the clear that replaces compaction (T-321, GH #1442): a session at
// or past its one context point (cb.fit) whose own handover is saved, complete and current is cleared and goes on from that handover in a
// new context. A Stop hook cannot send anything and must never clear mid-turn, so it only writes a REQUEST file under auto_rotate.dir; the
// `auto_rotate` scheduler job clears the session's own chat after autoRotate.delayMs, once it re-reads the chat as idle, then sends the
// prompt that starts the new context, and handover-resume points that at the handover.
// Open tasks never hold the clear: they are in the handover. Agents still running hold it for auto_rotate.agent_wait_ms at most (their
// result starts a turn, and that turn's Stop asks again), past the hard stop, where the session can do nothing, for
// auto_rotate.agent_wait_locked_ms (cb.holdEnd). Orca refuses to clear a chat with any
// background work, so a Stop that finds some orders the session to stop it, by name, a bounded number of times (arStopOrder). At the
// automatic clear of a Claude session (cb.agentsFinish) that order names only waits and commands until the agents' time is over, past the
// hard stop too. An idle chat gets no Stop when that time ends: the job sends the clear then, a chat whose agent still runs is busy and is
// tried again (auto_rotate.retry_outcomes, max_attempts), and the give-up prompt starts the turn whose Stop sends the last order.
// A session the engine cannot clear (a terminal or auto-rotate off) only gets its handover noted, so the owner's own /clear resumes from it; a child workspace nothing
// can clear got the finish order (cb.freshness). Every decline of a session at its point is counted and kept for `doctor` (cb.declined).
// Keys and texts: auto_rotate.toml (auto_rotate.*).
'use strict';

function arC(k) { return ah.cfg(k); }
function arMetric(outcome) { ah.metric(arC('auto_rotate.metric'), ['outcome', arC('auto_rotate.outcomes')[outcome]]); }
function arDir() { return arC('auto_rotate.dir'); }

// Node's os.homedir() for this call (see auto-handover-pause-nag.js): false when there is none or it is the real home under a test marker.
function arAdopt(p) {
  var why = hookProc.adoptHome();
  if (why === null) return true;
  ah.unable('auto-rotate:' + why);
  if (why !== 'relative_home') return false;
  var h = hookProc.home(p);
  if (h === null) return false;
  ah.useHome(h);
  return true;
}

function arObject(rel) {
  var raw = ah.state.readText(rel);
  if (raw === null) return null;
  try { var o = JSON.parse(raw); return o && typeof o === 'object' && !Array.isArray(o) ? o : null; } catch (e) { return null; }
}

// True while a send to this chat still awaits its SessionStart(clear): a second one must never reach a session that has just been cleared
// (the executor marks the send unverified after autoRotate.verifyTimeoutMs; only then may a later Stop ask again). A request that still
// waits for the job never counts: this turn ran after it, so the job would drop it, and this Stop renews it.
function arInFlight(id, sid, now) {
  var mk = arObject(cb.rotFile('auto_rotate.marker_prefix', id));
  if (mk !== null && typeof mk.clearedAt === 'number' && mk.sessionId === sid) return true; // this very session was cleared: nothing left to end
  return mk !== null && mk.status === arC('auto_rotate.statuses').sent && mk.consumedAt === undefined && mk.clearedAt === undefined && mk.unverifiedAt === undefined && typeof mk.sentAt === 'number' && now - mk.sentAt < ah.settings.num('auto_rotate.set_verify_timeout_ms');
}

// A Stop that declines is a turn after any request still waiting for the job: mark that request cancelled (the file stays; the job
// records the outcome), so a /clear never reaches a session that moved on. Only a request the job has not handled is marked.
function arCancel(id, now) {
  var rel = arDir() + '/' + arC('auto_rotate.request_prefix') + id + arC('auto_rotate.file_ext');
  var req = arObject(rel);
  if (!arWaiting(id, req)) return;
  req.cancelledAt = now;
  try { ah.state.writeAtomic(rel, JSON.stringify(req)); } catch (e) { ah.unable('auto-rotate:request_cancel'); }
}

// Whether the chat's request file still waits for the job: it has requestedAt, is not cancelled and was not handled at/after requestedAt.
// Request files persist after a rotation, so mere existence must not send a Stop down the full path.
function arWaiting(id, req) {
  if (req === null || typeof req.requestedAt !== 'number' || typeof req.cancelledAt === 'number') return false;
  var handled = arObject(arDir() + '/' + arC('auto_rotate.handled_file'));
  return !(handled !== null && typeof handled[id] === 'number' && handled[id] >= req.requestedAt);
}

// The cheap gate of the Stop check: the session's stored context reading (the statusline's or the hook writer's, never the transcript)
// decides when it is under the rotation threshold, so the common Stop reads no transcript tail. True only when the reading is fresh, the
// threshold is not crossed, it is not in the near-miss band, it is not older than the transcript and no pending request of the chat waits to be cancelled (that Stop must take the full path). A reading within
// auto_rotate.near_miss_pct of the threshold is counted (auto_rotate.near_miss_metric). A distrusted reading (near-miss or older than the
// transcript) takes the full path, which measures from the transcript.
function arUnderThreshold(p) {
  if (p.stop_hook_active === true || cb.codexPayload(p)) return false;
  var cfg = cb.resolveEffective(), reading = cfg.enabled ? cb.cheapReading(p.session_id) : null;
  if (reading === null || !isFinite(reading.pct)) return false;
  var none = cb.c('ctxbudget.fresh_actions').none;
  if (cb.freshness(p, reading, cfg).action !== none) return false;
  var own = cb.ownChat(p) || cb.ownWorker(p);
  if (own !== null && arWaiting(own, arObject(arDir() + '/' + arC('auto_rotate.request_prefix') + own + arC('auto_rotate.file_ext')))) return false;
  var k = 100 / (100 - ah.cfgNum('auto_rotate.near_miss_pct')), near = Object.assign({}, reading, { pct: reading.pct * k, used: typeof reading.used === 'number' ? reading.used * k : reading.used });
  // a reading in the near-miss band may be one turn old and that turn may have crossed: counted, and the full path decides
  if (cb.freshness(p, near, cfg).action !== none) { ah.metric(arC('auto_rotate.near_miss_metric'), []); return false; }
  // a reading older than the transcript (by more than the slack the statusline needs to follow a write) predates the turn: the full path
  if (cb.readingPredates(p, reading.ts)) return false;
  return true;
}

function decide(p) {
  if (ah.env.get(arC('ctxbudget.judge_child_env')) === arC('ctxbudget.judge_child_on')) return 'allow';
  // a subagent's Stop is never a rotation point
  if (p === null || typeof p !== 'object' || arC('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return 'allow';
  if (!ah.settings.bool('auto_rotate.set_enabled')) return 'allow';
  if (ah.settings.skipped(arC('auto_rotate.skip_name'))) return 'allow';
  if (!arAdopt(p)) return 'allow';
  // A Stop of a transcript that is not the chat's own entrypoint (a one-shot `claude -p` child that inherited the chat's environment) is
  // not the session and not a turn of it: it neither requests nor cancels anything. Checked after the enabled test (a disabled install
  // reads no transcript) and before the only two calls that act (arRequest, arCancel); the tail is read once and handed to arRequest.
  if (arUnderThreshold(p)) return 'allow'; // the stored context reading is well under the threshold: the transcript is never read
  var tp = typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null;
  var lines = tp ? ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false) : null;
  if (!cb.codexPayload(p) && cb.ownWorker(p) === null && arHeadless(lines)) return 'allow';
  var wrote, attempt = { reason: null };
  try {
    wrote = arRequest(p, tp, lines, attempt);
  } catch (e) {
    if (!arDoneFailure(p, 'check_error', e)) throw e;
    ah.unable('auto-rotate:check_error');
    attempt.reason = 'check_error';
    wrote = false;
  }
  if (attempt.reason !== 'check_error' && (wrote === false || attempt.reason !== null)) arDoneFailure(p, attempt.reason || 'declined');
  var order = wrote !== null && typeof wrote === 'object';
  if (wrote === false || order) { var own = cb.ownChat(p) || cb.ownWorker(p); if (own !== null) arCancel(own, ah.clock.now()); }
  return order ? wrote : 'allow';
}

// Leave one breadcrumb per accepted session and reason. This record is only diagnostic: the next Stop evaluates the request again.
function arDoneFailure(p, reason, error) {
  try {
    var rec = cb.doneRecord(p);
    if (rec === null) return false;
    var key = arDir() + '/done-failure-' + ho.sanitize(rec.sessionId) + '-' + reason;
    if (ah.state.readText(key) === '1') return true;
    var lock = ah.state.lock(key + '.lock', 'auto_rotate', 0);
    if (lock === null) return true;
    try {
      if (ah.state.readText(key) === '1') return true;
      var row = { ts: ah.clock.now(), outcome: 'stop_declined', sessionId: rec.sessionId, chatId: rec.chatId || '', detail: reason };
      if (error && typeof error.message === 'string') row.error = error.message.slice(0, ah.cfgNum('auto_rotate.failure_error_max'));
      if (!ah.state.writeAtomic(key, '1')) { ah.unable('auto-rotate:failure_marker'); return true; }
      var appended = false;
      try { appended = ah.state.appendFile(arDir() + '/' + arC('auto_rotate.ledger_file'), JSON.stringify(row) + '\n'); } catch (e) { /* retry next Stop */ }
      if (!appended) {
        ah.state.writeAtomic(key, '0');
        ah.unable('auto-rotate:failure_ledger');
      }
    } finally { ah.state.unlock(lock); }
  } catch (e) { ah.unable('auto-rotate:failure_ledger'); }
  return true;
}

// Whether a transcript tail names an entrypoint other than the chat surface's own (auto_rotate.chat_entrypoint): a headless child, the SDK
// or a terminal CLI. A tail with no entrypoint field is not judged.
function arHeadless(lines) {
  if (!lines) return false;
  var e = arC('auto_rotate.chat_entrypoint'), allowed = e.allowed || [], marker = '"' + e.key + '":"';
  for (var i = 0; i < lines.length; i++) {
    var at = lines[i] ? lines[i].indexOf(marker) : -1;
    if (at < 0) continue;
    var rest = lines[i].slice(at + marker.length), name = rest.slice(0, Math.max(0, rest.indexOf('"')));
    if (allowed.indexOf(name) < 0) return true;
  }
  return false;
}

// A child workspace past the rotation threshold: counted once per session (the auto-handover latch carries the mark). The Stop checks of
// one request run in order (the dispatcher's evaluate loop), so the pause nag's latch write is already on disk: the mark is merged into
// the latch read here, never written over it.
function arChildFinish(tag) {
  var latch = cb.readLatch(tag);
  if (typeof latch.childFinishAt === 'number') return;
  arMetric('child_finish');
  cb.writeLatch(tag, Object.assign({}, latch, { childFinishAt: ah.clock.now() }));
}

// The session's running background work as the host lists it (the Stop payload's own field), or null where it does not say.
function arTasks(p) {
  var rows = p[arC('stop_channel.pending_field')];
  return Array.isArray(rows) ? rows.filter(function (r) { return r && typeof r === 'object' && typeof r.id === 'string' && r.id !== ''; }) : null;
}

// The order to stop that work before the clear, or null. Once for each piece of work, once more for agents that outlast their hold
// (`late`), and auto_rotate.stop_orders_max times in all per handover order; the latch keeps the count, and an order whose count could not
// be kept is never sent. `reserve`: agents still have time, so the last of those times is kept for the order that names them.
// `locked`: the session is past its hard stop, so the minutes named are what is left of its shorter wait (cb.waitMin).
// `last`: the clear of a locked session was given up while agents ran; the order that names them all goes out once more than
// auto_rotate.stop_orders_max allows if it was never sent (0 still means no order).
function arStopOrder(p, tag, latch, tasks, late, reserve, locked, last) {
  if (tasks === null || tasks.length === 0) return null;
  var was = latch.stopOrders && typeof latch.stopOrders === 'object' && Array.isArray(latch.stopOrders.ids) ? latch.stopOrders : { n: 0, ids: [], late: false };
  var ids = tasks.map(function (r) { return r.id; }), fresh = ids.some(function (id) { return was.ids.indexOf(id) < 0; });
  var most = ah.cfgNum('auto_rotate.stop_orders_max'), room = last ? most > 0 : was.n < most - (reserve ? 1 : 0);
  if (!room || (!fresh && !(late && was.late !== true)) || (last && was.late === true)) return null;
  var next = { n: was.n + 1, ids: was.ids.concat(ids.filter(function (id) { return was.ids.indexOf(id) < 0; })), late: late || was.late === true };
  cb.writeLatch(tag, Object.assign({}, latch, { stopOrders: next }));
  var kept = cb.readLatch(tag).stopOrders;
  if (!kept || kept.n !== next.n) return null;
  cb.declined('stop_ordered');
  var max = ah.cfgNum('auto_rotate.stop_order_list_max'), names = tasks.slice(0, max).map(function (r) { return text.clean(arAgent(r)); });
  if (tasks.length > max) names.push(text.render(arC('auto_rotate.stop_order_more'), { n: tasks.length - max }));
  var what = text.render(arC('auto_rotate.stop_order_what'), { tasks: names.join(arC('auto_rotate.stop_order_sep')) });
  // less than a minute of the wait left is no time to promise: every one of them is stopped
  var min = cb.waitMin(p, locked), key = late || min < 1 ? 'auto_rotate.stop_order_late' : cb.agentsFinish(p) ? 'auto_rotate.stop_order_instead' : 'auto_rotate.stop_order_instead_now';
  var reason = text.message('order', cb.c('ctxbudget.ah_guard'), {
    what: what, why: arC('auto_rotate.stop_order_why'), instead: cb.codexPayload(p) ? cb.stopOwn(p) : text.render(arC(key), { min: min }),
    details: what.length > ah.cfgNum('auto_rotate.stop_order_what_max'), // a list too long to show is in the session's details file
  }, p.session_id);
  return { exact: { code: 0, out: text.render(cb.c('ctxbudget.stop_block_line'), { reason: JSON.stringify(reason) }), err: '' } };
}

// Whether a given-up clear (`mark`) is out of date: the request it came from named running agents and one of them is no longer in `ids`
// (null: the list cannot tell), or a request was already written after it.
function arPastGiveUp(p, id, mark, ids) {
  var req = arObject(cb.rotFile('auto_rotate.request_prefix', id));
  if (req === null || req.sessionId !== String(p.session_id || '') || !Array.isArray(req.runningIds)) return false;
  if (req.requestedAt > mark.gaveUpAt) return true;
  return ids !== null && req.runningIds.some(function (x) { return ids.indexOf(x) < 0; });
}

// The host's list of background work as the recheck record keeps it (null: the host did not say): per row only what the hold and the new
// context's note need, at most auto_rotate.recheck_tasks_max rows after excluding watches.
function arTaskEvidence(rec, tasks) {
  if (tasks === null) return null;
  var kinds = arC('auto_rotate.task_watch_types');
  tasks = tasks.filter(function (r) { return kinds.indexOf(r.type) < 0 && kinds.indexOf(r.taskType) < 0 && kinds.indexOf(r.shellKind) < 0; });
  var keep = ['id', 'type', 'taskType', 'shellKind'].concat(arC('auto_rotate.agent_keys')), max = ah.cfgNum('auto_rotate.recheck_tasks_max'), cap = ah.cfgNum('auto_rotate.agent_text_max');
  rec.tasksTruncated = tasks.length > max;
  return tasks.slice(0, max).map(function (r) {
    var o = {};
    keep.forEach(function (k) { if (typeof r[k] === 'string') o[k] = r[k].slice(0, cap); });
    return o;
  });
}

// The chat's recheck record (GH #1442): written by every Stop that finds the chat at or past its point on a surface the engine clears, so
// that the auto_rotate job can look again once the chat is idle (a Stop that declined, or a request that came to nothing, leaves no other
// trace to act on). One small file per chat; the next Stop of the chat overwrites it, which starts its life again. `reason` is why this Stop
// did or did not ask; `pastHard`/`pastClear` are whether the session was past its hard stop (a handover that work overtook still counts then)
// and its latest rotation point (nothing holds the clear then).
function arRecheck(p, id, latch, tp, why, result, cfg, tasks) {
  if (id === null || cb.ownWorker(p) !== null || !ah.settings.bool('auto_rotate.set_recheck')) return;
  // a record needs the time of the order too (the job only looks at records that hold both times): a Stop whose order never fired leaves none
  if (typeof latch.firedAt !== 'number' || !isFinite(latch.firedAt)) return;
  var rec = { chatId: id, sessionId: String(p.session_id || ''), cwd: cb.cwdOf(p), transcript: tp, orderedAt: latch.firedAt, writtenAt: ah.clock.now(), reason: arC('auto_rotate.recheck_reasons')[why], role: cb.doneRole(), pastHard: cb.past(result, cfg, 'hardTokens') === true, pastClear: cb.past(result, cfg, 'clearTokens') === true, pct: isFinite(result.pct) ? Math.round(result.pct) : null };
  if (cb.codexPayload(p)) { rec.codex = true; rec.workspace = cb.childWorkspace(); rec.worker = leadRole.worker(); }
  rec.tasks = arTaskEvidence(rec, tasks);
  // below the point only the request for a clear stands behind this record: it ends with that request
  if (latch.demanded === true && !cb.overThreshold(result, cfg)) rec.asked = true;
  try { ah.state.writeAtomic(cb.rotFile('auto_rotate.recheck_prefix', id), JSON.stringify(rec)); } catch (e) { ah.unable('auto-rotate:recheck_write'); }
}

// True when a request was written, false when this Stop declined (every `return false`), null when it is not this session's Stop, a verdict
// when the session must first stop its own background work.
function arRequest(p, tp, lines, attempt) {
  function decline(reason) { attempt.reason = reason; return false; }
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return decline('handover_disabled'); // the handover must be written first: no auto-handover, no clear
  var tag = cb.sessionTag(p);
  if (!tag) return decline('missing_session');
  var w = { latch: null, inferred: null }, result = cb.getContextPct(tp, p.session_id, w);
  // a clear asked for needs no usable reading (early in a session there is none)
  var asked = cb.demanded(p);
  if (!asked && (!result || !isFinite(result.pct) || (cb.codexPayload(p) && cb.orcaChat(p) && result.source !== 'codex-transcript'))) return decline('missing_context_reading');
  if (!result || !isFinite(result.pct)) result = { pct: NaN };
  var f = cb.freshness(p, result, cfg), acts = cb.c('ctxbudget.fresh_actions'); // the one point (GH #1442), the action by what the surface can do
  if (f.action === acts.none) return decline('no_clear_due');
  if (f.action === acts.finish) { arChildFinish(tag); return decline('child_finish'); } // nothing can clear this child: its fire ordered handover + DONE
  var latch = cb.readLatch(tag), now = ah.clock.now(), dir = cb.cwdOf(p), file = null, h = cb.savedHandover(p, latch);
  var codex = cb.codexPayload(p) && f.action === acts.rotate, tasks = arTasks(p), proof;
  var locked = cb.agentsFinish(p) && cb.past(result, f.cfg, 'hardTokens');
  if (locked) latch = cb.lock(tag, latch);
  if (codex) cb.codexStalled(p, cb.ownChat(p));
  if (codex && h !== null) {
    proof = cb.rolloutProof(p, h.mtimeMs);
    var inactive = proof && proof.inactive.length && !latch.inactiveNotice;
    if (!proof || !proof.fresh || proof.tasks.length || inactive) arRecheck(p, cb.ownChat(p) || cb.ownWorker(p), latch, tp, 'stale', result, f.cfg, tasks || []);
    if (!proof || !proof.fresh) {
      var notice = proof ? 'ctxbudget.codex_stale' : 'ctxbudget.codex_uncertain';
      attempt.reason = proof ? 'stale_rollout' : 'unknown_rollout';
      if (latch.rolloutNotice === notice) return false;
      cb.writeLatch(tag, Object.assign({}, latch, { rolloutNotice: notice }));
      return { exact: { code: 0, out: text.render(cb.c('ctxbudget.stop_block_line'), { reason: JSON.stringify(cb.c(notice)) }), err: '' } };
    }
    if (inactive && !proof.tasks.length) {
      cb.writeLatch(tag, Object.assign({}, latch, { inactiveNotice: true }));
      var line = cb.r('ctxbudget.codex_inactive', { ids: proof.inactive.slice(0, arC('auto_rotate.stop_order_list_max')).join(arC('auto_rotate.stop_order_sep')) });
      return { exact: { code: 0, out: text.render(cb.c('ctxbudget.stop_block_line'), { reason: JSON.stringify(line) }), err: '' } };
    }
    tasks = (tasks || []).concat(proof.tasks);
  }
  var fresh = h === null ? null : codex ? proof.fresh : cb.isFresh(lines, h.mtimeMs, dir === null ? null : ah.fs.realpath(dir) || dir);
  if (h !== null && fresh === true) file = h.filePath;
  // past the hard stop there is no room to refresh it: a saved one that KNOWN work followed is better than a compaction; one whose
  // freshness cannot be told (no readable transcript) waits
  else if (h !== null && fresh === false && cb.past(result, f.cfg, 'hardTokens')) file = h.filePath;
  if (file === null) { cb.declined('skipped_stale'); if (f.action === acts.rotate) arRecheck(p, cb.ownChat(p) || cb.ownWorker(p), latch, tp, 'stale', result, f.cfg, tasks); return decline(h === null ? 'no_eligible_handover' : 'stale_handover'); }
  cb.noteOwnerClear(p, file);
  var id = f.action === acts.rotate ? cb.ownChat(p) || cb.ownWorker(p) : null;
  if (id === null) { cb.declined('skipped_surface'); return decline('unsupported_surface'); }
  if (arInFlight(id, String(p.session_id || ''), now)) { arRecheck(p, id, latch, tp, 'in_flight', result, f.cfg, tasks); return null; }
  var mark = arObject(cb.rotFile('auto_rotate.marker_prefix', id));
  // the host's own list of background work decides where it is given; else the transcript is scanned for running agents
  var worker = cb.ownWorker(p) === id, running = tasks !== null ? null : ah.transcript.agents(tp);
  var kinds = arC(worker ? 'auto_rotate.worker_monitors' : tasks !== null ? 'auto_rotate.task_watch_types' : 'auto_rotate.watch_kinds'), delay = Math.floor(ah.settings.num('auto_rotate.set_delay_ms')), hold = 0;
  // A worker must also stop its background shells. Monitors may stay running.
  var rows = (tasks !== null ? tasks : running && running.rows ? running.rows : []).filter(function (r) { return kinds.indexOf(r.type) < 0 && kinds.indexOf(r.taskType) < 0 && kinds.indexOf(r.shellKind) < 0; });
  var ids = rows.map(function (r) { return r.id; }), finish = cb.agentsFinish(p);
  // given up for this order: its owner was told what to type, and asking again would only repeat that. An agent that ended since is news.
  var known = tasks !== null || !!(running && running.rows && !running.unsure && !running.truncated);
  // A session past its hard stop can do nothing else, a clear asked for by hand included: there the unused last order goes out first, once,
  // and the Stop after its agents ended asks again.
  var stuck = !codex && !worker && cb.past(result, f.cfg, 'hardTokens');
  if (cb.gaveUp(mark, p, latch) && !((finish || stuck) && arPastGiveUp(p, id, mark, known ? ids : null))) {
    var last = stuck && rows.length > 0 ? arStopOrder(p, tag, latch, tasks, true, false, true, true) : null;
    if (last !== null) return last;
    cb.declined('gave_up');
    return decline('executor_gave_up');
  }
  var kept = cb.askedSince(p, id, latch), since = kept === null ? now : kept, until = cb.holdEnd(p, latch, since, locked);
  // at the latest rotation point nothing holds the clear, so there the agents' time is over as well
  var late = rows.length > 0 && (now >= until || (finish && cb.past(result, f.cfg, 'clearTokens')));
  // while a Claude session's agents have time, the order leaves them out, past the hard stop too: their results start turns, and the job
  // sends the clear when the time ends. With less than a minute left the order's text stops them all, so it names them too.
  var spent = late || (finish && rows.length > 0 && cb.waitMin(p, locked) < 1);
  var named = worker ? rows : tasks === null || !finish || spent ? tasks : tasks.filter(function (r) { return rows.indexOf(r) < 0; });
  var order = arStopOrder(p, tag, latch, named, spent, finish && rows.length > 0 && !spent, locked);
  if (order !== null) return order;
  if (codex && rows.length) return decline('running_helpers');
  if (worker) {
    if (rows.length || (tasks === null && (!running || !running.rows || running.unsure || running.truncated || cb.recentSpawn(tag, now)))) return decline('worker_background');
    var completed = cb.doneHandover(p);
    if (!completed || completed.filePath !== ah.fs.realpath(file)) return decline('worker_handover_mismatch');
    return cb.askClear(Object.assign({}, p, { cm_work_stopped: true }), id, completed.filePath, result, delay, [], since) || decline('request_write');
  }
  // they hold it for a short time counted from the first time it was asked for, as does (only where the host gives no list) a count that
  // proves no absence or a spawn of the last minutes; at the latest rotation point nothing holds it
  if (!cb.past(result, f.cfg, 'clearTokens')) {
    if (rows.length > 0) { hold = until - since; cb.declined('waiting_agents'); }
    else if (tasks === null && (!running || running.unsure || running.truncated === true || cb.recentSpawn(tag, now))) hold = Math.min(cb.n('ctxbudget.ah_spawn_activity_ms'), until - since);
  }
  var asked = cb.askClear(p, id, file, result, Math.max(delay, since + hold - now), rows.map(arAgent), since, null, proof, ids);
  if (asked) arRecheck(p, id, latch, tp, 'asked', result, f.cfg, tasks);
  return asked || decline('request_write');
}

// One running agent as the new context is told it: its id and what it was started for.
function arAgent(r) { return cb.agentLine(r); }
