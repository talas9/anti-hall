// check = "engine-role-guard" (PreToolUse on Bash; engine-only, no Node twin). Refuses an `ah-engine` command that the caller's
// role may not run, per roles.matrix: a subagent from the payload, a workspace child from the environment. The command line
// enforces the same matrix for what the environment alone proves. Texts, the matrix and the switch: roles.toml.
'use strict';

function decide(p, opts) {
  if (!ah.settings.bool('roles.sw_guard') || ah.settings.skipped(ah.cfg('roles.guard_name'))) return 'allow';
  var cmd = p && p.tool_input && typeof p.tool_input.command === 'string' ? p.tool_input.command : '';
  // owner force: an agent may not run the hook launcher with a prompt event (a forged typed prompt would be forged owner consent)
  if (ah.settings.bool('owner_force.sw_main') && ah.re.test(ah.cfg('owner_force.launcher_prompt_re'), 'r', cmd)) {
    return { exact: { code: 2, out: text.blockJson(ah.cfg('owner_force.msg_hook_refused')), err: '' } };
  }
  if (cmd.indexOf(ah.cfg('roles.engine_bin')) < 0) return 'allow';
  var role = roles.detect(p, opts && opts.host);
  var calls = roles.invocations(cmd);
  var block = function (why) { return { exact: { code: 2, out: text.blockJson(why), err: '' } }; };
  // owner force: an agent may not feed the engine a prompt event of its own (a forged typed prompt would be forged owner consent)
  var promptEvents = ah.cfg('owner_force.prompt_events');
  for (var k = 0; k < calls.length; k++) {
    if (calls[k].verb === ah.cfg('owner_force.hook_verb') && calls[k].args.some(function (a) { return promptEvents.some(function (e) { return a === e || a.indexOf('=' + e) > 0; }); })) {
      return block(ah.cfg('owner_force.msg_hook_refused'));
    }
  }
  // every refusal first, the flag removed before anything is judged (`mesh --owner-force dump` is the owner-level dump)
  var refusals = [], forced = 0;
  for (var i = 0; i < calls.length; i++) {
    var isForced = calls[i].args.indexOf(roles.forceFlag()) >= 0;
    if (isForced) forced++;
    var args = roles.forceStrip(calls[i].args);
    refusals.push({ verb: calls[i].verb, args: args, forced: isForced, why: roles.refusal(role, calls[i].verb, args) });
  }
  // a harness that locks owner verbs against agents also refuses a call that assigns or unsets a variable the lookups read (the hook caller is an agent)
  var hh = calls.length > 0 ? spawn.harness() : null;
  var envUsed = hh !== null && hh.ownerAgentLock === true ? roles.guardedEnvUse(cmd) : null;
  var envWhy = envUsed !== null ? text.render(ah.cfg('mesh_write.roles_msg_env_refused'), { name: envUsed }) : null;
  // a refused forced call runs only with the grant the daemon mints now (a typed owner prompt of this session within the window),
  // minted once per call; the variable refusal comes first and stands aside only when every engine call is a granted forced one
  var grants = [];
  var granted = function (j) {
    if (grants[j] === undefined) grants[j] = refusals[j].forced && roles.forceMint(p, refusals[j].verb, refusals[j].args);
    return grants[j];
  };
  if (envWhy !== null) {
    var all = refusals.length > 0;
    for (var e = 0; e < refusals.length && all; e++) all = granted(e);
    if (!all) return block(envWhy + ' ' + roles.forceText(forced > 0 ? 'owner_force.msg_no_grant' : 'owner_force.msg_hint'));
  }
  for (var j = 0; j < refusals.length; j++) {
    var r = refusals[j];
    if (r.why !== null && !granted(j)) return block(r.why + ' ' + roles.forceText(r.forced ? 'owner_force.msg_no_grant' : 'owner_force.msg_hint'));
    // a forced call this hook lets through still gets its grant: the command line resolves its caller on its own (process
    // environment, real directory, its own lookup) and may refuse what the hook allowed; the grant still needs a typed prompt
    if (r.forced) granted(j);
  }
  return 'allow';
}
