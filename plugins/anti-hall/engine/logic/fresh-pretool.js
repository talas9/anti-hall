// check = "fresh-pretool" (PreToolUse, Claude and Codex; engine-only; GH #1356 slice 2). The mid-turn side of the one freshness decision
// (cb.freshness): a child workspace or an Orca chat Primary in a long turn would otherwise run into the auto-compact before its next
// prompt or Stop. It runs on EVERY tool call, so its call path is cheap by construction:
//   1. the latch (one small file) decides first: once the order has fired, only the hard-ceiling block below remains; before that, a
//      call within ctxbudget.fresh_pretool_interval_ms of the last evaluation (the stamp file, ctxbudget.fresh_pretool_at_ext) stops
//      here; only a call that fires writes the latch;
//   2. the context reading is the session's small context file only (cb.cheapReading: the statusline's or context-pct-writer's record),
//      NEVER the transcript; a stale or missing file says nothing (the next prompt or Stop decides from the transcript);
//   3. over the shared threshold, for an action in ctxbudget.fresh_pretool_acts (finish: a child; rotate: the chat Primary), the SAME fire
//      as auto-handover and auto-handover-pause-nag (cb.fire) is added to the call as context, and the SAME latch is armed (firedVia
//      prefixed ctxbudget.ah_via_pretool_prefix), so neither of them sends it again. A main session that is quiet (AFK, an open task in
//      the task store; the transcript is not read) gets nothing, as on the other two sides; a child is never quiet.
// Hard ceiling (autoHandover.preToolBlock, default on): after its order, a child past autoHandover.preToolBlockPct of its compaction point
// may only read (ctxbudget.fresh_block_read_tools), use its skills and task list (ctxbudget.fresh_block_free_tools), write in its own
// session's handovers folder (ctxbudget.fresh_block_write_tools, ctxbudget.fresh_block_path_re), run one read or commit-and-push shell
// command at a time (ctxbudget.fresh_block_shell_allow) and its done command (ctxbudget.ah_child_done_prefix), never chained
// (ctxbudget.fresh_block_chain_re); every other call is refused with a text naming exactly those. Main sessions are never blocked.
// Codex gets no mid-turn order until its PreToolUse context is proven delivered (ctxbudget.fresh_pretool_codex_context). A failure of
// this script allows (failure mode open). Keys and texts: ctxbudget.toml (ctxbudget.fresh_*, ctxbudget.set_ah_pretool*, ctxbudget.ah_block_*).
'use strict';

function fpStr(v) { return typeof v === 'string' ? v : ''; }

// A shell command read as the shell (bash or zsh) splits it: {bare, words}. `bare` is the command with its quoted text taken out, for
// the chain test and the allow-list match: a single-quoted string never expands, so it goes whole; a double-quoted one keeps only its
// substitutions ($( ${ and `), so a substitution inside it is still seen; an escaped character goes. `words` are the words with their
// quotes removed (what the program receives), for the argument test. Every $ outside single quotes stays in `bare` (an expansion), so
// a test can refuse a word whose text the shell would replace. Null when the quoting cannot be read safely: an unterminated
// quote, or ANSI-C or locale quoting ($'...', $"...": escapes inside them could hide any character).
function fpUnquote(cmd) {
  var outp = [], words = [], word = null, i = 0, ch;
  var add = function (s) { word = (word === null ? '' : word) + s; };
  var end = function () { if (word !== null) words.push(word); word = null; };
  while (i < cmd.length) {
    ch = cmd.charAt(i);
    if (ch === '$' && (cmd.charAt(i + 1) === "'" || cmd.charAt(i + 1) === '"')) return null;
    if (ch === '\\') {
      if (cmd.charAt(i + 1) === '\n') { i += 2; continue; } // a line continuation
      outp.push('Q'); add(cmd.charAt(i + 1)); i += 2; continue;
    }
    if (ch === "'") {
      var close = cmd.indexOf("'", i + 1);
      if (close < 0) return null;
      outp.push('Q'); add(cmd.slice(i + 1, close)); i = close + 1; continue;
    }
    if (ch === '"') {
      outp.push('Q'); add(''); i++;
      for (;;) {
        if (i >= cmd.length) return null;
        ch = cmd.charAt(i);
        if (ch === '\\') { add(cmd.charAt(i + 1)); i += 2; continue; }
        if (ch === '"') { i++; break; }
        if (ch === '`') outp.push(ch);
        if (ch === '$') outp.push(ch + (cmd.charAt(i + 1) === '(' || cmd.charAt(i + 1) === '{' ? cmd.charAt(i + 1) : ''));
        add(ch); i++;
      }
      continue;
    }
    if (/\s/.test(ch)) end(); else add(ch);
    outp.push(ch); i++;
  }
  end();
  return { bare: outp.join(''), words: words };
}

