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

test('sed -n, jq and read-only git beside a search that found nothing are silent', () => {
  for (const cmd of [
    'sed -n 1,5p f; ls none', "sed -n '1,5p;$p' f && grep x f", 'sed -n -e /start/,/end/p f | grep x', "jq -r '.a | .b' f.json; ls none",
    'git log --oneline -3; grep x f', 'git -C /x --no-pager show HEAD:a | grep x', 'git status --short && git diff --stat | grep x', 'sort -u f | uniq -c | grep x', 'cut -d: -f1 f | wc -l; ls none',
  ]) assert.equal(nudge(cmd, 'Exit code 1'), 'allow', cmd);
  assert.equal(nudge('sed -n 1,5p f; ls none', 'Exit code 1\nls: none: No such file or directory'), 'allow');
});

test('a form that can write or run something, or a real error, still nudges', () => {
  for (const [cmd, err] of [
    ['sed -i s/a/b/ f; ls none', 'Exit code 1'],
    ['sed -ni 1p f; ls none', 'Exit code 1'],
    ['sed -n 1p -i f; ls none', 'Exit code 1'],
    ["sed -n 'w out' f; ls none", 'Exit code 1'],
    ["sed -n 's/a/b/w out' f; ls none", 'Exit code 1'],
    ['sed s/a/b/ f; ls none', 'Exit code 1'],
    ['git push; ls none', 'Exit code 1'],
    ['git -c core.pager=x log; ls none', 'Exit code 1'],
    ['git diff --output=out; ls none', 'Exit code 1'],
    ['git diff --ext-diff; ls none', 'Exit code 1'],
    ['sort -o out f; ls none', 'Exit code 1'],
    ['sort -uo out f; ls none', 'Exit code 1'],
    ['uniq in out; ls none', 'Exit code 1'],
    ["awk '{print}' f; ls none", 'Exit code 1'],
    ['sed -n 1,5p f; ls /root', 'Exit code 1\nls: /root: Permission denied'],
    ['npm test', 'Exit code 1'],
  ]) assert.notEqual(nudge(cmd, err), 'allow', cmd);
});

test('uniq with a number flag does not backtrack, and its other forms read the same', () => {
  const re = new RegExp(config('failure_nudge.read_only_args').uniq);
  for (const words of ['', '-c', '-d in', '-f1', '-f 1 in', '-s2 -w 3 in', '-cf1 in', '--skip-fields=1 in', '--count']) assert.ok(re.test(words), words);
  for (const words of ['in out', '-f1 in out', '-cf 1 in']) assert.ok(!re.test(words), words);
  const long = '-f1 '.repeat(40) + 'in out';
  const t0 = Date.now();
  assert.ok(!re.test(long));
  assert.ok(Date.now() - t0 < 1000, 'took ' + (Date.now() - t0) + ' ms');
});

test('a `)` closes a substitution opened inside double quotes, so the last statement is found', () => {
  const out = nudge('echo "n $(cat a)" "$(f $((1+2)))"; make build', 'Exit code 2').advisory;
  assert.match(out, /this part of the command failed \(make build\)/);
  for (const mid of [`"$(f "$(g)" '(')"`, `"$(f "x;y" ')')"`, '"a (b) $(c) (d"', '"$(case x in x) echo 1;; esac)"', '$(case x in x) echo 1;; esac)']) {
    assert.match(nudge(`make a; echo ${mid}; make b`, 'Exit code 2').advisory, /this part of the command failed \(make b\)/, mid);
  }
});

test('the failed part that found nothing is silent when the call printed nothing else', () => {
  assert.equal(nudge('kill 1; sleep 1; ls -d /x/lock', 'Exit code 1\nls: /x/lock: No such file or directory'), 'allow');
  assert.equal(nudge('mkdir -p a; cat none.txt', 'Exit code 1\ncat: none.txt: No such file or directory'), 'allow');
  assert.equal(nudge("mkdir -p a; ls 'x y' b", "Exit code 2\nls: cannot access 'x y': No such file or directory\n\nls: b: No such file or directory"), 'allow');
});

test('any other output beside the last part keeps the nudge', () => {
  const none = '\nls: /x/lock: No such file or directory';
  for (const [cmd, out] of [
    ['node build.js; ls /x/lock', 'TypeError: x is not a function\n    at a.js:1:2' + none],
    ['npm test; ls /x/lock', '  12 passing\n  3 failing\n  AssertionError [ERR_ASSERTION]: 1 == 2' + none],
    ['go test ./...; ls /x/lock', '--- FAIL: TestA (0.00s)\nFAIL\tpkg\t0.1s' + none],
    ['./migrate.sh; ls /x/lock', '3 rows skipped, rolled back' + none],
    ['cat cfg.json | ./deploy.sh; cat run.log', 'cat: cfg.json: No such file or directory\ncat: run.log: No such file or directory'],
    ['ls src > files.txt; ls /x/lock', 'ls: src: No such file or directory' + none],
    ['ls /x > f; ls /x/lock', 'ls: /x: No such file or directory' + none],
    ['mkdir a; ls "$D"', 'ls: /x/lock: No such file or directory'],
  ]) assert.notEqual(nudge(cmd, 'Exit code 1\n' + out), 'allow', cmd);
});

test('a failure earlier or later in the chain still nudges', () => {
  for (const [cmd, err] of [
    ['npm test; ls /x/lock', 'Exit code 1\nError: 3 tests failed\nls: /x/lock: No such file or directory'],
    ['python3 m.py; ls /x/lock', "Exit code 1\npython3: can't open file 'm.py': [Errno 2] No such file or directory\nls: /x/lock: No such file or directory"],
    ['kill 1; ls /x/lock', 'Exit code 1\nkill: 1: no such process\nls: /x/lock: No such file or directory'],
    ['grep x f; make build', 'Exit code 1'],
    ['mkdir a && grep x f && make build', 'Exit code 1'],
  ]) assert.notEqual(nudge(cmd, err), 'allow', cmd);
});

test('when the failed part is unknown no command is named', () => {
  for (const cmd of ['cd /x\nfor a in 1; do\n  run "$a"\ndone', "cd /x\ncat > f <<'E'\nbody\nE\nrun f", 'cd /x; a && b', 'set -e; one; two']) {
    const out = nudge(cmd, 'Exit code 2').advisory;
    assert.match(out, /this command failed\./, cmd);
    assert.doesNotMatch(out, /cd \/x|set -e/, cmd);
  }
});
