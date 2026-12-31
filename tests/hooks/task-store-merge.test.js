'use strict';
// Merging the split stores of one session: no open task is lost, closed or doubled into an order.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { scratch, SID } = require('./support/task-host.js');

const rows = (s, root) => s.store(root).tasks.filter((r) => r.archived !== true && r.title !== 'trigger');
const brief = (s, root) => rows(s, root).map((r) => [r.n, r.title, r.state, r.id]);

// Two split stores, one call from the main checkout; `keep` ids wait in the native archive of the worktree or the main checkout.
function merged(t, main, wt, opts = {}) {
  const s = scratch(t, { firstId: 90 }), root = s.repo('repo'), side = s.worktree(root, 'wt');
  if (main) s.seed(root, main, opts.main);
  if (wt) s.seed(side, wt, opts.wt);
  (opts.live || []).forEach((r) => s.addNative(r));
  (opts.keptInWorktree || []).forEach((id) => s.keep(side, id));
  if (!opts.quiet) s.create(root, 'T-90 [P1] trigger');
  return { s, root, side };
}

test('an archived row neither closes nor absorbs an open one', (t) => {
  const open = { n: 5, title: 'X', id: '5', state: 'backlog', createdBy: SID }, dead = { ...open, state: 'dropped', archived: true };
  let m = merged(t, [dead], [{ ...open, n: 9 }]);
  assert.deepEqual(brief(m.s, m.root), [[9, 'X', 'backlog', '']]);
  m = merged(t, [open], [{ ...dead, n: 9 }, open]);
  assert.equal(brief(m.s, m.root).filter((r) => r[1] === 'X' && r[2] !== 'dropped').length, 1);
});

test('two rows of one title without ids stay two rows', (t) => {
  const { s, root } = merged(t, null, [{ n: 3, title: 'Run tests', state: 'backlog' }, { n: 9, p: 0, title: 'Run tests', state: 'backlog', owner: 'b' }]);
  assert.deepEqual(rows(s, root).map((r) => [r.n, r.p, r.owner]), [[3, 2, ''], [9, 0, 'b']]);
});

test('a task renamed in one store stays one row, and closing it closes that row', (t) => {
  const row = { n: 1, id: '1', state: 'backlog', createdBy: SID };
  const { s, root } = merged(t, [{ ...row, title: 'new name' }], [{ ...row, title: 'old name' }], { quiet: true });
  s.update(root, { taskId: '1', status: 'completed' });
  assert.deepEqual(rows(s, root).map((r) => [r.n, r.title, r.otherTitle, r.state]), [[1, 'new name', 'old name', 'done']]);
});

test('one id on two unrelated tasks leaves both, on one id at most', (t) => {
  const { s, root } = merged(t, [{ n: 1, title: 'rotate the keys', id: '7' }], [{ n: 4, title: 'write the readme', id: '7' }]);
  assert.deepEqual(brief(s, root), [[1, 'rotate the keys', 'window', '7'], [4, 'write the readme', 'backlog', '']]);
});

test('an id that stood for two tasks closes neither by the old id alone', (t) => {
  const { s, root } = merged(t, [{ n: 1, title: 'rotate the keys', id: '7', createdBy: SID }], [{ n: 4, title: 'write the readme', id: '7' }], { live: [{ id: '7', subject: 'T-1 [P2] rotate the keys' }] });
  s.update(root, { taskId: '7', status: 'completed' });
  s.update(root, { taskId: '7', status: 'deleted' });
  assert.match(s.update(root, { taskId: '7', status: 'deleted' }), /more than one saved task/);
  assert.equal(rows(s, root).find((r) => r.n === 4).state, 'backlog');
});

test('recovery rows of one title stay as many as they were', (t) => {
  const row = { title: 'Run tests', state: 'backlog', recoveryStore: '/old/store.json' };
  const { s, root, side } = merged(t, [{ n: 1, title: 'one', state: 'backlog' }], [{ ...row, n: 1 }, { ...row, n: 2 }]);
  s.seed(side, [{ ...row, n: 1 }, { ...row, n: 2 }, { n: 5, title: 'late', state: 'backlog' }]);
  s.create(side, 'T-91 [P1] next');
  assert.deepEqual(rows(s, root).map((r) => r.title).sort(), ['Run tests', 'Run tests', 'late', 'next', 'one']);
});

