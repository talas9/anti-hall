'use strict';
// Dogfood 30 Dec: a new task after a resume is accepted at once and never costs a saved one; the notices of a batch say what happens.
const test = require('node:test');
const assert = require('node:assert/strict');
const { scratch } = require('./support/task-host.js');
const { defaults } = require('./support/engine-host.js');

const cfg = defaults();
const saved = [1, 2, 3, 4, 5].map((n) => ({ n, p: 2, title: 'saved task ' + n }));
const load = (r) => `T-${r.n} [P${r.p}] ${r.title}`;
const rows = (s, root) => s.store(root).tasks.filter((r) => r.archived !== true);
const row = (s, root, n) => rows(s, root).find((r) => r.n === n);
const listed = (s) => s.natives().map((r) => r.subject).filter((x) => !x.startsWith('T-∞'));
const count = (text, part) => text.split(part).length - 1;

function resumed(t, tasks = saved, opts) {
  const s = scratch(t, opts), root = s.repo('repo');
  s.seed(root, tasks, { resumed: true });
  return { s, root };
}

test('a new task is accepted at once after a resume; the saved ones wait in the backlog and are named once', (t) => {
  const { s, root } = resumed(t);
  const first = s.create(root, 'T-9 [P0] urgent repair'), second = s.create(root, 'T-10 [P1] next repair');
  assert.ok(first.id && second.id, first.out + second.out);
  for (const r of saved) assert.ok(first.out.includes(load(r)), load(r) + ' named: ' + first.out);
  assert.doesNotMatch(second.out, /resumed list/);
  assert.equal(row(s, root, 9).state, 'window');
  assert.deepEqual(rows(s, root).map((r) => r.n), [1, 2, 3, 4, 5, 9, 10]);
  assert.ok(saved.every((r) => row(s, root, r.n).state === 'backlog'), 'none is lost from sight');
  assert.match(s.ctx.twBacklogLine(s.store(root), {}), /Backlog: 5 more \(5 P2\) · next: T-1 /);
});

test('one message with a new P0 and the five saved tasks: all pass, one note, no row lost or doubled', (t) => {
  const { s, root } = resumed(t), subjects = ['T-9 [P0] urgent repair', ...saved.map(load)];
  const outs = subjects.map((subject) => s.run(root, 'PreToolUse', 'TaskCreate', { subject, description: 'd' }));
  for (const out of outs) assert.ok(!s.refused(out), out);
  assert.equal(outs.filter((o) => o.includes('resumed list')).length, 1);
  subjects.forEach((subject, i) => {
    const id = String(i + 1);
    s.addNative({ id, subject });
    s.run(root, 'PostToolUse', 'TaskCreate', { subject, description: 'd' }, { task: { id, subject } });
  });
  assert.deepEqual(rows(s, root).map((r) => r.n), [1, 2, 3, 4, 5, 9]);
  assert.equal(row(s, root, 9).state, 'window');
  assert.deepEqual(rows(s, root).filter((r) => r.state === 'backlog').map((r) => r.n), [5]);
});

test('a create that would double a saved task is refused, also under another number and after the note', (t) => {
  for (const before of [false, true]) {
    const { s, root } = resumed(t);
    if (before) s.create(root, 'T-9 [P1] new');
    const kept = rows(s, root).length;
    const twin = s.create(root, 'T-20 [P0] Saved  task 3.');
    assert.equal(twin.id, null, twin.out);
    assert.ok(twin.out.includes(load(saved[2])) && !twin.out.includes('different task'), twin.out);
    const held = s.create(root, 'T-3 [P0] something else');
    assert.equal(held.id, null, held.out);
    assert.ok(held.out.includes(load(saved[2])), held.out);
    assert.equal(rows(s, root).length, kept);
    assert.ok(s.create(root, load(saved[2])).id, 'the saved subject itself loads');
  }
});

test('a malformed subject after a resume is told only the form, with a number that is free', (t) => {
  const { s, root } = resumed(t), out = s.create(root, 'Fix the login').out;
  assert.ok(out.includes('T-6 [P1] Fix the login') && !out.includes('saved task'), out);
  assert.ok(s.create(root, 'T-6 [P1] Fix the login').id);
});

test('the free number is above every number the session before used, finished tasks too', (t) => {
  const s = scratch(t), root = s.repo('repo');
  s.seed(root, [{ n: 3, title: 'open one', id: '3' }, { n: 40, title: 'finished one', state: 'done', id: '4' }]);
  const next = s.clear(root);
  assert.match(next.create(root, 'Fix the login').out, /T-41 \[P1\] Fix the login/);
  assert.ok(next.create(root, 'T-42 [P1] other').id);
  const again = next.clear(root);
  assert.match(again.create(root, 'Fix the door').out, /T-43 \[P1\] Fix the door/);
});

