'use strict';
// A heredoc body that is only text (a state file, a python program's variables) is not judged as commands; a body something runs still is.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const host = require('../../tests/hooks/support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
const subs = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
const ahHost = new Proxy({}, { get: (_t, k) => (k === 'shellSubstitutions' ? subs : () => null) });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => '/Users/x', metric() {}, unable() {}, log() {},
});

const judged = (cmd) => ctx.laneWaste.commandsRun(cmd, 0).map((c) => c.words.join(' '));
const has = (cmd, want) => judged(cmd).includes(want);
const doc = (opener, body, tail = '', q = "'EOF'") => `${opener} <<${q}\n${body}\nEOF\n${tail}`;

test('text in a heredoc is not a command', () => {
  for (const [cmd, text] of [
    [doc('cat > notes.md', 'make test'), 'make test'],
    [doc('cat >> /tmp/state.md', 'make test', 'git status'), 'make test'],
    [doc('python3 -', 'rg = "/Users/x"'), 'rg = /Users/x'],
    [doc('cd /tmp && python3 -I -', 'rg = "/Users/x"'), 'rg = /Users/x'],
    [doc('cat > f 2>&1', 'make test'), 'make test'],
    [doc('git commit -m "$(cat', 'make test', ')"'), 'make test'],
    [doc('cat > a | cat', 'make test'), 'make test'],
    [doc('cat > notes.md', 'make test', '', 'EOF'), 'make test'],
  ]) assert.ok(!has(cmd, text), cmd + ' -> ' + JSON.stringify(judged(cmd)));
});

test('a heredoc body that runs is still judged', () => {
  const b = 'make test';
  for (const cmd of [
    doc('bash', b), doc('bash -s', b), doc('sh 2>&1', b), doc('timeout 60 bash', b), doc('source /dev/stdin', b), doc('ssh host', b),
    `cat <<EOF | sh\n${b}\nEOF\n`, `cat <<'EOF'|bash\n${b}\nEOF\n`, `cat <<'EOF' | tee log | sh\n${b}\nEOF\n`, `cat <<'EOF' > >(sh)\n${b}\nEOF\n`,
    `cat <<'EOF' |\n${b}\nEOF\nsh\n`, `(\ncat <<'EOF'\n${b}\nEOF\n) | sh`, `(cat <<'EOF') | sh\n${b}\nEOF\n`, `{ cat <<'EOF'; } | sh\n${b}\nEOF\n`,
    doc('(bash)', b),
    `cat > f <<EOF\n$(${b})\nEOF\n`,
    doc('cat > f', 'text', b),
    doc('bash', doc('cat > f', 'text', b)),
  ]) assert.ok(has(cmd, b), cmd + ' -> ' + JSON.stringify(judged(cmd)));
});

test('a substitution a shell evaluates is left exactly as before', () => {
  for (const cmd of [doc('eval "$(cat', 'make test', ')"'), doc('bash -c "$(cat', 'make test', ')"')]) assert.equal(ctx.roles.heredocJudged(cmd, 0), cmd);
});

test('text inside a script a heredoc runs stays text, and the order of its commands is kept', () => {
  assert.ok(!has(doc('bash', doc('cat > f', 'make test').replace(/EOF/g, 'IN')), 'make test'));
  assert.equal(judged(`cd /a\n${doc('bash', 'ls')}cd /b\n`).filter((w) => /^(cd|ls)/.test(w)).join(), ['cd /a', 'ls', 'cd /b'].join());
});

test('the three command guards read through commandsRun', () => {
  for (const f of ['lane-test-guard.js', 'wide-search-guard.js', 'cache-ttl-wait-guard.js']) {
    assert.ok(host.read(f).includes('laneWaste.commandsRun(cmd, 0)'), f);
  }
});
