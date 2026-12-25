'use strict';
// T-1190: the idle waste order (waste.warning in lib/73-state.js) with the shipped texts over an in-memory record: a rise in level gives
// the order once, and it names no cron, because nothing here knows of one.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const { libObject } = require('./support/engine-host.js');
const { engineConfig } = require('./engine-config.js');

const cfg = engineConfig();

test('a rise in level gives its order once, with no cron to delete', () => {
  const files = new Map();
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], home: () => '/h', clock: { now: () => 1000 }, metric() {},
      settings: { bool: () => true, num: (k) => (k === 'waste.num_level_tokens' ? 100 : 10) },
      state: { readText: (r) => (files.has(r) ? files.get(r) : null), writeAtomic: (r, t) => { files.set(r, t); return true; } },
    },
    text: { message: (kind, guard, p) => kind + ': ' + p.what + ' Do now: ' + p.instead, render: (t, a) => t.replace(/\{(\w+)\}/g, (m, k) => (k in a ? String(a[k]) : m)) },
  });
  vm.runInContext(libObject('lib/73-state.js', 'waste'), ctx);
  ctx.waste.load = () => JSON.parse(files.get('waste') || '{"cats":{}}');
  ctx.waste.rel = () => 'waste';
  ctx.waste.note('s', 'forced_turn', 'x', 10 ** 6);
  const order = ctx.waste.warning('s');
  assert.ok(order.startsWith('order: idle waste:') && order.endsWith('Do now: end turns with no new state.'), order);
  assert.ok(!/cron/i.test(order), order);
  assert.equal(ctx.waste.warning('s'), '', 'the same level is not ordered again');
});
