'use strict';
// T-1136: the order to prune completed tasks counts only what this session may delete (dord.ownDone in lib/73-state.js).
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const { libObject, read } = require('./support/engine-host.js');

const LIMIT = 3;
const tasks = (n, status = 'completed') => Array.from({ length: n }, (_, i) => ({ id: String(i + 1), status }));

// `transcript`: what the session's own transcript holds; null: it cannot be read.
function own(transcript, ownOnly = true) {
  let reads = 0;
  const ctx = vm.createContext({
    ah: {
      cfgNum: () => 1, settings: { bool: () => ownOnly }, fs: { size: () => (transcript === null ? null : 10) },
      transcript: { tasks: () => { reads++; return transcript; } },
    },
    tk: { isDone: (t) => t.status === 'completed' },
  });
  vm.runInContext(libObject('lib/73-state.js', 'dord'), ctx);
  return { count: (list) => ctx.dord.ownDone({ session_id: 's', transcript_path: '/t' }, list, LIMIT), reads: () => reads };
}

test('completed tasks an earlier session left in the list are not counted', () => {
  assert.equal(own({ tasks: [], created: [] }).count(tasks(25)), 0);
  assert.equal(own({ tasks: [{ id: '2', status: 'completed' }], created: [7] }).count(tasks(25)), 2);
});

test('a task the session only renamed or re-ranked is not one it completed', () => {
  const t = { tasks: [{ id: '2', status: null }, { id: '3', status: 'pending' }], created: [] };
  assert.equal(own(t).count(tasks(25)), 0);
  assert.equal(own(t, false).count(tasks(25)), 2); // guards.doneOwnOnly off: every task it created or updated
});

test('the session\'s own completed tasks still count in full', () => {
  assert.equal(own({ tasks: tasks(12) }).count(tasks(12)), 12);
});

test('an unreadable transcript proves no ownership, so nothing is ordered', () => {
  assert.equal(own(null).count(tasks(25)), 0);
  assert.equal(own({ unreadable: true }).count(tasks(25)), 0);
});

test('under the limit the transcript is not read; open tasks never count', () => {
  const o = own({ tasks: tasks(9) });
  assert.equal(o.count(tasks(LIMIT)), LIMIT);
  assert.equal(o.reads(), 0);
  assert.equal(o.count(tasks(9, 'pending')), 0);
});

test('the Stop check and the prompt note use this count', () => {
  for (const f of ['task-guard.js', 'task-tracker.js']) assert.match(read(f), /dord\.ownDone\(p, tasks, /);
});

// The completion-age order (dord.plan), which orders ids whatever the count is.
function planDue({ transcript, ownOnly = true, shared = false, owners = {} }) {
  const settings = { bool: (k) => (k === 'done_order.sw_own_only' ? ownOnly : false), num: () => 0 };
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => (k === 'done_order.steps_min' ? [1] : k), cfgNum: () => 9, settings,
      fs: { size: () => 10 }, transcript: { tasks: () => transcript },
    },
    tk: { isDone: (t) => t.status === 'completed' },
  });
  vm.runInContext(libObject('lib/73-state.js', 'dord'), ctx);
  Object.assign(ctx.dord, {
    rel: () => 'r', read: () => ({}), ctx: () => ({ list: shared ? 'team' : '', shared, ambiguous: false }), owners: () => owners,
  });
  const p = { session_id: 's', transcript_path: '/t' };
  return [...ctx.dord.plan('s', tasks(4), 1000, ctx.dord.ownNames(p)).due];
}

test('only the tasks this session created or completed are ordered deleted', () => {
  const transcript = { tasks: [{ id: '1', status: 'completed' }, { id: '2', status: null }], created: ['3'] };
  assert.deepEqual(planDue({ transcript }), ['1', '3']);
  assert.deepEqual(planDue({ transcript, ownOnly: false }), ['1', '2', '3', '4']);
  assert.deepEqual(planDue({ transcript: { unreadable: true } }), []);
});

test('in a shared list an unowned task another session completed is not ordered', () => {
  const transcript = { tasks: [{ id: '1', status: 'completed' }], created: [] };
  assert.deepEqual(planDue({ transcript, shared: true, owners: { 1: '', 2: '', 3: '', 4: '' } }), ['1']);
});
