'use strict';
// T-1136, T-1180: the order to prune completed tasks counts only what this session may delete (dord in lib/73-state.js): a task already
// completed when the session first saw its list is an earlier session's; everything completed later is its own. In a shared list a hook of
// this session must also have seen the task itself: an unowned one completed or created, an own agent's one created, updated or completed.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const { libObject, read, sha1 } = require('./support/engine-host.js');

const LIMIT = 3;
const task = (id, status = 'completed', owner = '') => ({ id: String(id), status, owner });
const tasks = (n, status = 'completed') => Array.from({ length: n }, (_, i) => task(i + 1, status));
const ids = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => String(from + i));

// One session over a task store held in memory. `list`: the store's tasks (null: no store); `gaps`: files that could not be read.
function session({ list = [], shared = false, ambiguous = false, ownOnly = true, agents = [], gaps = 0, files = new Map(), max = 200 } = {}) {
  const env = { list, gaps, storeReads: 0, commits: 0, dir: shared ? 'team' : 'session-s', broken: false };
  const ctx = vm.createContext({
    ah: {
      sha1, commit: () => { env.commits++; }, home: () => '/h',
      cfg: (k) => (k === 'done_order.steps_min' ? [1] : k),
      cfgNum: (k) => (k === 'done_order.max_entries' ? max : 9),
      settings: { bool: (k) => (k === 'done_order.sw_own_only' ? ownOnly : k === 'done_order.sw_own_owners'), num: () => 0 },
      state: {
        readText: (r) => { if (env.broken) throw new Error('refused'); return files.has(r) ? files.get(r) : null; },
        writeAtomic: (r, t) => { if (env.broken) throw new Error('refused'); files.set(r, t); return true; },
      },
    },
    gk: { pruneStale: () => {} },
    text: { render: (t) => String(t) },
    tk: {
      isDone: (t) => t.status === 'completed',
      storeDirs: () => ['/h/' + env.dir],
      storeTasks: (_h, _s, g) => { env.storeReads++; g.n += env.gaps; return env.list; },
    },
  });
  vm.runInContext(libObject('lib/73-state.js', 'dord'), ctx);
  Object.assign(ctx.dord, {
    rel: () => 'r', ctx: () => ({ list: shared ? 'team' : '', shared, ambiguous }),
    ownRows: () => agents.map((name) => ({ id: 'id-' + name, name })), event: () => {}, logged: () => false,
  });
  const p = { session_id: 's', transcript_path: '/t' };
  const d = ctx.dord;
  return Object.assign(env, {
    files,
    see: (completed, made, created) => d.view('s', completed, made, created),
    count: (listed = env.list, limit = LIMIT) => d.ownDone(p, listed, limit),
    due: (listed = env.list) => { const pl = d.plan('s', listed, 1000, d.ownNames(p)); d.apply(pl); return [...pl.due]; },
    fresh: (id) => d.fresh('s', id, 1000, p),
    forget: (id) => d.forget('s', id),
    record: () => (files.has('r') ? JSON.parse(files.get('r')) : null),
  });
}

test('25 completed tasks of earlier sessions are neither counted nor ordered', () => {
  const s = session({ list: tasks(25) });
  s.see();
  assert.equal(s.count(), 0);
  assert.deepEqual(s.due(), []);
});

test('the session\'s own completed tasks over the limit still count and are ordered', () => {
  const s = session({ list: [...tasks(5), ...ids(6, 9).map((i) => task(i, 'pending'))] });
  s.see();
  s.list = tasks(9);
  assert.equal(s.count(), 4);
  assert.deepEqual(s.due(), ids(6, 9));
});

// The sight is kept in the record: nothing about it is read from the transcript, so a long session never loses it.
test('a task completed long ago stays the session\'s own however far the transcript moved on', () => {
  const files = new Map();
  session({ list: tasks(9, 'pending'), files }).see();
  const later = session({ list: tasks(9), files }); // another hook call, no transcript behind it
  assert.equal(later.count(), 9);
  assert.deepEqual(later.due(), ids(1, 9));
});

