'use strict';
// T-1170: what a refused TaskCreate/TaskUpdate is told. tasklist-hygiene.js with the shipped config over an in-memory host.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');
const { libObject } = require('./support/engine-host.js');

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
      fs: { kind: (p) => (p in files ? 'file' : null), size: (p) => (p in files ? files[p].length : null), readText: (p) => (p in files ? files[p] : null), readdir: () => null, mtimeMs: () => null, realpath: (p) => p, isDir: () => false },
      path: { resolve: (a, b) => path.resolve(a, b) },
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
      isOpen: (t) => t.status !== 'completed', coverRows: () => [], storeDirs: () => [],
    },
    ho: { sanitize: (s) => s },
  });
  vm.runInContext(libObject('lib/60-guards.js', 'taskStore'), ctx);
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

test('2b: in a resumed session a new title is told a free number, and the exact saved title is the saved task', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window' })], { resumed: true });
  const r = h.create('Carry on with the work');
  assert.equal(told(r), 'T-4 [P1] Carry on with the work');
  assert.equal(h.create('Ship the report'), null, 'the exact saved title is the saved task itself');
});

test('2c: refused creates of one batch are told different numbers on every suggestion path, and a refused create is not saved', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window' })], { resumed: true });
  assert.deepEqual(['new work', 'more work'].map((x) => told(h.create(x))), ['T-4 [P1] new work', 'T-5 [P1] more work']);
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
  assert.equal(told(context().create('[P0] T-54: rotate keys')), 'T-54 [P0] rotate keys');
});

test('2b: a rename keeps the priority and title it asks for, not the saved row\'s', () => {
  const h = context();
  h.seed('s1', [row(5, 'Foo', { state: 'window', id: '1' })]);
  h.ctx.liveTasks = [{ id: '1', content: 'T-5 [P2] Foo', status: 'pending', owner: '' }];
  assert.equal(told(h.rename('1', '[P0] foo')), 'T-5 [P0] foo');
});

test('2c: a carried id is told once, and an automatic number steps over it', () => {
  const h = context();
  h.seed('s1', [row(53, 'Old')]);
  assert.equal(told(h.create('[P0] T-54 X')), 'T-54 [P0] X');
  assert.equal(told(h.create('Y')), 'T-55 [P1] Y');
  assert.equal(told(h.create('[P0] T-54 Z')), 'T-56 [P0] Z');
});

test('2e: a row the predecessor never loaded is imported as backlog; a loaded open one is named in the note', () => {
  const h = context();
  h.files[cfg['codex_handover.state_dir'] + '/' + cfg['codex_handover.resume_state_prefix'] + 's1.json'] = JSON.stringify({ handoverFile: '/r/h/old/HANDOVER.md' });
  h.seed('old', [row(1, 'Loaded open', { state: 'window', id: '11' }), row(2, 'Never loaded', { state: 'window' })]);
  const r = h.create('T-9 [P1] new work');
  assert.ok(r.notice.includes('T-1 [P2] Loaded open') && !r.notice.includes('Never loaded'), r.notice);
  assert.deepEqual(h.saved('s1').tasks.map((t) => [t.n, t.state]), [[1, 'backlog'], [2, 'backlog'], [9, 'window']]);
  const dup = h.create('T-2 [P1] something else');
  assert.ok(dup.what, 'a duplicate number stays refused');
});

// The whole refusal as the agent reads it, through the shipped text.message and a session id of the real length.
function rendered(h, subject) {
  const core = fs.readFileSync(path.join(ENGINE, 'logic/lib/00-core.js'), 'utf8'), start = core.indexOf('var text = {');
  vm.runInContext(core.slice(start, core.indexOf('\n};\n', start) + 4), h.ctx);
  h.ctx.tk.refusedClear = () => {};
  h.ctx.tk.refusedSet = () => {};
  h.ctx.dord = { view: () => {} }; // the first sight of the list (T-1180) is another file's job
  const sid = '0a1b2c3d-1111-2222-3333-444455556666';
  const r = h.ctx.decide({ tool_name: 'TaskCreate', tool_input: { subject }, session_id: sid, transcript_path: '/t', cwd: '/r' }, null, 'PreToolUse');
  return JSON.parse(r.exact.out).reason;
}
const hygiene = (h) => { h.ctx.ah.settings.enum = () => 'advisory'; h.ctx.ah.settings.skipped = () => false; return h; };

