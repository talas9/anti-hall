// check = "auto-handover-pause-nag" (Stop). The Stop-side fire (the fire directive once per arm, when the main agent is over the
// threshold at a Stop and the shared latch has not fired), the natural-pause reminder (context risen nagStepPct points past the last
// nag, or nagQuietMin elapsed, at a quiet point: no open tasks, no subagent spawned in the last two minutes), the re-arm (back below
// the threshold) and the decisive prompt appended when the session has a handover file. The latch is the one auto-handover.js shares
// (<home>/.anti-hall/auto-handover/<tag>.json) and is written in Node's shape; every write is collected while deciding and done at the
// end, so a case that cannot be settled writes nothing. A Stop blocks with {"decision":"block","reason":...}. The home is
// Node's os.homedir() (hookProc.adoptHome: HOME unset adopts the passwd home); a relative transcript path is opened from the payload cwd
// or the stand-in directory; what the engine cannot reproduce exactly says nothing (counted, native_unable). Mirrors
// hooks/auto-handover-pause-nag.js and hooks/lib/auto-handover-*.js, handover-freshness.js (lib/73-state.js (75-ctxbudget)).
// Keys and texts: ctxbudget.toml (ctxbudget.*).
'use strict';

function pnBlock(reason) { return { exact: { code: 0, out: text.render(cb.c('ctxbudget.stop_block_line'), { reason: JSON.stringify(reason) }), err: '' } }; }

// Node's os.homedir() for this call: false when there is none or it is the real home under a test marker (Node's own guard then writes
// nothing); a relative HOME is resolved against the stand-in directory (counted).
function pnAdopt(p) {
  var why = hookProc.adoptHome();
  if (why === null) return true;
  ah.unable('auto-handover-pause-nag:' + why);
  if (why !== 'relative_home') return false;
  var h = hookProc.home(p);
  if (h === null) return false;
  ah.useHome(h);
  return true;
}

