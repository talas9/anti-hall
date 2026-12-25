'use strict';
// Whether a heredoc body is commands the guards judge (laneWaste.commandsRun) or only text: a loop or group that reads it, and a file
// it is written to and run later.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
const subs = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
const ahHost = new Proxy({}, { get: (_t, k) => (k === 'shellSubstitutions' ? subs : () => null) });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, { cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, home: () => '/home/u', metric() {}, unable() {}, log() {}, env: { get: () => null } });
const ran = (command) => ctx.laneWaste.commandsRun(command, 0).some((c) => c.words[0] === 'npm' && c.words[1] === 'test');
const BODY = 'npm test';
const fed = (before) => `${before} <<'EOF'\n${BODY}\nEOF\n`;

test('a loop or group closed on a later line runs what its heredoc feeds it', () => {
  for (const before of [
    'while read l; do\neval "$l"\ndone', 'while read l\ndo\n  eval "$l"\n  echo ok; done', '{\n  bash\n}', '(\n  sh -s\n)',
    'if true; then\n  bash\nfi 2>&1',
  ]) assert.equal(ran(fed(before)), true, before);
});

test('the same loop with no shell keeps the body as text', () => {
  for (const before of ['while read l; do\necho "$l"\ndone', 'while read l\ndo\n  echo "$l"\n  echo ok; done', 'bash x.sh\ncat > notes.md', 'for f in a; do\n  bash "$f"\ndone\ncat > notes.md']) {
    assert.equal(ran(fed(before)), false, before);
  }
});