test('the rendered refusal of a long title holds the whole command', () => {
  const h = hygiene(context());
  const reason = rendered(h, 'Investigate why the nightly import job writes duplicate rows into the ledger table');
  assert.match(reason, /TaskCreate subject="T-1 \[P1\] [^"]+", rest in description/);
  assert.ok(reason.includes('(max ' + SUBJECT_MAX + ' characters)'), 'the limit is named: ' + reason);
  assert.ok(Object.values(h.files).some((f) => f.includes('into the ledger table')), 'the whole title is saved');
});

test('the rendered refusal of a reworded saved task holds the saved subject, also a long one', () => {
  const h = hygiene(context());
  const title = 'Rebuild the settlement report exporter for the new tax';
  h.seed('0a1b2c3d-1111-2222-3333-444455556666', [row(3, title, { state: 'window' })], { resumed: true });
  assert.ok(rendered(h, 'T-3 carry on').includes('TaskCreate subject="T-3 [P2] ' + title + '"'));
});

test('T-1170: an exact saved title is accepted, and the task it makes takes the saved number and priority', () => {
  const h = context();
  h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: true });
  h.seed('s1', [row(7, 'Fix login', { p: 0 }), row(9, 'Other')], { resumed: true });
  const p = (id, subject) => ({ session_id: 's1', transcript_path: '/t', cwd: '/r', tool_response: { task: { id, subject } } });
  const load = (id, subject) => {
    const r = h.create(subject);
    assert.ok(r === null || !!r.notice, subject + ': ' + JSON.stringify(r));
    h.ctx.liveTasks = h.ctx.liveTasks.concat([{ id, content: subject, status: 'pending' }]);
    h.ctx.twPost(p(id, subject), 'TaskCreate', { subject }, []);
  };
  load('1', 'Fix login');
  load('2', 'Other');
  const rows = h.saved('s1').tasks;
  assert.deepEqual(rows.map((r) => [r.n, r.p, r.title, r.id]).sort(), [[7, 0, 'Fix login', '1'], [9, 2, 'Other', '2']]);
  // the loaded tasks are the rows: nothing is left to load, and a new task is judged like after any full resume
  assert.equal(told(h.create('Something new')), 'T-10 [P1] Something new');
  h.ctx.liveTasks[0].status = 'completed';
  h.ctx.twPost(p('1', 'Fix login'), 'TaskUpdate', { taskId: '1', status: 'completed' }, []);
  assert.equal(h.saved('s1').tasks.find((r) => r.n === 7).state, cfg['task_window.states'].done);
});

test('T-1170: a title that is not exactly one saved row is still told the form', () => {
  const h = context();
  h.seed('s1', [row(7, 'Fix login'), row(8, 'Twice'), row(9, 'Twice'), row(11, 'Old', { state: 'done' })]);
  for (const subject of ['Fix  login', 'fix login', 'Twice', 'Old', 'Fix logins']) assert.ok(h.create(subject).instead, subject);
});

test('T-1170: a task held under its bare title is never projected out of the native list', () => {
  const h = context();
  let request = null;
  h.ctx.ahHost.tasksProjectNative = (home, sid, rel, json) => { request = JSON.parse(json); return JSON.stringify({ ok: true }); };
  const mine = { id: '1', createdBy: 's1', p: 2, state: 'window' };
  h.seed('s1', [row(1, 'Low one', mine)]);
  const urgent = [2, 3, 4, 5, 6].map((n) => ({ id: String(n), content: `T-${n} [P0] urgent ${n}`, status: 'pending' }));
  h.ctx.liveTasks = [{ id: '1', content: 'Low one', status: 'pending' }, ...urgent];
  h.ctx.twPost({ session_id: 's1', transcript_path: '/t', cwd: '/r' }, 'TaskUpdate', { taskId: '2' }, []);
  assert.equal(h.saved('s1').tasks.find((r) => r.n === 1).state, cfg['task_window.states'].backlog, 'ranked out of the window');
  assert.deepEqual([...request.remove, ...request.restore].filter((r) => r.id === '1'), []);
  assert.equal(h.ctx.liveTasks[0].content, 'Low one', 'the reader\'s rows are not rewritten');
});

// T-1184: a session without a native list yet is read from its transcript, where a create without a result stands under its tool call id.
const PENDING = 'toolu_01abc';
const post = (h, tool, input, id) => {
  const notices = [];
  const next = h.ctx.twPost({ session_id: 's1', transcript_path: '/t', cwd: '/r', tool_response: id ? { task: { id, subject: input.subject } } : undefined }, tool, input, notices);
  return { next, notices };
};
const INDEX = 'T-∞ Backlog: 1 more (1 P1) · next: none · run /anti-hall:tasks-reconcile';

