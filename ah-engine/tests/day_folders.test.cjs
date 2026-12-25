'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/lib/73-state.js'), 'utf8');

// 21:00 UTC on the 23rd is 01:00 on the 24th four hours east.
function fixture({ files = {}, offsetHours = 4, tz = null } = {}) {
  const now = Date.UTC(2030, 0, 23, 21, 0, 0);
  const cfg = { 'codex_handover.tz_var': 'TZ', 'codex_handover.utc_zone_names': ['UTC'] };
  const local = new Date(now + offsetHours * 3600000);
  const context = vm.createContext({ ah: {
    cfg: k => cfg[k],
    env: { get: () => tz },
    clock: { now: () => now, local: () => ({ year: local.getUTCFullYear(), month: local.getUTCMonth() + 1, day: local.getUTCDate() }) },
    fs: { lstat: p => (p in files ? { kind: 'file', size: files[p].size, mtimeMs: files[p].mtimeMs } : null) },
  } });
  vm.runInContext(source.slice(0, source.indexOf('  // `repoRoot(cwd)`')) + '};', context);
  return context.ho;
}

test('both day folders are read around midnight, local first', () => {
  assert.deepEqual([...fixture().dayNames()], ['2030-01-24', '2030-01-23']);
  assert.deepEqual([...fixture({ offsetHours: 0 }).dayNames()], ['2030-01-23']);
  assert.deepEqual([...fixture({ tz: 'Some/Zone' }).dayNames()], ['2030-01-23']);
});

test('the newest non-empty file picks the folder, an empty or missing one does not', () => {
  const days = ['2030-01-24', '2030-01-23'];
  assert.equal(fixture({ files: { 'b/2030-01-24/s.md': { size: 3, mtimeMs: 2 }, 'b/2030-01-23/s.md': { size: 3, mtimeMs: 1 } } }).dayOf('b', 's.md', days), '2030-01-24');
  assert.equal(fixture({ files: { 'b/2030-01-24/s.md': { size: 0, mtimeMs: 2 }, 'b/2030-01-23/s.md': { size: 3, mtimeMs: 1 } } }).dayOf('b', 's.md', days), '2030-01-23');
  assert.equal(fixture().dayOf('b', 's.md', days), null);
});
