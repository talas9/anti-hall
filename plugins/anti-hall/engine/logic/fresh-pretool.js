// check = "fresh-pretool" (PreToolUse, Claude and Codex; engine-only; GH #1356 slice 2, GH #1442). The mid-turn side of the one context
// point (cb.fit, cb.freshness): a long turn would otherwise run far past it before its next prompt or Stop. It runs on EVERY tool call, so
// its call path is cheap by construction:
//   0. no role lookup ever waits or starts here: a subagent needs no role, a lead's role is the workspace answer the daemon already holds
//      (cb.childRole; while it is cold a background lookup supplies it, and no advisory evaluation is stamped or spent meanwhile). The HARD stop
//      never waits for it either: it runs on every call, whatever the rate limit or the reservation said, and an unknown role takes the
//      stricter (child) ceiling. The role is decided once per call and pinned (cb.pinChild), so rendering a message never asks again;
//   1. the latch (one small file) decides first: once the order has fired, only the hard stop below remains; before that, a call within
//      ctxbudget.fresh_pretool_interval_ms of the last evaluation (the stamp file, ctxbudget.fresh_pretool_at_ext) stops here, and of the
//      calls that find it due exactly one reserves the evaluation (fpDue) and the others stop here too;
//   2. the context reading is the session's small context file (cb.cheapReading: the statusline's or context-pct-writer's record); a stale
//      or missing file says nothing (the next prompt or Stop decides from the transcript). The transcript is read only when a statusline
//      record stands at or past a limit, before the order or the refusal it would cause (cb.confirmed: that record can overstate);
//   3. at the point the SAME fire as auto-handover and auto-handover-pause-nag (cb.fire) is added to the call as context, and the SAME
//      latch is armed (firedVia prefixed ctxbudget.ah_via_pretool_prefix), so neither of them sends it again.
// Hard stop (autoHandover.preToolBlock, default on; hardTokens of cb.fit, autoHandover.preToolBlockPct percent of the point): any session past it
// may only read (ctxbudget.fresh_block_read_tools), use its skills and task list (ctxbudget.fresh_block_free_tools), write what a handover
// is made of (ctxbudget.fresh_block_write_tools, ctxbudget.fresh_block_path_re), run one read or commit-and-push shell command at a
// time (ctxbudget.fresh_block_shell_allow) and a child its done command (ctxbudget.ah_child_done_prefix), never chained
// (ctxbudget.fresh_block_chain_re), and report to its parent (ctxbudget.fresh_block_report_*); its mailbox commands (ctxbudget.fresh_block_mesh_shell)
// and an anti-hall report (ctxbudget.fresh_block_dogfood_shell, ctxbudget.fresh_block_dogfood_path) stay allowed in every zone, and a
// Code Mode REPL and Poll pass (ctxbudget.fresh_block_wrapper_tools): each call inside the script is checked here on its own (T-1123).
// Every other call is refused with a text naming exactly those.
// A subagent cannot be cleared (GH #1442): its own transcript is measured at the same interval; at autoHandover.agentPct percent of the point it is
// told to hand back to its parent, and from the point on only its commit and report remain (fpAgent).
// Codex gets no mid-turn order until its PreToolUse context is proven delivered (ctxbudget.fresh_pretool_codex_context); its hard stop carries
// the order instead. A failure of this script allows (failure mode open). Keys and texts: ctxbudget.toml (ctxbudget.fresh_*,
// ctxbudget.set_ah_pretool*, ctxbudget.ah_block_*, ctxbudget.ah_agent_*).
'use strict';

function fpStr(v) { return typeof v === 'string' ? v : ''; }

// Whether the role of this call is not known (it never waits for it): the done command it was told may carry either role word.
var fpUnsure = false;
// Whether `command` is the done command for `word`: rendered under the call's role, or under either role while the role is unknown (the
// order may have named the other one: the engine records the role itself, the word only has to be one of its two).
function fpDoneMatches(command, word) {
  if (command === cb.handoverDoneCmd(word)) return true;
  if (!fpUnsure || typeof cb.pinned !== 'boolean') return false;
  var was = cb.pinned, same;
  cb.pinChild(!was);
  same = command === cb.handoverDoneCmd(word);
  cb.pinChild(was);
  return same;
}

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
function fpShellAllowed(command, late) {
  var raw = fpStr(command).trim(), read = fpUnquote(raw);
  if (read === null || ah.re.test(cb.c('ctxbudget.fresh_block_chain_re'), '', read.bare)) return false;
  var starts = function (s, w) { return s === w || s.indexOf(w + ' ') === 0; };
  // the done command is matched on the command as written (its binary may be quoted); the list on the unquoted words
  var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
  if (starts(raw, cb.r('ctxbudget.ah_child_done_prefix', { bin: cb.shWord(bin), verb: ah.cfg('devswarm_role.engine_verb') })) || fpIsListed(read, 'ctxbudget.fresh_block_child_done_shell')) return true;
  // the handover's own done signal (GH #1442): its last step, so a session past its stop can still give it
  if (ah.settings.bool('auto_rotate.set_done') && (starts(raw, cb.r('ctxbudget.ah_handover_done_prefix', { bin: cb.shWord(bin) })) || fpIsListed(read, 'ctxbudget.fresh_block_done_shell'))) return true;
  if (fpIsListed(read, 'ctxbudget.fresh_block_mesh_shell') || fpIsListed(read, 'ctxbudget.fresh_block_dogfood_shell')) return true;
  var cmd = read.bare.replace(/\s+/g, ' '), at = cb.c('ctxbudget.fresh_block_dir_flag');
  // the folder the program is told to work in is no part of the command (a subagent cannot cd: its folder resets between calls)
  if (read.words[0] === at.cmd && read.words[1] === at.flag && read.words.length > 3) {
    var parts = cmd.split(' ');
    cmd = [at.cmd].concat(parts.slice(3)).join(' ');
    read = { bare: cmd, words: [at.cmd].concat(read.words.slice(3)) };
  }
  return cb.c(late ? 'ctxbudget.fresh_block_late_shell' : 'ctxbudget.fresh_block_shell_allow').some(function (w) { return starts(cmd, w); }) && !fpBadArgs(read);
}