test('T-1184: a pending create is not a task: a backlog line does not meet itself, a real second one is still refused', () => {
  const h = context();
  h.ctx.liveTasks = [{ id: PENDING, content: INDEX, status: 'pending' }];
  assert.equal(h.create(INDEX), null);
  h.ctx.liveTasks = [{ id: '8', content: INDEX, status: 'pending' }];
  assert.ok(h.create(INDEX).what.includes('8'));
});

test('T-1184: the first creates of a session bind no saved row to a tool call id, and the first task is proven as created here', () => {
  const h = context();
  h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: true });
  h.seed('s1', [row(3, 'Ship', { state: 'window' }), row(4, 'Dock', { state: 'window' })], { resumed: true });
  const batch = ['T-3 [P2] Ship', 'T-4 [P2] Dock', 'T-9 [P1] New'];
  h.ctx.liveTasks = batch.map((content, i) => ({ id: PENDING + i, content, status: 'pending' }));
  for (const subject of batch) assert.equal(h.create(subject), null, 'one message loads the saved tasks and adds one: ' + subject);
  assert.deepEqual(h.saved('s1').tasks.map((t) => t.id), ['', '', '']);
  assert.equal(h.saved('s1').resumed, true, 'loaded only when the tasks are really in the list');
  h.ctx.liveTasks = [{ id: '1', content: batch[0], status: 'pending' }];
  post(h, 'TaskCreate', { subject: batch[0] }, '1');
  assert.equal(h.saved('s1').tasks[0].createdBy, 's1');
});

test('T-1206: a new task before any saved one is loaded goes through, with the saved one named', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship', { state: 'window' })], { resumed: true });
  h.ctx.liveTasks = [{ id: PENDING, content: 'T-9 [P1] New', status: 'pending' }];
  assert.ok(h.create('T-9 [P1] New').notice.includes('T-3 [P2] Ship'));
});

test('T-1184: a saved row that carries a tool call id can be created and survives a resume; a native id is still a saved record', () => {
  const h = context();
  h.seed('s1', [row(5, 'Stuck', { state: 'window', id: PENDING }), row(6, 'Real', { state: 'window', id: '7' })]);
  assert.equal(h.create('T-5 [P2] Stuck'), null);
  assert.ok(h.create('T-6 [P2] Real').what);
  const r = context();
  r.files[cfg['codex_handover.state_dir'] + '/' + cfg['codex_handover.resume_state_prefix'] + 's1.json'] = JSON.stringify({ handoverFile: '/r/h/old/HANDOVER.md' });
  r.seed('old', [row(5, 'Stuck', { state: 'window', id: PENDING, reservedAt: 1, reservedBy: 'old' })]);
  assert.equal(r.create('T-9 [P1] New'), null);
  assert.deepEqual(r.saved('s1').tasks.map((t) => [t.n, t.state]), [[5, 'backlog'], [9, 'window']]);
});

test('T-1184: the length limit spares the backlog line and a saved title being loaded, never a new long title', () => {
  const h = context();
  const p = (subject) => ({ session_id: 's1', transcript_path: '/t', cwd: '/r', tool_input: { subject } });
  const sub = (tool, subject, pre) => h.ctx.thBreach(p(subject), tool, pre).sub;
  const long = 'Rebuild the settlement report exporter for the new tax rules of the coming year and its archive';
  const saved = 'T-3 [P2] ' + long, fresh = 'T-9 [P1] ' + long + ' too';
  h.seed('s1', [row(3, long)]);
  for (const pre of [true, false]) {
    assert.equal(sub('TaskCreate', INDEX + ' '.repeat(SUBJECT_MAX), pre), null);
    assert.equal(sub('TaskUpdate', INDEX + ' '.repeat(SUBJECT_MAX), pre), null);
  }
  assert.equal(sub('TaskCreate', saved, true), null, 'also with taskListEnforce = block, which judges the length before the load order');
  assert.equal(sub('TaskCreate', long, true), null, 'the bare saved title');
  assert.ok(sub('TaskCreate', fresh, true) > SUBJECT_MAX);
  assert.ok(sub('TaskCreate', 'T-3 [P2] ' + long + ' reworded', true) > SUBJECT_MAX);
  assert.equal(h.create(saved), null);
  assert.equal(h.create(fresh), null);
  assert.equal(sub('TaskCreate', saved, false), null);
  assert.ok(sub('TaskCreate', fresh, false) > SUBJECT_MAX, 'the row a new task just made is not a saved one');
});