// Whether a word is the argument `a`: the same word, `a=value`, (a one-letter option such as -f) a cluster of short options that
// holds its letter (-uf), or (a long option) its abbreviation, as git and GNU tools take it: the word up to `=`, at least
// ctxbudget.fresh_block_abbrev.min letters after `--`, starts `a`, unless it is a whole option of its own (fresh_block_abbrev.exact).
function fpIsArg(w, a) {
  if (w === a || w.indexOf(a + '=') === 0) return true;
  if (/^-[A-Za-z]$/.test(a)) return /^-[A-Za-z]+$/.test(w) && w.indexOf(a.charAt(1)) > 0;
  if (a.indexOf('--') !== 0 || w.indexOf('--') !== 0) return false;
  var ab = cb.c('ctxbudget.fresh_block_abbrev'), name = w.split('=')[0];
  return name.length - 2 >= ab.min && a.indexOf(name) === 0 && ab.exact.indexOf(name) < 0;
}

// Whether sed may run: fail closed (ctxbudget.fresh_block_sed): only its allowed options (each required one present), then exactly
// one script word that is a read-only line range (allow_script_re), then file words; no option after the script (GNU sed reads
// options anywhere) and no expansion in the command (the shell would replace the script the test reads).
function fpSedAllowed(read) {
  var sed = cb.c('ctxbudget.fresh_block_sed'), args = read.words.slice(1), j = 0;
  if (ah.re.test(sed.expand_re, '', read.bare)) return false;
  while (j < args.length && args[j].charAt(0) === '-') { if (sed.allow_opts.indexOf(args[j]) < 0) return false; j++; }
  var opts = args.slice(0, j);
  if (!sed.require_opts.every(function (o) { return opts.indexOf(o) >= 0; })) return false;
  if (j >= args.length || !ah.re.test(sed.allow_script_re, '', args[j])) return false;
  return args.slice(j + 1).every(function (w) { return w.charAt(0) !== '-'; });
}

// Whether the words of an allow-listed command hold an argument it may not take (ctxbudget.fresh_block_shell_deny: per command, the
// longest matching key wins after `*`, which applies to all), a forcing or deleting push refspec, or (sed) are not a read-only
// line range (fpSedAllowed).
function fpBadArgs(read) {
  var words = read.words;
  var line = words.join(' '), deny = cb.c('ctxbudget.fresh_block_shell_deny'), bad = (deny['*'] || []).slice();
  Object.keys(deny).forEach(function (k) { if (k !== '*' && (line === k || line.indexOf(k + ' ') === 0)) bad = bad.concat(deny[k]); });
  var args = words.slice(1);
  if (args.some(function (w) { return bad.some(function (a) { return fpIsArg(w, a); }); })) return true;
  // a refspec that forces (+) or deletes (:) the branch it names (ctxbudget.fresh_block_refspec); no remote starts with either
  var ref = cb.c('ctxbudget.fresh_block_refspec');
  if (line === ref.cmd || line.indexOf(ref.cmd + ' ') === 0) {
    var refArgs = words.slice(ref.cmd.split(' ').length);
    if (refArgs.some(function (w) { return ref.prefixes.some(function (p) { return w.indexOf(p) === 0; }); })) return true;
  }
  return words[0] === cb.c('ctxbudget.fresh_block_sed').cmd && !fpSedAllowed(read);
}

// Whether the shell command is ONE allowed command: the done command (its exact verb, alone or with arguments) or one of
// ctxbudget.fresh_block_shell_allow, with nothing of ctxbudget.fresh_block_chain_re outside quotes.
function fpShellAllowed(command) {
  var raw = fpStr(command).trim(), read = fpUnquote(raw);
  if (read === null || ah.re.test(cb.c('ctxbudget.fresh_block_chain_re'), '', read.bare)) return false;
  var starts = function (s, w) { return s === w || s.indexOf(w + ' ') === 0; };
  // the done command is matched on the command as written (its binary may be quoted); the list on the unquoted words
  var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
  if (starts(raw, cb.r('ctxbudget.ah_child_done_prefix', { bin: cb.shWord(bin), verb: ah.cfg('devswarm_role.engine_verb') }))) return true;
  var cmd = read.bare.replace(/\s+/g, ' ');
  return cb.c('ctxbudget.fresh_block_shell_allow').some(function (w) { return starts(cmd, w); }) && !fpBadArgs(read);
}

