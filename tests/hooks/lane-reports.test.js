'use strict';
// T-1170 lane reports: guard outcomes that were wrong or unclear, each on the shipped logic and the shipped config.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const ah = { cfg: (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; }, cfgNum: (k) => Number(ah.cfg(k)), re: host.re };

// One `var <name> = {...};` object of the core library, loaded into `ctx`.
const lib = (ctx, ...names) => { for (const n of names) vm.runInContext(host.libObject('lib/00-core.js', n), ctx); };

test('merge gate: a fast-forward to a pushed remote branch is a sync, not an auto-merge', () => {
  const ctx = host.load(['merge-gate.js'], { ah });
  lib(ctx, 'laneWaste');
  for (const ok of ['git merge --ff-only origin/main', 'git merge origin/main --ff-only', 'git merge --ff-only upstream/develop 2>&1 | tail -3',
    'cd sub && git merge --ff-only origin/main > /tmp/m.log']) assert.equal(ctx.isAutoMerge(ok), false, ok);
  for (const judged of ['git merge --ff-only main', 'git merge --no-ff origin/main', 'git merge --ff origin/main', 'gh pr merge 5',
    'git merge --ff-only origin/main && gh pr merge 5', 'git merge --ff-only origin/main main', 'git merge --ff-only --no-ff origin/main',
    'git merge --ff-only -m x origin/main']) assert.equal(ctx.isAutoMerge(judged), true, judged);
});