test('T-1184: a second backlog line is refused with nothing to do while the guard keeps the first, else with the update', () => {
  const h = context();
  h.seed('s1', [row(7, 'Later')]);
  const kept = h.ctx.twBacklogLine(h.saved('s1'), {});
  h.ctx.liveTasks = [{ id: '8', content: kept, status: 'pending' }];
  const r = h.create('T-∞ Backlog: my own words');
  assert.ok(r.instead.startsWith(cfg['task_window.instead_backlog_kept'] + ' '), r.instead);
  assert.ok(r.what.includes('8'));
  h.ctx.liveTasks = [{ id: '8', content: INDEX, status: 'pending' }];
  assert.ok(h.create(kept).instead.includes('taskId=8'));
});

test('T-1184: the backlog line counts what the list does not show: a visible blocked task is only named as blocked', () => {
  const h = context();
  const st = { tasks: [row(1, 'Seen', { state: 'blocked', id: '1' }), row(2, 'Gone', { state: 'blocked' }), row(3, 'Later')] };
  assert.match(h.ctx.twBacklogLine(st, { 1: true }), /^T-∞ Backlog: 2 more \(2 P2\) · 2 blocked · next: T-3 /);
  assert.match(h.ctx.twBacklogLine(st, {}), /^T-∞ Backlog: 3 more /);
  // only a visible blocked task waits: there is no line to write
  let request = null;
  h.ctx.ahHost.tasksProjectNative = (home, sid, rel, json) => { request = JSON.parse(json); return JSON.stringify({ ok: true }); };
  h.seed('s1', [row(1, 'Seen', { state: 'blocked', id: '1' })]);
  h.ctx.liveTasks = [{ id: '1', content: 'T-1 [P2] Seen', status: 'pending', owner: '' }];
  post(h, 'TaskUpdate', { taskId: '1' });
  assert.equal(request.backlog, null);
});

test('T-1184: a finished task orders the next saved one only when a slot is really free and a create can load it', () => {
  const free = (n, tasks) => {
    const h = context();
    h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: true });
    const busy = Array.from({ length: n }, (_, i) => i + 1);
    h.seed('s1', busy.map((k) => row(k, 'Busy ' + k, { state: 'window', id: String(k), createdBy: 's1' })).concat(tasks));
    h.ctx.liveTasks = busy.map((k) => ({ id: String(k), content: `T-${k} [P2] Busy ${k}`, status: k === n ? 'completed' : 'in_progress' }));
    return post(h, 'TaskUpdate', { taskId: String(n), status: 'completed' }).next;
  };
  assert.equal(free(6, [row(20, 'Next')]), '', 'six in work, one done: the window is still full');
  assert.equal(free(5, [row(20, 'Next')]), 'T-20 [P2] Next');
  assert.equal(free(5, [row(20, 'Archived', { id: '40', createdBy: 'other' })]), '', 'a create of it would be refused');
});

test('T-1184: a create of a task the window moved out is told that it comes back; another saved record is still to be recovered', () => {
  const h = context();
  h.seed('s1', [row(7, 'Mine', { id: '5', createdBy: 's1' }), row(8, 'Other', { id: '6' })]);
  assert.ok(h.create('T-7 [P2] Mine').instead.includes('comes back by itself'));
  assert.ok(h.create('T-8 [P2] Other').instead.includes(cfg['task_window.reconcile_skill']));
});

test('T-1206: the note of a resumed list names every saved subject', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship', { state: 'window' }), row(12, 'Dock', { state: 'window' })], { resumed: true });
  assert.match(h.create('T-20 [P1] New').notice, /2 saved task.*"T-3 \[P2\] Ship" \| "T-12 \[P2\] Dock"/);
});

