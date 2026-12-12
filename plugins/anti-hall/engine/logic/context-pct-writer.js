// check = "context-pct-writer" (UserPromptSubmit, Stop, PostToolUse, PostCompact; Claude and Codex; engine-only; GH #1310). Keeps the session's context
// reading (<home>/.anti-hall/context-pct/<tag>.json, the file the statusline writer makes) current WITHOUT the anti-hall statusline: when the
// host statusLine belongs to another tool the statusline writer never runs, and every reader (auto-handover, the Orca panel) would see no
// reading. The figure is the transcript's own newest usage (cb.estimate, the estimate auto-handover already uses), so the writer says
// nothing and blocks nothing: state only.
// Order, cheapest first: skip (subagent, judge child, setting off, no session id, no home); read the small context file; stop when an exact
// statusline reading is fresher than ctxbudget.pct_fresh_ms (the statusline stays the preferred source) or when this writer wrote
// less than ctxbudget.pct_hook_interval_ms ago (the throttle); only then read the transcript tail and write atomically. The record carries
// ctxbudget.pct_source_key = ctxbudget.pct_source_hook plus the window flags, so cb.readStore and cb.readSticky never take it for an exact
// reading or a stored window, and the statusline writer replaces it at once. A window of unknown size stores NO percent (pct null, tokens kept):
// readers must check windowKnown. With no figure yet, or after a compaction (ctxbudget.pct_reset_event), a marker record (pct null) is written.
// Keys: ctxbudget.toml (ctxbudget.pct_*, ctxbudget.set_ah_pct_hooks).
'use strict';

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  // an auto-compact that ran is a defect (GH #1442): counted for main sessions and subagents, and kept for the doctor line
  if (p.hook_event_name === ah.cfg('ctxbudget.pct_reset_event') && p.trigger === ah.cfg('codex_handover.trigger_auto')) {
    ah.metric('auto_compact_total', ['outcome', 'ran']);
    try { ah.state.appendFile(ah.cfg('auto_rotate.dir') + '/' + ah.cfg('auto_rotate.compacts_file'), JSON.stringify({ ts: ah.clock.now() }) + '\n'); } catch (e) { ah.unable('context-pct-writer:compacts_file'); }
  }
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return 'allow'; // a subagent's turn: the main session's figure is not its own
  if (!ah.settings.bool('ctxbudget.set_ah_pct_hooks')) return 'allow';
  var tag = cb.tagFromSessionId(p.session_id);
  if (!tag || typeof p.transcript_path !== 'string' || !p.transcript_path) return 'allow';
  if (spawn.osHome() === null) { ah.unable('context-pct-writer:no_home', 'abandoned'); return 'allow'; } // no absolute HOME: nowhere to write
  var rel = cb.rel(cb.c('ctxbudget.pct_dir'), tag + '.json'), prev = cb.readObj(rel), now = ah.clock.now();
  var marker = function () { // a record with no figure: readers see "unknown" and the throttle below still applies
    var m = { pct: null, usedTokens: null, maxTokens: null, ts: now }, label = null, known = false;
    var win = cb.readSticky(tag); // a window a statusline reading stated survives the marker (readSticky skips a guessed hook window)
    if (win) { m.maxTokens = win.maxTokens; label = 'sticky'; known = true; }
    m[cb.c('ctxbudget.pct_source_key')] = cb.c('ctxbudget.pct_source_hook');
    m[cb.c('ctxbudget.pct_hook_known_key')] = known;
    m[cb.c('ctxbudget.pct_hook_label_key')] = label;
    return m;
  };
  // after a compaction the transcript's newest usage row is still the pre-compact one: drop the figure until the next real turn
  if (p.hook_event_name === ah.cfg('ctxbudget.pct_reset_event')) {
    if (cb.isHookRecord(prev)) cb.atomic(rel, marker());
    return 'allow';
  }
  var prevTs = prev && typeof prev.ts === 'number' ? prev.ts : 0;
  if (prev && prevTs) {
    var age = now - prevTs;
    if (cb.isHookRecord(prev)) { if (age >= 0 && age < ah.cfgNum('ctxbudget.pct_hook_interval_ms')) return 'allow'; }
    else if (typeof prev.pct === 'number' && isFinite(prev.pct) && age >= 0 && age < ah.cfgNum('ctxbudget.pct_fresh_ms')) return 'allow'; // an exact reading is fresh: keep it
  }
  var tp = hookProc.open(p, p.transcript_path), w = { inferred: null };
  var r = cb.estimate(tp, tag, w);
  if (!r || !isFinite(r.pct)) { cb.atomic(rel, marker()); return 'allow'; } // no figure yet: the marker makes the throttle apply to the next try too
  if (w.inferred) cb.writeInferred(w.inferred);
  var rec = {}, known = r.windowKnown !== false;
  // an unknown window is a guess (200k): a 1M session at 150k would read 75, so no percent is stored, only the tokens. Readers MUST check windowKnown.
  rec.pct = known ? r.pct : null;
  rec.usedTokens = typeof r.used === 'number' ? r.used : null;
  rec.maxTokens = known && typeof r.max === 'number' ? r.max : null;
  rec.ts = now;
  rec[cb.c('ctxbudget.pct_source_key')] = cb.c('ctxbudget.pct_source_hook');
  rec[cb.c('ctxbudget.pct_hook_known_key')] = known;
  rec[cb.c('ctxbudget.pct_hook_label_key')] = r.windowLabel === undefined ? null : r.windowLabel;
  cb.atomic(rel, rec);
  ah.metric('context_pct_hook_writes', ['source', r.source]);
  return 'allow';
}
