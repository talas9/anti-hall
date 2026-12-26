'use strict';
// A PLAN.md in the repository root counts for a hard-risk edit made from a subfolder.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const host = require('./support/engine-host.js');
const { scratch } = require('./support/task-host.js');

test('PLAN.md in the repository root allows an edit from a subfolder, and its absence blocks it', (t) => {
  const s = scratch(t, { cfg: { 'ship_it.setting': { default: true } } });
  vm.runInContext(host.read('ship-it-guard.js'), s.ctx, { filename: 'ship-it-guard.js' });
  const root = s.repo('repo'), sub = path.join(root, 'db');
  fs.mkdirSync(path.join(sub, 'migrations'), { recursive: true });
  s.ctx.dropScratch = (files) => files; // the scratch-file filter needs the shell parser, not under test here
  const call = () => s.ctx.decideInner({ cwd: sub, tool_name: 'Edit', tool_input: { file_path: path.join(sub, 'migrations/1.sql') } });
  assert.match(String(call() && call().block), /create PLAN\.md/);
  fs.writeFileSync(path.join(root, 'PLAN.md'), '# plan\n');
  assert.equal(call(), null);
});