test('T-1184: a higher saved task is ordered by its create, never while a saved one is being loaded', () => {
  const h = context();
  h.seed('s1', [row(8, 'Urgent', { p: 0 }), row(9, 'Calm')]);
  assert.equal(h.create('T-9 [P2] Calm'), null);
  assert.ok(h.create('T-20 [P2] New').notice.includes('TaskCreate subject="T-8 [P0] Urgent"'));
  // T-1206: it enters by itself only while some slot can be taken; five busy tasks leave none
  const busy = (ks) => {
    const own = context();
    own.seed('s1', [row(8, 'Urgent', { p: 0, id: '4', createdBy: 's1' })]);
    own.ctx.liveTasks = ks.map((k) => ({ id: String(k), content: `T-${k} [P0] Busy ${k}`, status: 'in_progress' }));
    return own.create('T-20 [P2] New').notice;
  };
  assert.ok(busy([1, 2, 3, 5]).includes(cfg['task_window.instead_order']), 'a task of this session enters by itself');
  assert.ok(busy([1, 2, 3, 5, 6]).includes('T-8 waits for a free slot'), 'no slot to take');
});

test('T-1184: a saved create says when it will take the place of a listed task', () => {
  const full = (p) => {
    const h = context();
    h.seed('s1', [1, 2, 3, 4, 5].map((k) => row(k, 'Task ' + k, { state: 'window', id: String(k), createdBy: 's1' })));
    h.ctx.liveTasks = [1, 2, 3, 4, 5].map((k) => ({ id: String(k), content: `T-${k} [P2] Task ${k}`, status: 'pending', owner: '' }));
    return h.create(`T-20 [P${p}] New`).notice;
  };
  assert.ok(full(1).includes(cfg['task_window.full_displaces']));
  assert.ok(!full(3).includes(cfg['task_window.full_displaces']));
});

// One PostToolUse of the whole check with the shipped renderer: what the agent reads.
function read(h, tool, input, id) {
  rendered(hygiene(h), 'x'); // loads the shipped text.message into the context
  const seen = h.ctx.toldKinds || (h.ctx.toldKinds = {});
  h.ctx.dord = { view: () => {}, on: () => false };
  h.ctx.adv = { decide: (kind, sid, content) => ({ emit: seen[kind] !== content, kind, content }), commit: (d) => { seen[d.kind] = d.content; } };
  const r = h.ctx.decide({ tool_name: tool, tool_input: input, tool_response: id ? { task: { id, subject: input.subject } } : undefined, session_id: 's1', transcript_path: '/t', cwd: '/r' }, null, 'PostToolUse');
  return r === 'allow' ? '' : JSON.parse(r.advisory).hookSpecificOutput.additionalContext;
}

test('T-1184: a list of another store is told once with an action; a failed projection is told each time', () => {
  const h = context();
  h.seed('s1', [row(1, 'Seen', { state: 'window', id: '1' })]);
  h.ctx.liveTasks = [{ id: '1', content: 'T-1 [P2] Seen', status: 'pending', owner: '' }];
  h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: false, foreign_store: true });
  const first = read(h, 'TaskUpdate', { taskId: '1' });
  assert.ok(first.includes('belongs to another project store') && first.includes(cfg['task_window.instead_projection_foreign']), first);
  assert.equal(first.split('\n').length, 2);
  assert.equal(read(h, 'TaskUpdate', { taskId: '1' }), '');
  h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: false });
  for (let i = 0; i < 2; i++) assert.ok(read(h, 'TaskUpdate', { taskId: '1' }).includes('native window update'));
});

test('T-1184: a task the full window moved out is named with the id that no longer answers', () => {
  const h = context();
  h.seed('s1', [1, 2, 3, 4, 5, 6].map((k) => row(k, 'Task ' + k, { state: 'window', id: String(k), createdBy: 's1' })));
  h.ctx.liveTasks = [1, 2, 3, 4, 5, 6].map((k) => ({ id: String(k), content: `T-${k} [P2] Task ${k}`, status: 'pending', owner: '' }));
  h.ctx.ahHost.tasksProjectNative = (home, sid, rel, json) => JSON.stringify({ ok: true, removed: JSON.parse(json).remove.map((r) => r.id) });
  const out = read(h, 'TaskUpdate', { taskId: '1' });
  assert.ok(out.includes('T-6 (id 6)') && out.includes(cfg['task_window.instead_moved']), out);
  h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: true, removed: [] });
  assert.equal(read(h, 'TaskUpdate', { taskId: '1' }), '', 'nothing moved, nothing told');
});

test('T-1184: a cut title leaves no open bracket and no dangling separator', () => {
  const h = context();
  assert.equal(told(h.create('[P1] T-10 Build plan for the app and several phones (ONE.md, TWO.md)')), 'T-10 [P1] Build plan for the app and several phones');
  assert.ok(told(h.create('[P1] T-11 Build plan (first draft) for the app and several new phones, tablets')).includes('(first draft)'), 'a closed bracket stays');
  assert.equal(told(h.create('[P1] T-13 Build plan for the app and the phones, (ONE.md, TWO.md)')), 'T-13 [P1] Build plan for the app and the phones');
  assert.notEqual(told(h.create('[P1] T-12 (' + 'x'.repeat(90))), 'T-12 [P1] ', 'never an empty title');
});

