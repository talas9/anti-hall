// check = "auto-handover" (UserPromptSubmit). The threshold fire, the soft advisory, the milestone nag, the latch re-arm and the
// post-handover new-work gate with its backstop. The hooks share one per-session latch (<home>/.anti-hall/auto-handover/<tag>.json);
// it is read and written in Node's shape. Every write is collected while deciding and done at the end. The home is Node's os.homedir() (hookProc.adoptHome: HOME unset adopts the passwd home); a relative
// transcript path is opened from the payload cwd or the stand-in directory. What the engine cannot reproduce exactly adds nothing
// (counted, native_unable): no home, the real home under a test marker, a relative cwd, a request time zone other than UTC, a checkout
// the resolver cannot classify. A prompt with text on an armed gate also asks the
// postHandoverGate Jev integration without waiting. Mirrors hooks/auto-handover.js and lib/auto-handover-*.js, lib/context-pct.js
// (lib/73-state.js (75-ctxbudget)). Keys and texts: ctxbudget.toml (ctxbudget.*).
'use strict';

function ahEmpty() { return { exact: { code: 0, out: ah.cfg('ctxbudget.ups_empty'), err: '' } }; }
function ahOut(t) { return t === '' ? ahEmpty() : { exact: { code: 0, out: text.render(ah.cfg('ctxbudget.ups_line'), { text: JSON.stringify(t) }), err: '' } }; }

function ahConsultJev(p, cfg, result) {
  if (typeof p.prompt !== 'string' || !p.prompt.trim()) return;
  var base = typeof cfg.compactTokens === 'number' ? cfg.compactTokens : result.max;
  var tokK = isFinite(base) && base > 0 ? text.render(ah.cfg('ctxbudget.ah_jev_tokens'), { k: Math.round((base * cfg.gateBudgetPct) / 100 / 1000) }) : '';
  var win = typeof cfg.compactTokens === 'number' ? text.render(ah.cfg('ctxbudget.ah_window_compact'), { k: Math.round(cfg.compactTokens / 1000) }) : ah.cfg('ctxbudget.ah_window_model');
  var spec = {
    id: ah.cfg('ctxbudget.ah_jev_id'),
    question: { type: 'noul', instructions: text.render(ah.cfg('ctxbudget.ah_jev_instructions'), { b: cfg.gateBudgetPct, win: win, tok: tokK }), criteria: [['true', ah.cfg('ctxbudget.ah_jev_true')], ['false', ah.cfg('ctxbudget.ah_jev_false')]] },
    state: p.prompt.slice(0, ah.cfgNum('ctxbudget.ah_jev_state_chars')), trust: 'advisory', baseline: null,
  };
  if (p.session_id) spec.sessionId = String(p.session_id);
  if (typeof p.transcript_path === 'string' && p.transcript_path) spec.turnRefFrom = hookProc.openKnown(p, p.transcript_path) || p.transcript_path;
  ah.jev.ask(spec);
}

// GH #981: a prompt that asks for a handover in plain words (ctxbudget.handover_hint_res) gets one line naming the anti-hall handover
// skill and the exact path, so instruction text of another plugin (".omc/handoffs/") does not pick the place. '' when off or no match.
function ahHandoverHint(p) {
  if (!ah.settings.bool('ctxbudget.handover_hint_setting') || typeof p.prompt !== 'string') return '';
  var prompt = p.prompt.slice(0, ah.cfgNum('ctxbudget.handover_hint_prompt_max'));
  var test = function (r) { return ah.re.test(r, 'i', prompt); };
  if (!ah.cfg('ctxbudget.handover_hint_res').some(test) || ah.cfg('ctxbudget.handover_hint_skip_res').some(test)) return '';
  var rel = null;
  try { rel = cb.expectedHandoverPath(p); } catch (e) { rel = null; }
  if (rel === null) return '';
  var codex = coordinator.isCodexPayload(p);
  ah.metric('auto_handover_hint', ['host', codex ? ah.cfg('ctxbudget.handover_hint_host_codex') : ah.cfg('ctxbudget.handover_hint_host_claude')]);
  return text.render(ah.cfg('ctxbudget.handover_hint_msg'), { skill: ah.cfg(codex ? 'ctxbudget.handover_hint_skill_codex' : 'ctxbudget.handover_hint_skill_claude'), path: rel });
}

// Node's os.homedir() for this call: false when there is none or it is the real home under a test marker (Node's own guard then writes
// nothing); a relative HOME is resolved against the stand-in directory (counted).
function ahAdopt(p) {
  var why = hookProc.adoptHome();
  if (why === null) return true;
  ah.unable('auto-handover:' + why);
  if (why !== 'relative_home') return false;
  var h = hookProc.home(p);
  if (h === null) return false;
  ah.useHome(h);
  return true;
}

