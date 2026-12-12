// check = "auto-rotate" (Stop, Claude and Codex). The decision half of the clear that replaces compaction (T-321, GH #1442): a session at
// or past its one context point (cb.fit) whose own handover is saved and current is cleared and goes on from that handover in a new
// context. A Stop hook cannot send anything and must never clear mid-turn, so it only writes a REQUEST file under auto_rotate.dir; the
// `auto_rotate` scheduler job sends `/clear` to the session's own chat after autoRotate.delayMs, once it re-reads the chat as idle;
// handover-resume then resumes from the handover on the SessionStart(clear) and the job starts the next turn.
// Open tasks never hold the clear: they are in the handover. Agents still running hold it for auto_rotate.agent_wait_ms at most (their
// result starts a turn, and that turn's Stop asks again); past it they are named to the new context. A session the engine cannot clear
// (a terminal, Codex, auto-rotate off) only gets its handover noted, so the owner's own /clear resumes from it; a child workspace nothing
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

// True while a request of this chat is written, not yet handled by the job and not yet expired, or its send awaits confirmation (no second request is written).
function arPending(id, now) {
  // a send still waiting for its SessionStart(clear) holds the next request too: a second /clear must never reach a session that has
  // just been cleared (the executor marks the send unverified after autoRotate.verifyTimeoutMs; only then may a later Stop ask again)
  var mk = arObject(arDir() + '/' + arC('auto_rotate.marker_prefix') + id + arC('auto_rotate.file_ext'));
  if (mk !== null && mk.status === arC('auto_rotate.statuses').sent && mk.consumedAt === undefined && mk.unverifiedAt === undefined && typeof mk.sentAt === 'number' && now - mk.sentAt < ah.settings.num('auto_rotate.set_verify_timeout_ms')) return true;
  var req = arObject(arDir() + '/' + arC('auto_rotate.request_prefix') + id + arC('auto_rotate.file_ext'));
  if (req === null || typeof req.requestedAt !== 'number') return false;
  if (now - Math.max(req.requestedAt, typeof req.notBefore === 'number' ? req.notBefore : 0) > ah.cfgNum('auto_rotate.request_ttl_ms') || typeof req.cancelledAt === 'number') return false;
  var handled = arObject(arDir() + '/' + arC('auto_rotate.handled_file'));
  return !(handled !== null && typeof handled[id] === 'number' && handled[id] >= req.requestedAt);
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
  var none = cb.c('ctxbudget.fresh_actions').none;
  if (cb.freshness(p, reading, cfg).action !== none) return false;
  var own = cb.codexPayload(p) ? null : cb.ownChat();
  if (own !== null && arWaiting(own, arObject(arDir() + '/' + arC('auto_rotate.request_prefix') + own + arC('auto_rotate.file_ext')))) return false;
  var k = 100 / (100 - ah.cfgNum('auto_rotate.near_miss_pct')), near = Object.assign({}, reading, { pct: reading.pct * k, used: typeof reading.used === 'number' ? reading.used * k : reading.used });
  // a reading in the near-miss band may be one turn old and that turn may have crossed: counted, and the full path decides
  if (cb.freshness(p, near, cfg).action !== none) { ah.metric(arC('auto_rotate.near_miss_metric'), []); if (out) out.fromTranscript = true; return false; }
  // a reading older than the transcript (by more than the slack the statusline needs to follow a write) predates the turn: the full path
  if (cb.readingPredates(p, reading.ts)) { if (out) out.fromTranscript = true; return false; }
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
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return false; // the handover must be written first: no auto-handover, no clear
  var tag = cb.sessionTag(p);
  if (!tag) return false;
  var w = { latch: null, inferred: null }, result = cb.getContextPct(tp, p.session_id, w, { fromTranscript: p.ar_from_transcript === true });
  if (!result || !isFinite(result.pct)) return false;
  var f = cb.freshness(p, result, cfg), acts = cb.c('ctxbudget.fresh_actions'); // the one point (GH #1442), the action by what the surface can do
  if (f.action === acts.none) return false;
  if (f.action === acts.finish) { arChildFinish(tag); return false; } // nothing can clear this child: its fire ordered handover + DONE
  var latch = cb.readLatch(tag), now = ah.clock.now(), dir = cb.cwdOf(p), file = null, h = cb.savedHandover(p, latch);
  if (h !== null && cb.isFresh(lines, h.mtimeMs, dir === null ? null : ah.fs.realpath(dir) || dir) === true) file = h.filePath;
  // ordered again at this very turn end and still none: the newest snapshot of this session since the order stands in
  else if (p.stop_hook_active === true && latch.fired === true) file = arSnapshot(p, latch);
  if (file === null) { cb.declined('skipped_stale'); return false; }
  cb.noteOwnerClear(p, file);
  var id = f.action === acts.rotate ? cb.ownChat() : null;
  if (id === null) { cb.declined('skipped_surface'); return false; }
  if (arPending(id, now)) return null; // asked already: that request stands
  var running = ah.transcript.agents(tp), rows = running && running.rows ? running.rows : [], wait = Math.floor(ah.settings.num('auto_rotate.set_delay_ms'));
  // an agent whose result is still to come holds the clear, for a bounded time; a count that proves no absence, or a spawn of the last
  // minutes, holds it only as long as a spawn counts as activity
  if (rows.length > 0) { wait = Math.max(wait, ah.cfgNum('auto_rotate.agent_wait_ms')); cb.declined('waiting_agents'); }
  else if (!running || running.unsure || running.truncated === true || cb.recentSpawn(tag, now)) wait = Math.max(wait, cb.n('ctxbudget.ah_spawn_activity_ms'));
  return cb.askClear(p, id, file, result, wait, rows.map(arAgent));
}

// One running agent as the new context is told it: its id and what it was started for.
function arAgent(r) {
  var keys = arC('auto_rotate.agent_keys'), parts = [];
  for (var i = 0; i < keys.length; i++) if (r && typeof r[keys[i]] === 'string' && r[keys[i]] !== '' && parts.indexOf(r[keys[i]]) < 0) parts.push(r[keys[i]].slice(0, ah.cfgNum('auto_rotate.agent_text_max')));
  return parts.join(' ');
}

// The newest PreCompact snapshot of this session written since the order, or null.
function arSnapshot(p, latch) {
  var dir = cb.cwdOf(p);
  if (dir === null) return null;
  var c = ho.collect(ah.path.join(cb.repoRoot(dir), cb.c('ctxbudget.ah_handover_dir_rel')), ho.precompactRe, ho.sanitize(p.session_id));
  c.sort(function (a, b) { return b.mtimeMs - a.mtimeMs; });
  return c.length > 0 && c[0].mtimeMs >= (typeof latch.firedAt === 'number' ? latch.firedAt : 0) ? c[0].filePath : null;
}