test('T-1184: seven creates of saved tasks in one message all pass, also over call ids an older engine stored; a refused one leaves nothing', () => {
  const numbers = [1, 2, 3, 4, 5, 6, 7], subjects = numbers.map((n) => `T-${n} [P2] Saved ${n}`);
  for (const stored of ['', PENDING]) {
    const h = context();
    h.seed('s1', numbers.map((n) => row(n, 'Saved ' + n, { state: n <= 5 ? 'window' : 'backlog', id: stored && stored + n })), { resumed: true });
    // the transcript already shows all seven calls, and an eighth that is refused
    h.ctx.liveTasks = subjects.concat('T-3 [P2] Reworded').map((content, i) => ({ id: PENDING + i, content, status: 'pending' }));
    assert.ok(h.create('T-3 [P2] Reworded').what, 'a reworded title is still refused');
    assert.deepEqual(h.saved('s1').tasks.map((t) => [t.n, t.title]), numbers.map((n) => [n, 'Saved ' + n]), 'no row added or renamed');
    assert.ok(h.saved('s1').tasks.every((t) => !String(t.id).startsWith('toolu_') && !t.reservedAt));
    for (const s of subjects) {
      const r = h.create(s);
      assert.ok(r === null || r.notice, s + ': ' + JSON.stringify(r));
      // the first create makes the native list: the six others are judged against it, no longer against the transcript
      if (s === subjects[0]) h.ctx.liveTasks = [{ id: '1', content: s, status: 'pending', owner: '' }];
    }
    assert.deepEqual(h.saved('s1').tasks.map((t) => t.id), ['1', '', '', '', '', '', '']);
  }
});

const saved = (n, title) => `T-${n} [P2] ${title}`;

test('T-1184: a saved row that alone holds the number is named first, the free number second, and both are accepted', () => {
  for (const state of ['backlog', 'blocked', 'window']) {
    const h = context();
    h.seed('s1', [row(3, 'Ship the report', { state })], { resumed: state !== 'window' });
    const r = h.create('T-3 [P1] Report shipping, reworded');
    const subjects = [...r.instead.matchAll(/subject="([^"]*)"/g)].map((m) => m[1]);
    assert.deepEqual(subjects, [saved(3, 'Ship the report'), 'T-4 [P1] Report shipping, reworded'], state + ': ' + r.instead);
    assert.ok(r.instead.indexOf('create it with exactly this subject') < r.instead.indexOf(subjects[0]), r.instead);
    for (const s of subjects) {
      const again = h.create(s);
      assert.ok(again === null || again.notice, state + ' ' + s + ': ' + JSON.stringify(again));
    }
  }
});

test('T-1184: a saved row with a native id gets the step its exact create is told, then the free number', () => {
  const h = context();
  h.seed('s1', [row(7, 'Mine', { id: '5', createdBy: 's1' }), row(8, 'Other', { id: '6' })]);
  const mine = h.create('T-7 [P1] reworded').instead;
  assert.ok(mine.includes('comes back by itself') && mine.includes('subject="T-9 [P1] reworded"'), mine);
  const other = h.create('T-8 [P1] reworded too').instead;
  assert.ok(other.includes(cfg['task_window.reconcile_skill']) && !other.includes('subject="T-8'), other);
});

test('T-1184: a number held by a live task with another meaning is still refused with a new number', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window', id: '1' })]);
  h.ctx.liveTasks = [{ id: '1', content: saved(3, 'Ship the report'), status: 'pending', owner: '' }];
  const r = h.create('T-3 [P1] Another thing');
  assert.ok(r.instead.includes('taskId=1') && !r.instead.includes('subject='), r.instead);
  assert.ok(r.extra[0].includes('subject="T-4 [P1] Another thing"'), r.extra[0]);
});

test('T-1184: the rendered duplicate refusal holds the saved subject and the free number whole', () => {
  const h = hygiene(context());
  const title = 'Rebuild the settlement report exporter for the new tax';
  h.seed('0a1b2c3d-1111-2222-3333-444455556666', [row(3, title)]);
  const reason = rendered(h, 'T-3 [P1] Investigate the nightly import job duplicates');
  assert.ok(reason.includes('TaskCreate subject="' + saved(3, title) + '"'), reason);
  assert.ok(reason.includes('TaskCreate subject="T-4 [P1] Investigate the nightly import job duplicates"'), reason);
});

