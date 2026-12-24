'use strict';
// A "must be" that states an order of work or a joint action is a requirement, not a guess; an inference in the same words stays held.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
const ahHost = new Proxy({}, { get: () => () => null });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, metric() {}, log() {}, advisory() {}, env: { get: () => null },
  settings: { bool: (k) => get(k).default !== false, skipped: () => false },
});
vm.runInContext(host.read('speculation-guard.js'), ctx);
const hit = (t) => ctx.sgHit(t);

test('a requirement is not held', () => {
  for (const t of [
    'Its changes must be in our branch first, or our deploy would remove them.',
    'The fix must be in main first.',
    'This code runs in two functions. Both must be deployed together, otherwise the second one keeps the old behaviour.',
    'The library must be released first.',
  ]) assert.equal(hit(t), null, t);
});

test('an inference in the same words stays held', () => {
  for (const t of [
    'The cause must be the cache.',
    'The bug must be in our branch.',
    'The bug must be in the first call.',
    'It must be cached.',
    'The old build must be deployed on the server.',
    'Both must be broken together.',
    'Both must be deployed together because the hashes match.',
    'The fix must be in the branch first, since the log shows it.',
    'It should be deployed together.',
  ]) assert.notEqual(hit(t), null, t);
});
