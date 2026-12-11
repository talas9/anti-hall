// check = "auto-rotate" (Stop). The decision half of auto-rotate (T-321): a main Claude session on the Orca chat surface that is at or past
// autoRotate.pct (never below autoHandover.pct, so the handover is written first) or the token threshold (autoRotate.maxTokens; 0 follows autoHandover.maxTokens), whose own handover is newer than its last file-changing
// work, with no agent running and no task open, gets a REQUEST file under auto_rotate.dir. A Stop hook cannot send anything and must never
// clear mid-turn, so the `auto_rotate` scheduler job (ah-engine auto-rotate) sends `/clear` to the session's own chat after
// autoRotate.delayMs, once it re-reads the chat as idle; handover-resume then resumes from the handover on the SessionStart(clear).
// On by default (autoRotate.enabled; owner-approved 2026-12-09). Terminal surfaces, Codex and every other harness keep the auto-handover
// advice (nothing can clear them); a child workspace (DevSwarm or Orca) is never rotated in place: it got the finish order (GH #1356, cb.freshness). Writes nothing and answers nothing otherwise. Reuses the auto-handover latch, handover and freshness readers
// (lib/73-state.js cb.*). Keys and texts: auto_rotate.toml (auto_rotate.*).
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

// The attempts (auto_rotate.cap_outcomes: sends, failed and in-doubt sends) the ledger records in the cap window (the executor appends one line per outcome).
function arSentInWindow(now) {
  var lines = ah.fs.tailLines(ah.home() + '/' + arDir() + '/' + arC('auto_rotate.ledger_file'), ah.cfgNum('auto_rotate.ledger_tail_bytes'), false);
  if (!lines) return 0;
  var win = ah.cfgNum('auto_rotate.cap_window_ms'), words = arC('auto_rotate.outcomes'), counted = arC('auto_rotate.cap_outcomes').map(function (k) { return words[k]; }), n = 0;
  for (var i = 0; i < lines.length; i++) {
    if (!lines[i]) continue;
    var r = jx.parse(lines[i]);
    if (r.unsure || r.invalid || !jx.isObj(r.v)) continue;
    if (counted.indexOf(r.v.outcome) >= 0 && typeof r.v.ts === 'number' && now - r.v.ts < win) n++;
  }
  return n;
}

// True while a request of this chat is written, not yet handled by the job and not yet expired, or its send awaits confirmation (no second request is written).
function arPending(id, now) {
  // a send still waiting for its SessionStart(clear) holds the next request too: a second /clear must never reach a session that has
  // just been cleared (the executor marks the send unverified after autoRotate.verifyTimeoutMs; only then may a later Stop ask again)
  var mk = arObject(arDir() + '/' + arC('auto_rotate.marker_prefix') + id + arC('auto_rotate.file_ext'));
  if (mk !== null && mk.status === arC('auto_rotate.statuses').sent && mk.consumedAt === undefined && mk.unverifiedAt === undefined && typeof mk.sentAt === 'number' && now - mk.sentAt < ah.settings.num('auto_rotate.set_verify_timeout_ms')) return true;
  var req = arObject(arDir() + '/' + arC('auto_rotate.request_prefix') + id + arC('auto_rotate.file_ext'));
  if (req === null || typeof req.requestedAt !== 'number') return false;
  if (now - req.requestedAt > ah.cfgNum('auto_rotate.request_ttl_ms') || typeof req.cancelledAt === 'number') return false;
  var handled = arObject(arDir() + '/' + arC('auto_rotate.handled_file'));
  return !(handled !== null && typeof handled[id] === 'number' && handled[id] >= req.requestedAt);
}

