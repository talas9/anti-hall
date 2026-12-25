'use strict';
// usage.weekly() and usage.snapshot() (logic/lib/73-state.js): usage only rises inside a window, so the higher figure of one account and
// window wins over a lower one stamped later by an idle session.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { root, config } = require('./common/guard_logic.cjs');

const source = fs.readFileSync(path.join(root, 'logic/lib/73-state.js'), 'utf8');
const now = Date.UTC(2030, 0, 10), MIN = 60000, DAY = 86400000;
const iso = ms => new Date(ms).toISOString();
const week = iso(now + 3 * DAY), five = iso(now + 60 * MIN);

// `snaps`: {statusline|omc|orca: [age in ms, account id, data]}
function usageOf(snaps, profile = null) {
  const at = { statusline: config('ctxbudget.usage_statusline_file'), omc: config('ctxbudget.usage_cache'), orca: config('ctxbudget.usage_host_file') };
  const files = Object.fromEntries(Object.entries(snaps).map(([k, [age, id, data]]) => [`/h/${at[k]}`, JSON.stringify({ timestamp: now - age, ...(id && { [config('account_usage.account_field')]: id }), data })]));
  const context = vm.createContext({
    jx: { isObj: x => x !== null && typeof x === 'object' && !Array.isArray(x) },
    ah: {
      request: {}, cfg: config, cfgNum: config, metric() {}, clock: { now: () => now }, path: { join: (a, b) => `${a}/${b}` },
      env: { get: () => (profile ? `/x/orca/claude-profiles/${profile}/home` : null) },
      settings: { enum: k => config(k).default },
      fs: { size: p => (p in files ? files[p].length : null), readText: p => files[p] },
    },
  });
  vm.runInContext(source.slice(source.indexOf('var usageMemo = '), source.indexOf('  // The snapshot to act on, or null')) + '};', context);
  return context.usage;
}
const data = (weekly, more = {}) => ({ weeklyPercent: weekly, weeklyResetsAt: week, ...more });
const weekly = (snaps, profile) => usageOf(snaps, profile).weekly('/h', null)?.pct;

test('the weekly figure is the higher one of the same account and window', () => {
  assert.equal(weekly({ statusline: [1000, null, data(24)], orca: [10 * MIN, 'a', data(55)] }), 55);
  assert.equal(weekly({ statusline: [1000, 'a', data(60)], orca: [10 * MIN, 'a', data(55)] }, 'a'), 60);
  assert.equal(weekly({ statusline: [1000, null, data(24)], orca: [1000, 'a', { ...data(55), weeklyResetsAt: iso(now + 3 * DAY + 1000) }] }), 55, 'a reset time a second apart');
});

test('another window, another account or an unknown window is not compared', () => {
  assert.equal(weekly({ statusline: [1000, null, data(24)], orca: [10 * MIN, 'a', { ...data(55), weeklyResetsAt: iso(now + DAY) }] }), 24);
  assert.equal(weekly({ statusline: [1000, 'b', data(24)], orca: [10 * MIN, 'a', data(55)] }), 24);
  assert.equal(weekly({ statusline: [1000, null, data(24)], orca: [10 * MIN, null, { weeklyPercent: 55 }] }), 24);
  assert.equal(weekly({ statusline: [1000, null, data(99)], orca: [10 * MIN, 'a', data(55)] }, 'a'), 55, 'no account named: never over a profile match');
});

test('a reading whose window has reset yields to a live one, and is 0 when alone', () => {
  const old = { weeklyPercent: 90, weeklyResetsAt: iso(now - MIN) };
  assert.equal(weekly({ statusline: [1000, null, old], orca: [10 * MIN, 'a', data(3)] }), 3);
  assert.equal(weekly({ statusline: [1000, null, old] }), 0);
});

test('the snapshot carries the higher figure of each bucket and leaves the reading itself alone', () => {
  const u = usageOf({ statusline: [1000, null, data(24, { fiveHourPercent: 80, fiveHourResetsAt: five })], orca: [10 * MIN, 'a', data(55, { fiveHourPercent: 10, fiveHourResetsAt: five })] });
  const s = u.snapshot('/h');
  assert.deepEqual([s.state, s.parsed.data.weeklyPercent, s.parsed.data.fiveHourPercent, s.ageMs], [config('usage_state.fresh'), 55, 80, 1000]);
  assert.equal(u.readOne(s.path).parsed.data.weeklyPercent, 24);
});

test('a bucket of the snapshot whose window has reset takes the live window of another reading, reset time included', () => {
  const old = { fiveHourPercent: 80, fiveHourResetsAt: iso(now - MIN) };
  const s = orca => usageOf({ statusline: [1000, null, data(24, old)], ...(orca && { orca }) }).snapshot('/h').parsed.data;
  const live = s([10 * MIN, 'a', data(24, { fiveHourPercent: 91, fiveHourResetsAt: five })]);
  assert.deepEqual([live.fiveHourPercent, live.fiveHourResetsAt], [91, five]);
  assert.deepEqual([s().fiveHourPercent, s().fiveHourResetsAt], [80, old.fiveHourResetsAt], 'no live reading: left as it is');
});

test('the snapshot does not take a figure of another profile, another window or a reading too old', () => {
  const pct = (orca, profile) => usageOf({ statusline: [1000, null, data(24)], orca }, profile).snapshot('/h').parsed.data.weeklyPercent;
  assert.equal(pct([MIN, 'a', data(55)], 'b'), 24);
  assert.equal(pct([MIN, 'a', { ...data(55), weeklyResetsAt: iso(now + DAY) }]), 24);
  assert.equal(pct([config('ctxbudget.usage_max_stale_ms') + MIN, 'a', data(55)]), 24);
});
