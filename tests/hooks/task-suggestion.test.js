'use strict';
// T-1170: what a refused TaskCreate/TaskUpdate is told. tasklist-hygiene.js with the shipped config over an in-memory host.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();
const SUBJECT_MAX = 60;

function context() {
  const files = {};
  const ctx = vm.createContext({
    ah: {
      cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], home: () => '/h', clock: { now: () => 1000 }, metric() {}, commit() {}, unable() {},
      sha1: () => 'x',
      settings: {
        bool: (k) => k !== 'task_window.pair_boost_setting',
        num: (k) => (k === 'ctxbudget.set_h_task_subject' ? SUBJECT_MAX : 5),
      },
      project: { repoRoot: () => '/r' },
      fs: { kind: (p) => (p in files ? 'file' : null), size: (p) => (p in files ? files[p].length : null), readText: (p) => (p in files ? files[p] : null) },
      state: {
        readText: (r) => (r in files ? files[r] : null), writeAtomic: (r, s) => { files[r] = s; return true; },
        op: (root, _o, rel, s) => { files[root + '/' + rel] = s; return true; }, flock: () => ({}), unlock() {},
      },
      transcript: { agents: () => null, trackedAgents: () => [] },
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])) },
    ahHost: { tasksStoreSession: () => null },
    jx: { isObj: (x) => x !== null && typeof x === 'object' && !Array.isArray(x), parse: (s) => ({ v: JSON.parse(s) }), re: (k, f) => new RegExp(cfg[k], f) },
    tk: {
      oneLine: (s, m) => String(s).replace(/\s+/g, ' ').trim().slice(0, m), storeLive: () => true,
      tasksOf: () => ({ tasks: ctx.liveTasks }), statusLc: (t) => t.status, isDone: (t) => t.status === 'completed',
      isOpen: (t) => t.status !== 'completed', coverRows: () => [],
    },
    ho: { sanitize: (s) => s },
  });
  vm.runInContext(fs.readFileSync(path.join(ENGINE, 'logic/tasklist-hygiene.js'), 'utf8'), ctx);
  ctx.liveTasks = [];
  const store = (sid) => '/r/' + cfg['task_window.store_dir'].join('/') + '/' + sid + '.json';
  const seed = (sid, tasks, extra) => { files[store(sid)] = JSON.stringify(Object.assign({ format: cfg['task_window.store_format'], session: sid, tasks }, extra)); };
  const saved = (sid) => JSON.parse(files[store(sid)]);
  const p = { session_id: 's1', transcript_path: '/t', cwd: '/r' };
  const create = (subject) => ctx.twPre(p, 'TaskCreate', { subject });
  const rename = (id, subject) => ctx.twPre(p, 'TaskUpdate', { taskId: id, subject });
  return { ctx, files, seed, saved, create, rename };
}

const row = (n, title, extra) => Object.assign({ n, p: 2, title, state: 'backlog', id: '', owner: '', blockedOn: '', at: 1 }, extra);
const told = (r) => /subject="([^"]*)"/.exec(r.instead)[1];

test('2a: a long title is cut at a word end within the subject limit, and the whole title is kept', () => {
  const h = context();
  const long = 'Investigate why the nightly import job writes duplicate rows into the ledger table';
  const r = h.create(long);
  const subject = told(r);
  assert.ok(subject.length <= SUBJECT_MAX, subject);
  assert.ok(long.startsWith(subject.replace('T-1 [P1] ', '') + ' '), 'cut at a word end: ' + subject);
  assert.ok(r.instead.endsWith(cfg['task_window.instead_desc']));
  assert.ok(r.instead.length <= 115, 'the command stays visible');
  assert.ok(r.extra.join(' ').includes(long));
  assert.equal(h.create(subject), null, 'the suggested subject is accepted');
});

test('2a: a short title is not cut and nothing about the description is added', () => {
  const r = context().create('Fix login');
  assert.equal(r.instead, 'TaskCreate subject="T-1 [P1] Fix login"');
  assert.equal(r.extra.length, 0);
});

test('2b: a saved title gives back its own number and priority', () => {
  const h = context();
  h.seed('s1', [row(7, 'Fix login', { p: 0 }), row(9, 'Other')]);
  assert.equal(told(h.create('fix  Login')), 'T-7 [P0] Fix login');
  assert.equal(told(h.create('Fix logins')), 'T-10 [P1] Fix logins', 'only an exact title matches');
});

test('2b: a resumed session with saved tasks to load is told their subjects, not a new number', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window' })], { resumed: true });
  const r = h.create('Carry on with the work');
  assert.equal(told(r), 'T-3 [P2] Ship the report');
  assert.equal(told(h.create('Ship the report')), 'T-3 [P2] Ship the report');
});

test('2c: refused creates of one batch are told different numbers on every suggestion path, and a refused create is not saved', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window' })], { resumed: true });
  const drift = h.create('T-8 [P1] new work');
  assert.ok(drift.what, 'refused while the saved window is not loaded');
  assert.deepEqual(h.saved('s1').tasks.map((t) => t.n), [3]);

  const d = context();
  d.ctx.liveTasks = [{ id: '1', content: 'T-1 [P1] taken', status: 'pending', owner: '' }];
  const next = (t) => /T-(\d+) \[P1\]/.exec(d.create('T-1 [P1] ' + t).extra[0])[1];
  assert.deepEqual([next('a'), next('b')], ['2', '3']);
});

test('2d: an id behind the priority leaves the title and is kept while it is free or its own', () => {
  const h = context();
  assert.equal(told(h.create('[P0] T-54 Confidential duties')), 'T-54 [P0] Confidential duties');
  assert.equal(told(h.create('P0 T-60 rotate keys')), 'T-60 [P0] rotate keys');
  assert.equal(told(h.create('[P1] T-shirt order')), 'T-1 [P1] T-shirt order', 'a word is not an id');
  const t = context();
  t.ctx.liveTasks = [{ id: '1', content: 'T-54 [P1] taken', status: 'pending', owner: '' }, { id: '2', content: 'old', status: 'pending', owner: '' }];
  assert.equal(told(t.create('[P0] T-54 X')), 'T-55 [P0] X', 'a taken id is not kept');
  t.ctx.liveTasks = [{ id: '1', content: 'T-54 [P1] taken', status: 'pending', owner: '' }];
  assert.equal(told(t.rename('1', '[P0] T-54 X')), 'T-54 [P0] X', 'a rename keeps its own number');
});

test('2e: a row the predecessor never loaded is imported as backlog; a loaded open one is still demanded', () => {
  const h = context();
  h.files[cfg['codex_handover.state_dir'] + '/' + cfg['codex_handover.resume_state_prefix'] + 's1.json'] = JSON.stringify({ handoverFile: '/r/h/old/HANDOVER.md' });
  h.seed('old', [row(1, 'Loaded open', { state: 'window', id: '11' }), row(2, 'Never loaded', { state: 'window' })]);
  const r = h.create('T-9 [P1] new work');
  assert.ok(r.extra[0].includes('T-1 [P2] Loaded open'));
  assert.ok(!r.extra[0].includes('Never loaded'), r.extra[0]);
  assert.deepEqual(h.saved('s1').tasks.map((t) => [t.n, t.state]), [[1, 'window'], [2, 'backlog']]);
  const dup = h.create('T-2 [P1] something else');
  assert.ok(dup.what, 'a duplicate number stays refused');
});