// After a clear: #1-#4 were completed before, #5 is carried over open and a subagent completes it (no hook of the coordinator sees it).
test('a carried-over task completed after the first sight belongs to this session', () => {
  const s = session({ list: [...tasks(4), task(5, 'pending')] });
  s.see();
  s.list = tasks(5);
  assert.deepEqual(s.due(), ['5']);
  assert.equal(s.count(tasks(5), 0.5), 1);
});

test('a missing or unreadable record never orders the delete of a task completed by then', () => {
  for (const files of [new Map(), new Map([['r', '{not json']]), new Map([['r', '{"ids":{"1":{"first":1,"count":1,"lastAt":1}}}']])]) {
    const s = session({ list: tasks(25), files });
    assert.equal(s.count(), 0);
    assert.deepEqual(s.due(), []);
  }
});

test('no first sight is taken from a list that cannot be read exactly', () => {
  for (const opts of [{ list: tasks(2), gaps: 1 }, { list: null, gaps: 1 }, { list: tasks(2), ambiguous: true }]) {
    const s = session(opts);
    assert.deepEqual(s.due(tasks(25)), []);
    assert.deepEqual(Object.keys(s.record()?.before ?? {}), []);
  }
  // the unreadable file is gone at the next read: what it held was completed before this first exact sight
  const s = session({ list: tasks(2), gaps: 1 });
  s.see();
  s.list = tasks(3);
  s.gaps = 0;
  assert.deepEqual(s.due(), []);
});

test('with no store at all the list is this session\'s own transcript', () => {
  const s = session({ list: null });
  assert.equal(s.count(tasks(9)), 9);
});

test('an id seen not done, or deleted, starts a new life', () => {
  const s = session({ list: tasks(3) });
  s.see();
  s.list = [task(1, 'pending'), task(2), task(3)];
  s.see();
  s.list = tasks(3);
  assert.deepEqual(s.due(), ['1']);
  s.forget('2'); // deleted, the id is used again
  assert.deepEqual(s.due(), ['2']); // #1 was just ordered: not again inside its interval
});

test('the first sight survives the order records, their cap and a delete', () => {
  const s = session({ list: [...tasks(250), task(251, 'pending')], max: 2 });
  s.see();
  s.list = tasks(251);
  assert.ok(s.fresh('251') !== '');
  s.forget('251');
  assert.deepEqual(s.due(tasks(250)), []);
  assert.equal(s.count(tasks(250)), 0);
});

test('a completion a hook of this session saw is its own, even as the first sight', () => {
  const s = session({ list: tasks(3) });
  assert.ok(s.fresh('2') !== '');
  assert.equal(s.count(tasks(3), 0.5), 1);
});

test('in a shared list only completions of unowned tasks and own agents this session saw are counted and ordered', () => {
  const open = [task(1, 'pending', 'worker'), task(2, 'pending', 'worker'), task(3, 'pending', 'mate'), task(4, 'pending')];
  const s = session({ list: open, shared: true, agents: ['worker'] });
  s.see();
  s.list = open.map((t) => ({ ...t, status: 'completed' }));
  s.see('1'); // the agent's own TaskUpdate; #2 was completed by no hook of this session (a same-named agent elsewhere)
  s.see('3'); // another owner stays another owner; #4 is unowned and completed by no hook of this session
  assert.deepEqual(s.due(), ['1']);
  assert.equal(s.count(s.list, 0.5), 1);
});

test('an own agent\'s task the session created or updated is its own once completed, another list\'s ids are not', () => {
  const open = [task(1, 'pending', 'worker'), task(2, 'pending', 'worker')];
  const s = session({ list: open, shared: true, agents: ['worker'] });
  s.see();
  s.see(undefined, '1'); // created or updated by this session; its agent completes it where no hook of this session sees it
  s.list = open.map((t) => ({ ...t, status: 'completed' }));
  assert.deepEqual(s.due(), ['1']);
  // a mark never overrides the first sight
  const old = session({ list: [task(1, 'completed', 'worker')], shared: true, agents: ['worker'] });
  old.see(undefined, '1');
  assert.deepEqual(old.due(), []);
});

