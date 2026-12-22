'use strict';
// T-1170: the "review due" line is shown once per session (SessionStart also fires on resume and compaction).
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();

function context() {
  const files = {}, shownIds = [];
  const state = fs.readFileSync(path.join(ENGINE, 'logic/lib/73-state.js'), 'utf8');
  const start = state.indexOf('var adv = {');
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], commit() {}, unable() {}, home: () => '/h', env: { get: () => null },
      clock: { now: () => 1 }, sha1: (s) => crypto.createHash('sha1').update(s).digest('hex'), settings: { numStrict: () => 1 },
      state: { readText: (r) => (r in files ? files[r] : null), writeAtomic: (r, s) => { files[r] = s; return true; }, prune() {} },
      jev: { keyNotice: () => ({}), reviewDue: () => [['claims', 20, 40]], reviewShown: (ids) => shownIds.push(ids) },
    },
    ahHost: { advisory() {} },
    jx: { isObj: (x) => x !== null && typeof x === 'object' && !Array.isArray(x), parse: (s) => ({ v: JSON.parse(s) }) },
    gates: {
      homeKnown: () => true, pluginRoot: () => '/p', judgeChild: () => false, isObject: (x) => x !== null && typeof x === 'object',
      isTrue: (k) => k === 'session_gates.jev_enabled_setting', setting: (_k, d) => d, legacyEnabledStrict: () => false, eventName: () => 'SessionStart',
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])), advisoryJson: (_e, s) => s },
  });
  vm.runInContext(state.slice(start, state.indexOf('\n};\n', start) + 4), ctx);
  vm.runInContext(fs.readFileSync(path.join(ENGINE, 'logic/jev-review-reminder.js'), 'utf8'), ctx);
  ctx.realHomeUnderTest = () => false;
  return { ask: (p) => ctx.decide(p, {}), shownIds };
}

test('the review line comes at the first start and not at the resume or compaction of the same session', () => {
  const { ask, shownIds } = context();
  assert.match(ask({ session_id: 's1', source: 'startup' }).advisory, /claims/);
  assert.equal(ask({ session_id: 's1', source: 'resume' }), 'allow');
  assert.equal(ask({ session_id: 's1', source: 'compact' }), 'allow');
  assert.equal(shownIds.length, 1);
  assert.match(ask({ session_id: 's2', source: 'startup' }).advisory, /claims/);
});