// The done command with its engine binary written as ctxbudget.ah_handover_done_cmd writes it, whichever spelling of
// ctxbudget.fresh_block_done_shell it used (bare or quoted), so the exact match of the handover path and role still applies.
function fpDoneCanonical(command) {
  var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
  var forms = [];
  cb.c('ctxbudget.fresh_block_done_shell').bins.forEach(function (b) { var w = text.render(b, { bin: bin }); forms.push(w, "'" + w + "'", '"' + w + '"'); });
  var hit = forms.filter(function (f) { return command.indexOf(f + ' ') === 0; })[0];
  return hit === undefined ? command : cb.shWord(bin) + command.slice(hit.length);
}

// T-1123: whether the (unquoted, unchained) command is one command of the list `key` (ctxbudget.fresh_block_mesh_shell: the mailbox;
// ctxbudget.fresh_block_dogfood_shell: an anti-hall report): an engine binary of `bins`, then the words of one of `verbs`, and no later
// word an argument of `deny`. Not a report to the parent: it spends no report.
function fpIsListed(read, key) {
  var ms = cb.c(key), bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
  var w = read.words;
  if (!ms.bins.some(function (b) { return w[0] === text.render(b, { bin: bin }); })) return false;
  var verb = ms.verbs.filter(function (v) { return v.split(' ').every(function (x, i) { return w[i + 1] === x; }); })[0];
  if (verb === undefined) return false;
  return !w.slice(1 + verb.split(' ').length).some(function (x) { return ms.deny.some(function (a) { return fpIsArg(x, a); }); });
}

// Whether a file-writing call only writes the dogfood inbox (ctxbudget.fresh_block_dogfood_path: the file `defect dogfood` appends to): an anti-hall report,
// allowed in every zone. The path must be that exact absolute file, with no parent-directory step.
function fpInbox(path) {
  var home = ah.home();
  if (typeof path !== 'string' || !home || ah.re.test(cb.c('ctxbudget.fresh_block_path_bad_re'), '', path)) return false;
  return path === text.render(cb.c('ctxbudget.fresh_block_dogfood_path'), { home: home, base: ah.cfg('paths.base_dir'), file: ah.cfg('defect.dogfood_file') });
}

// Whether the call is a report to the parent: a message tool (ctxbudget.fresh_block_report_tools) or ONE send command
// (ctxbudget.fresh_block_report_shell), with nothing of ctxbudget.fresh_block_chain_re outside quotes.
function fpIsReport(p) {
  var tool = fpStr(p.tool_name), ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (cb.c('ctxbudget.fresh_block_report_tools').indexOf(tool) >= 0) return true;
  if (cb.c('ctxbudget.fresh_block_shell_tools').indexOf(tool) < 0) return false;
  var read = fpUnquote(fpStr(ti.command).trim());
  if (read === null || ah.re.test(cb.c('ctxbudget.fresh_block_chain_re'), '', read.bare)) return false;
  var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
  return cb.c('ctxbudget.fresh_block_report_shell').some(function (w) {
    var want = w.split(' ').map(function (x) { return text.render(x, { bin: bin }); });
    return want.every(function (x, i) { return read.words[i] === x; });
  });
}

// Whether a report may still go out: ctxbudget.fresh_block_report_max per crossing (`at`: when the order fired), so a failed send can be
// repeated but a session past its stop does not go on working by message. The count is one small file beside the latch. A message to one
// of the session's own running agents, sent by the session itself, is no report to the parent: it has its own count of the same size.
function fpReport(p, tag, at) {
  if (!fpIsReport(p)) return false;
  var rel = cb.rel(cb.c('ctxbudget.latch_dir'), tag + cb.c('ctxbudget.fresh_block_report_ext')), st = cb.readObj(rel);
  var now = st !== null && st.at === at ? st : {}, key = !p.agent_id && fpOwnAgent(p) ? 'agents' : 'n', n = now[key] || 0;
  if (!(n < cb.n('ctxbudget.fresh_block_report_max'))) return false;
  var next = { at: at, n: now.n || 0, agents: now.agents || 0 };
  next[key] = n + 1;
  cb.atomic(rel, next);
  return true;
}