test('a row that got another number in the merge is still known by its own', (t) => {
  const s = scratch(t, { firstId: 90 }), root = s.repo('repo'), b = s.worktree(root, 'b'), c = s.worktree(root, 'c');
  s.seed(root, [{ n: 7, title: 'y', state: 'backlog' }]);
  s.seed(b, [{ n: 7, title: 'x', state: 'backlog' }]);
  s.seed(c, [{ n: 7, title: 'x', state: 'done' }]);
  s.create(root, 'T-90 [P1] trigger');
  assert.deepEqual(rows(s, root).filter((r) => r.state !== 'done').map((r) => r.title), ['y']);
  s.seed(b, [{ n: 7, title: 'x', state: 'backlog' }, { n: 8, title: 'late', state: 'backlog' }]);
  s.update(b, { taskId: '90', status: 'in_progress' });
  s.create(b, 'T-91 [P1] next');
  assert.deepEqual(s.store(root).tasks.filter((r) => r.title === 'x').map((r) => r.state), ['done']);
  assert.equal(rows(s, root).filter((r) => r.title === 'late').length, 1);
});

test('a finished task does not come back as an open row to load', (t) => {
  for (const [main, wt] of [[{ id: '1', state: 'done' }, { state: 'window' }], [{ state: 'window' }, { id: '1', state: 'done' }]]) {
    const { s, root } = merged(t, [{ n: 1, title: 'one', ...main }], [{ n: 1, title: 'one', ...wt }], { main: { resumed: true }, wt: { resumed: true } });
    assert.deepEqual(rows(s, root).map((r) => [r.n, r.state]), [[1, 'done']]);
  }
});

test('an open task whose record waits in the archive is not closed by a stale finished row', (t) => {
  const { s, root } = merged(t, [{ n: 1, title: 'one', id: '1', state: 'done' }], [{ n: 1, title: 'one', id: '1', state: 'backlog', createdBy: SID }], { keptInWorktree: ['1'] });
  assert.deepEqual(brief(s, root), [[1, 'one', 'backlog', '']]);
  assert.match(s.update(root, { taskId: '1', status: 'completed' }), /T-1 had left the list/);
  assert.equal(rows(s, root)[0].state, 'done', 'its old id still closes it');
});

// Five listed tasks, and T-6 moved out by a store an older engine kept in the linked worktree.
function movedOut(t, rec) {
  const s = scratch(t, { firstId: 90 }), root = s.repo('repo'), side = s.worktree(root, 'wt');
  const five = [1, 2, 3, 4, 5].map((n) => ({ n, title: 'job ' + n, id: String(n), createdBy: SID }));
  s.seed(side, [...five, { n: 6, title: 'job 6', id: '6', state: 'backlog', createdBy: SID }]);
  five.forEach((r) => s.addNative({ id: r.id, subject: `T-${r.n} [P2] ${r.title}` }));
  s.keep(side, '6', rec);
  return { s, root, side, file: path.join(side, '.anti-hall/tasks/native', SID, '6/record.json') };
}
const sixth = { subject: 'T-6 [P2] job 6', description: 'the whole story', metadata: { note: 'x' } };

test('a task the old worktree store moved out comes back whole when a slot is free', (t) => {
  for (const gone of [false, true]) {
    const { s, root, side, file } = movedOut(t, sixth), before = fs.readFileSync(file, 'utf8');
    s.update(root, { taskId: '2', status: 'in_progress' });
    assert.deepEqual(rows(s, root).filter((r) => r.n === 6).map((r) => [r.state, r.id, r.createdBy, r.keptAt]), [['backlog', '6', SID, undefined]]);
    assert.equal(fs.readFileSync(file, 'utf8'), before, 'the old archive stays as it is');
    if (gone) fs.renameSync(side, side + '-gone');
    const out = s.update(root, { taskId: '1', status: 'completed' });
    assert.deepEqual(s.natives().filter((r) => r.id === '6').map((r) => [r.subject, r.description, r.metadata]), [[sixth.subject, 'the whole story', { note: 'x' }]]);
    assert.doesNotMatch(out, /older archive/);
  }
});