// Whether the call is one a child past its hard ceiling may still make.
function fpAllowed(p) {
  var tool = fpStr(p.tool_name), ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (cb.c('ctxbudget.fresh_block_read_tools').indexOf(tool) >= 0 || cb.c('ctxbudget.fresh_block_free_tools').indexOf(tool) >= 0) return true;
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  // this session's own handovers folder only (any date); the session id is sanitized to [A-Za-z0-9_-], nothing a pattern treats specially
  var own = cb.r('ctxbudget.fresh_block_path_re', { sid: ho.sanitize(p.session_id) });
  var under = function (path) {
    return typeof path === 'string' && path !== '' && ah.re.test(own, '', path) && !ah.re.test(cb.c('ctxbudget.fresh_block_path_bad_re'), '', path);
  };
  if (wt.claude.indexOf(tool) >= 0) return under(ti.file_path);
  if (tool === wt.patch) {
    var cwd = fpStr(p.cwd), parsed = applyPatch.parse(ti.command);
    if (!parsed.ok || cwd.charAt(0) !== '/') return false;
    var paths = applyPatch.targetPaths(parsed.files, cwd);
    return paths.length > 0 && paths.every(under);
  }
  if (cb.c('ctxbudget.fresh_block_shell_tools').indexOf(tool) >= 0) return fpShellAllowed(ti.command);
  return false;
}

// The hard-ceiling block of a child whose order has fired; 'allow' for everything else. The child test comes first (the environment
// only), so a main session with a fired latch pays nothing more on any call.
function fpBlock(p, cfg) {
  if (!cb.childWorkspace() || !ah.settings.bool('ctxbudget.set_ah_pretool_block') || fpAllowed(p)) return 'allow';
  var result = cb.cheapReading(p.session_id);
  if (!result) return 'allow';
  var fit = isFinite(result.pct) ? cb.fit(cfg, result, p) : cfg, at = cb.pointPct(result, fit), ceiling = ah.settings.num('ctxbudget.set_ah_pretool_block_pct');
  if (at === null || at < ceiling) return 'allow';
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  var reason = text.message('block', cb.c('ctxbudget.ah_guard'), {
    what: cb.r('ctxbudget.ah_block_what', { pct: Math.round(at), ceiling: Math.round(ceiling), tool: text.clean(fpStr(p.tool_name)) }),
    why: cb.c('ctxbudget.ah_block_why'),
    instead: cb.r('ctxbudget.ah_block_instead', {
      reads: cb.c('ctxbudget.fresh_block_read_tools').join(', '), free: cb.c('ctxbudget.fresh_block_free_tools').join(', '),
      writes: wt.claude.concat([wt.patch]).join(', '), handovers: cb.c('ctxbudget.ah_handover_dir_rel'), sid: ho.sanitize(p.session_id),
      shell: cb.c('ctxbudget.fresh_block_shell_allow').join(', '), done: cb.doneCmd(),
    }),
    override: cb.c('ctxbudget.ah_block_override'),
  });
  ah.metric('fresh_pretool_blocked', ['tool', fpStr(p.tool_name)]);
  // exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
  return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
}

// The fire claim of one evaluation: every call of a batch read the same stamp, so they name the same claim (the last evaluation time,
// `last`); the one call that creates it (created only when absent) fires, the others stay silent. Claims older than the rate
// limit are swept first (a later evaluation names a new one).
function fpClaim(tag, last) {
  var home = ah.home();
  if (!home) return false;
  var dir = cb.c('ctxbudget.state_root') + '/' + cb.c('ctxbudget.latch_dir'), prefix = tag + cb.c('ctxbudget.fresh_pretool_claim_suffix');
  ah.state.sweep(dir, prefix, cb.n('ctxbudget.fresh_pretool_interval_ms'), cb.n('ctxbudget.fresh_pretool_claim_sweep'));
  return ah.state.op(home, 'create', dir + '/' + prefix + String(last) + cb.c('ctxbudget.fresh_pretool_claim_ext'), String(ah.clock.now()));
}

// The rate-limit stamp of a session (when fresh-pretool last evaluated, ms): its own small file beside the latch, so a call that
// does not fire never writes the latch and can never overwrite one another call armed.
function fpStampRel(tag) { return cb.rel(cb.c('ctxbudget.latch_dir'), tag + cb.c('ctxbudget.fresh_pretool_at_ext')); }
function fpStamp(tag) { var n = Number(ah.state.readText(fpStampRel(tag))); return isFinite(n) && n > 0 ? n : 0; }

