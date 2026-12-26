'use strict';
// One task store per session, from every folder.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { scratch, SID } = require('./support/task-host.js');

const rows = (st) => st.tasks.map((r) => [r.n, r.title, r.state]);

test('tasks created from a worktree and then from the root share one store', (t) => {
  const s = scratch(t), main = s.repo('repo'), wt = s.worktree(main, 'wt');
  s.create(wt, 'T-1 [P1] first');
  s.create(wt, 'T-2 [P1] second');
  s.create(main, 'T-3 [P1] third');
  assert.deepEqual(s.store(main).tasks.map((r) => r.n), [1, 2, 3]);
  assert.equal(s.store(wt), null, 'a worktree keeps no store of its own');
});

test('bare creates in one folder, then a create in another: no refusal and no second number', (t) => {
  const s = scratch(t), a = s.repo('a'), b = s.repo('b');
  s.create(a, 'T-1 [P1] first');
  s.create(a, 'T-2 [P1] second');
  const made = s.create(b, 'T-3 [P1] third');
  assert.notEqual(made.id, null, made.out);
  s.create(a, 'T-4 [P1] fourth');
  assert.deepEqual(s.store(a).tasks.map((r) => [r.n, r.id]), [[1, '1'], [2, '2'], [3, '3'], [4, '4']]);
  assert.equal(s.store(b), null);
});

test('split stores are merged without losing a row, once, and their files stay', (t) => {
  const s = scratch(t), main = s.repo('repo'), wt = s.worktree(main, 'wt');
  s.addNative({ id: '1', subject: 'T-1 [P1] shared' });
  s.addNative({ id: '2', subject: 'T-2 [P1] only in root' });
  s.addNative({ id: '3', subject: 'T-3 [P1] only in worktree' });
  s.seed(main, [{ n: 1, p: 1, title: 'shared', id: '1' }, { n: 2, p: 1, title: 'only in root', id: '2' }, { n: 7, title: 'root backlog', state: 'backlog' }]);
  // the same task under the second number a split gave it, a task of its own, and another task that reuses number 7
  s.seed(wt, [{ n: 9, p: 1, title: 'shared', id: '1' }, { n: 3, p: 1, title: 'only in worktree', id: '3' }, { n: 7, title: 'worktree backlog', state: 'backlog' }, { n: 8, title: 'finished', state: 'done' }]);
  const source = fs.readFileSync(s.storePath(wt), 'utf8');
  s.update(main, { taskId: '1', status: 'in_progress', owner: 'main' });
  const first = rows(s.store(main));
  assert.deepEqual(first.map((r) => r[1]).sort(), ['finished', 'only in root', 'only in worktree', 'root backlog', 'shared', 'worktree backlog']);
  assert.equal(new Set(first.map((r) => r[0])).size, first.length, 'numbers stay unique');
  assert.equal(first.find((r) => r[1] === 'shared')[0], 1, 'the live number stays');
  s.update(wt, { taskId: '2', status: 'in_progress', owner: 'main' });
  assert.deepEqual(rows(s.store(main)).map((r) => r.slice(0, 2)), first.map((r) => r.slice(0, 2)), 'a second run adds nothing');
  assert.equal(fs.readFileSync(s.storePath(wt), 'utf8'), source);
});

test('a shared named list is not pinned to the first project', (t) => {
  const s = scratch(t), a = s.repo('a'), b = s.repo('b');
  s.ctx.ahHost.tasksStoreSession = () => 'team';
  s.create(a, 'T-1 [P1] first');
  s.create(b, 'T-2 [P1] second');
  assert.deepEqual(s.store(a, 'team').tasks.map((r) => r.n), [1]);
  assert.ok(s.store(b, 'team').tasks.some((r) => r.n === 2));
  assert.ok(!fs.existsSync(s.home + '/.anti-hall/task-window/team.root'));
  assert.ok(!fs.existsSync(s.home + '/.anti-hall/task-window/' + SID + '.root'));
});
