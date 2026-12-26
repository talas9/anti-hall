'use strict';
// Loading a resumed list: every saved subject is in the refusal, and a create loads a saved row only by its number and title.
const test = require('node:test');
const assert = require('node:assert/strict');
const { scratch } = require('./support/task-host.js');

const saved = [1, 2, 3, 4, 5].map((n) => ({ n, p: 1, title: 'saved task ' + n }));
const live = (s, root) => s.store(root).tasks.filter((r) => r.archived !== true);

function resumed(t, rows = saved) {
  const s = scratch(t), root = s.repo('repo');
  s.seed(root, rows, { resumed: true });
  return { s, root };
}

test('the refusal of a resumed list names every saved subject, and says a saved title may be long', (t) => {
  const long = 'x'.repeat(70);
  const { s, root } = resumed(t, [...saved.slice(0, 2), { n: 3, p: 1, title: long }]);
  const out = s.create(root, 'T-9 [P1] something new').out;
  for (const title of ['saved task 1', 'saved task 2', long]) assert.ok(out.split('details')[0].includes(title), title + ' in the line: ' + out);
  assert.match(out, /length is fine for a saved title/);
  assert.equal(('T-3 [P1] ' + long).length, 79);
  assert.notEqual(s.create(root, 'T-3 [P1] ' + long).id, null);
});

// [saved title, the title of the create]; all in invented words.
const SAME = [
  ['Water the plants on the third floor', 'water  the plants on the THIRD floor'],
  ['Sort the archive boxes', 'Sort the archive boxes.'],
  ['Is the printer tray warm?', 'Is the printer tray warm'],
];
const OTHER = [
  ['Paint the garden fence', 'write the readme'],
  ['Water the plants twice while it is closed', 'Water the plants while it is closed'],
  ['Label check of box nine (new tray)', 'Label check of box nine'],
  ['Fix the login page', 'Fix the login page on tablets'],
  ['Review plan A', 'Review plan B'],
  ['Turn sync on', 'Turn sync off'],
  ['Run the suite with cache', 'Run the suite without cache'],
  ['Port the parser to C', 'Port the parser to C++'],
  ['Port the parser to C#', 'Port the parser to C++'],
  ['Move the list from north to south', 'Move the list from south to north'],
  ['Move the shelf 22 to 24', 'Move the shelf 24 to 22'],
  ['saved task 1', 'saved task 2'],
];

test('a title that differs only in letter case, spaces or closing punctuation loads its row', (t) => {
  for (const [old, title] of SAME) {
    const { s, root } = resumed(t, [{ n: 1, p: 0, title: old }]);
    const made = s.create(root, 'T-1 [P0] ' + title);
    assert.equal(made.id, '1', old + ': ' + made.out);
    assert.deepEqual(live(s, root).map((x) => [x.n, x.id]), [[1, '1']]);
  }
});

test('any other title is refused, with the saved task and the new one named, and changes no row', (t) => {
  for (const state of ['window', 'backlog', 'blocked']) {
    for (const [old, title] of OTHER) {
      const { s, root } = resumed(t, [{ n: 1, p: 0, title: old, state }]), before = s.store(root).tasks;
      const made = s.create(root, 'T-1 [P2] ' + title);
      assert.equal(made.id, null, old + ' <- ' + title);
      for (const want of ['T-1 [P0] ' + old, 'T-2 [P2] ' + title]) assert.ok(made.out.includes(want), want + ': ' + made.out);
      assert.match(made.out, /[Ff]or a different task/);
      assert.deepEqual(s.store(root).tasks, before);
    }
  }
});

const five = ['alpha', 'beta', 'gamma', 'delta', 'omega'].map((w, i) => ({ n: i + 1, p: 1, title: w + ' report export' }));
const exact = five.map((r) => `T-${r.n} [P1] ${r.title}`);
// The refusal as the agent reads it.
const said = (out) => JSON.parse(JSON.parse(out).exact.out).reason;
// The creates of one message: all judged before the first of them has a result.
const together = (s, root, subjects) => subjects.map((subject) => s.run(root, 'PreToolUse', 'TaskCreate', { subject, description: 'd' }));
const confirm = (s, root, subjects) => subjects.forEach((subject, i) => {
  const id = String(i + 1);
  s.addNative({ id, subject });
  s.run(root, 'PostToolUse', 'TaskCreate', { subject, description: 'd' }, { task: { id, subject } });
});

test('five exact creates sent at once all load', (t) => {
  const { s, root } = resumed(t, five);
  together(s, root, exact).forEach((out, i) => assert.ok(!s.refused(out), exact[i] + ': ' + out));
  confirm(s, root, exact);
  assert.deepEqual(live(s, root).map((r) => [r.n, r.title, r.state, r.id]), five.map((r) => [r.n, r.title, 'window', String(r.n)]));
});

