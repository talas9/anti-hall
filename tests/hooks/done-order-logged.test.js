'use strict';
// T-1186: whether the history ledger already holds a written entry for a completed task (dord.logged in lib/73-state.js), with the
// shipped patterns over an in-memory host.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const { libObject } = require('./support/engine-host.js');
const { engineConfig } = require('./engine-config.js');

const cfg = engineConfig();

function logged(ledger, subject = 'T-11 [P1] Ship the report', id = '4') {
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], home: () => '/h', settings: { bool: () => true },
      fs: { size: () => ledger.length, readText: () => ledger },
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (m, k) => (k in a ? String(a[k]) : m)) },
    jx: { re: (k, f) => new RegExp(cfg[k], f) },
    tk: { tasksOf: () => ({ tasks: [{ id: '4', content: subject, status: 'completed' }] }) },
    task: { sessionProjectRoot: () => '/r', sessionPathId: (s) => s },
    ho: { dayNames: () => ['2026-12-25'], sessionProjectRoot: () => '/r' },
  });
  vm.runInContext(libObject('lib/73-state.js', 'dord'), ctx);
  return ctx.dord.logged({ cwd: '/r', session_id: 's', transcript_path: '/t' }, id);
}

test('the old heading with the list id is still an entry', () => {
  assert.equal(logged('## Task #4 Release\n'), true);
});

test('a line with the task number and done or Cause is an entry', () => {
  for (const line of ['- 2026-12-25 01:41 T-11 DONE', 'T-11: Cause: the row stayed. Fix: set it.', '- done: T-11 shipped', '## T-11 done']) {
    assert.equal(logged('# Ledger\n\n' + line + '\n'), true, line);
  }
});

test('no entry, another number, another word or a row of the engine is not an entry', () => {
  const none = [
    '', '# Ledger\n', 'T-11 started', 'T-110 DONE', 'T-1 done', 'XT-11 done', 'T-11 undone', 'T-11 is abandoned',
    'T-11 started\nT-12 done', '## Task #41 Release',
    '- 2026-12-25T01:41:00Z \u00b7 TaskCompleted \u00b7 task_id=4 \u00b7 T-11 [P1] Mark the done button',
  ];
  for (const ledger of none) assert.equal(logged(ledger), false, JSON.stringify(ledger));
});

test('a task without a number in its subject keeps the heading rule only', () => {
  assert.equal(logged('T-11 done\n', 'Ship the report'), false);
});