// Whether a task of the session is open: its task store when readable, else the transcript tail (as cb.quiet reads it, minus AFK/no-stop,
// which do not forbid a rotation after a handover).
function arOpenTasks(p, lines) {
  var home = ah.home(), sid = p && p.session_id ? String(p.session_id) : '';
  if (home && sid !== '') {
    var gaps = { n: 0, strict: true }, st = tk.storeTasks(home, sid, gaps);
    if (st !== null && gaps.n === 0) return tk.withStore([], st).some(tk.isOpen);
  }
  return cb.hasOpenTasks(lines) === true;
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
// auto_rotate.near_miss_pct of the threshold is counted (auto_rotate.near_miss_metric). When the reading itself is distrusted (near-miss
// or older than the transcript), `out.fromTranscript` is set so the full path measures from the transcript, not the same reading again.
function arUnderThreshold(p, out) {
  if (p.stop_hook_active === true) return false;
  var cfg = cb.resolveEffective(), reading = cfg.enabled ? cb.cheapReading(p.session_id) : null;
  if (reading === null || !isFinite(reading.pct)) return false;
  var rotate = cb.c('ctxbudget.fresh_stages').rotate, none = cb.c('ctxbudget.fresh_actions').none;
  if (cb.freshness(p, reading, cfg, rotate).action !== none) return false;
  var own = cb.codexPayload(p) ? null : cb.ownChat();
  if (own !== null && arWaiting(own, arObject(arDir() + '/' + arC('auto_rotate.request_prefix') + own + arC('auto_rotate.file_ext')))) return false;
  var k = 100 / (100 - ah.cfgNum('auto_rotate.near_miss_pct')), near = Object.assign({}, reading, { pct: reading.pct * k, used: typeof reading.used === 'number' ? reading.used * k : reading.used });
  // a reading in the near-miss band may be one turn old and that turn may have crossed: counted, and the full path decides
  if (cb.freshness(p, near, cfg, rotate).action !== none) { ah.metric(arC('auto_rotate.near_miss_metric'), []); if (out) out.fromTranscript = true; return false; }
  // a reading older than the transcript (by more than the slack the statusline needs to follow a write) predates the turn: the full path
  var tp = typeof p.transcript_path === 'string' && p.transcript_path ? hookProc.open(p, p.transcript_path) : null, mt = tp ? ah.fs.mtimeMs(tp) : null;
  if (mt === null || mt - reading.ts > ah.cfgNum('auto_rotate.reading_slack_ms')) { if (out) out.fromTranscript = true; return false; }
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
  var gate = {};
  if (arUnderThreshold(p, gate)) return 'allow'; // the stored context reading is well under the threshold: the transcript is never read
  var tp = typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null;
  var lines = tp ? ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false) : null;
  if (arHeadless(lines)) return null;
  // the gate distrusted the stored reading (near-miss band or older than the transcript): arRequest measures from the transcript
  var wrote = arRequest(gate.fromTranscript === true ? Object.assign({}, p, { ar_from_transcript: true }) : p, tp, lines);
  if (wrote === false) { var own = cb.codexPayload(p) ? null : cb.ownChat(); if (own !== null) arCancel(own, ah.clock.now()); }
  return 'allow';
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

// True when a request was written, false when this Stop declined (every `return false`), null when it is not this session's Stop.
function arRequest(p, tp, lines) {
  // a Stop another hook already continues is not a rotation point, but it is a turn
  if (p.stop_hook_active === true) return false;
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return false; // the handover must be written first: no auto-handover, no rotation
  var tag = cb.sessionTag(p);
  if (!tag) return false;
  var w = { latch: null, inferred: null }, result = cb.getContextPct(tp, p.session_id, w, { fromTranscript: p.ar_from_transcript === true });
  if (!result || !isFinite(result.pct)) return false;
  // the one freshness decision (GH #1356): the same thresholds on every surface, the action by what the surface can do
  var f = cb.freshness(p, result, cfg, cb.c('ctxbudget.fresh_stages').rotate), acts = cb.c('ctxbudget.fresh_actions');
  if (f.action === acts.none) return false;
  if (f.action === acts.finish) { arChildFinish(tag); return false; } // a child is never rotated in place: its fire ordered handover + DONE
  if (f.action !== acts.rotate) { arMetric('skipped_surface'); return false; } // terminal, Codex or another harness: the advisory stands
  var id = cb.ownChat();
  if (id === null) { arMetric('skipped_surface'); return false; }
  var latch = cb.readLatch(tag), now = ah.clock.now();
  var h = latch.fired === true ? cb.sessionHandover(p) : null;
  var dir = cb.cwdOf(p), fresh = null;
  if (h !== null && h.mtimeMs >= (typeof latch.firedAt === 'number' ? latch.firedAt : 0) - cb.n('ctxbudget.ah_mtime_slack_ms')) fresh = cb.isFresh(lines, h.mtimeMs, dir === null ? null : ah.fs.realpath(dir) || dir);
  if (fresh !== true) { arMetric('skipped_stale'); return false; }
  if (arOpenTasks(p, lines) || cb.recentSpawn(tag, now)) { arMetric('skipped_open_tasks'); return false; }
  var running = ah.transcript.agents(tp);
  if (!running || running.unsure || running.truncated === true || (running.rows && running.rows.length > 0)) { arMetric('skipped_agents'); return false; } // unknown counts as running; a count from a tail of a longer transcript proves no absence
  if (arSentInWindow(now) >= Math.floor(ah.settings.num('auto_rotate.set_max_per_hour'))) { arMetric('skipped_cap'); return false; }
  if (arPending(id, now)) return false;
  var req = { chatId: id, sessionId: String(p.session_id || ''), handover: h.filePath, cwd: dir, transcript: tp, pct: Math.round(result.pct), requestedAt: now, notBefore: now + Math.floor(ah.settings.num('auto_rotate.set_delay_ms')) };
  try { ah.state.writeAtomic(arDir() + '/' + arC('auto_rotate.request_prefix') + id + arC('auto_rotate.file_ext'), JSON.stringify(req)); } catch (e) { ah.unable('auto-rotate:request_write'); return false; }
  arMetric('requested');
  return true;
}
