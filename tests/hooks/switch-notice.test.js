'use strict';
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();

// switch-notice.js with the real advisory state machine and spawn decision (73-state.js), over a stubbed host.
function context() {
  const files = {}, world = { pct: 10, conserve: null, skip: null, scans: 0 };
  const scan = () => { world.scans++; throw new Error('the notice must not scan agents'); };
  const state = fs.readFileSync(path.join(ENGINE, 'logic/lib/73-state.js'), 'utf8');
  const cut = (from, to) => state.slice(state.indexOf(from), state.indexOf(to, state.indexOf(from)));
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], commit() {}, request: { host: 'claude' },
      clock: { now: () => 1000 }, sha1: (s) => crypto.createHash('sha1').update(s).digest('hex'),
      settings: {
        bool: (k) => k !== 'nested_spawn.setting' && k !== 'model_routing.update_setting',
        enum: () => 'auto', skipped: () => false, num: () => 0,
      },
      state: { readText: (r) => (r in files ? files[r] : null), writeAtomic: (r, s) => { files[r] = s; return true; }, prune() {} },
      fs: { size: () => (world.skip ? world.skip.length : null), readText: () => world.skip },
      transcript: { agents: scan, trackedAgents: scan },
    },
    ahHost: { advisory() {} },
    jx: { isObj: (x) => x !== null && typeof x === 'object' && !Array.isArray(x), parse: (s) => ({ v: JSON.parse(s) }) },
    coordinator: { subagentByPayload: (p) => !!p.agent_id, isCodexPayload: () => false },
    cb: { codexPayload: () => false, orcaChat: () => false },
    hookProc: { home: () => '/h', open: () => '/t' },
    text: {
      render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])),
      message: (_i, _n, a) => a.what,
      advisoryJson: (_e, s) => s,
    },
    usage: { notice: () => '', fresh: () => null, weekly: () => null },
    bbMarker: () => null,
  });
  vm.runInContext(cut('var adv = {', '\n};\n') + '\n};\n', ctx);
  vm.runInContext(cut('var sd = {', '// ==== 82-limit-conserve'), ctx);
  vm.runInContext('function swgRunning() { ah.transcript.agents(); }', ctx);
  ctx.sd.spawnStop = () => (world.pct >= 90 ? { kind: 'usage', name: 'weekly', pct: world.pct, resets: 'r' } : null);
  ctx.lcSessionConserving = () => world.conserve;
  vm.runInContext(fs.readFileSync(path.join(ENGINE, 'logic/switch-notice.js'), 'utf8'), ctx);
  const ask = (extra) => {
    const r = ctx.decide(Object.assign({ session_id: 's1', transcript_path: '/t' }, extra), null, 'PreToolUse');
    return r === 'allow' ? '' : r.advisory;
  };
  return { ask, world, files };
}

test('parent and subagent calls alternating on one session id say nothing, and no call scans the agents', () => {
  const { ask, world, files } = context();
  for (let i = 0; i < 3; i++) {
    assert.equal(ask(), '');
    assert.equal(ask({ agent_id: 'a1', agent_type: 'worker' }), '');
  }
  assert.equal(world.scans, 0);
  assert.deepEqual(Object.keys(files), []);
});

test('a usage stop is told once, not again as the figure moves, and once more when it clears', () => {
  const { ask, world } = context();
  world.pct = 90;
  assert.match(ask(), /Agent spawning is stopped \(weekly usage limit at 90%/);
  assert.equal(ask({ agent_id: 'a1' }), '');
  world.pct = 92;
  assert.equal(ask(), '');
  world.pct = 10;
  assert.equal(ask(), cfg['upfront.msg_clear']);
  assert.equal(ask(), '');
});

test('conserve and a guard skip are each still told', () => {
  const { ask, world } = context();
  world.conserve = { reason: 'weekly' };
  assert.match(ask(), /Limit conserve is on \(weekly\)/);
  assert.equal(ask(), '');
  world.skip = JSON.stringify({ 'git-guard': 2000 });
  assert.match(ask(), /Guards skipped for this session.*git-guard/);
  assert.equal(ask(), '');
  assert.equal(world.scans, 0);
});

test('the notice has its own fresh advisory kind, so sessions at the old cap hear it again', () => {
  const { ask, world } = context();
  assert.notEqual(cfg['upfront.kind'], 'switch_notice');
  world.pct = 90;
  assert.notEqual(ask(), '');
});