// Whether the message goes to an agent the session's transcript shows running, by its id or the name it was started under.
function fpOwnAgent(p) {
  var to = p.tool_input && typeof p.tool_input.to === 'string' ? p.tool_input.to : '';
  if (to === '' || typeof p.transcript_path !== 'string' || p.transcript_path === '') return false;
  var scan = ah.transcript.agents(hookProc.open(p, p.transcript_path));
  return !!scan && !!scan.rows && scan.rows.some(function (r) { return r.id === to || !!(r.spawnInput && r.spawnInput.name === to); });
}

// Decode literal Markdown only. Refuse interpolation and escapes we cannot reproduce exactly.
function fpCodexLiteral(literal) {
  if (literal[0] === '"') {
    try { return JSON.parse(literal); } catch (e) { return null; }
  }
  var at = literal.indexOf('\x60'), body = literal.slice(at + 1, -1), out = [];
  var escapes = { '\\': '\\', '\x60': '\x60', '$': '$', n: '\n', r: '\r', t: '\t' };
  for (var i = 0; i < body.length; i++) {
    var ch = body[i];
    if (ch === '$' && body[i + 1] === '{') return null;
    if (ch !== '\\') { out.push(ch); continue; }
    var next = body[++i];
    if (at > 0) out.push(ch + next); // String.raw
    else if (escapes[next] !== undefined) out.push(escapes[next]);
    else return null;
  }
  return out.join('');
}

// Whether the call is one a session past its hard stop may still make. `late`: past the latest rotation point, where reading is refused too
// (except its own handover) and the shell only saves work (ctxbudget.fresh_block_late_shell).
function fpAllowed(p, late) {
  var tool = fpStr(p.tool_name), ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  var codex = cb.codexPayload(p), protocol = cb.c('agent_nudge.rollout');
  if (codex && cb.c('ctxbudget.codex_interrupt_tools').indexOf(tool) >= 0) return true;
  // T-1123: a Code Mode REPL (or its Poll) passes; every call inside it comes back through this guard under its own tool name
  if (!codex && cb.c('ctxbudget.fresh_block_wrapper_tools').indexOf(tool) >= 0) return true;
  var reads = cb.c('ctxbudget.fresh_block_read_tools').indexOf(tool) >= 0;
  if ((reads && !late) || cb.c('ctxbudget.fresh_block_free_tools').indexOf(tool) >= 0) return true;
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  // an anti-hall report to the dogfood inbox passes in every zone
  if (wt.claude.indexOf(tool) >= 0 && fpInbox(ti.file_path)) return true;
  // this session's own handovers folder only (any date); the session id is sanitized to [A-Za-z0-9_-], nothing a pattern treats specially
  var own = cb.r('ctxbudget.fresh_block_path_re', { sid: ho.sanitize(p.session_id) });
  var under = function (path) {
    return typeof path === 'string' && path !== '' && ah.re.test(own, '', path) && !ah.re.test(cb.c('ctxbudget.fresh_block_path_bad_re'), '', path);
  };
  if (reads || wt.claude.indexOf(tool) >= 0) return under(ti.file_path);
  var wrapped = codex && tool === protocol.wrapper;
  // The hook sees the nested tool. For hosts exposing the outer call, accept just one literal and never evaluate code.
  function ownNote(path, mainOnly) {
    var cwd = cb.cwdOf(p);
    if (!cwd || !under(path) || !ah.path.isAbsolute(path)) return false;
    var marker = '/' + cb.c('ctxbudget.ah_handover_dir_rel') + '/', at = path.indexOf(marker);
    if (at < 0) return false;
    var note = path.slice(at + marker.length), parts = note.split('/');
    if (mainOnly || note !== cb.c('codex_handover.index_file')) {
      if (parts.length < 3 || !ah.re.test(cb.c('handovers.date_re'), '', parts[0]) || parts[1] !== ho.sanitize(p.session_id)) return false;
      if (mainOnly && (parts.length !== 3 || !ho.handoverRe.test(parts[2]))) return false;
    }
    // The checkout may itself be reached via an alias such as /tmp. Never follow a link inside the handover tree.
    var top = path.slice(0, at), real = ah.fs.realpath(top), root = ho.sessionProjectRoot(cwd) || cwd;
    var base = ah.fs.realpath(root);
    if (!base || !real || (real !== base && real.indexOf(base + '/') !== 0)) return false;
    for (var parent = path; parent.length > top.length; parent = parent.slice(0, parent.lastIndexOf('/'))) {
      var st = ah.fs.lstat(parent);
      if (st && (st.kind === 'link' || st.kind === 'error')) return false;
    }
    return true;
  }
  function done(command) {
    if (typeof command !== 'string' || !cb.cwdOf(p) || !ah.settings.bool('auto_rotate.set_done')) return false;
    var read = fpUnquote(command.trim());
    if (!read || !fpShellAllowed(command, true)) return false;
    return read.words.some(function (word) { return ownNote(word, true) && fpDoneMatches(fpDoneCanonical(command.trim()), word); });
  }
  // the session's own request for its clear, in every zone and harness; here and not in fpShellAllowed, which also serves subagents
  function clears(command) {
    var ask = fpUnquote(fpStr(command).trim());
    return ask !== null && !ah.re.test(cb.c('ctxbudget.fresh_block_chain_re'), '', ask.bare) && fpIsListed(ask, 'ctxbudget.fresh_block_clear_shell');
  }
  if (tool === wt.patch || wrapped) {
    var patch = ti.command || (cb.codexPayload(p) && (ti[protocol.input] || ti[protocol.patch] || (typeof p.tool_input === 'string' ? p.tool_input : '')));
    if (wrapped) {
      if (typeof patch !== 'string') return false;
      var code = patch.trim().replace(/;$/, '').trim();
      var output = new RegExp(cb.c('ctxbudget.codex_text_wrapper')).exec(code);
      if (output) code = output[1].trim();
      var match = new RegExp(cb.c('ctxbudget.codex_patch_wrapper')).exec(code);
      var shell = !match && new RegExp(cb.c('ctxbudget.codex_done_wrapper')).exec(code);
      if (shell) match = shell;
      if (!match) return false;
      patch = fpCodexLiteral(match[1]);
      if (patch === null) return false;
      if (shell) return done(patch) || clears(patch);
    }
    var cwd = fpStr(p.cwd), parsed = applyPatch.parse(patch);
    if (!parsed.ok || cwd.charAt(0) !== '/') return false;
    // Resolving the target erases parent steps, including a traversal through an existing link.
    if (codex && parsed.files.some(function (f) {
      var bad = cb.c('ctxbudget.fresh_block_path_bad_re');
      return ah.re.test(bad, '', f.path) || (f.moveTo !== null && ah.re.test(bad, '', f.moveTo));
    })) return false;
    var paths = applyPatch.targetPaths(parsed.files, cwd);
    return paths.length > 0 && paths.every(function (file) { return fpInbox(file) || (codex ? ownNote(file, false) : under(file)); });
  }
  if (cb.c('ctxbudget.fresh_block_shell_tools').indexOf(tool) >= 0) {
    if (clears(ti.command)) return true;
    if (codex) {
      var bin = text.render(ah.cfg('devswarm_role.engine_bin'), { home: ah.home() || '' });
      var prefix = cb.r('ctxbudget.ah_handover_done_prefix', { bin: cb.shWord(bin) });
      // every spelling of the done command takes the strict check of the session's own handover, never the plain list
      var said = fpUnquote(fpStr(ti.command).trim());
      if (fpStr(ti.command).trim().indexOf(prefix) === 0 || (said !== null && fpIsListed(said, 'ctxbudget.fresh_block_done_shell'))) return done(ti.command);
    }
    return fpShellAllowed(ti.command, late);
  }
  return false;
}