// The wall-clock runtime cap of a child workspace (GH #1129): a long-running workspace is told to wrap up (devswarm.runtimeCap.warnMin) and
// then to finish (hardMin: handover, DONE, a fresh workspace replaces it). Age comes from the session's first-seen stamp; each tier fires once
// per session (a marker file, created only when absent). Never kills, never blocks. Returns the advisory JSON or null.
function fpRuntime(p, tag, event, now) {
  var warn = ah.settings.num('ctxbudget.set_rt_warn_min'), hard = ah.settings.num('ctxbudget.set_rt_hard_min');
  if (!(warn > 0) && !(hard > 0)) return null;
  // a host whose PreToolUse context is not proven delivered gets no advisory, so no once-per-session marker is spent on it either
  if (cb.codexPayload(p) && cb.c('ctxbudget.fresh_pretool_codex_context') !== true) return null;
  var home = ah.home();
  if (!home) return null;
  var dir = cb.c('ctxbudget.state_root') + '/' + cb.c('ctxbudget.latch_dir'), rel = function (ext) { return dir + '/' + tag + ext; };
  var started = Number(ah.state.readText(rel(cb.c('ctxbudget.fresh_rt_started_ext'))));
  if (!(isFinite(started) && started > 0)) {
    try { ah.state.op(home, 'create', rel(cb.c('ctxbudget.fresh_rt_started_ext')), String(now)); } catch (e) { /* best effort: the next call stamps it */ }
    return null;
  }
  var min = Math.floor((now - started) / cb.n('ctxbudget.fresh_rt_ms_per_min'));
  var tier = hard > 0 && min >= hard ? 'hard' : warn > 0 && min >= warn ? 'warn' : null;
  if (tier === null) return null;
  var marker = rel(tier === 'hard' ? cb.c('ctxbudget.fresh_rt_hard_ext') : cb.c('ctxbudget.fresh_rt_warn_ext'));
  if (!ah.state.op(home, 'create', marker, String(now))) return null;
  ah.metric('fresh_rt_fired', ['tier', tier]);
  var out;
  if (tier === 'hard') out = cb.childFire(cb.r('ctxbudget.fresh_rt_what_hard', { min: min, cap: hard }), p, cb.expectedHandoverPath(p));
  else out = text.message('warn', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.fresh_rt_what_warn', { min: min, cap: warn }), why: cb.c('ctxbudget.fresh_rt_why_warn'), instead: cb.c('ctxbudget.fresh_rt_instead_warn') });
  return { advisory: text.advisoryJson(event, out) };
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
  var latch = cb.readLatch(tag), now = ah.clock.now();
  if (latch.fired === true) return fpBlock(p, cfg);
  if (cb.childWorkspace()) { var rt = fpRuntime(p, tag, event, now); if (rt !== null) return rt; }
  var last = fpStamp(tag);
  if (now - last >= 0 && now - last < cb.n('ctxbudget.fresh_pretool_interval_ms')) return 'allow';
  try { ah.state.writeAtomic(fpStampRel(tag), String(now)); } catch (e) { /* best effort: the next call evaluates again */ }
  var result = cb.cheapReading(p.session_id);
  var fr = result ? cb.freshness(p, result, cfg, cb.c('ctxbudget.fresh_stages').handover) : null;
  var vias = [cb.c('ctxbudget.ah_via_pct'), cb.c('ctxbudget.ah_via_tokens'), cb.c('ctxbudget.ah_via_workspace')];
  var fire = fr !== null && vias.indexOf(fr.via) >= 0 && cb.c('ctxbudget.fresh_pretool_acts').indexOf(fr.action) >= 0;
  // quiet as on the other two sides, from the task store only (null lines: the transcript is never read on this path)
  if (fire && fr.surface !== cb.c('ctxbudget.fresh_surfaces').child && cb.quiet(p, null)) fire = false;
  // a host whose PreToolUse context is not proven delivered (ctxbudget.fresh_pretool_codex_context) gets no mid-turn fire and no armed
  // latch: its prompt and Stop sides still deliver the order
  if (fire && cb.codexPayload(p) && cb.c('ctxbudget.fresh_pretool_codex_context') !== true) fire = false;
  if (!fire) return 'allow';
  // parallel calls of one batch read the same latch: one claim (created only when absent) lets exactly one of them fire
  if (!fpClaim(tag, last)) return 'allow';
  var hp = cb.expectedHandoverPath(p);
  var out = cb.fire(result, fr.via, p, fr.cfg.maxTokens, hp, fr.cfg);
  var w = { fired: true, firedAt: now, firedPct: result.pct, firedVia: cb.c('ctxbudget.ah_via_pretool_prefix') + fr.via, lastNagPct: result.pct, lastNagAt: now, softFired: latch.softFired === true };
  if (latch.clampNotified === true) w.clampNotified = true; // the once-per-session clamp notice stays told
  cb.writeLatch(tag, w);
  ah.metric('auto_handover_fired', ['via', w.firedVia]);
  return { advisory: text.advisoryJson(event, out) };
}