test('the number of a task finished before a clear is not given to a new task: the refusal names the next free one', (t) => {
  const s = scratch(t), root = s.repo('repo');
  s.seed(root, [{ n: 3, title: 'open one', id: '3' }, { n: 40, title: 'finished one', state: 'done', id: '4' }]);
  const next = s.clear(root), out = next.create(root, 'T-40 [P1] brand new thing');
  assert.equal(out.id, null, out.out);
  assert.ok(out.out.includes('T-41 [P1] brand new thing') && !out.out.includes('open one'), out.out);
  assert.match(next.create(root, 'T-40 brand new door').out, /T-4[12] \[P\d\] brand new door/, 'a malformed subject is not told the used number');
  assert.ok(next.create(root, 'T-41 [P1] brand new thing').id, 'accepted at once, no old task typed again');
  assert.ok(next.create(root, 'T-3 [P2] open one').id, 'the saved task still loads under its own number');
});

test('a new P0 takes the place of a loaded P2 whose saved owner is only the session itself', (t) => {
  const { s, root } = resumed(t, saved.map((r) => ({ ...r, owner: 'main' })));
  saved.forEach((r) => assert.ok(s.create(root, load(r)).id));
  const made = s.create(root, 'T-9 [P0] urgent repair');
  assert.ok(listed(s).includes('T-9 [P0] urgent repair'), made.out);
  assert.equal(row(s, root, 5).state, 'backlog');
  assert.equal(row(s, root, 5).owner, 'main', 'the saved owner stays on the row');
  // a loaded task that is worked, or owned in this session, is never moved
  s.update(root, { taskId: '4', status: 'in_progress' });
  s.update(root, { taskId: '3', owner: 'main' });
  ['T-10', 'T-11', 'T-12'].forEach((n) => s.create(root, n + ' [P0] urgent too'));
  assert.ok(listed(s).includes(load(saved[2])) && listed(s).includes(load(saved[3])), listed(s).join());
});

test('several long subjects in a short time get one length notice, and a later one gets it again', (t) => {
  const s = scratch(t), root = s.repo('repo'), long = (n) => `T-${n} [P1] ` + 'long title '.repeat(6 + n);
  let now = Date.now();
  s.ctx.ah.clock.now = () => now;
  const notices = () => [1, 2, 3].map((n) => { now += 1000; return s.run(root, 'PostToolUse', 'TaskCreate', { subject: long(n) }); }).filter((o) => /task subject is/.test(o)).length;
  assert.equal(notices(), 1);
  now += cfg['tasklist_hygiene.batch_quiet_ms'];
  assert.equal(notices(), 1);
});

test('what a create into a full window is told is what happens to it', (t) => {
  const s = scratch(t), root = s.repo('repo');
  [1, 2, 3, 4, 5].forEach((n) => s.create(root, `T-${n} [P2] task ${n}`));
  const later = s.create(root, 'T-6 [P3] later').out;
  assert.ok(!listed(s).includes('T-6 [P3] later'));
  assert.match(later, /leaves the list/);
  assert.match(later, /T-6 \(id 6\) left the list/);
  assert.doesNotMatch(later, /may stay visible|takes its place/);
  const urgent = s.create(root, 'T-7 [P0] urgent').out;
  assert.ok(listed(s).includes('T-7 [P0] urgent'));
  assert.match(urgent, /takes its place/);
  assert.doesNotMatch(urgent, /leaves the list|may stay visible/);
});

test('a loaded task whose saved owner is a lane, or that is blocked, is told that it stays in the list', (t) => {
  for (const [more, text] of [[{ owner: 'lane-a' }, 'full_owned'], [{ state: 'blocked', blockedOn: 'the word of the owner' }, 'full_blocked']]) {
    const s = scratch(t), root = s.repo('repo');
    s.seed(root, [{ n: 9, p: 3, title: 'parked work', state: 'backlog', ...more }]);
    [1, 2, 3, 4, 5].forEach((n) => s.create(root, `T-${n} [P0] task ${n}`));
    const out = s.create(root, 'T-9 [P3] parked work').out;
    assert.ok(listed(s).includes('T-9 [P3] parked work'), out);
    assert.ok(!/leaves the list|T-9 \(id \d+\) left/.test(out) && out.includes(cfg['task_window.' + text]), out);
  }
});

test('the notice of too many blocked tasks names each of them and the step that frees one', (t) => {
  const s = scratch(t), root = s.repo('repo');
  [1, 2, 3].forEach((n) => s.create(root, `T-${n} [P2] task ${n}`));
  const outs = [1, 2, 3].map((n) => s.update(root, { taskId: String(n), metadata: { blockedOn: 'waiting for review ' + n } }));
  assert.equal(outs[0] + outs[1], '');
  for (const n of [1, 2, 3]) assert.ok(outs[2].includes(`T-${n} (id ${n})`), outs[2]);
  assert.match(outs[2], /TaskUpdate taskId=<id> status=in_progress/);
  s.update(root, { taskId: '1', status: 'in_progress' });
  assert.equal(row(s, root, 1).state, 'window');
  assert.equal(count(outs[2], 'nothing more to do'), 0);
});

test('a store merged from another folder keeps the highest number of the sessions before', (t) => {
  const s = scratch(t), root = s.repo('repo'), wt = s.worktree(root, 'wt');
  s.seed(wt, [{ n: 3, title: 'open one' }], { from: 'before', topN: 40 });
  assert.match(s.create(root, 'Fix the login').out, /T-41 \[P1\] Fix the login/);
});
