// check = "lane-test-guard" (PreToolUse on Bash, subagents only; engine-only, no Node twin; GH #270). Blocks the suite-scale test
// commands a lane agent runs while it waits on the shared build lock: cargo test / nextest without a narrowing filter, --workspace,
// node --test without a file, test.sh, replay and soak runners. cargo check and a filtered single-module test stay allowed. The
// main session and a workspace child are never judged. Reads simple commands (quotes, wrappers, sh -c scripts); a script it cannot
// see (`bash run.sh`) is out of reach. Every list, pattern and text is in lane_waste.toml. A failure of this script allows
// (script.failure_mode_by_check): the guard never blocks by breaking.
'use strict';

// null, or the label of the suite-scale cargo test run `words` is (words[0] is the command).
function ltCargo(words) {
  if (ah.cfg('lane_test.cargo_commands').indexOf(shellScan.basename(words[0])) < 0) return null;
  var tcRe = ah.cfg('lane_test.cargo_toolchain_re'), i = 1;
  while (i < words.length && ah.re.test(tcRe, 'r', words[i])) i++;
  var sub = words[i];
  if (sub === undefined || ah.cfg('lane_test.cargo_test_subcommands').indexOf(sub) < 0) return null;
  var rest = words.slice(i + 1), suite = false, narrow = false, afterDash = false, k;
  var valueFlags = ah.cfg('lane_test.cargo_value_flags'), narrowFlags = ah.cfg('lane_test.cargo_narrow_flags');
  var suiteFlags = ah.cfg('lane_test.cargo_suite_flags'), noRun = ah.cfg('lane_test.cargo_no_run_flags');
  var runWords = ah.cfg('lane_test.nextest_run_words'), otherWords = ah.cfg('lane_test.nextest_other_words'), sawSub = sub !== 'nextest';
  for (k = 0; k < rest.length; k++) {
    var w = rest[k];
    if (afterDash) { if (w.charAt(0) !== '-') narrow = true; continue; }
    if (w === '--') { afterDash = true; continue; }
    if (noRun.indexOf(w) >= 0) return null;
    if (suiteFlags.indexOf(w) >= 0) { suite = true; continue; }
    if (narrowFlags.indexOf(w) >= 0) { narrow = true; k++; continue; }
    if (valueFlags.indexOf(w) >= 0) { k++; continue; }
    if (w.charAt(0) === '-') {
      var eq = w.indexOf('=');
      if (eq > 0 && narrowFlags.indexOf(w.slice(0, eq)) >= 0) narrow = true;
      if (eq > 0 && suiteFlags.indexOf(w.slice(0, eq)) >= 0) suite = true;
      continue;
    }
    if (!sawSub) {
      sawSub = true;
      if (otherWords.indexOf(w) >= 0) return null;
      if (runWords.indexOf(w) >= 0) continue;
    }
    narrow = true;
  }
  return suite || !narrow ? 'cargo ' + sub : null;
}

// null, or {label, lock} for the suite-scale runner (a lane_test.rules row) the command `words` is: `lock` says whether it queues behind
// the shared build lock (a row sets shared_lock = false when it does not; absent = true).
function ltRule(words) {
  var joined = words.join(' '), rules = ah.cfg('lane_test.rules'), lockKey = ah.cfg('lane_test.shared_lock_key');
  for (var r = 0; r < rules.length; r++) {
    if (!ah.re.test(rules[r].re, 'r', joined)) continue;
    if (rules[r].unless_re && ah.re.test(rules[r].unless_re, 'r', joined)) continue;
    return { label: rules[r].label, lock: rules[r][lockKey] !== false };
  }
  return null;
}

// null, or the label of the test runner (a lane_test.policy_runners row) the command `words` is.
function ltRunner(words) {
  var joined = words.join(' '), rows = ah.cfg('lane_test.policy_runners');
  for (var r = 0; r < rows.length; r++) if (ah.re.test(rows[r].re, 'r', joined)) return rows[r].label;
  return null;
}

