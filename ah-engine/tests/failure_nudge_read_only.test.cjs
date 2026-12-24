'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, textContext, load } = require('./common/plugin_logic.cjs');

function nudge(command, error) {
  const context = textContext({ cfg: config, cfgNum: config, home: () => null, settings: { bool: () => true, skipped: () => false } }, {
    gk: { re: (k, f) => new RegExp(config(k), f) }, turnGate: { firstThisTurn: () => true },
  });
  load(context, 'failure-root-cause-nudge.js');
  return context.decide({ tool_name: 'Bash', tool_input: { command }, error });
}

test('a read-only command that found nothing is silent', () => {
  for (const [cmd, err] of [
    ['ls /x/*.none', 'Exit code 1\n(eval):1: no matches found: /x/*.none'],
    ['cd /x && ls nothing', 'Exit code 1\nls: nothing: No such file or directory'],
    ['cat a.txt; find /x -name y 2>/dev/null', 'Exit code 1\nhello'],
    ['ps -p 1 | head -1', 'Exit code 1'],
  ]) assert.equal(nudge(cmd, err), 'allow', cmd);
});

test('a real failure still nudges', () => {
  for (const [cmd, err] of [
    ['ls /root', 'Exit code 1\nls: /root: Permission denied'],
    ['grep -Q x f', 'Exit code 2\ngrep: invalid option -- Q'],
    ['find . -name x -delete', 'Exit code 1'],
    ['cat a > b', 'Exit code 1'],
    ['cd /nope && ls', 'Exit code 1\ncd: no such file or directory: /nope'],
    ['npm test', 'Exit code 1'],
  ]) assert.notEqual(nudge(cmd, err), 'allow', cmd);
});

test('the last statement is named when its exit code is the one reported', () => {
  assert.match(nudge('mkdir -p a; make build', 'Exit code 2\nboom').advisory, /part of the command failed \(make build\)/);
  assert.match(nudge('a && make build', 'Exit code 2').advisory, /this command failed \(a && make build\)/);
});

test('a comment is no part of the command', () => {
  for (const cmd of ['grep a f; # note', '# look\ngrep a f', 'grep a f\n# note', 'ls x\n  # note\ngrep a f']) assert.equal(nudge(cmd, 'Exit code 1'), 'allow', cmd);
  const out = JSON.stringify(nudge('cd /x\nnpm test\n# note', 'Exit code 1'));
  assert.match(out, /npm test/);
  assert.doesNotMatch(out, /# note/);
  assert.notEqual(nudge('npm test # grep', 'Exit code 1'), 'allow');
});