test('T-1184: a subject without a priority tag is told the saved row of the number it carries first', () => {
  const h = context();
  h.seed('s1', [row(3, 'Ship the report', { state: 'window' }), row(9, 'Dock the ship', { state: 'window' })], { resumed: true });
  for (const subject of ['T-9 Dock the boat', '[P1] T-9 Dock the boat']) {
    const r = h.create(subject);
    assert.equal(told(r), saved(9, 'Dock the ship'), subject + ': ' + r.instead);
    assert.ok(r.instead.includes('T-10 [P1] Dock the boat'), 'asked again, the same number: ' + r.instead);
  }
  assert.equal(h.create(saved(9, 'Dock the ship')), null);
  assert.equal(told(h.create('A new title')), 'T-11 [P1] A new title', 'T-10 was told for the boat');
});

// A workspace at /r with a git worktree below it, and another repository beside it.
const WORKTREE = '/r/.anti-hall/wt/x';
function resumedWorkspace() {
  const h = context();
  h.ctx.ah.project.repoRoot = (d) => [WORKTREE, '/other'].find((top) => d === top || d.startsWith(top + '/')) || '/r';
  h.files[cfg['codex_handover.state_dir'] + '/' + cfg['codex_handover.resume_state_prefix'] + 's1.json'] = JSON.stringify({ handoverFile: '/r/.anti-hall/handovers/d/old/HANDOVER.md' });
  h.from = (cwd, subject) => h.ctx.twPre({ session_id: 's1', transcript_path: '/t', cwd }, 'TaskCreate', { subject });
  h.stores = () => Object.keys(h.files).filter((f) => f.endsWith('/s1.json') && f.includes('/' + cfg['task_window.store_dir'].join('/') + '/')).sort();
  return h;
}
const AT_ROOT = '/r/' + cfg['task_window.store_dir'].join('/') + '/s1.json';

test('T-1184: a shell in a worktree below the resumed workspace uses the workspace store', () => {
  const h = resumedWorkspace();
  h.seed('old', [row(5, 'Saved one', { state: 'window' }), row(6, 'Saved two', { state: 'window' })]);
  assert.equal(h.from(WORKTREE, saved(5, 'Saved one')), null);
  assert.equal(h.from('/r', saved(6, 'Saved two')), null);
  assert.equal(h.from(WORKTREE, 'T-9 [P1] New'), null);
  assert.deepEqual(h.stores(), [AT_ROOT]);
  assert.deepEqual(h.saved('s1').tasks.map((t) => t.n), [5, 6, 9]);
});

test('T-1184: a list that was really not imported is still refused, from the root and from the worktree', () => {
  const h = resumedWorkspace();
  h.files['/r/.anti-hall/handovers/d/old/state.md'] = '## Task list snapshot\n| id | subject |\n| --- | --- |\n| 1 | T-1 [P1] Old work |\n';
  for (const cwd of ['/r', WORKTREE]) assert.ok(h.from(cwd, 'T-9 [P1] New').what.includes('not imported'), cwd);
  assert.deepEqual(h.stores(), []);
});

test('T-1184: a checkout that has its own store, or is not below the workspace, keeps its own', () => {
  const own = resumedWorkspace();
  const at = (top, sid) => top + '/' + cfg['task_window.store_dir'].join('/') + '/' + sid + '.json';
  own.seed('old', [row(5, 'Saved one', { state: 'window' })]);
  own.files[at(WORKTREE, 's1')] = JSON.stringify({ format: cfg['task_window.store_format'], session: 's1', tasks: [] });
  assert.equal(own.from(WORKTREE, 'T-9 [P1] New'), null);
  assert.deepEqual(own.stores(), [at(WORKTREE, 's1')]);
  const other = resumedWorkspace();
  other.seed('old', [row(5, 'Saved one', { state: 'window' })]);
  assert.equal(other.from('/other', 'T-9 [P1] New'), null);
  assert.deepEqual(other.stores(), [at('/other', 's1')]);
});

