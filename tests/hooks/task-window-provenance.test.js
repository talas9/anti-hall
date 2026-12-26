'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

function context() {
  const states = { window: 'window', backlog: 'backlog', blocked: 'blocked', done: 'done', dropped: 'dropped' };
  const config = {
    'task_window.states': states,
    'task_window.reserve_ttl_ms': 120000,
    'task_window.subject_re': '^T-(\\d+) \\[P([0-3])\\] (.+)$',
    'taskstate.in_progress_statuses': ['in_progress'],
    'tasklist_hygiene.create_tool': 'TaskCreate',
    'task_window.store_format': 1,
    'task_window.store_dir': ['.anti-hall', 'tasks', 'store'],
    'task_window.git_layout': { worktrees_dir: 'worktrees' },
    'taskkit.git_entry': '.git',
    'task_window.title_end_re': '[\\s.,;:!?…]+$',
  };
  const ctx = {
    ah: {
      cfg: k => config[k], cfgNum: k => config[k], clock: { now: () => 200000 }, metric() {},
      settings: { num: () => 1, bool: k => k === 'task_window.priority_setting' },
      fs: { kind: () => null, size: () => null, mtimeMs: () => null, realpath: x => x }, home: () => '/h',
    },
    taskStore: { resumeRecord: () => null, mainCheckout: r => r, linked: () => [] },
    jx: { isObj: x => x !== null && typeof x === 'object' && !Array.isArray(x), re: k => new RegExp(config[k]) },
    tk: { statusLc: t => t.status, isDone: t => t.status === 'completed' },
  };
  vm.createContext(ctx);
  vm.runInContext(fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/tasklist-hygiene.js'), 'utf8'), ctx);
  return ctx;
}

const row = (n, extra = {}) => ({ n, p: 2, title: `Task ${n}`, state: 'window', id: String(n), owner: '', createdBy: 'mine', ...extra });
const live = (n, extra = {}) => ({ id: String(n), content: `T-${n} [P2] Task ${n}`, status: 'pending', owner: '', ...extra });

test('ranking keeps foreign, owned, and in-progress live tasks visible', () => {
  const ctx = context();
  for (const [extraRow, extraLive] of [[{ createdBy: 'other' }, {}], [{}, { owner: 'main' }], [{}, { status: 'in_progress' }], [{}, { ownerUnknown: true }]]) {
    const st = { tasks: [row(1, extraRow), row(2, { p: 0, id: '', createdBy: undefined, reservedBy: 'mine', reservedAt: 200000 })] };
    ctx.twRank(st, [live(1, extraLive)], [], 'mine', true);
    assert.equal(st.tasks[0].state, 'window');
    assert.equal(st.tasks[1].state, 'backlog');
  }
});

test('expired empty-ID reservations take no rank or count capacity', () => {
  const ctx = context();
  const st = { tasks: [row(1, { p: 0, id: '', reservedAt: 1 }), row(2)] };
  ctx.twRank(st, [live(2)], [], 'mine', true);
  assert.equal(st.tasks[1].state, 'window');
  assert.equal(ctx.twWindowCount(st, [live(2)], [], true), 1);
});

test('generic sync never converts an unconfirmed reservation into creation proof', () => {
  const ctx = context();
  const st = { tasks: [row(1, { id: '', createdBy: undefined, reservedBy: 'mine', reservedAt: 200000, reservedIds: [] })] };
  ctx.twSync(st, [live(1)], 200000);
  assert.equal(st.tasks[0].createdBy, undefined);
  assert.equal(ctx.twConfirmCreate(st, { session_id: 'mine', tool_response: { task: { id: '9', subject: live(1).content } } }, 'TaskCreate', { subject: live(1).content }, [live(1)]), false);
  assert.equal(ctx.twConfirmCreate(st, { session_id: 'mine', tool_response: { task: { id: '1', subject: live(1).content } } }, 'TaskCreate', { subject: live(1).content }, [live(1)]), true);
  assert.equal(st.tasks[0].createdBy, 'mine');
});

test('a replacement ID preserves the original row and cannot inherit its proof', () => {
  const ctx = context();
  const st = { tasks: [row(1, { state: 'backlog' })] };
  ctx.twSync(st, [live(1, { id: '20' })], 200000);
  assert.equal(st.tasks.length, 2);
  assert.equal(st.tasks[0].id, '1');
  assert.equal(st.tasks[0].createdBy, 'mine');
  assert.equal(st.tasks[0].state, 'backlog');
  assert.equal(st.tasks[1].id, '20');
  assert.equal(st.tasks[1].createdBy, undefined);
});

test('a changed native subject invalidates old creation proof', () => {
  const ctx = context();
  const st = { tasks: [row(1)] };
  ctx.twSync(st, [live(1, { content: 'T-1 [P2] Reused record' })], 200000);
  assert.equal(st.tasks[0].createdBy, undefined);
});

test('unconfirmed urgent reservations never displace confirmed native tasks', () => {
  const ctx = context();
  const st = { tasks: [row(1), row(2, { p: 0, id: '', createdBy: undefined, reservedBy: 'mine', reservedAt: 200000 })] };
  ctx.twRank(st, [live(1)], [], 'mine', true);
  assert.equal(st.tasks[0].state, 'window');
  assert.equal(st.tasks[1].state, 'backlog');
});

test('shared sessions count each other fresh reservations consistently', () => {
  const ctx = context();
  const st = { tasks: [row(1, { id: '', createdBy: undefined, reservedBy: 'other', reservedAt: 200000 }), row(2, { id: '', createdBy: undefined, reservedBy: 'mine', reservedAt: 200000 })] };
  ctx.twRank(st, [], [], 'mine', true);
  assert.equal(st.tasks[0].state, 'window');
  assert.equal(st.tasks[1].state, 'backlog');
  assert.equal(ctx.twWindowCount(st, [], [], true), 1);
});

test('every joining legacy store is merged once and number collisions preserve both rows', () => {
  const ctx = context();
  const shared = { tasks: [row(1)], session: 'shared' };
  const legacy = { tasks: [row(1, { title: 'Legacy task', state: 'backlog' })] };
  ctx.twReadAbs = abs => ({ absent: false, v: abs.endsWith('/mine.json') ? legacy : shared });
  const sp = { root: '/project', rel: '.anti-hall/tasks/store/shared.json' };
  const first = ctx.twReadStore(sp, { session_id: 'mine' }, 'shared');
  assert.equal(first.v.tasks.length, 2);
  assert.equal(first.v.tasks[1].n, 2);
  assert.equal(legacy.tasks[0].n, 1);
  assert.equal(first.v.tasks[1].createdBy, undefined);
  assert.equal(first.v.tasks[1].recoveryStore, '/project/.anti-hall/tasks/store/mine.json');
  assert.equal(legacy.tasks[0].createdBy, 'mine');
  ctx.twReadStore(sp, { session_id: 'mine' }, 'shared');
  assert.equal(shared.tasks.length, 2);
});

 test('a duplicate successful response cannot claim a pre-existing native task', () => {
  const ctx = context();
  const subject = live(1).content;
  const p = { session_id: 'mine', tool_response: { task: { id: '1', subject } } };
  const st = { tasks: [row(1, { createdBy: undefined, reservedBy: 'mine', reservedAt: 200000, reservedIds: ['1'] })] };
  assert.equal(ctx.twConfirmCreate(st, p, 'TaskCreate', { subject }, [live(1)]), false);
  assert.equal(st.tasks[0].createdBy, undefined);
});

test('an imported recovery row survives a native ID collision without being retitled or reranked', () => {
  const ctx = context();
  const imported = row(1, { createdBy: undefined, title: 'Original legacy task', state: 'backlog', recoveryStore: '/old/store.json' });
  const st = { tasks: [imported] };
  ctx.twSync(st, [live(1)], 200000);
  ctx.twRank(st, [live(1)], [], 'mine', true);
  assert.equal(st.tasks.length, 2);
  assert.equal(imported.title, 'Original legacy task');
  assert.equal(imported.state, 'backlog');
  assert.equal(imported.recoveryStore, '/old/store.json');
  assert.equal(st.tasks[1].title, 'Task 1');
  assert.equal(st.tasks[1].createdBy, undefined);
});

test('a native rename moves the same window row to a free task number without overwriting waiting work', () => {
  const ctx = context();
  const old = row(10, { title: 'Rotate VIN fails', id: '86', archived: true, state: 'dropped' });
  const waiting = row(8, { title: 'Rotate VIN fails', id: '86', state: 'blocked' });
  const android = row(9, { title: 'Android online mode', id: '108' });
  const st = { tasks: [old, waiting, android] };
  ctx.twSync(st, [{ id: '108', content: 'T-10 [P2] Android online mode', status: 'pending', owner: '' }], 200000);
  assert.equal(st.tasks.length, 3);
  assert.equal(android.n, 10);
  assert.equal(android.id, '108');
  assert.equal(waiting.n, 8);
  assert.equal(waiting.state, 'blocked');
  ctx.twSync(st, [{ id: '86', content: 'T-10 [P2] Rotate VIN fails', status: 'pending', owner: '' }], 200000);
  assert.equal(waiting.n, 8);
  assert.equal(waiting.state, 'blocked');
});
