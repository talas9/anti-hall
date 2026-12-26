// check = "failure-root-cause-nudge" (PostToolUseFailure on Bash; advisory only, never blocks). When a Bash call fails, one short
// line points at the root-cause skill. The noise filter (guards.failureNudgeFilter, default on) stays silent for an interrupt, a
// harness refusal, an expected exit 1 from a predicate command, a read-only command that found nothing, a shell glob/echo artefact beside output that printed fine
// (guards.failureNudgeHarmless), and for every nudge after the first in one turn (the state is the
// file the Node hook keeps). A request without a home directory shows the nudge (the gate cannot persist).
// Mirrors hooks/failure-root-cause-nudge.js, hooks/lib/expected-failure.js and hooks/lib/turn-gate.js (lib/60-guards.js (70-guardkit)).
// Tables, patterns and texts: small_guards.toml (failure_nudge.*, expected_failure.*, turn_gate.*).
'use strict';

// Split on top-level separators only: outside quotes, backticks, $(...) and ${...}; null when quoting is unbalanced.
function fnSplitTop(cmd, seps) {
  // `subs`: the depth at each open $( that started within double quotes; its `)` leads back into them
  var out = [], cur = [], i = 0, depth = 0, subs = [], quote = '', n = cmd.length;
  while (i < n) {
    var c = cmd[i];
    if (quote === "'") { cur.push(c); if (c === "'") quote = ''; i++; continue; }
    if (c === '\\') { cur.push(c + (cmd[i + 1] || '')); i += 2; continue; }
    if (quote === '"') {
      cur.push(c);
      if (c === '"') quote = '';
      else if (c === '$' && cmd[i + 1] === '(') { subs.push(depth++); quote = ''; cur.push('('); i++; }
      i++; continue;
    }
    if (quote === '`') { cur.push(c); if (c === '`') quote = ''; i++; continue; }
    if (c === "'" || c === '"' || c === '`') { quote = c; cur.push(c); i++; continue; }
    if (c === '(' || c === '{') { depth++; cur.push(c); i++; continue; }
    if (c === ')' || c === '}') {
      if (depth > 0) depth--;
      if (c === ')' && subs.length > 0 && subs[subs.length - 1] === depth) { subs.pop(); quote = '"'; }
      cur.push(c); i++; continue;
    }
    if (depth === 0) {
      var hit = null;
      for (var k = 0; k < seps.length; k++) { if (cmd.startsWith(seps[k], i)) { hit = seps[k]; break; } }
      if (hit) { out.push(cur.join('')); cur = []; i += hit.length; continue; }
    }
    cur.push(c); i++;
  }
  if (quote || subs.length > 0) return null;
  out.push(cur.join(''));
  return out;
}

