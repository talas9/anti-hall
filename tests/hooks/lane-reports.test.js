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

// The role gate (lib/00-core.js roles) and its check, with a harness that does or does not lock owner verbs against agents.
function roleGate(harness) {
  const full = { ...ah, settings: { bool: (k) => ah.cfg(k).default !== false, skipped: () => false }, env: { get: () => null }, metric() {}, advisory() {}, cfgGen: () => 1 };
  const ctx = host.load(['lib/00-core.js', 'engine-role-guard.js'], { ahHost: { shellSubstitutions: () => [] } });
  ctx.ah = full; // the core library declares its own `ah` over the engine host: this one stands in for both
  ctx.spawn = { harness: () => harness, selfId: () => '' };
  ctx.roles.forceMintBatch = () => false;
  ctx.roles.detect = (p) => p.role;
  ctx.run = (command, role) => {
    const v = ctx.decide({ role, tool_input: { command } });
    return v === 'allow' ? null : JSON.parse(v.exact.out).reason;
  };
  return ctx;
}

// spelled in two parts so that reading this file in a shell is not taken for a call
const ENGINE_BIN = 'ah-' + 'engine';

test('a refused account-usage names the command that reads the usage', () => {
  const read = ENGINE_BIN + ' codex-limit-status';
  for (const [role, harness] of [['main', { ownerAgentLock: true }], ['subagent', null], ['workspace', null]]) {
    const gate = roleGate(harness), reason = gate.run(ENGINE_BIN + ' account-usage run', role);
    assert.ok(reason, role + ' is still refused');
    const first = reason.split('\n')[0];
    assert.ok(first.includes(read) && first.length <= 115, reason);
    assert.equal(gate.roles.refusal(role, 'codex-limit-status', []), null, role + ' may read');
  }
  assert.ok(!roleGate(null).run(ENGINE_BIN + ' web start', 'subagent').includes(read), 'another verb is not told');
});

test('a hook client call of only a version or help flag feeds no hook event', () => {
  const HOOK = 'ah-' + 'hook', gate = roleGate(null), bin = '~/.anti-hall/bin/' + HOOK;
  for (const ok of [bin + ' --version', HOOK + ' --help', bin + ' --version 2>&1 | head -1', 'ls && ' + HOOK + ' --version', HOOK + ' doctor']) {
    assert.equal(gate.run(ok, 'main'), null, ok);
  }
  for (const bad of [HOOK, HOOK + ' -h', HOOK + ' --version PreToolUse', HOOK + ' PreToolUse', HOOK + ' --version --x', 'echo {} | ' + HOOK + ' --version',
    'echo {} |& ' + HOOK + ' --version', 'echo {} | (' + HOOK + ' --version)', 'echo {} | { ' + HOOK + ' --version; }', HOOK + ' --version < e.json',
    HOOK + ' --version <<< x', HOOK + ' --version <<EOF\n{}\nEOF', 'echo {} | sh -c "' + HOOK + ' --version"']) {
    assert.ok(gate.run(bad, 'main'), 'refused: ' + bad);
  }
});