// The hard stop of a session: a refusal once its reading is at hardTokens, 'allow' for everything else. `latch` is armed when the order had not
// fired yet (Codex: the refusal is its first word), so the Stop side knows since when a handover counts.
// The statusline may still describe the previous turn. Measure an Orca Codex lead on its rollout.
function fpReading(p) {
  if (cb.codexPayload(p) && cb.orcaChat(p)) return cb.estimate(p.transcript_path, cb.sessionTag(p), {});
  return cb.cheapReading(p.session_id);
}

function fpBlock(p, cfg, tag, latch, role, pending) {
  if (!ah.settings.bool('ctxbudget.set_ah_pretool_block')) return 'allow';
  var result = fpReading(p);
  if (!result) return 'allow';
  // A child can have both a lower workspace cap and a higher Codex fallback.
  // A pending lookup is not evidence of a lead. Stale leads, failed lookups, conflicts and recorded leads keep the lower fallback.
  var conservative = cfg.child && ((role !== true && !pending) || fpLatchRole(latch) === false);
  var fitted = conservative ? Object.assign({}, cfg, { child: false }) : cfg;
  var fit = cb.fit(fitted, result, p), used = cb.usedOf(result);
  if (used === null || !(fit.hardTokens > 0) || used < fit.hardTokens) return 'allow';
  if (result.source === 'statusline') {
    result = cb.confirmed(p, result);
    if (!result) return 'allow';
    fit = cb.fit(fitted, result, p);
    used = cb.usedOf(result);
    if (used === null || !(fit.hardTokens > 0) || used < fit.hardTokens) return 'allow';
  }
  var late = cb.past(result, fit, 'clearTokens');
  if (fpAllowed(p, late)) return 'allow';
  var child = cb.finishes(p, cfg.child === true), chat = cb.canClear(p), wt = cb.c('ctxbudget.fresh_block_write_tools');
  if (latch.fired !== true) { latch = fpLatch(result, fit.pointVia, ah.clock.now(), role === undefined ? cfg.child === true : role); cb.writeLatch(tag, latch); }
  if (fpReport(p, tag, latch.firedAt)) return 'allow';
  latch = cb.lock(tag, latch); // from its first refused call on the session can do nothing: its agents hold the clear the locked wait only
  var hp = cb.orderPath(p), saved = cb.savedHandover(p, latch), line = cb.clearLine(p, saved !== null ? saved.filePath : hp);
  var path = saved !== null ? saved.filePath : hp, file = path || cb.c('ctxbudget.ah_suffix_no_path'), shell = cb.c(late ? 'ctxbudget.fresh_block_late_shell' : 'ctxbudget.fresh_block_shell_allow').join(', ');
  var done = chat && !child ? cb.handoverDoneCmd(path, p) : '';
  var words = cb.c('ctxbudget.ah_block_late_words')[cb.codexPayload(p) ? 'codex' : 'claude'];
  var next = child ? cb.r('ctxbudget.ah_block_next_child', { done: cb.doneCmd() }) : chat ? cb.r('ctxbudget.ah_block_next_chat', { stop: cb.stopOwn(p, true, late), done: done }) : cb.r('ctxbudget.ah_block_next_owner', { line: line });
  var full = cb.r(late ? 'ctxbudget.ah_block_instead_late' : 'ctxbudget.ah_block_instead', {
    reads: cb.c('ctxbudget.fresh_block_read_tools').join(', '), free: cb.c('ctxbudget.fresh_block_free_tools').join(', '),
    report: cb.c('ctxbudget.fresh_block_report_text'), writes: wt.claude.concat([wt.patch]).join(', '), notes: words.notes, file: file, shell: shell, next: next,
    mesh: cb.c('ctxbudget.fresh_block_mesh_text'), codemode: cb.c('ctxbudget.fresh_block_code_mode_text'), dogfood: cb.c('ctxbudget.fresh_block_dogfood_text'),
  });
  // a session the engine clears is told that it does, unless that clear was given up
  var note = chat && !child && !cb.gaveUp(cb.readObj(cb.rotFile('auto_rotate.marker_prefix', cb.rotationId(p))), p, latch) ? cb.clearNote(late ? null : cb.pendingClear(p, latch, true)) + ' ' : '';
  // past the latest rotation point the saved details cannot be read, so a session the engine clears is told everything it needs here
  var brief = !chat ? full : !late ? (cb.briefChat(p, true) + ' ' + note).trim() : cb.r('ctxbudget.ah_block_brief_late', {
    writes: cb.codexPayload(p) ? wt.patch : wt.claude.join('/'), file: path && done.indexOf(path) >= 0 ? cb.c('ctxbudget.ah_block_late_named') : file, notes: words.notes, shell: shell, done: done, clear: note,
    stop: text.render(words.stop, { min: cb.minutes(cb.n('auto_rotate.agent_wait_short_ms')) }),
  });
  var what = cb.r('ctxbudget.ah_block_what', { usedK: Math.round(used / 1000), k: Math.round(fit.hardTokens / 1000), tool: text.clean(fpStr(p.tool_name)) });
  var why = cb.c('ctxbudget.ah_block_why'), override = cb.c('ctxbudget.ah_block_override');
  // where the engine cannot clear the session, the save path and the way to end must be in the message itself; before the latest rotation
  // point the long list of what is allowed can be read from the details file
  var linked = !chat && !late;
  if (linked) {
    var saveAt = text.saveDetails(cb.c('ctxbudget.ah_guard'), { what: what, why: why, override: override, extra: [full] }, p.session_id);
    brief = cb.r('ctxbudget.ah_block_brief', {
      skill: cb.c('ctxbudget.ah_skill_short')[cb.codexPayload(p) ? 'codex' : 'claude'], writes: cb.codexPayload(p) ? wt.patch : wt.claude.join('/'),
      file: path && !child && line.indexOf(path) >= 0 ? cb.c('ctxbudget.ah_block_brief_named') : file,
      details: saveAt ? cb.r('ctxbudget.ah_block_brief_list', { path: saveAt }) : '', next: next,
    });
  }
  var reason = text.message('block', cb.c('ctxbudget.ah_guard'), {
    what: what, why: why,
    instead: brief, extra: chat ? [(full + ' ' + note).trim()] : [], details: chat && !late, keepInstead: late, skipSave: linked,
    override: override,
  }, p.session_id);
  return fpRefuse(p, reason);
}

