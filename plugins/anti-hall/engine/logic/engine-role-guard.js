// check = "engine-role-guard" (PreToolUse on Bash; engine-only, no Node twin). Refuses an engine command that the caller's role may
// not run, per roles.matrix: a subagent from the payload, a workspace child from the environment. The command line enforces the same
// matrix for what the environment alone proves. Engine calls are found after shell normalisation (roles.engineCalls: quotes, escapes,
// variables the command assigns, wrappers, `sh -c`, `eval`, `$(...)`), never on literal text. Texts, the matrix and the switch: roles.toml; the owner-force settings: owner_force.toml.
'use strict';

// `cmd` with the heredoc bodies blanked that are only written to a file nothing on the line can run (roles.file_text_*). Fail closed: a
// body is kept (and judged) unless its opener is a plain `cat > file`, no quote or substitution holds it, an unquoted one has no `$(`,
// the line has no substitution and every program of it is a listed one.
function ergFileText(cmd) {
  if (cmd.indexOf("$'") >= 0 || cmd.indexOf('\\\n') >= 0) return cmd;
  var opener, passive, other, interpreter, launch, git, gitVerb, assign, deny;
  try {
    opener = new RegExp(ah.cfg('roles.file_text_opener_re'));
    passive = new RegExp(ah.cfg('roles.file_text_passive_re'));
    other = new RegExp(ah.cfg('roles.file_text_other_re'));
    interpreter = new RegExp(ah.cfg('roles.file_text_interpreter_re'));
    launch = new RegExp(ah.cfg('roles.file_text_launch_re'));
    git = new RegExp(ah.cfg('roles.file_text_git_re'));
    gitVerb = new RegExp(ah.cfg('roles.file_text_git_verb_re'));
    assign = new RegExp(ah.cfg('roles.file_text_assign_re'));
    deny = new RegExp(ah.cfg('roles.file_text_target_deny_re'));
  } catch (e) { return cmd; } // without the full policy every body is judged
  var spans = roles.quotedSpans(cmd), docs = spans.filter(function (q) { return q.kind === 'h'; });
  if (docs.length === 0) return cmd;
  var blank = function (t, a, z) { return t.slice(0, a) + t.slice(a, z).replace(/[^\n]/g, ' ') + t.slice(z); };
  var skeleton = cmd, out = cmd;
  docs.forEach(function (q) { skeleton = blank(blank(skeleton, q.s, q.o), q.b, q.e); });
  // a command or process substitution on the line runs whatever it holds, under any program: not read further
  if (/\$\(|`|[<>=]\(/.test(skeleton) || assign.test(skeleton)) return cmd;
  var commands = laneWaste.commands(skeleton, 0);
  docs.forEach(function (q) {
    if (spans.some(function (x) { return x !== q && x.s < q.s && q.s < x.e; })) return;
    var from = cmd.lastIndexOf('\n', q.s) + 1, line = cmd.slice(from, q.b);
    var m = opener.exec(line), file = m === null ? undefined : m[1] || m[2], body = cmd.slice(q.b, q.e);
    if (file === undefined || deny.test(file) || (!q.quoted && /\$\(|`/.test(body))) return;
    var name = file.slice(file.lastIndexOf('/') + 1), interpreted = false;
    var safe = commands.every(function (c) {
      if (c.words.length === 0) return true;
      var prog = c.words[0], named = c.words.join(' ').indexOf(name) >= 0;
      if (interpreter.test(prog)) {
        interpreted = true;
        // an interpreter may name the written file only as the script itself: as an argument, another script may run it
        var script = c.words.slice(1).filter(function (w) { return w.charAt(0) !== '-'; })[0];
        return !named || (script !== undefined && script.slice(script.lastIndexOf('/') + 1) === name);
      }
      if (git.test(prog)) return c.words.length > 1 && gitVerb.test(c.words[1]);
      if (passive.test(prog)) return true;
      return other.test(prog) && !named;
    });
    if (safe && !(interpreted && (launch.test(body) || launch.test(skeleton)))) out = blank(out, q.b, q.e);
  });
  return out;
}

