'use strict';
// The task window's notices: no order that cannot be followed, and the task that took a place is named.
const test = require('node:test');
const assert = require('node:assert/strict');
const { scratch } = require('./support/task-host.js');
const { defaults } = require('./support/engine-host.js');

const five = (s, root) => [1, 2, 3, 4, 5].forEach((n) => s.create(root, 'T-' + n + ' [P2] task ' + n));

test('a full window of protected tasks says the higher task waits for a free slot', (t) => {
  const s = scratch(t), root = s.repo('repo');
  five(s, root);
  for (let n = 1; n <= 5; n++) s.update(root, { taskId: String(n), status: 'in_progress', owner: 'main' });
  s.create(root, 'T-6 [P0] urgent');
  const out = s.create(root, 'T-7 [P2] later').out;
  assert.match(out, /T-6 \[P0\] in the backlog outranks T-7/);
  assert.match(out, /T-6 waits for a free slot/);
  assert.doesNotMatch(out, /Load it next|enters the window/);
});

test('a task moved out of the full window names the one that took its place', (t) => {
  const s = scratch(t), root = s.repo('repo');
  five(s, root);
  assert.match(s.create(root, 'T-6 [P0] urgent').out, /T-5 \(id 5\) left the list and waits in the saved backlog \(T-6 took the place\)/);
});

test('a blocked update over the threshold orders nothing', (t) => {
  const s = scratch(t), root = s.repo('repo');
  five(s, root);
  const out = [1, 2, 3].map((n) => s.update(root, { taskId: String(n), metadata: { blockedOn: 'waiting for review ' + n } }))[2];
  assert.match(out, /saved as blocked/i);
  assert.match(out, /nothing more to do/);
  assert.doesNotMatch(out, /apply the requested|Keep task/);
});

test('the owner advice is silent with no agent running and given with one', (t) => {
  for (const [agents, advised] of [[[], false], [[{ id: 'a1', name: 'worker', kind: 'subagent' }], true]]) {
    const s = scratch(t, { agents }), root = s.repo('repo');
    s.ctx.ah.transcript.trackedLiveness = () => true;
    s.ctx.ah.transcript.trackedCovers = () => false;
    s.create(root, 'T-1 [P2] task');
    assert.equal(/goes in progress with no owner/.test(s.update(root, { taskId: '1', status: 'in_progress' })), advised);
    assert.equal(s.natives()[0].owner, '', 'no owner is stored silently');
  }
});

test('the session-start line states the subject format', () => {
  assert.match(defaults()['tasklist_guard.digest_no_tasks'], /T-n \[P0-3\] title/);
});
