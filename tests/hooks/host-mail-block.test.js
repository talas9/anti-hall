'use strict';
// T-1169/T-1170: the block of a consuming Orca mail read shows the command that clears the caller's own mail in the visible line, not only a link.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();

test('the visible line of a consuming mail read holds the whole clearing command, the details the peek form', () => {
  const core = fs.readFileSync(path.join(ENGINE, 'logic/lib/00-core.js'), 'utf8'), start = core.indexOf('var text = {');
  const src = fs.readFileSync(path.join(ENGINE, 'logic/command.js'), 'utf8'), from = src.indexOf('function buildHostCommandReason'), saved = [];
  const ctx = vm.createContext({
    ah: { cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; }, home: () => '/Users/someone', state: { writeAtomic: (rel, body) => saved.push(body) > 0 } },
    hostPeekHint: () => 'PEEK FORM', hostGuardMailOrder: () => '',
  });
  vm.runInContext(core.slice(start, core.indexOf('\n};\n', start) + 4), ctx);
  ctx.bm = () => ({ blockMessage: (p) => ctx.text.message('block', p.guard, p, '0a1b2c3d-1111-2222-3333-444455556666') });
  vm.runInContext(src.slice(from, src.indexOf('\n}\n', from) + 3), ctx);
  for (const flagged of [false, true]) {
    const line = ctx.buildHostCommandReason({ kind: 'consuming_read', entry: 'orca orchestration check', target: '', flagged });
    assert.ok(line.includes('orca orchestration check --json --full by itself'), line);
    assert.ok(line.includes('by itself, no cd ... && first.'), line);
    assert.ok(line.includes('details: ') && line.length <= 260, line);
    assert.ok(saved.at(-1).includes('PEEK FORM') && saved.at(-1).includes('no pipe, redirect or variable'));
    assert.equal(saved.at(-1).includes('Drop the flag'), flagged);
  }
});