function fpRefuse(p, reason) {
  ah.metric('fresh_pretool_blocked', ['tool', fpStr(p.tool_name)]);
  // exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
  return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
}

// The latch of a fire from this side.
// `child`: the role the order fired under (true, false, or null when it was not known), kept so a hard stop while the role is cold applies
// the same ceiling (null: the stricter one).
function fpLatch(result, via, now, child) {
  var pct = isFinite(result.pct) ? result.pct : 0;
  return { fired: true, firedAt: now, firedPct: pct, firedVia: cb.c('ctxbudget.ah_via_pretool_prefix') + via, lastNagPct: pct, lastNagAt: now, softFired: false, child: typeof child === 'boolean' ? child : null };
}

// Whether a subagent's reading and its point are both real numbers.
function fpKnown(used, point) { return typeof used === 'number' && isFinite(used) && typeof point === 'number' && isFinite(point); }

// Whether the payload's agent_type (the part after any plugin prefix, case-insensitive) is in burn.final_reply_types.
function fpFinalReply(p) {
  var t = fpStr(p.agent_type), bare = jx.asciiLower(t.slice(t.lastIndexOf(':') + 1));
  return bare !== '' && cb.c('burn.final_reply_types').some(function (a) { return jx.asciiLower(a) === bare; });
}

