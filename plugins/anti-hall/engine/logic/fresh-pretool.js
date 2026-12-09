// check = "fresh-pretool" (PreToolUse, Claude and Codex; engine-only; GH #1356 slice 2). The mid-turn side of the one freshness decision
// (cb.freshness): a child workspace or an Orca chat Primary in a long turn would otherwise run into the auto-compact before its next
// prompt or Stop. It runs on EVERY tool call, so its call path is cheap by construction:
//   1. the latch (one small file) decides first: once the order has fired, only the hard-ceiling block below remains; before that, a
//      call within ctxbudget.fresh_pretool_interval_ms of the last evaluation (the latch's ctxbudget.fresh_pretool_at_key) stops here;
//   2. the context reading is the session's small context file only (cb.cheapReading: the statusline's or context-pct-writer's record),
//      NEVER the transcript; a stale or missing file says nothing (the next prompt or Stop decides from the transcript);
//   3. over the shared threshold, for an action in ctxbudget.fresh_pretool_acts (finish: a child; rotate: the chat Primary), the SAME fire
//      as auto-handover and auto-handover-pause-nag (cb.fire) is added to the call as context, and the SAME latch is armed (firedVia
//      prefixed ctxbudget.ah_via_pretool_prefix), so neither of them sends it again. A main session that is quiet (AFK, an open task in
//      the task store; the transcript is not read) gets nothing, as on the other two sides; a child is never quiet.
// Hard ceiling (autoHandover.preToolBlock, default on): after its order, a child past autoHandover.preToolBlockPct of its compaction point
// may only read (ctxbudget.fresh_block_read_tools), write under .anti-hall/handovers/ (ctxbudget.fresh_block_write_tools,
// ctxbudget.fresh_block_path_re) and run its done command alone (ctxbudget.ah_child_done_prefix, ctxbudget.fresh_block_chain_re); every
// other call is refused with a text naming exactly those. Main sessions are never blocked. A failure of this script allows (failure
// mode open). Keys and texts: ctxbudget.toml (ctxbudget.fresh_*, ctxbudget.set_ah_pretool*, ctxbudget.ah_block_*).
'use strict';

function fpStr(v) { return typeof v === 'string' ? v : ''; }

// Whether the call is one a child past its hard ceiling may still make.
function fpAllowed(p) {
  var tool = fpStr(p.tool_name), ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (cb.c('ctxbudget.fresh_block_read_tools').indexOf(tool) >= 0) return true;
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  var under = function (path) {
    return typeof path === 'string' && path !== '' && ah.re.test(cb.c('ctxbudget.fresh_block_path_re'), '', path) && !ah.re.test(cb.c('ctxbudget.fresh_block_path_bad_re'), '', path);
  };
  if (wt.claude.indexOf(tool) >= 0) return under(ti.file_path);
  if (tool === wt.patch) {
    var cwd = fpStr(p.cwd), parsed = applyPatch.parse(ti.command);
    if (!parsed.ok || cwd.charAt(0) !== '/') return false;
    var paths = applyPatch.targetPaths(parsed.files, cwd);
    return paths.length > 0 && paths.every(under);
  }
  if (cb.c('ctxbudget.fresh_block_shell_tools').indexOf(tool) >= 0) {
    var cmd = fpStr(ti.command).trim();
    var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
    var pre = cb.r('ctxbudget.ah_child_done_prefix', { bin: cb.shWord(bin), verb: ah.cfg('devswarm_role.engine_verb') });
    return cmd.indexOf(pre) === 0 && !ah.re.test(cb.c('ctxbudget.fresh_block_chain_re'), '', cmd);
  }
  return false;
}

// The hard-ceiling block of a child whose order has fired; 'allow' for everything else.
function fpBlock(p, cfg) {
  if (!ah.settings.bool('ctxbudget.set_ah_pretool_block') || fpAllowed(p)) return 'allow';
  if (cb.surface(p) !== cb.c('ctxbudget.fresh_surfaces').child) return 'allow';
  var result = cb.cheapReading(p.session_id);
  if (!result) return 'allow';
  var fit = isFinite(result.pct) ? cb.fit(cfg, result, p) : cfg, at = cb.pointPct(result, fit), ceiling = ah.settings.num('ctxbudget.set_ah_pretool_block_pct');
  if (at === null || at < ceiling) return 'allow';
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  var reason = text.message('block', cb.c('ctxbudget.ah_guard'), {
    what: cb.r('ctxbudget.ah_block_what', { pct: Math.round(at), ceiling: Math.round(ceiling), tool: text.clean(fpStr(p.tool_name)) }),
    why: cb.c('ctxbudget.ah_block_why'),
    instead: cb.r('ctxbudget.ah_block_instead', { reads: cb.c('ctxbudget.fresh_block_read_tools').join(', '), writes: wt.claude.concat([wt.patch]).join(', '), done: cb.doneCmd() }),
    override: cb.c('ctxbudget.ah_block_override'),
  });
  ah.metric('fresh_pretool_blocked', ['tool', fpStr(p.tool_name)]);
  // exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
  return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
}

function decide(p, opts, event) {
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (p === null || typeof p !== 'object' || ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return 'allow';
  if (!ah.settings.bool('ctxbudget.set_ah_pretool') || spawn.osHome() === null) return 'allow';
  if (ah.settings.skipped(ah.cfg('ctxbudget.skip_auto_handover'))) return 'allow';
  var cfg = cb.resolveEffective();
  if (!cfg.enabled) return 'allow';
  var tag = cb.sessionTag(p);
  if (!tag) return 'allow';
  var latch = cb.readLatch(tag), now = ah.clock.now(), atKey = cb.c('ctxbudget.fresh_pretool_at_key');
  if (latch.fired === true) return fpBlock(p, cfg);
  var last = typeof latch[atKey] === 'number' && isFinite(latch[atKey]) ? latch[atKey] : 0;
  if (now - last >= 0 && now - last < cb.n('ctxbudget.fresh_pretool_interval_ms')) return 'allow';
  var mark = Object.assign({}, latch);
  mark[atKey] = now;
  var result = cb.cheapReading(p.session_id);
  var fr = result ? cb.freshness(p, result, cfg, cb.c('ctxbudget.fresh_stages').handover) : null;
  var vias = [cb.c('ctxbudget.ah_via_pct'), cb.c('ctxbudget.ah_via_tokens'), cb.c('ctxbudget.ah_via_workspace')];
  var fire = fr !== null && vias.indexOf(fr.via) >= 0 && cb.c('ctxbudget.fresh_pretool_acts').indexOf(fr.action) >= 0;
  // quiet as on the other two sides, from the task store only (null lines: the transcript is never read on this path)
  if (fire && fr.surface !== cb.c('ctxbudget.fresh_surfaces').child && cb.quiet(p, null)) fire = false;
  if (!fire) { cb.writeLatch(tag, mark); return 'allow'; }
  var hp = cb.expectedHandoverPath(p);
  var out = cb.fire(result, fr.via, p, fr.cfg.maxTokens, hp, fr.cfg);
  var w = { fired: true, firedAt: now, firedPct: result.pct, firedVia: cb.c('ctxbudget.ah_via_pretool_prefix') + fr.via, lastNagPct: result.pct, lastNagAt: now, softFired: latch.softFired === true };
  w[atKey] = now;
  cb.writeLatch(tag, w);
  ah.metric('auto_handover_fired', ['via', w.firedVia]);
  return { advisory: text.advisoryJson(event, out) };
}