test('T-1184: a refused second backlog line says how to correct a finished task it names, and the correction holds', () => {
  const sid = '0a1b2c3d-1111-2222-3333-444455556666';
  for (const [line, step] of [[null, 'go on without it'], [INDEX, 'TaskUpdate taskId=8']]) {
    const h = hygiene(context());
    h.seed(sid, [row(7, 'Shipped already', { p: 0 }), row(9, 'Still open')]);
    const content = line || h.ctx.twBacklogLine(h.saved(sid), {});
    h.ctx.liveTasks = [{ id: '8', content, status: 'pending' }];
    const reason = rendered(h, 'T-∞ Backlog: my own words');
    const path = '/r/' + cfg['task_window.store_dir'].join('/') + '/' + sid + '.json';
    assert.ok(reason.includes(step) && reason.includes('set its row\'s state to "done" in ' + path), reason);
    const st = h.saved(sid);
    st.tasks[0].state = 'done';
    h.files[path] = JSON.stringify(st);
    h.ctx.ahHost.tasksProjectNative = () => JSON.stringify({ ok: true });
    h.ctx.twPost({ session_id: sid, transcript_path: '/t', cwd: '/r' }, 'TaskUpdate', { taskId: '8' }, []);
    assert.equal(h.saved(sid).tasks.find((r) => r.n === 7).state, 'done', 'the edit is not undone');
    assert.ok(h.ctx.twBacklogLine(h.saved(sid), {}).includes('next: T-9 '));
  }
});

test('T-1184: a create saved to the backlog says the task leaves the list and needs no second create', () => {
  const h = context();
  h.seed('s1', [1, 2, 3, 4, 5].map((k) => row(k, 'Task ' + k, { state: 'window', id: String(k), createdBy: 's1' })));
  h.ctx.liveTasks = [1, 2, 3, 4, 5].map((k) => ({ id: String(k), content: `T-${k} [P2] Task ${k}`, status: 'pending', owner: '' }));
  const notice = h.create('T-20 [P3] New').notice;
  assert.ok(notice.includes(cfg['task_window.full_waits']) && notice.includes('Do not retry it'), notice);
  assert.ok(notice.includes('active window 5/5'), notice);
});

test('T-1184: an untagged subject carrying a saved number is told that row first too', () => {
  const h = context();
  h.seed('s1', [row(9, 'Dock the ship')]);
  const r = h.create('T-9 Dock the boat');
  const subjects = [...r.instead.matchAll(/subject="([^"]*)"/g)].map((m) => m[1]);
  assert.deepEqual(subjects, [saved(9, 'Dock the ship'), 'T-10 [P1] Dock the boat'], r.instead);
  for (const s of subjects) {
    const again = h.create(s);
    assert.ok(again === null || again.notice, s + ': ' + JSON.stringify(again));
  }
  const cut = context();
  cut.seed('s1', [row(9, 'Dock the ship')]);
  const long = cut.create('T-9 Investigate why the nightly import job writes duplicate rows into the ledger table');
  assert.ok(long.instead.endsWith('"' + cfg['task_window.instead_desc']) && long.extra[0].includes('ledger table'), long.instead);
});

test('T-1184: the pair guard reads the same store as the task window, at the workspace root and from a worktree', () => {
  for (const [cwd, ownWorktreeStore] of [['/r', false], [WORKTREE, false], [WORKTREE, true]]) {
    const h = resumedWorkspace();
    h.seed('s1', [row(5, 'Parked', { state: 'backlog', owner: 'w1' })]);
    const at = (top) => top + '/' + cfg['task_window.store_dir'].join('/') + '/s1.json';
    if (ownWorktreeStore) h.files[at(WORKTREE)] = h.files[at('/r')];
    let read = null;
    h.ctx.tk.pairStoreRows = (st) => { read = st; return []; };
    h.ctx.prgIsObj = h.ctx.jx.isObj;
    vm.runInContext(fs.readFileSync(path.join(ENGINE, 'logic/task-pair-guard.js'), 'utf8'), h.ctx);
    const kinds = [];
    const kind = h.ctx.ah.fs.size;
    h.ctx.ah.fs.size = (f) => { kinds.push(f); return kind(f); };
    h.ctx.prgBacklogOwned({ session_id: 's1', cwd }, '/h');
    const want = at(ownWorktreeStore ? WORKTREE : '/r');
    assert.deepEqual(kinds, [want], cwd);
    assert.equal(h.ctx.twStorePath({ cwd }, 's1').root + '/' + h.ctx.twStorePath({ cwd }, 's1').rel, want, cwd);
    assert.equal(read.tasks[0].title, 'Parked', cwd);
  }
});