test('five reworded creates sent at once are refused and change no row; the first refusal is enough to go on', (t) => {
  const { s, root } = resumed(t, five), before = s.store(root).tasks;
  const outs = together(s, root, exact.map((x) => x + ', second part'));
  for (const out of outs) {
    assert.ok(s.refused(out), out);
    for (const subject of exact) assert.ok(said(out).includes('"' + subject + '"'), subject + ' whole in the line: ' + out);
  }
  assert.deepEqual(s.store(root).tasks, before);
  // each is told a free number of its own, so none of the five blocks another
  const free = outs.map((o) => /use a free number: TaskCreate subject="([^"]*)"/.exec(said(o))[1]);
  assert.deepEqual(free.map((x) => /^T-(\d+)/.exec(x)[1]), ['6', '7', '8', '9', '10']);
  for (const out of together(s, root, exact)) assert.ok(!s.refused(out), out);
  confirm(s, root, exact);
  const made = s.make(root, free[0], '20');
  assert.equal(made.id, '20');
});

test('every refusal of a list still to load ends with a free number, in one line', (t) => {
  for (const [subject, next] of [['T-9 [P1] paint the shed', 'T-9 [P1] paint the shed'], ['paint the shed', 'T-6 [P1] paint the shed'], ['T-2 [P0] paint the shed', 'T-6 [P0] paint the shed']]) {
    const { s, root } = resumed(t, five), out = said(s.create(root, subject).out);
    for (const want of exact) assert.ok(out.includes(want), want + ': ' + out);
    assert.ok(out.includes('use a free number: TaskCreate subject="' + next + '"'), out);
  }
});

test('a number held by a saved backlog task names that task too', (t) => {
  for (const subject of ['T-6 [P2] water the ferns, again', 'T-6 water the ferns, again']) {
    const { s, root } = resumed(t, [...five, { n: 6, p: 2, title: 'water the ferns', state: 'backlog' }]);
    const out = said(s.create(root, subject).out);
    for (const want of [...exact, 'T-6 [P2] water the ferns" loads it', 'T-7 [P']) assert.ok(out.includes(want), want + ': ' + out);
  }
});

test('an exact 81-character title loads, also when long subjects are refused', (t) => {
  const title = 'Sort the archive boxes by year and '.padEnd(81, 'x');
  assert.equal(title.length, 81);
  for (const mode of ['advise', 'block']) {
    const key = 'ctxbudget.set_h_task_enforce', cfg = { [key]: { ...require('./support/engine-host.js').defaults()[key], default: mode } };
    const s = scratch(t, { cfg }), root = s.repo('repo');
    s.seed(root, [{ n: 1, p: 1, title }], { resumed: true });
    if (mode === 'block') assert.equal(s.create(root, 'T-2 [P1] ' + title.replace('Sort', 'Move')).id, null, 'a new one that long is refused');
    const made = s.create(root, 'T-1 [P1] ' + title);
    assert.equal(made.id, '1', made.out);
    assert.doesNotMatch(made.out, /characters/);
    assert.deepEqual(live(s, root).map((r) => [r.n, r.title, r.id]), [[1, title, '1']]);
  }
});

test('a saved row whose create never got a result is still there after a clear; a new one is not', (t) => {
  const { s, root } = resumed(t, [{ n: 1, p: 0, title: 'Paint the garden fence' }]);
  s.run(root, 'PreToolUse', 'TaskCreate', { subject: 'T-1 [P0] Paint the garden fence', description: 'd' });
  s.run(root, 'PreToolUse', 'TaskCreate', { subject: 'T-2 [P0] never made', description: 'd' });
  const next = s.clear(root);
  next.create(root, 'T-9 [P1] new');
  assert.deepEqual(live(next, root).map((r) => r.title).filter((x) => x !== 'new'), ['Paint the garden fence']);
});

test('a saved row without a priority is ordered with the default one, and that subject loads it', (t) => {
  const none = { n: 1, p: null, title: 'Paint the garden fence' };
  for (const [state, resume, asked] of [['window', true, 'T-9 [P1] new'], ['backlog', true, 'T-1 [P1] new'], ['window', false, 'T-1 [P1] new'], ['window', true, 'paint the garden fence']]) {
    const s = scratch(t), root = s.repo('repo');
    s.seed(root, [{ ...none, state }], { resumed: resume });
    const out = said(s.create(root, asked).out), want = 'T-1 [P1] Paint the garden fence';
    assert.ok(out.includes('TaskCreate subject="' + want + '"'), out);
    assert.ok(!out.split('TaskCreate').slice(1).join('').includes('[P<'), out);
    assert.equal(s.create(root, want).id, '1');
    assert.deepEqual(live(s, root).map((r) => [r.n, r.p, r.id]), [[1, 1, '1']]);
  }
});

test('a long saved title sent without its number, in other letter case, is answered with the whole subject', (t) => {
  const title = 'Sort the archive boxes by year and '.padEnd(84, 'x'), want = 'T-1 [P1] ' + title;
  assert.equal(title.length, 84);
  const { s, root } = resumed(t, [{ n: 1, p: 1, title }]);
  const out = said(s.create(root, title.toLowerCase()).out);
  assert.ok(out.includes('TaskCreate subject="' + want + '"'), out);
  assert.doesNotMatch(out, /rest in description/);
  assert.equal(s.create(root, want).id, '1');
});
