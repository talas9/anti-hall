// check = "context-pct-writer" (UserPromptSubmit, Stop, PostToolUse; Claude and Codex; engine-only; GH #1310). Keeps the session's context
// reading (<home>/.anti-hall/context-pct/<tag>.json, the file the statusline writer makes) current WITHOUT the anti-hall statusline: when the
// host statusLine belongs to another tool the statusline writer never runs, and every reader (auto-handover, the Orca panel) would see no
// reading. The figure is the transcript's own newest usage (cb.estimate, the estimate auto-handover already uses), so the writer says
// nothing and blocks nothing: state only.
// Order, cheapest first: skip (subagent, judge child, setting off, no session id, no home); read the small context file; stop when an exact
// statusline reading is fresher than ctxbudget.pct_fresh_ms (the statusline stays the preferred source) or when this writer wrote
// less than ctxbudget.pct_hook_interval_ms ago (the throttle); only then read the transcript tail and write atomically. The record carries
// ctxbudget.pct_source_key = ctxbudget.pct_source_hook plus the window flags, so cb.readStore and cb.readSticky never take it for an exact
// reading or a stored window, and the statusline writer replaces it at once.
// Keys: ctxbudget.toml (ctxbudget.pct_*, ctxbudget.set_ah_pct_hooks).
'use strict';

function decide(p) {
  if (p === null || typeof p !== 'object') return 'allow';
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return 'allow'; // a subagent's turn: the main session's figure is not its own
  if (!ah.settings.bool('ctxbudget.set_ah_pct_hooks')) return 'allow';
  var tag = cb.tagFromSessionId(p.session_id);
  if (!tag || typeof p.transcript_path !== 'string' || !p.transcript_path) return 'allow';
  if (spawn.osHome() === null) { ah.unable('context-pct-writer:no_home', 'abandoned'); return 'allow'; } // no absolute HOME: nowhere to write
  var rel = cb.rel(cb.c('ctxbudget.pct_dir'), tag + '.json'), prev = cb.readObj(rel), now = ah.clock.now();
  var prevTs = prev && typeof prev.ts === 'number' ? prev.ts : 0;
  if (prev && prevTs) {
    var age = now - prevTs;
    if (cb.isHookRecord(prev)) { if (age >= 0 && age < ah.cfgNum('ctxbudget.pct_hook_interval_ms')) return 'allow'; }
    else if (typeof prev.pct === 'number' && isFinite(prev.pct) && age >= 0 && age < ah.cfgNum('ctxbudget.pct_fresh_ms')) return 'allow'; // an exact reading is fresh: keep it
  }
  var tp = hookProc.open(p, p.transcript_path), w = { inferred: null };
  var r = cb.estimate(tp, tag, w);
  if (!r || !isFinite(r.pct)) return 'allow';
  if (w.inferred) cb.writeInferred(w.inferred);
  var rec = {};
  rec.pct = r.pct;
  rec.usedTokens = typeof r.used === 'number' ? r.used : null;
  rec.maxTokens = typeof r.max === 'number' ? r.max : null;
  rec.ts = now;
  rec[cb.c('ctxbudget.pct_source_key')] = cb.c('ctxbudget.pct_source_hook');
  rec[cb.c('ctxbudget.pct_hook_known_key')] = r.windowKnown !== false;
  rec[cb.c('ctxbudget.pct_hook_label_key')] = r.windowLabel === undefined ? null : r.windowLabel;
  cb.atomic(rel, rec);
  ah.metric('context_pct_hook_writes', ['source', r.source]);
  return 'allow';
}
