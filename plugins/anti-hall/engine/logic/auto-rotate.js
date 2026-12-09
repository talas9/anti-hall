// check = "auto-rotate" (Stop). The decision half of auto-rotate (T-321): a main Claude session on the Orca chat surface that is at or past
// autoRotate.pct (never below autoHandover.pct, so the handover is written first) or the token threshold (autoRotate.maxTokens; 0 follows autoHandover.maxTokens), whose own handover is newer than its last file-changing
// work, with no agent running and no task open, gets a REQUEST file under auto_rotate.dir. A Stop hook cannot send anything and must never
// clear mid-turn, so the `auto_rotate` scheduler job (ah-engine auto-rotate) sends `/clear` to the session's own chat after
// autoRotate.delayMs, once it re-reads the chat as idle; handover-resume then resumes from the handover on the SessionStart(clear).
// On by default (autoRotate.enabled; owner-approved 2026-12-09). Terminal surfaces, Codex and every other harness are not supported in v1: they keep the
// auto-handover advice. Writes nothing and answers nothing otherwise. Reuses the auto-handover latch, handover and freshness readers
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

// The chat id of the session's OWN Orca chat, or null when this is not a supported surface (the harness is not Orca, no chat mark, no id).
function arOwnChat() {
  if (ah.harness.name() !== arC('auto_rotate.harness')) return null;
  var mark = arC('auto_rotate.structured_env');
  if (ah.env.get(mark.name) !== mark.on) return null;
  var id = ah.harness.envIdentity(arC('auto_rotate.identity_field'));
  return id !== null && ah.re.test(arC('auto_rotate.id_re'), '', id) ? id : null;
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
  if (req === null || typeof req.requestedAt !== 'number' || typeof req.cancelledAt === 'number') return;
  var handled = arObject(arDir() + '/' + arC('auto_rotate.handled_file'));
  if (handled !== null && typeof handled[id] === 'number' && handled[id] >= req.requestedAt) return;
  req.cancelledAt = now;
  try { ah.state.writeAtomic(rel, JSON.stringify(req)); } catch (e) { ah.unable('auto-rotate:request_cancel'); }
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
  var tp = typeof p.transcript_path === 'string' ? hookProc.open(p, p.transcript_path) : null;
  var lines = tp ? ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false) : null;
  if (arHeadless(lines)) return null;
  var wrote = arRequest(p, tp, lines);
  if (wrote === false) { var own = cb.codexPayload(p) ? null : arOwnChat(); if (own !== null) arCancel(own, ah.clock.now()); }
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

// True when a request was written, false when this Stop declined (every `return false`), null when it is not this session's Stop.
function arRequest(p, tp, lines) {
  // a Stop another hook already continues is not a rotation point, but it is a turn
  if (p.stop_hook_active === true) return false;
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return false; // the handover must be written first: no auto-handover, no rotation
  var tag = cb.sessionTag(p);
  if (!tag) return false;
  var w = { latch: null, inferred: null }, result = cb.getContextPct(tp, p.session_id, w);
  if (!result || !isFinite(result.pct)) return false;
  // the threshold: never below the handover's own (a positive autoRotate.* is a ceiling on top of it; autoRotate.maxTokens 0 follows the handover)
  var pct = Math.max(ah.settings.num('auto_rotate.set_pct'), cfg.pct);
  var tokens = Math.floor(ah.settings.num('auto_rotate.set_max_tokens')), used = typeof result.used === 'number' && isFinite(result.used) ? result.used : null;
  // 0 follows the handover's own token threshold (the handover is always written first, so an equal threshold is safe); a positive value is a ceiling of at least that
  var follow = cfg.maxTokens > 0 ? cfg.maxTokens : 0;
  var maxTokens = tokens > 0 ? Math.max(tokens, follow) : follow;
  var over = (result.pct >= pct && result.windowKnown !== false) || (maxTokens > 0 && used !== null && used >= maxTokens);
  if (!over) return false;
  var id = cb.codexPayload(p) ? null : arOwnChat();
  if (id === null) { arMetric('skipped_surface'); return false; } // terminal, Codex or another harness: the advisory stands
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