function ltMetric(name, labels) { try { ah.metric(name, labels); } catch (e) { /* counting never fails a hook */ } }

// exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
function ltBlock(words, label, whatKey, whyKey, insteadKey, overrideKey) {
  var reason = text.message('block', ah.cfg('lane_test.guard_name'), {
    what: text.render(ah.cfg(whatKey), { cmd: laneWaste.shown(words), label: label }),
    why: ah.cfg(whyKey),
    instead: ah.cfg(insteadKey),
    override: ah.cfg(overrideKey),
  });
  return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
}

// true when the payload's agent_type (the part after a plugin prefix, case-insensitive) is in lane_test.exempt_agent_types
function ltExempt(p) {
  var t = p && typeof p.agent_type === 'string' ? p.agent_type : '';
  if (t === '') return false;
  // another plugin's agent that merely shares a bare name is not exempt: the prefix (before the last ':') must be a listed plugin, or absent
  var colon = t.lastIndexOf(':');
  if (colon >= 0 && ah.cfg('lane_test.exempt_plugin_prefixes').map(jx.asciiLower).indexOf(jx.asciiLower(t.slice(0, colon))) < 0) return false;
  var bare = jx.asciiLower(t.slice(colon + 1)), list = ah.cfg('lane_test.exempt_agent_types');
  for (var i = 0; i < list.length; i++) if (jx.asciiLower(list[i]) === bare) return true;
  return false;
}

function decide(p, opts) {
  if (ah.settings.skipped(ah.cfg('lane_test.guard_name'))) return 'allow';
  var cmd = p && p.tool_input && typeof p.tool_input.command === 'string' ? p.tool_input.command : '';
  if (cmd === '') return 'allow';
  var policy = ah.settings.enum('lane_test.sw_policy'), sub = coordinator.subagentByPayload(p), cmds = laneWaste.commandsAll(cmd, 0), c;
  // guards.testPolicy none: every test runner is blocked for a subagent (and for the main session when the second switch is on)
  if (policy === ah.cfg('lane_test.policy_none') && (sub || ah.settings.bool('lane_test.sw_policy_main'))) {
    if (cmds.overflow) return ltBlock([cmd], '', 'lane_waste.msg_wrapper_ambiguous', 'lane_test.msg_policy_why', 'lane_test.msg_policy_instead', 'lane_test.msg_policy_override');
    for (c = 0; c < cmds.length; c++) {
      var runner = ltRunner(cmds[c].words);
      if (runner !== null) return ltBlock(cmds[c].words, runner, 'lane_test.msg_policy_what', 'lane_test.msg_policy_why', 'lane_test.msg_policy_instead', 'lane_test.msg_policy_override');
    }
  }
  if (!ah.settings.bool('lane_test.sw') || ah.settings.bool('lane_test.sw_allow_suites') || policy === ah.cfg('lane_test.policy_suites') || !sub || ltExempt(p)) return 'allow';
  if (cmds.overflow) return ltBlock([cmd], '', 'lane_waste.msg_wrapper_ambiguous', 'lane_test.msg_why', 'lane_test.msg_instead', 'lane_test.msg_override');
  var lockBound = ah.settings.bool('lane_test.sw_lock_bound_only');
  for (c = 0; c < cmds.length; c++) {
    var label = ltCargo(cmds[c].words), lock = true; // a cargo suite always queues behind the shared build lock
    if (label === null) {
      var rule = ltRule(cmds[c].words);
      if (rule === null) continue;
      label = rule.label; lock = rule.lock;
    }
    if (!lock && lockBound) { ltMetric('lane_test_lockfree_allowed', ['label', label]); continue; }
    ltMetric('lane_test_block', ['label', label, 'shared_lock', ah.cfg(lock ? 'lane_test.label_shared_lock_yes' : 'lane_test.label_shared_lock_no')]);
    return ltBlock(cmds[c].words, label, 'lane_test.msg_what', 'lane_test.msg_why', 'lane_test.msg_instead', 'lane_test.msg_override');
  }
  return 'allow';
}