function fnSimpleVerb(seg) {
  var s = seg.trim();
  if (!s || s[0] === '(' || s[0] === '{' || s[0] === '!') return null;
  var toks = s.split(/\s+/), i = 0, pass = ah.cfg('expected_failure.pass_through'), assign = gk.re('expected_failure.assign');
  for (;;) {
    while (i < toks.length && assign.test(toks[i])) i++;
    if (i < toks.length && pass.indexOf(toks[i]) >= 0) { i++; continue; }
    if (i < toks.length && toks[i] === '-v' && i > 0 && toks[i - 1] === 'command') return { verb: ah.cfg('expected_failure.command_v_verb'), args: toks.slice(i + 1) };
    break;
  }
  if (i >= toks.length) return null;
  return { verb: toks[i].replace(/^.*\//, ''), args: toks.slice(i + 1) };
}

function fnIsPredicate(seg) {
  var t = seg.trim();
  if (gk.re('expected_failure.command_v').test(t)) return true;
  var sv = fnSimpleVerb(t);
  if (!sv) return false;
  if (ah.cfg('expected_failure.predicate_verbs').indexOf(sv.verb) >= 0) return true;
  if (sv.verb === ah.cfg('expected_failure.git_verb')) {
    var rest = sv.args.join(' ');
    return ah.cfg('expected_failure.git_predicates').some(function (src) { return new RegExp(src).test(rest); });
  }
  return false;
}

function fnIsTrivial(seg) {
  var sv = fnSimpleVerb(seg);
  return !!sv && ah.cfg('expected_failure.trivial_verbs').indexOf(sv.verb) >= 0;
}

function fnExitCodeOf(errorText) {
  if (typeof errorText !== 'string') return null;
  var m = gk.re('expected_failure.exit_code').exec(errorText);
  return m ? parseInt(m[1], 10) : null;
}

function fnIsHarnessRefusal(errorText) { return typeof errorText === 'string' && gk.re('expected_failure.refusal').test(errorText); }

// A failure whose real output printed fine: the shell's own glob complaint (zsh `no matches found`, a glob or an echo of one that
// matched nothing) is the only error text, and everything else the call printed is non-empty and free of error words. The patterns are
// failure_nudge.artifact_line and failure_nudge.error_marker; the exit-code line is not output.
function fnIsHarmlessArtifact(errorText) {
  if (typeof errorText !== 'string') return false;
  var art = gk.re('failure_nudge.artifact_line'), mark = gk.re('failure_nudge.error_marker', 'i'), exit = gk.re('expected_failure.exit_code');
  var lines = errorText.split('\n'), sawArtifact = false, real = 0;
  for (var i = 0; i < lines.length; i++) {
    var l = lines[i].trim();
    if (l === '' || exit.test(l)) continue;
    if (art.test(l)) { sawArtifact = true; continue; }
    if (mark.test(l)) return false;
    real++;
  }
  return sawArtifact && real >= ah.cfgNum('failure_nudge.min_output_lines');
}

function fnIsExpectedNonzero(command, errorText) {
  try {
    if (typeof command !== 'string' || !command.trim()) return false;
    if (fnExitCodeOf(errorText) !== parseInt(ah.cfg('expected_failure.predicate_exit'), 10)) return false;
    if (gk.re('expected_failure.bail').test(command)) return false;
    var flat = command.replace(/\\\n/g, ' ');
    var stmts = fnSplitTop(flat, [';', '\n']);
    if (!stmts) return false;
    var last = null;
    for (var k = stmts.length - 1; k >= 0; k--) { if (stmts[k].trim()) { last = stmts[k].trim(); break; } }
    if (!last) return false;
    if (gk.re('expected_failure.trailing_bg').test(last) && !gk.re('expected_failure.trailing_and').test(last)) return false;
    if (gk.re('expected_failure.comment_or_empty').test(last)) return false;
    if (gk.re('expected_failure.control').test(last)) return false;
    var orParts = fnSplitTop(last, ['||']);
    if (orParts === null || orParts.length > 1) return false;
    var links = fnSplitTop(last, ['&&']);
    if (!links) return false;
    var sawPredicate = false;
    for (var li = 0; li < links.length; li++) {
      var stages = fnSplitTop(links[li], ['|&', '|']);
      if (!stages) return false;
      var decider = stages[stages.length - 1];
      if (gk.re('expected_failure.subst').test(decider.split(gk.re('expected_failure.redirect_split'))[0])) return false;
      if (fnIsPredicate(decider)) { sawPredicate = true; continue; }
      if (links.length > 1 && fnIsTrivial(decider) && stages.length === 1) continue;
      return false;
    }
    return sawPredicate;
  } catch (e) {
    return false;
  }
}

// The statements of a command that only reads (failure_nudge.read_only_verbs), as simple commands; null when any part may write,
// run something else, or cannot be read.
function fnReadOnlyVerbs(command) {
  if (gk.re('expected_failure.bail').test(command) || gk.re('expected_failure.subst').test(command)) return null;
  var flat = command.replace(/\\\n/g, ' ');
  if (gk.re('failure_nudge.read_only_unsafe').test(flat)) return null;
  var segs = fnSplitTop(flat.replace(/[0-9]?>&[0-9-]|&>\s*\/dev\/null/g, ' '), ['&&', '||', '|&', '|', ';', '\n', '&']);
  if (!segs) return null;
  var table = ah.cfg('failure_nudge.read_only_verbs'), forms = ah.cfg('failure_nudge.read_only_args'), trivial = ah.cfg('expected_failure.trivial_verbs'), verbs = [];
  for (var i = 0; i < segs.length; i++) {
    if (gk.re('expected_failure.comment_or_empty').test(segs[i].trim())) continue; // a comment runs nothing
    var sv = fnSimpleVerb(segs[i]);
    if (!sv) return null;
    // a verb that can also write or run something is read-only only in the argument forms listed for it
    if (Object.prototype.hasOwnProperty.call(forms, sv.verb) && !new RegExp(forms[sv.verb]).test(sv.args.join(' '))) return null;
    if (Object.prototype.hasOwnProperty.call(table, sv.verb)) verbs.push(sv.verb);
    else if (trivial.indexOf(sv.verb) < 0) return null;
  }
  return verbs;
}

// A read-only command that ended non-zero only because nothing was there: an exit code one of its verbs gives for that, no sign of a
// real error (permission, bad option, missing program), and for any code but 1 a line saying what was not found.
function fnIsNothingFound(command, errorText) {
  try {
    if (typeof command !== 'string' || !command.trim()) return false;
    var code = fnExitCodeOf(errorText);
    if (code === null) return false;
    var verbs = fnReadOnlyVerbs(command);
    if (!verbs) return false;
    var table = ah.cfg('failure_nudge.read_only_verbs');
    if (!verbs.some(function (v) { return table[v].indexOf(code) >= 0; })) return false;
    if (gk.re('failure_nudge.read_only_error', 'i').test(errorText)) return false;
    return code === 1 || gk.re('failure_nudge.nothing_found', 'i').test(errorText);
  } catch (e) {
    return false;
  }
}

// The part of the command whose exit code the call reports, or null when it cannot be told: the last statement, when there are
// several and it is one link (no && or ||) and nothing (set -e, a heredoc) can end the command earlier.
function fnFailedPart(command) {
  if (gk.re('expected_failure.bail').test(command)) return null;
  var stmts = fnSplitTop(command.replace(/\\\n/g, ' '), [';', '\n']);
  if (!stmts) return null;
  var idle = gk.re('expected_failure.comment_or_empty');
  stmts = stmts.map(function (x) { return x.trim(); }).filter(function (x) { return !idle.test(x); });
  if (stmts.length < 2) return null;
  var last = stmts[stmts.length - 1], links = fnSplitTop(last, ['&&', '||']);
  if (!links || links.length > 1 || gk.re('expected_failure.control').test(last)) return null;
  return last;
}

// A chain whose earlier steps write something is not read-only as a whole, so its failed last part is judged alone, and only on its own word:
// the output is nothing but "not found" lines (failure_nudge.not_found_line), each naming another argument of that part, beside the exit
// code and the shell's glob complaint. Any other line may be a failure earlier in the chain.
function fnIsPartNothingFound(part, errorText) {
  if (part === null || !fnIsNothingFound(part, errorText)) return false;
  var verbs = fnReadOnlyVerbs(part), art = gk.re('failure_nudge.artifact_line'), exit = gk.re('expected_failure.exit_code'), none = gk.re('failure_nudge.not_found_line', 'i');
  var args = [], own = false;
  part.replace(gk.re('failure_nudge.arg_word', 'g'), function (w, a, b, c) { args.push(a || b || c); return w; });
  return errorText.split('\n').every(function (raw) {
    var l = raw.trim(), m = none.exec(l), at = m && verbs.indexOf(m[1]) >= 0 ? args.indexOf(m[2]) : -1;
    if (at >= 0) { args.splice(at, 1); own = true; return true; }
    return l === '' || exit.test(l) || art.test(l);
  }) && own;
}

// The command's only statement, or '' when it has several (which one failed is then not known).
function fnOnlyStatement(command) {
  var stmts = fnSplitTop(command.replace(/\\\n/g, ' '), [';', '\n']);
  if (!stmts) return '';
  var idle = gk.re('expected_failure.comment_or_empty');
  stmts = stmts.map(function (x) { return x.trim(); }).filter(function (x) { return !idle.test(x); });
  return stmts.length === 1 ? stmts[0] : '';
}

function decide(p) {
  if (!ah.settings.bool('failure_nudge.setting') || ah.settings.skipped(ah.cfg('failure_nudge.guard_name'))) return 'allow';
  if (!p || p.tool_name !== 'Bash') return 'allow';
  var ti = p.tool_input, cmd = ti && typeof ti.command === 'string' ? ti.command : '';
  if (ah.settings.bool('failure_nudge.filter_setting')) {
    var errorText = typeof p.error === 'string' ? p.error : '';
    if (p.is_interrupt === true || fnIsHarnessRefusal(errorText) || fnIsExpectedNonzero(cmd, errorText) || fnIsNothingFound(cmd, errorText) || fnIsPartNothingFound(fnFailedPart(cmd), errorText)) return 'allow';
    if (ah.settings.bool('failure_nudge.harmless_setting') && fnIsHarmlessArtifact(errorText)) return 'allow';
    // with no home for the gate's state the gate cannot persist and shows the nudge, as the Node gate does
    if (!turnGate.firstThisTurn({
      sessionId: p.session_id, agentId: typeof p.agent_id === 'string' ? p.agent_id : '', transcriptPath: p.transcript_path,
      key: ah.cfg('failure_nudge.gate_key'),
    })) return 'allow';
  }
  // an unknown failed part names no command: the first one of a chain would read as the one that failed
  var failed = fnFailedPart(cmd), one = (failed || fnOnlyStatement(cmd)).replace(/\s+/g, ' ').trim(), max = ah.cfgNum('failure_nudge.max_cmd_len');
  var shown = one.length <= max ? one : one.slice(0, max) + ah.cfg('failure_nudge.ellipsis');
  var part = shown ? ah.cfg('failure_nudge.cmd_open') + shown + ah.cfg('failure_nudge.cmd_close') : '';
  var t = text.message('order', ah.cfg('failure_nudge.message_guard'), {
    what: text.render(ah.cfg(failed ? 'failure_nudge.msg_what_part' : 'failure_nudge.msg_what'), { cmd: part }), instead: ah.cfg('failure_nudge.msg_instead'),
  });
  return { advisory: text.advisoryJson(ah.cfg('failure_nudge.event'), t) };
}