// A subagent's own side. Its state is one small file per agent ({at, used, point, order, good, bad, fails}); between two measures the last one decides, so a batch
// of calls reads no transcript. A measure that fails keeps the last good figures; with none, everything is allowed. Figures not measured for
// a while are still trusted: only failing readings end that trust. Readings failing for ctxbudget.agent_reading_max_age_ms since the first
// failed one, ctxbudget.agent_reading_min_failures of them or more, end it: an ordered subagent may then only save and finish, as at the
// point. Time without a reading (a long build) counts for nothing. Silent until the order when its own transcript cannot be found.
function fpAgent(p, cfg, event) {
  if (typeof p.agent_id !== 'string' || p.agent_id === '') return 'allow';
  cb.pinChild(false); // a subagent has no workspace role: whatever it renders asks for none
  var rel = cb.rel(cb.c('ctxbudget.latch_dir'), cb.sanitizeTag(p.agent_id) + cb.c('ctxbudget.agent_state_ext')), st = cb.readObj(rel) || {}, now = ah.clock.now(), told = st.order === true;
  // One measure per interval is WRITTEN (the call that reserves it, fpDue keyed by the last measure, records it and gives the advisory order);
  // every call that finds the state older than the interval still MEASURES for its own decision, so a call that lost the reservation never
  // judges by a state that predates the crossing it is racing. The transcript tail read is bounded.
  var reserved = false;
  if (!(now - st.at >= 0 && now - st.at < cb.n('ctxbudget.fresh_pretool_interval_ms'))) {
    reserved = fpDue(cb.sanitizeTag(p.agent_id), isFinite(st.at) ? st.at : 0);
    var tp = advisorKit.transcript(p), result = tp === '' ? null : cb.estimate(tp, null, null, true);
    var fit = result === null ? null : cb.fit(Object.assign({}, cfg, { workspaceMaxTokens: 0 }), result, p), used = result === null ? null : cb.usedOf(result);
    var point = fit !== null && fit.pointTokens > 0 ? fit.pointTokens : null;
    var order = told || (point !== null && used !== null && used >= Math.floor((point * ah.settings.num('ctxbudget.set_agent_pct')) / 100));
    // when both were last measured (a state written without it: its measure time)
    var good = used !== null && point !== null ? now : isFinite(st.good) ? st.good : st.at;
    // the first failed reading since the last good one and how many followed it (a state written without them: none yet)
    var failed = used === null || point === null;
    var bad = !failed ? undefined : isFinite(st.bad) ? st.bad : now, fails = !failed ? undefined : (isFinite(st.fails) ? st.fails : 0) + 1;
    // a failed reading says nothing new: the agent's last good pair stands (both or neither)
    if (failed && fpKnown(st.used, st.point)) { used = st.used; point = st.point; }
    st = { at: now, used: used, point: point, order: order, good: good, bad: bad, fails: fails };
    if (reserved) fpStampWrite(rel, JSON.stringify(st));
  }
  // an order whose figures are unknown orders and refuses nothing (null compares as 0)
  if (st.order !== true || !fpKnown(st.used, st.point)) return 'allow';
  // how long the readings have been failing (not how old the figures are: quiet time is no failure)
  var age = isFinite(st.bad) ? now - st.bad : 0;
  var stale = isFinite(st.bad) && age >= cb.n('ctxbudget.agent_reading_max_age_ms') && st.fails >= cb.n('ctxbudget.agent_reading_min_failures');
  var facts = { usedK: Math.round(st.used / 1000), k: Math.round(st.point / 1000), tool: text.clean(fpStr(p.tool_name)), min: Math.floor(age / cb.n('ctxbudget.fresh_rt_ms_per_min')) };
  // the action is kept whole (keepInstead): Read is refused at the point, so a subagent cannot open a saved-details file
  var hp = cb.orderPath(p);
  var file = hp === null ? cb.c('ctxbudget.ah_agent_no_path') : ah.path.join(hp.slice(0, hp.lastIndexOf('/')), cb.r('ctxbudget.ah_agent_save_file', { id: cb.sanitizeTag(p.agent_id) }));
  // a role whose final reply is its report (burn.final_reply_types) has no tool to save or commit with: never order either
  var instead = fpFinalReply(p) ? cb.c('ctxbudget.ah_agent_instead_final') : cb.r('ctxbudget.ah_agent_instead', { file: file });
  var say = function (kind, key) {
    return text.message(kind, cb.c('ctxbudget.ah_guard'), { what: cb.r(key, facts), why: cb.c('ctxbudget.ah_agent_why'), instead: instead, keepInstead: true, detailsKey: cb.c('ctxbudget.ah_via_agent'), override: kind === 'block' ? cb.c('ctxbudget.ah_block_override') : undefined }, p.session_id);
  };
  if (!told) {
    // the order is given once, by the call that recorded it
    if (!reserved) return 'allow';
    ah.metric('auto_handover_fired', ['via', cb.c('ctxbudget.ah_via_agent')]);
    return { advisory: text.advisoryJson(event, say('order', 'ctxbudget.ah_agent_what')) };
  }
  var over = st.used >= st.point;
  if (!(over || stale) || !ah.settings.bool('ctxbudget.set_ah_pretool_block')) return 'allow';
  var tool = fpStr(p.tool_name), ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (cb.c('ctxbudget.fresh_block_free_tools').indexOf(tool) >= 0 || cb.c('ctxbudget.fresh_block_wrapper_tools').indexOf(tool) >= 0 || (cb.c('ctxbudget.fresh_block_shell_tools').indexOf(tool) >= 0 && fpShellAllowed(ti.command))) return 'allow';
  // saving finished work passes at the point: a write to this session's handovers folder, progress or history notes, and an anti-hall
  // report to the dogfood inbox (fpAllowed, write tools only: reading stays refused)
  var wt = cb.c('ctxbudget.fresh_block_write_tools');
  if ((wt.claude.indexOf(tool) >= 0 || tool === wt.patch || (cb.codexPayload(p) && tool === cb.c('agent_nudge.rollout').wrapper)) && fpAllowed(p, false)) return 'allow';
  if (fpReport(p, cb.sanitizeTag(p.agent_id), null)) return 'allow';
  return fpRefuse(p, say('block', over ? 'ctxbudget.ah_agent_refusal' : 'ctxbudget.ah_agent_stale_refusal'));
}