function decide(p) {
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (p === null || typeof p !== 'object' || ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; }) || p.stop_hook_active === true) return 'allow';
  if (!pnAdopt(p)) return 'allow';
  if (ah.settings.skipped(ah.cfg('ctxbudget.skip_auto_handover'))) return 'allow';
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return 'allow';
  var tag = cb.sessionTag(p);
  if (!tag) return 'allow';
  var latch = cb.readLatch(tag);
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : null;
  if (tp) { if (hookProc.openKnown(p, tp) === null) ah.unable('auto-handover-pause-nag:relative_transcript'); tp = hookProc.open(p, tp); } // a relative path opens against the stand-in directory
  // the tail's lines are read only by the fire and nag branches below (most Stops take neither), so they are fetched on first use
  var linesLoaded = false, linesMemo = null;
  var linesOf = function () {
    if (!linesLoaded) { linesLoaded = true; if (tp) linesMemo = ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false); }
    return linesMemo;
  };
  var w = { latch: null, inferred: null }, reason = null, now = ah.clock.now(), result;
  if (latch.fired !== true) {
    // the Stop-side fire, once per arm; never for a crossing against a guessed window
    result = cb.getContextPct(tp, p.session_id, w);
    // the one freshness decision (GH #1356); open tasks and AFK never hold the order back (GH #1442): they go on in the next context
    var fr = cb.freshness(p, result, cfg), over = fr.via;
    if ((over === cb.c('ctxbudget.ah_via_pct') || over === cb.c('ctxbudget.ah_via_tokens') || over === cb.c('ctxbudget.ah_via_workspace') || over === cb.c('ctxbudget.ah_via_asked'))) {
      // a clear asked for where the order was left to this Stop (a Codex shell): a recorded handover nothing followed is taken as it is
      var kept = cb.demanded(p) ? cb.recordedHandover(p) : null;
      if (kept !== null && cb.currentHandover(p, kept.mtimeMs)) {
        cb.armAsked(p, fr.cfg, fr.surface, kept);
        if (!cb.canClear(p)) reason = cb.clearLine(p, kept.filePath);
      } else {
        var hp = cb.orderPath(p);
        var suffix = cb.decisiveSuffixFor(p, cfg, linesOf());
        var pct = result ? result.pct : undefined;
        w.latch = Object.assign({ fired: true, firedAt: now, firedPct: pct, firedVia: cb.c('ctxbudget.ah_via_stop_prefix') + over, lastNagPct: pct, lastNagAt: now, softFired: latch.softFired === true, child: cfg.child === true, demanded: over === cb.c('ctxbudget.ah_via_asked') });
        if (fr.surface === cb.c('ctxbudget.fresh_surfaces').chat) w.latch.chatNotice = cb.chatNotice(result, fr.cfg, 'write');
        reason = cb.fire(result, over, p, fr.cfg, hp) + suffix;
        ah.metric('auto_handover_fired', ['via', w.latch.firedVia]);
      }
    }
  } else if (cfg.nag || cb.surface(p) === cb.c('ctxbudget.fresh_surfaces').chat) {
    result = cb.getContextPct(tp, p.session_id, w);
    if (result && isFinite(result.pct)) {
      var nf = cb.freshness(p, result, cfg);
      if (!nf.via && result.source === 'statusline') {
        // a stored reading under the threshold re-arms only when it is current: one that predates the transcript may be a turn old, so
        // the transcript is measured before the latch is dropped (the same test as auto-rotate's cheap gate)
        var stored = cb.cheapReading(p.session_id);
        if (cb.readingPredates(p, stored ? stored.ts : null)) {
          var measured = cb.getContextPct(tp, p.session_id, w, { fromTranscript: true });
          if (measured && isFinite(measured.pct)) { result = measured; nf = cb.freshness(p, result, cfg); }
        }
      }
      var nchild = nf.surface === cb.c('ctxbudget.fresh_surfaces').child;
      cfg = nf.cfg;
      if (!nf.via) {
        w.latch = Object.assign({ fired: false }); // dropped back below: re-arm
      } else if (nf.surface === cb.c('ctxbudget.fresh_surfaces').chat) {
        // the engine clears this session once the handover is saved and current: repeat only when the required action or urgency changes
        var saved = cb.savedHandover(p, latch);
        // (past the hard stop a saved one is enough: there is no room to refresh it)
        if (saved === null || cb.chatNeedsRefresh(p, result, cfg, saved, linesOf)) {
          var notice = cb.chatNotice(result, cfg, saved === null ? 'write' : 'refresh');
          if (notice !== latch.chatNotice) {
            reason = cb.fire(result, nf.via, p, nf.cfg, saved === null ? cb.orderPath(p) : saved.filePath);
            w.latch = Object.assign({}, latch, { chatNotice: notice });
          }
        }
      } else {
        var fin = function (v) { return typeof v === 'number' && isFinite(v); };
        var lastNagAt = fin(latch.lastNagAt) ? latch.lastNagAt : 0;
        var lastNagPct = fin(latch.lastNagPct) ? latch.lastNagPct : (fin(latch.firedPct) ? latch.firedPct : cfg.pct);
        var shown = Math.round(result.pct), risen = result.pct >= lastNagPct + cfg.nagStepPct, quietElapsed = now - lastNagAt >= cfg.nagQuietMin * 60 * 1000;
        if ((risen || quietElapsed) && !(!risen && latch.lastPauseNagPct === shown)) {
          var open = nchild ? false : cb.hasOpenTasks(linesOf());
          var spawned = open === true || nchild ? false : cb.recentSpawn(tag, now);
          if (nchild || (open !== true && !spawned && !cb.quiet(p, linesOf()))) { // quiet mode (GH #958 (b)): no stopping-point advice while the work must go on
            var sfx = cb.decisiveSuffixFor(p, cfg, linesOf());
            w.latch = Object.assign({}, latch, { lastNagAt: now, lastPauseNagPct: shown });
            if (risen) w.latch.lastNagPct = result.pct;
            var own = cb.sessionHandover(p);
            reason = cb.pause(result.pct, p, own === null ? null : own.filePath) + sfx;
          }
        }
      }
    }
  }
  if (w.inferred) cb.writeInferred(w.inferred);
  if (w.latch) cb.writeLatch(tag, w.latch);
  if (reason === null) return 'allow';
  var handover = cb.sessionHandover(p);
  return stopReblock.finish(ah.cfg('stop_reblock.pause_guard'), p, pnBlock(reason), { pct: result && Math.round(result.pct), max: result && result.max, handover: handover });
}