test('a moved-out record that cannot be put back is named by its path, and the task stays loadable', (t) => {
  for (const rec of [{ ...sixth, subject: 'T-6 [P2] other words' }, { ...sixth, owner: 'lane-a' }, { ...sixth, status: 'in_progress' }, { ...sixth, id: '60' }]) {
    const { s, root, file } = movedOut(t, rec), out = s.update(root, { taskId: '1', status: 'completed' });
    assert.match(out, /next: T-6 \[P2\] job 6/);
    assert.ok(out.includes('read ' + file), out);
    const made = s.create(root, sixth.subject);
    assert.notEqual(made.id, null, made.out);
    assert.doesNotMatch(made.out, /older archive/, 'told once');
    assert.deepEqual(rows(s, root).filter((r) => r.n === 6).map((r) => [r.id, r.keptAt]), [[made.id, undefined]]);
  }
});

test('a moved-out record whose file is gone is not named', (t) => {
  const { s, root, side } = movedOut(t, { ...sixth, owner: 'lane-a' });
  s.update(root, { taskId: '2', status: 'in_progress' });
  assert.notEqual(rows(s, root).find((r) => r.n === 6).keptAt, undefined);
  fs.renameSync(side, side + '-gone');
  const out = s.update(root, { taskId: '1', status: 'completed' });
  assert.match(out, /next: T-6 \[P2\] job 6/);
  assert.doesNotMatch(out, /older archive|read \//);
  const made = s.create(root, sixth.subject);
  assert.notEqual(made.id, null, made.out);
  assert.doesNotMatch(made.out, /older archive|read \//);
});

test('the path of a moved-out record is still told after a clear', (t) => {
  const { s, root, file } = movedOut(t, { ...sixth, owner: 'lane-a' });
  s.update(root, { taskId: '2', status: 'in_progress' });
  const next = s.clear(root);
  for (let n = 1; n <= 5; n++) next.create(root, `T-${n} [P2] job ${n}`);
  const made = next.create(root, sixth.subject);
  assert.ok(made.out.includes('read ' + file), made.out);
});

test('a split store does not hide the list of the session resumed from', (t) => {
  const first = scratch(t), root = first.repo('repo'), side = first.worktree(root, 'wt');
  first.seed(root, [{ n: 1, title: 'saved before', id: '7' }]);
  const s = first.clear(root);
  s.seed(side, [{ n: 3, title: 'worktree row', state: 'backlog' }]);
  s.create(root, 'T-1 [P2] saved before');
  assert.deepEqual(rows(s, root).map((r) => [r.n, r.title]), [[1, 'saved before'], [3, 'worktree row']]);
});

test('a split store that was itself started from the predecessor does not bring finished tasks back', (t) => {
  const first = scratch(t), root = first.repo('repo'), side = first.worktree(root, 'wt');
  first.seed(side, [{ n: 1, title: 'finished since', id: '7' }]);
  first.seed(root, [{ n: 2, title: 'only in root', id: '8' }]);
  const s = first.clear(root);
  s.seed(side, [{ n: 5, title: 'renamed and finished', id: '1', state: 'done' }], { from: SID });
  s.create(root, 'T-2 [P2] only in root');
  assert.deepEqual(rows(s, root).map((r) => [r.n, r.title, r.state]), [[2, 'only in root', 'window'], [5, 'renamed and finished', 'done']]);
});

test('a list claimed by a worktree store moves to the main checkout and outlives the worktree', (t) => {
  const s = scratch(t), root = s.repo('repo'), side = s.worktree(root, 'wt');
  s.seed(side, [{ n: 1, title: 'one', id: '1', createdBy: SID }]);
  s.addNative({ id: '1', subject: 'T-1 [P2] one' });
  const claim = path.join(s.native, '.anti-hall-owner');
  fs.writeFileSync(claim, s.storePath(side));
  for (let n = 2; n <= 8; n++) s.make(root, 'T-' + n + ' [P2] made ' + n, String(n + 20));
  assert.equal(fs.readFileSync(claim, 'utf8'), s.storePath(root));
  fs.renameSync(side, side + '-gone');
  s.make(root, 'T-9 [P2] later', '40');
  assert.deepEqual(rows(s, root).map((r) => r.n), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
});

test('a session that starts in the home goes on in the first repository', (t) => {
  const s = scratch(t), root = s.repo('repo');
  s.create(s.home, 'T-1 [P1] from home');
  s.create(root, 'T-2 [P1] from the repository');
  s.create(s.home, 'T-3 [P1] from home again');
  assert.deepEqual(rows(s, root).map((r) => r.n), [1, 2, 3]);
});

const big = (k, state, n = 700) => Array.from({ length: n }, (_, i) => ({ n: i + 1, title: k + ' ' + i + ' ' + 'y'.repeat(120), state }));

test('a merge never costs a later save: finished rows are left out first', (t) => {
  const m = merged(t, big('m', 'done'), [...big('w', 'done'), { n: 900, title: 'still open', state: 'backlog' }]);
  assert.ok(rows(m.s, m.root).some((r) => r.title === 'still open'));
  assert.ok(!rows(m.s, m.root).some((r) => r.title.startsWith('w ')));
  for (let i = 1; i <= 7; i++) assert.notEqual(m.s.create(m.root, 'T-' + (5000 + i) + ' [P2] n' + i).id, null);
});

test('a store too big to merge, or unreadable, stays apart and is told once', (t) => {
  const s = scratch(t), root = s.repo('repo'), side = s.worktree(root, 'wt'), broken = s.worktree(root, 'broken');
  s.seed(root, big('m', 'done'));
  s.seed(side, big('w', 'backlog'));
  s.seed(broken, []);
  fs.writeFileSync(s.storePath(broken), '{bad');
  const first = s.create(root, 'T-5001 [P2] a');
  assert.notEqual(first.id, null);
  assert.match(first.out, /too big to merge/);
  assert.match(first.out, /cannot be read/);
  assert.ok(first.out.includes(s.storePath(side)));
  assert.doesNotMatch(s.create(root, 'T-5002 [P2] b').out, /too big to merge|cannot be read/);
  s.seed(broken, [{ n: 1000, title: 'repaired', state: 'backlog' }]);
  s.create(root, 'T-5003 [P2] c');
  assert.ok(rows(s, root).some((r) => r.title === 'repaired'), 'merged once it can be read');
});

test('a task whose record could not be put back into the list can still be closed', (t) => {
  const s = scratch(t), root = s.repo('repo');
  s.seed(root, [{ n: 6, title: 'gone', id: '6', state: 'window', createdBy: SID }]);
  s.addNative({ id: '1', subject: 'T-1 [P2] one' });
  assert.match(s.update(root, { taskId: '6', status: 'completed' }), /T-6 had left the list/);
  assert.equal(rows(s, root).find((r) => r.n === 6).state, 'done');
  s.seed(root, [{ n: 6, title: 'gone', id: '6', createdBy: SID }, { n: 7, title: 'other', id: '6', createdBy: SID }]);
  assert.match(s.update(root, { taskId: '6', status: 'completed' }), /more than one saved task/);
  assert.ok(rows(s, root).filter((r) => r.id === '6').every((r) => r.state === 'window'));
});

test('many worktrees cost a call nothing once they were looked through', (t) => {
  const calls = (worktrees) => {
    const s = scratch(t), root = s.repo('repo'), f = s.ctx.ah.fs, real = { ...f };
    for (let i = 0; i < worktrees; i++) s.worktree(root, 'w' + i);
    s.create(root, 'T-1 [P1] a');
    let n = 0;
    for (const k of Object.keys(f)) f[k] = (...a) => { n++; return real[k](...a); };
    s.run(root, 'PreToolUse', 'TaskCreate', { subject: 'T-50 [P1] c', description: 'd' });
    s.run(root, 'PreToolUse', 'TaskCreate', { subject: 'no format', description: 'd' });
    return n;
  };
  assert.equal(calls(64), calls(0));
});

// Random split stores (archived, renamed, id-less, finished and equally named rows, a reused id, live and archived records), then calls,
// then a clear. `task` marks which real task a row stands for; the rules under test never read it.
test('random split stores: no open task disappears or closes', (t) => {
  const from = Number(process.env.AH_MERGE_SEED || 1), runs = Number(process.env.AH_MERGE_RUNS || 25); // more by hand: AH_MERGE_RUNS=1000
  for (let seed = from; seed < from + runs; seed++) {
    let x = seed * 7919;
    const rnd = () => { x = (x * 1103515245 + 12345) & 0x7fffffff; return x / 0x7fffffff; };
    const pick = (a) => a[Math.floor(rnd() * a.length)];
    const s = scratch(t, { firstId: 500 }), main = s.repo('repo'), roots = [main, s.worktree(main, 'wt'), s.home], stores = roots.map(() => []);
    const must = new Set();
    const titles = [];
    let count = 3 + Math.floor(rnd() * 9);
    for (let k = 1; k <= count; k++) {
      const id = rnd() < 0.7 ? String(k) : '', live = id !== '' && rnd() < 0.4, title = titles[k] = 'job ' + k + ' of the export', n = k;
      let open = false, closed = false, kept = false;
      roots.forEach((root, i) => {
        if (rnd() < 0.4 && !(i === 2 && !open && !closed)) return;
        const state = pick(['window', 'backlog', 'backlog', 'blocked', 'done', 'dropped']), done = state === 'done' || state === 'dropped';
        const own = id !== '' && rnd() < 0.8 ? id : '';
        const row = { n: own && rnd() < 0.2 ? n + 40 : n, p: 1 + (k % 3), title: own && rnd() < 0.2 ? title + ', renamed' : title, state, id: own, task: k };
        if (rnd() < 0.5) row.createdBy = SID;
        if (own && !live && !done && !kept && rnd() < 0.4) { s.keep(root, own); kept = true; }
        if (rnd() < 0.2) stores[i].push({ ...row, id: own || '999', state: 'dropped', archived: true, task: 0 });
        stores[i].push(row);
        if (done) closed = true; else open = true;
      });
      if (live) s.addNative({ id, subject: 'T-' + n + ' [P' + (1 + (k % 3)) + '] ' + title });
      if (open && (!closed || live || kept)) must.add(k);
    }
    // the same words twice in one store, and one id used for two tasks
    const at = Math.floor(rnd() * 3), a = ++count, b = ++count;
    stores[at].push({ n: 70, title: 'Run tests', state: 'backlog', task: a }, { n: 71, title: 'Run tests', state: 'backlog', task: b });
    const c = ++count, d = ++count;
    stores[0].push({ n: 80, title: 'rotate the keys', id: '300', state: pick(['window', 'backlog']), createdBy: SID, task: c });
    stores[1].push({ n: 81, title: 'write the readme', id: '300', state: pick(['window', 'backlog', 'blocked']), createdBy: SID, task: d });
    if (rnd() < 0.3) s.addNative({ id: '300', subject: pick(['T-80 [P2] rotate the keys', 'T-81 [P2] write the readme']) });
    [titles[a], titles[b], titles[c], titles[d]] = ['?', '?', 'rotate the keys', 'write the readme'];
    [a, b, c, d].forEach((k) => must.add(k));
    // two tasks without ids under one number, never in the same store: known by number and title, so one row each, and closed when one is
    const once = [];
    for (let i = 0; i < 3; i++) {
      const alone = Math.floor(rnd() * 3), pair = [++count, ++count], open = [false, false], closed = [false, false];
      roots.forEach((root, r) => {
        if (rnd() < 0.2) return;
        const w = r === alone ? 0 : 1, state = pick(['window', 'backlog', 'blocked', 'done']);
        if (state === 'done') closed[w] = true; else open[w] = true;
        stores[r].push({ n: 60 + i, title: (titles[pair[w]] = 'pair ' + i + ' ' + w), state, task: pair[w] });
      });
      pair.forEach((k, w) => { titles[k] = 'pair ' + i + ' ' + w; once.push(k); if (open[w] && !closed[w]) must.add(k); });
    }
    // rows of another session's store, two of one title
    const other = { title: 'Run tests', state: 'backlog', recoveryStore: '/old/store.json' };
    const rec = rnd() < 0.5 ? 1 : 2;
    stores[rec].push({ ...other, n: 60, task: -1 }, { ...other, n: 95, task: -2 });
    const dropped = new Set();
    roots.forEach((r, i) => { if (i === 0 && rnd() < 0.2) { stores[0].forEach((r0) => { if (r0.task) dropped.add(r0.task); }); stores[0] = []; return; } s.seed(r, stores[i]); });
    // without the main store a task may have lost its only open row, or its only finished one
    for (const k of dropped) {
      const left = [...stores[1], ...stores[2]].filter((r) => r.task === k), isOpen = (r) => ['window', 'backlog', 'blocked'].includes(r.state);
      if (left.length > 0 && left.every(isOpen)) must.add(k); else must.delete(k);
    }
    const shut = once.filter((k) => stores.flat().some((r) => r.task === k && r.state === 'done'));
    let bytes;
    const check = (when) => {
      const st = s.store(main).tasks.filter((r) => !r.archived);
      for (const k of must) {
        const mine = st.filter((r) => r.task === k || r.title.startsWith(titles[k]));
        assert.ok(mine.some((r) => ['window', 'backlog', 'blocked'].includes(r.state)), JSON.stringify({ seed, when, k, mine, stores, live: s.natives().map((r) => r.subject) }));
      }
      for (const k of once) assert.ok(st.filter((r) => r.title === titles[k] && ['window', 'backlog', 'blocked'].includes(r.state)).length <= (shut.includes(k) ? 0 : 1), JSON.stringify({ seed, when, twice: titles[k], stores, st }));
      assert.equal(st.filter((r) => r.recoveryStore).length, 2, 'both rows of the other session, seed ' + seed);
      const ids = st.map((r) => r.id).filter(Boolean), ns = st.map((r) => r.n);
      assert.equal(new Set(ids).size, ids.length, 'one row per id, seed ' + seed);
      assert.equal(new Set(ns).size, ns.length, 'one row per number, seed ' + seed + JSON.stringify(st));
    };
    for (let i = 0; i < 4; i++) { s.make(pick([main, roots[1]]), 'T-' + (900 + i) + ' [P' + pick([0, 1, 2]) + '] later ' + i, String(500 + i)); check('call ' + i); }
    // an older engine writes to a split store after it was merged
    const late = roots[1], k = ++count;
    titles[k] = 'late row';
    s.seed(late, [...stores[1], { n: 60, title: 'late row', state: 'backlog', task: k }]);
    must.add(k);
    s.make(late, 'T-910 [P1] later 10', '510');
    check('after a changed store');
    bytes = [roots[1], roots[2]].map((r) => fs.readFileSync(s.storePath(r), 'utf8'));
    s.update(main, { taskId: '500', status: 'completed' });
    check('after a close');
    assert.deepEqual([roots[1], roots[2]].map((r) => fs.readFileSync(s.storePath(r), 'utf8')), bytes);
    const open = s.store(main).tasks.filter((r) => !r.archived && ['window', 'backlog', 'blocked'].includes(r.state)).map((r) => r.title).sort();
    const next = s.clear(main);
    next.create(main, 'T-990 [P1] after the clear');
    assert.deepEqual(next.store(main).tasks.map((r) => r.title).filter((x) => x !== 'after the clear').sort(), open, 'after a clear, seed ' + seed);
    s.remove();
  }
});