// The fire claim of one evaluation: every call of a batch read the same stamp, so they name the same claim (the last evaluation time,
// `last`); the one call that creates it (created only when absent) fires, the others stay silent. Claims older than the rate
// limit are swept first (a later evaluation names a new one).
// `suffix` (a key): the name part of the claim, ctxbudget.fresh_pretool_claim_suffix for a fire, ctxbudget.fresh_pretool_due_suffix for the
// evaluation itself (fpDue).
function fpClaim(tag, last, suffix) {
  var home = ah.home();
  if (!home) return false;
  var dir = cb.c('ctxbudget.state_root') + '/' + cb.c('ctxbudget.latch_dir'), prefix = tag + cb.c(suffix || 'ctxbudget.fresh_pretool_claim_suffix');
  ah.state.sweep(dir, prefix, cb.n('ctxbudget.fresh_pretool_interval_ms'), cb.n('ctxbudget.fresh_pretool_claim_sweep'));
  return ah.state.op(home, 'create', dir + '/' + prefix + String(last) + cb.c('ctxbudget.fresh_pretool_claim_ext'), String(ah.clock.now()));
}

// The rate-limit stamp of a session (when fresh-pretool last evaluated, ms): its own small file beside the latch, so a call that
// does not fire never writes the latch and can never overwrite one another call armed.
// The evaluation of the interval after `last` (the stamp every concurrent call of a batch read): one atomic reservation, created only when
// absent, so exactly one of them measures and the others allow at once (no read-then-write race). Its stamp write may fail: the reservation
// still holds the others off until the sweep frees it one interval later (counted: fresh_pretool_stamp_failed).
function fpDue(tag, last) { return fpClaim(tag, last, 'ctxbudget.fresh_pretool_due_suffix'); }
function fpStampWrite(rel, value) {
  // the host answers false (it does not throw) for a write it refused or could not finish: both are counted
  var ok = false;
  try { ok = ah.state.writeAtomic(rel, value) === true; } catch (e) { ok = false; }
  if (!ok) ah.metric('fresh_pretool_stamp_failed', []);
}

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
  if (tier === 'hard') out = cb.childFire(cb.r('ctxbudget.fresh_rt_what_hard', { min: min, cap: hard }), p, cb.orderPath(p));
  else out = text.message('warn', cb.c('ctxbudget.ah_guard'), { what: cb.r('ctxbudget.fresh_rt_what_warn', { min: min, cap: warn }), why: cb.c('ctxbudget.fresh_rt_why_warn'), instead: cb.c('ctxbudget.fresh_rt_instead_warn') });
  return { advisory: text.advisoryJson(event, out) };
}

// A latch's recorded role: true, false, or null when it recorded none (a legacy latch).
function fpLatchRole(latch) { return latch.child === true ? true : latch.child === false ? false : null; }

// The role the HARD ceiling applies: the stricter of the held evidence and the order's own record. A child anywhere stays a child (a role
// that changes mid-order never raises the ceiling); an unknown one is a child; only a role known as a non-child by every source that has an
// opinion is not.
function fpHardRole(child, recorded) {
  if (child === true || recorded === true) return true;
  if (child === false) return false;
  return recorded !== false;
}

function decide(p, opts, event) {
  try { return fpDecide(p, opts, event); } finally { cb.pinChild(undefined); fpUnsure = false; }
}