function decide(p) {
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (!p || typeof p !== 'object' || ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return ahEmpty();
  if (!ahAdopt(p)) return ahEmpty();
  if (ah.settings.skipped(ah.cfg('ctxbudget.skip_auto_handover'))) return ahEmpty();
  var hint = ahHandoverHint(p);
  var cfg = cb.resolveEffective(), tag = cb.sessionTag(p);
  if (!tag) return ahOut(hint);
  var latch = cb.readLatch(tag), fired = latch.fired === true, w = { latch: null, inferred: null }, out = '', jev = null;
  if (!cfg.enabled) {
    if (fired) cb.writeLatch(tag, Object.assign({ fired: false }, latch.clampNotified === true ? { clampNotified: true } : {}));
    return ahOut(hint);
  }
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : null;
  if (tp && hookProc.openKnown(p, tp) === null) ah.unable('auto-handover:relative_transcript');
  var result = cb.getContextPct(tp ? hookProc.open(p, tp) : tp, p.session_id, w);
  if (result && isFinite(result.pct)) {
    // the one freshness decision (GH #1356): budgets and nag step sized against the compaction point, then the shared crossing
    var fr = cb.freshness(p, result, cfg, cb.c('ctxbudget.fresh_stages').handover);
    cfg = fr.cfg;
    var now = ah.clock.now(), over = fr.via;
    if (!over) {
      if (fired || latch.softFired) w.latch = { fired: false, softFired: false };
    } else if (fr.surface !== cb.c('ctxbudget.fresh_surfaces').child && cb.quiet(p)) {
      // GH #958 (b): no stopping-point, /compact or /clear advice while the session must keep working; only the handover refresh.
      // A child workspace is never quiet here (GH #1356): its finish order keeps the work going in a fresh workspace, where silence
      // would let it run into the auto-compact.
      var rf = cb.refreshNudge(p, latch, result.pct, now);
      if (rf !== null) { out = rf; w.latch = Object.assign({}, latch, { lastRefreshAt: now }); }
    } else if (!fired) {
      if (over === 'pct-unknown-window') {
        if (latch.softFired !== true) { out = cb.soft(result.pct); w.latch = Object.assign({}, latch, { softFired: true, lastNagAt: now }); }
      } else {
        var hp = cb.expectedHandoverPath(p);
        out = cb.fire(result, over, p, cfg.maxTokens, hp, cfg);
        ah.metric('auto_handover_fired', ['via', over]);
        w.latch = { fired: true, firedAt: now, firedPct: result.pct, firedVia: over, lastNagPct: result.pct, lastNagAt: now, softFired: false };
      }
    } else {
      var cur = latch, dirty = false, parts = [], backstop = false, housekeeping = cb.isHousekeeping(p.prompt, cfg.gateHousekeepingMarkers);
      if (cfg.gateNewWork && !housekeeping) {
        var noted = cb.noteHandover(cur, p, result.pct, now);
        if (noted) { cur = noted; dirty = true; }
        if (cb.isArmed(cfg, cur)) {
          if (cb.backstopDue(cfg, cur, result.pct)) {
            parts.push(cb.gateBackstop(result.pct, cur, cfg, p));
            cur = Object.assign({}, cur, { gateBackstopAt: now, gateBackstopPct: result.pct, lastNagPct: result.pct, lastNagAt: now });
            dirty = true;
            backstop = true;
          }
          // GH #894: the gate is sent when its state changes (or with a backstop), not on every prompt; repeats are counted
          var gate = cb.gateDirective(result, cur, cfg, p);
          if (dedupe.advisory(p, ah.cfg('ctxbudget.ah_gate_profile'), cb.gateFacts(result, cur, cfg), gate) || backstop) {
            parts.push(gate);
            jev = { result: result }; // Jev judges a gate the model receives, not a suppressed repeat
          }
        }
      }
      if (!backstop && cfg.nag) {
        var lastNagPct = typeof cur.lastNagPct === 'number' && isFinite(cur.lastNagPct) ? cur.lastNagPct : (cur.firedPct || cfg.pct);
        if (result.pct >= lastNagPct + cfg.nagStepPct) {
          parts.push(cb.milestone(result.pct, p));
          cur = Object.assign({}, cur, { lastNagPct: result.pct, lastNagAt: now });
          dirty = true;
        }
      }
      if (dirty) w.latch = cur;
      out = parts.join(cb.c('ctxbudget.ah_parts_sep'));
    }
  }
  // a token setting cut to the handover point (cb.fit) is told once per session; the saved settings are never edited
  var rotSet = Math.floor(ah.settings.num('auto_rotate.set_max_tokens')), cut = [];
  if (cfg.clampedFrom) cut.push({ name: ah.cfg('ctxbudget.ah_clamp_name'), set: cfg.clampedFrom });
  if (typeof cfg.clampTokens === 'number' && rotSet > cfg.clampTokens) cut.push({ name: ah.cfg('ctxbudget.ah_clamp_name_rotate'), set: rotSet });
  if (cut.length > 0 && latch.clampNotified !== true) {
    var notice = cut.map(function (c) { return cb.r('ctxbudget.ah_clamp_notice', { name: c.name, set: Math.round(c.set / 1000), eff: Math.round(cfg.clampTokens / 1000), point: Math.round(cfg.compactTokens / 1000), gap: Math.round(ah.cfgNum('ctxbudget.handover_gap_tokens') / 1000) }); }).join(cb.c('ctxbudget.ah_parts_sep'));
    out = out === '' ? notice : out + cb.c('ctxbudget.ah_parts_sep') + notice;
    w.latch = Object.assign({}, w.latch || latch, { clampNotified: true });
  } else if (w.latch && latch.clampNotified === true && w.latch.clampNotified === undefined) w.latch = Object.assign({}, w.latch, { clampNotified: true });
  if (w.inferred) cb.writeInferred(w.inferred);
  if (w.latch) cb.writeLatch(tag, w.latch);
  if (jev) ahConsultJev(p, cfg, jev.result);
  return ahOut(out === '' || hint === '' ? out + hint : out + cb.c('ctxbudget.ah_parts_sep') + hint);
}
