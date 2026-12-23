'use strict';
// T-1170: the critical-disk block reads the free space again before it blocks.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();
const GB = 1073741824;

function run(space) {
  const report = JSON.stringify({ ts_s: Math.floor(Date.now() / 1000), disk: { volumes: [{ path: '/v', free: '24.6 GB', pct: '2', level: 'critical' }], growth: [] } });
  const settings = { 'disk_watch.critical_gb': 5, 'disk_watch.critical_pct': 3, 'disk_watch.cooldown_s': 0 };
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], home: () => '/h', env: { get: (k) => (k === cfg['env.home'] ? '/h' : null) },
      settings: { bool: (k) => k !== 'tool_advisory.sw_disk', num: (k) => settings[k], skipped: () => false },
      fs: { readText: (p) => (p.endsWith(cfg['procwatch.report_file']) ? report : null), space },
      state: { writeAtomic: () => true },
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])), message: (_i, _n, a) => a.what, advisoryJson: (_e, s) => s },
  });
  vm.runInContext(fs.readFileSync(path.join(ENGINE, 'logic/procwatch-advisory.js'), 'utf8'), ctx);
  ctx.pwHeavy = () => true;
  const r = ctx.decide({ [cfg['procwatch.f_event']]: cfg['procwatch.pre_tool_event'], [cfg['procwatch.f_session']]: 's', [cfg['procwatch.f_tool_input']]: { [cfg['procwatch.f_command']]: 'cargo build' } });
  return r === 'allow' ? 'allow' : Object.keys(r)[0];
}

test('an old critical report with healthy live space passes', () => {
  assert.equal(run(() => ({ free: 36 * GB, total: 900 * GB })), 'allow');
});

test('a volume that is critical right now still blocks, by size or by percent', () => {
  assert.equal(run(() => ({ free: 4 * GB, total: 900 * GB })), 'block');
  assert.equal(run(() => ({ free: 20 * GB, total: 1000 * GB })), 'block');
});

test('a failed live read keeps the block', () => {
  assert.equal(run(() => null), 'block');
  assert.equal(run(() => { throw new Error('no host function'); }), 'block');
});