function fpDecide(p, opts, event) {
  if (ah.env.get(ah.cfg('ctxbudget.judge_child_env')) === ah.cfg('ctxbudget.judge_child_on')) return 'allow';
  if (p === null || typeof p !== 'object') return 'allow';
  if (!ah.settings.bool('ctxbudget.set_ah_pretool') || spawn.osHome() === null) return 'allow';
  if (ah.settings.skipped(ah.cfg('ctxbudget.skip_auto_handover'))) return 'allow';
  // the cheap switch first: no role is resolved before a call needs one
  if (!cb.enabled()) return 'allow';
  // a subagent is never a child workspace's own session: its ceiling has no workspace part, so no role is resolved for it
  if (ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; })) return fpAgent(p, cb.resolveEffective(false), event);
  var tag = cb.sessionTag(p);
  if (!tag) return 'allow';
  // The stamp is read BEFORE the latch: an evaluation publishes its order's latch first and its stamp last, so a call that finds the new stamp
  // also finds that latch (read the other way round, it could hold the old latch and the new stamp and pass).
  var last = fpStamp(tag), latch = cb.readLatch(tag), now = ah.clock.now();
  // Read the held role once. An aged lead keeps the lower fallback while refreshing. A potential child still gets its workspace cap.
  var role = cb.childRole(), child = role.child;
  var hardRole = role.staleLead ? null : child;
  var hardChild = fpHardRole(hardRole, fpLatchRole(latch));
  fpUnsure = hardRole === null;
  cb.pinChild(hardChild);
  var pending = hardRole === null && role.defer;
  var hard = function () { return fpBlock(p, cb.resolveEffective(hardChild), tag, latch, hardRole, pending); };
  if (latch.fired === true) return hard();
  // Check the workspace ceiling before the interval or the reservation can
  // let a lone caller or the reservation winner pass a limit its peers meet.
  if (hardRole === null && (role.defer || role.staleLead || ah.settings.num('ctxbudget.set_ah_ws_max_tokens') > 0)) {
    var unsure = hard();
    if (unsure !== 'allow') return unsure;
    if (cb.readLatch(tag).fired === true) return 'allow';
  }
  if (child === true) { cb.pinChild(true); var rt = fpRuntime(p, tag, event, now); if (rt !== null) return rt; }
  if (now - last >= 0 && now - last < cb.n('ctxbudget.fresh_pretool_interval_ms')) return 'allow';
  if (role.defer) return 'allow';
  var evalChild = child === true;
  cb.pinChild(evalChild);
  // the call that reserves the evaluation gives the order first; a call that lost the reservation runs beside it and still meets a
  // ceiling already crossed (the order reaches the session in the refusal), never a reservation's outcome
  if (!fpDue(tag, last)) { cb.pinChild(hardChild); return hard(); }
  // The stamp that rate-limits the NEXT evaluation is written only after this one's outcome (the order, its latch) is published: a call that
  // arrives meanwhile finds the reservation taken and the stamp old, so it meets the hard stop instead of passing in a gap between them.
  try { return fpEvaluate(p, event, tag, now, last, hardRole, evalChild); } finally { fpStampWrite(fpStampRel(tag), String(now)); }
}

function fpEvaluate(p, event, tag, now, last, child, evalChild) {
  var latch = cb.readLatch(tag);
  var cfg = cb.resolveEffective(evalChild);
  var result = fpReading(p);
  var fr = result ? cb.freshness(p, result, cfg) : null;
  var vias = [cb.c('ctxbudget.ah_via_pct'), cb.c('ctxbudget.ah_via_tokens'), cb.c('ctxbudget.ah_via_workspace')];
  var fires = function () { return fr !== null && vias.indexOf(fr.via) >= 0 && cb.c('ctxbudget.fresh_pretool_acts').indexOf(fr.action) >= 0; };
  var fire = fires();
  if (fire && result.source === 'statusline') {
    result = cb.confirmed(p, result);
    fr = result ? cb.freshness(p, result, cfg) : null;
    fire = fires();
  }
  // Codex may discard advisory text. Deliver a lead's first order as a refusal before it does more work.
  var refuse = fire && cb.codexPayload(p) && cb.c('ctxbudget.fresh_pretool_codex_context') !== true;
  if (refuse && (!cb.canClear(p) || !ah.settings.bool('ctxbudget.set_ah_pretool_block'))) return fpBlock(p, cfg, tag, latch, child);
  if (!fire || (refuse && fpAllowed(p, cb.past(result, fr.cfg, 'clearTokens')))) return 'allow';
  // parallel calls of one batch read the same latch: one claim (created only when absent) lets exactly one of them fire
  if (!fpClaim(tag, last)) return 'allow';
  var hp = cb.orderPath(p);
  var out = cb.fire(result, fr.via, p, fr.cfg, hp);
  var w = fpLatch(result, fr.via, now, child);
  cb.writeLatch(tag, w);
  ah.metric('auto_handover_fired', ['via', w.firedVia]);
  return refuse ? fpRefuse(p, out) : { advisory: text.advisoryJson(event, out) };
}
