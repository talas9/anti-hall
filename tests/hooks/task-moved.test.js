'use strict';
// Tasks the full window moves out: the saved owner survives a load, and a moved task can still be closed.
const test = require('node:test');
const assert = require('node:assert/strict');
const { scratch } = require('./support/task-host.js');

const item = (s, root, n) => s.store(root).tasks.find((r) => r.n === n && r.archived !== true);

test('completing or deleting a moved task closes its saved row, and it never returns', (t) => {
  const s = scratch(t), root = s.repo('repo');
  for (let i = 1; i <= 5; i++) s.create(root, 'T-' + i + ' [P1] task ' + i);
  const moved = [s.create(root, 'T-6 [P2] task 6'), s.create(root, 'T-7 [P2] task 7')];
  assert.equal(item(s, root, 6).state, 'backlog');
  assert.ok(!s.natives().some((r) => r.id === moved[0].id), 'T-6 left the list');
  const out = s.update(root, { taskId: moved[0].id, status: 'completed' });
  assert.match(out, /T-6 had left the list: its saved row is now done/);
  s.update(root, { taskId: moved[1].id, status: 'deleted' });
  assert.equal(item(s, root, 6).state, 'done');
  assert.equal(item(s, root, 7).state, 'dropped');
  s.update(root, { taskId: '1', status: 'completed' });
  assert.equal(item(s, root, 6).state, 'done');
  assert.ok(!s.natives().some((r) => r.id === moved[0].id));
});

test('a saved owner survives the load and keeps the task in the window until the owner is cleared', (t) => {
  const s = scratch(t), root = s.repo('repo');
  s.seed(root, [{ n: 1, p: 3, title: 'owned work', owner: 'lane-a' }]);
  const loaded = s.create(root, 'T-1 [P3] owned work');
  assert.equal(item(s, root, 1).owner, 'lane-a');
  for (let i = 2; i <= 7; i++) s.create(root, 'T-' + i + ' [P0] task ' + i);
  assert.equal(item(s, root, 1).state, 'window');
  assert.ok(s.natives().some((r) => r.id === loaded.id), 'the owned task stays listed');
  s.update(root, { taskId: loaded.id, owner: '' });
  assert.equal(item(s, root, 1).owner, '');
});