function decide(p, opts) {
  if (!ah.settings.bool('roles.sw_guard') || ah.settings.skipped(ah.cfg('roles.guard_name'))) return 'allow';
  var cmd = p && p.tool_input && typeof p.tool_input.command === 'string' ? p.tool_input.command : '';
  if (cmd.trim() === '') return 'allow';
  var calls = roles.invocations(cmd), norm = roles.engineCalls(cmd);
  if (calls.length === 0 && norm.length === 0) return 'allow';
  var block = function (why) { return { exact: { code: 2, out: text.blockJson(why), err: '' } }; };
  var force = ah.settings.bool('owner_force.sw_main');
  if (force) {
    // owner force: an agent's Bash call never feeds the engine a hook event, whatever the event (the real hook launcher never runs as a
    // Bash tool call; a forged typed prompt would be forged owner consent)
    for (var h = 0; h < norm.length; h++) if (norm[h].hook) return block(ah.cfg('owner_force.msg_hook_refused'));
    // a call the shell builds at run time (its program or verb a variable or a substitution) that is a forced or hook call: the
    // guard cannot read what it would mint for or feed, so it refuses it
    for (var d = 0; d < norm.length; d++) {
      var n = norm[d];
      if (n.dynamic && (n.verb === null ? roles.forceRelevant(n.args) : true)) return block(ah.cfg('owner_force.msg_dynamic'));
    }
  }
  var role = roles.detect(p, opts && opts.host);
  var child = role === ah.cfg('owner_force.child_role');
  var tail = function (forced) { return roles.forceText(child ? 'owner_force.msg_child' : forced ? 'owner_force.msg_no_grant' : 'owner_force.msg_hint'); };
  // an engine call only normalisation finds (quotes or escapes in the program, a variable it assigns): judged like any other, but
  // never minted for (its words need not be the command line's argv), so a forced one is refused with the way to spell it
  var literal = {};
  // calls that are only heredoc text no shell runs skip the self-target check, and stand for no call normalisation finds
  var spoken = {}, key = function (k) { return JSON.stringify([k.verb, k.args]); };
  roles.invocations(roles.selfText(cmd)).forEach(function (k) { spoken[key(k)] = (spoken[key(k)] || 0) + 1; });
  var textOnly = calls.map(function (k) { if (spoken[key(k)] > 0) { spoken[key(k)]--; return false; } return true; });
  // calls that are only text written to a file (ergFileText): no refusal, and they stand for no call normalisation finds
  var run = {};
  roles.invocations(ergFileText(cmd)).forEach(function (k) { run[key(k)] = (run[key(k)] || 0) + 1; });
  var fileText = calls.map(function (k) { if (run[key(k)] > 0) { run[key(k)]--; return false; } return true; });
  for (var c = 0; c < calls.length; c++) if (!textOnly[c] && !fileText[c]) literal[calls[c].verb] = (literal[calls[c].verb] || 0) + 1;
  for (var m = 0; m < norm.length; m++) {
    var x = norm[m];
    // a form closed to this role (roles.session_forms) is judged on every call the shell will run, also one a literal call stands for
    // and one whose program the shell builds
    var named = x.verb !== null, verb = x.verb, rest = x.args;
    if (!named) {
      var at = 0;
      while (at < x.args.length && x.args[at].charAt(0) === '-') at += roles.takesValue(x.args[at]) ? 2 : 1;
      verb = x.args[at]; rest = x.args.slice(at + 1);
    }
    var closed = roles.builtForm(role, verb, roles.forceStrip(rest), x.split);
    if (closed !== null) {
      var asked = rest.indexOf(roles.forceFlag()) >= 0;
      // a forced call the command line spells the same way, and refuses for the same form, is judged and minted below as any other
      var spelled = asked && named && roles.sessionForm(verb, roles.forceStrip(rest)) !== null
        && calls.some(function (k) { return key(k) === key(x); });
      if (!spelled) return block(closed + ' ' + tail(asked));
    }
    if (x.verb === null || x.dynamic) continue;
    if (literal[x.verb] > 0) { literal[x.verb]--; continue; }
    var xForced = x.args.indexOf(roles.forceFlag()) >= 0;
    if (force && xForced) return block(ah.cfg('owner_force.msg_dynamic'));
    var xWhy = roles.refusal(role, x.verb, roles.forceStrip(x.args));
    if (xWhy !== null) return block(xWhy + ' ' + tail(xForced));
  }
  // every refusal first, the flag removed before anything is judged (`mesh --owner-force dump` is the owner-level dump)
  var refusals = [], forced = 0;
  for (var i = 0; i < calls.length; i++) {
    var isForced = calls[i].args.indexOf(roles.forceFlag()) >= 0;
    if (isForced) forced++;
    var args = roles.forceStrip(calls[i].args);
    var judged = fileText[i] && !isForced ? { why: null, viaAllow: false } : roles.judge(role, calls[i].verb, args, { cmd: cmd, textOnly: textOnly[i] });
    refusals.push({ verb: calls[i].verb, args: args, forced: isForced, why: judged.why, viaAllow: judged.viaAllow });
  }
  // a harness that locks owner verbs against agents also refuses a call that assigns or unsets a variable the lookups read (the hook caller is an agent).
  // Defence in depth on the command TEXT only (quoting, variables and script files get past it): the command line's role gate reads the
  // installed plugin whatever root a call names (#1282), which is what holds
  // Every harness applies the same text checks to an installer call (mesh_write.roles_installer_verbs, through ah-hook or ah-engine):
  // it records the plugin root its caller names, and every Bash call this hook sees is an agent's (#1282 R7)
  var hh = calls.length > 0 ? spawn.harness() : null;
  var installers = ah.cfg('mesh_write.roles_installer_verbs');
  var installer = calls.concat(norm).some(function (k) { return k.verb !== null && installers.indexOf(k.verb) >= 0; });
  var textCheck = installer || (hh !== null && hh.ownerAgentLock === true);
  var envUsed = textCheck ? roles.guardedEnvUse(cmd) : null;
  // and one that carries a flag choosing which plugin's files the command runs on (--plugin-root; the same defence in depth)
  var flagUsed = textCheck && envUsed === null ? roles.guardedFlagUse(cmd) : null;
  var envWhy = envUsed !== null ? text.render(ah.cfg('mesh_write.roles_msg_env_refused'), { name: envUsed })
    : flagUsed !== null ? text.render(ah.cfg('mesh_write.roles_msg_flag_refused'), { name: flagUsed }) : null;
  // a refused forced call runs only with the grant the daemon mints now (a typed owner prompt of this session within the window).
  // Every refusal is judged before anything is minted: a refused call without the flag, or a child (it asks its Primary), blocks the
  // command and spends nothing. The variable refusal stands aside only when every engine call is forced. Then ONE mint covers every
  // refused forced call of the command (one prompt, one owner command); a forced call the hook allows for any other reason is never
  // minted for, so a needless flag spends nothing. A forced call allowed ONLY by the harness's `[role] agent_owner_allow` joins the
  // same batch: the command line re-judges it and refuses it when its role lookup fails (`require_resolved_lookup`, a timeout under
  // load), and the grant lets the owner's call through then. It joins only while the whole batch fits the cap, and alone it is minted
  // best effort: no prompt (or a spent one) mints nothing and the hook still allows it. A lifted call minted alone spends the prompt's
  // one consent (owner_force.mints_per_prompt) even when the command line would have resolved it: the hook cannot know that. If the
  // combined mint fails, the needed calls are minted again without it.
  if (envWhy !== null) {
    // an installer call only normalisation finds (`"ah-hook" install`): no literal call to judge, refused as it stands
    if (refusals.length === 0) return block(envWhy + ' ' + tail(false));
    for (var e = 0; e < refusals.length; e++) if (child || !refusals[e].forced) return block(envWhy + ' ' + tail(forced > 0));
  }
  var need = [], lifted = [];
  for (var j = 0; j < refusals.length; j++) {
    var r = refusals[j];
    if (r.why === null && envWhy === null) {
      if (r.forced && r.viaAllow && !child) lifted.push(r);
      continue;
    }
    if (child || !r.forced) return block((r.why !== null ? r.why : envWhy) + ' ' + tail(r.forced));
    need.push(r);
  }
  var cap = Math.min(ah.cfgNum('owner_force.max_calls_per_command'), ah.cfgNum('owner_force.max_grants'));
  if (need.length === 0) {
    if (lifted.length > 0 && lifted.length <= cap) roles.forceMintBatch(p, lifted);
    return 'allow';
  }
  var first = (need[0].why !== null ? need[0].why : envWhy);
  if (need.length > cap) return block(first + ' ' + text.render(ah.cfg('owner_force.msg_split'), { count: String(need.length), max: String(cap), flag: roles.forceFlag() }));
  var withLifted = lifted.length > 0 && need.length + lifted.length <= cap;
  if (roles.forceMintBatch(p, withLifted ? need.concat(lifted) : need)) return 'allow';
  // a mint is all or none, and a lifted call is best effort: when the combined one fails (a lifted call the prompt does not mention or
  // the narrowed verbs do not cover), retry with only the needed calls so the owner's refused forced calls are never locked out by it
  if (withLifted && roles.forceMintBatch(p, need)) return 'allow';
  return block(first + ' ' + tail(true));
}
