'use strict';
// T-1136: the order to prune completed tasks counts only what this session may delete (dord.ownDone in lib/73-state.js).
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const { libObject, read } = require('./support/engine-host.js');

const LIMIT = 3;
const tasks = (n, status = 'completed') => Array.from({ length: n }, (_, i) => ({ id: String(i + 1), status }));

// `transcript`: what the session's own transcript holds; null: it cannot be read.
function own(transcript) {
  let reads = 0;
  const ctx = vm.createContext({
    ah: {
      cfgNum: () => 1, fs: { size: () => (transcript === null ? null : 10) },
      transcript: { tasks: () => { reads++; return transcript; } },
    },
    tk: { isDone: (t) => t.status === 'completed' },
  });
  vm.runInContext(libObject('lib/73-state.js', 'dord'), ctx);
  return { count: (list) => ctx.dord.ownDone({ session_id: 's', transcript_path: '/t' }, list, LIMIT), reads: () => reads };
}

test('completed tasks an earlier session left in the list are not counted', () => {
  assert.equal(own({ tasks: [], created: [] }).count(tasks(25)), 0);
  assert.equal(own({ tasks: [{ id: '2' }], created: [7] }).count(tasks(25)), 2);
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
