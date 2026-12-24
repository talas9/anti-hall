'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, textContext, load } = require('./common/plugin_logic.cjs');

function fixture() {
  const files = new Map();
  let outage = null;
  const context = textContext({ cfg: config, cfgNum: config, clock: { now: () => 1000 }, env: { get: () => '/bin' }, home: () => null,
    settings: { bool: () => false }, unable: label => assert.fail(label), path: {},
    fs: { isExecutable: () => true },
    state: { writeAtomic: (k, v) => { files.set(k, v); return true; }, readText: k => files.get(k) ?? null } },
  { spawn: { stateHome: () => ({ ok: '/h' }), sanitize: s => s }, gk: { pruneStale: () => {} }, posix: { normalize: s => s },
    jx: { isObj: v => v !== null && typeof v === 'object' && !Array.isArray(v), read: () => ({ text: outage }), parse: t => ({ v: JSON.parse(t) }) } });
  load(context, 'codex-availability.js');
  context.cxRolloutRecovery = () => true;
  return { say: () => context.decide({ session_id: 's1' }), out: until => { outage = JSON.stringify({ quota: { until } }); } };
}

test('availability is told once per session, as information', () => {
  const f = fixture();
  const first = f.say().advisory;
  assert.match(first, /Codex binary detected on PATH/);
  assert.doesNotMatch(first, /Do now/);
  assert.equal(f.say(), 'allow');
});

test('a new outage is told, without the availability note', () => {
  const f = fixture();
  f.say();
  f.out(9000000);
  const out = f.say().advisory;
  assert.match(out, /Codex unavailable until/);
  assert.doesNotMatch(out, /Codex binary detected on PATH/);
});