test('marks of one list do not carry over to the list a pointer switches to', () => {
  const s = session({ list: [task(1, 'pending')] });
  s.see();
  s.list = [task(1)];
  s.see('1');
  s.dir = 'other-list';
  s.see();
  assert.deepEqual(s.due(), []);
});

test('a state directory that refuses reads and writes throws nothing and orders nothing', () => {
  const s = session({ list: tasks(9) });
  s.broken = true;
  s.see('1', '1');
  s.forget('1');
  assert.equal(s.fresh('1'), '');
  assert.equal(s.count(), 0); // nothing can be kept, so everything completed by now is an earlier session's
  assert.doesNotThrow(() => s.due());
  assert.equal(s.commits, 0);
});

test('with the switch off a named list counts what it would order', () => {
  const s = session({ list: [task(1, 'completed', 'mate'), task(2), task(3)], shared: true, ownOnly: false });
  assert.equal(s.count(s.list, 1), 2);
  assert.deepEqual(s.due(), ['2', '3']);
});

test('the switch off counts and orders every completed task', () => {
  const s = session({ list: tasks(9), ownOnly: false });
  assert.equal(s.count(), 9);
  assert.deepEqual(s.due(), ids(1, 9));
});

// Ids of a named list are keyed <list>/<id>; #1 and #2 are open and unowned at the first sight and completed later.
const sharedOpen = () => {
  const s = session({ list: [task(1, 'pending'), task(2, 'pending')], shared: true });
  s.see();
  return s;
};

test('in a shared list an unowned task another session completes is neither counted nor ordered', () => {
  const s = sharedOpen();
  s.list = tasks(2);
  assert.equal(s.count(s.list, 0.5), 0);
  assert.deepEqual(s.due(), []);
});

test('in a shared list an unowned task this session\'s subagent completes is ordered, and only that one', () => {
  const s = sharedOpen();
  s.list = tasks(2);
  s.see('1', '1'); // the subagent's TaskUpdate, under this session id
  assert.equal(s.count(s.list, 0.5), 1);
  assert.deepEqual(s.due(), ['1']);
});

test('in a shared list a rename does not make an unowned task another session completed this session\'s', () => {
  const s = sharedOpen();
  s.list = tasks(2);
  s.see(undefined, '1'); // renamed here after the other session completed it
  assert.equal(s.count(s.list, 0.5), 0);
  assert.deepEqual(s.due(), []);
});

test('in a shared list an unowned task this session created stays its own, also after an update', () => {
  const s = sharedOpen();
  s.see(undefined, '1', true);
  s.see(undefined, '1');
  s.list = tasks(2);
  assert.deepEqual(s.due(), ['1']);
  s.forget('1'); // deleted: a reused id is not this session's
  assert.deepEqual(s.due(), []);
});

test('under the limit the store is not read; open tasks never count', () => {
  const s = session({ list: tasks(9) });
  assert.equal(s.count(tasks(LIMIT)), LIMIT);
  assert.equal(s.count(tasks(9, 'pending')), 0);
  assert.equal(s.storeReads, 0);
});

test('the Stop check and the prompt note use this count, and the first prompt and the task tools take the sight', () => {
  for (const f of ['task-guard.js', 'task-tracker.js']) assert.match(read(f), /dord\.ownDone\(p, tasks, /);
  const tracker = read('task-tracker.js');
  assert.ok(tracker.indexOf('dord.view(p.session_id)') > 0 && tracker.indexOf('dord.view(p.session_id)') < tracker.indexOf('promptFrom.notOwner('));
  const hygiene = read('tasklist-hygiene.js');
  assert.match(hygiene, /if \(event === 'PreToolUse'\) \{\n\s+dord\.view\(sid\);/);
  assert.match(hygiene, /dord\.view\(sid, tool === [^\n]*done_trigger[^\n]*taskId : undefined,\n\s+made [^\n]*create_tool[^\n]*\);/);
});
