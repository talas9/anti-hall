'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const config = {
  'task_window.setting': true,
  'task_window.states': { window: 'window', backlog: 'backlog', blocked: 'blocked', done: 'done', dropped: 'dropped' },
  'task_window.subject_re': '^T-(\\d+) \\[P([0-3])\\] (\\S.*)$',
  'task_window.backlog_re': '^T-∞ Backlog:',
  'task_window.title_strip_re': '^\\s*(?:(?:T-\\S+|#\\d+)\\s*)?(?:\\[[^\\]]*\\]\\s*)*',
  'task_window.title_max': 50, 'task_window.suggest_title_max': 200,
  'task_window.subject_form': 'T-{n} [P{p}] {title}', 'task_window.p_unknown': '<0-3>',
  'task_window.what_format': 'bad "{subject}"', 'task_window.instead_create': 'TaskCreate subject="{subject}"',
  'task_window.instead_rename': 'TaskUpdate {id} "{subject}"',
  'task_window.what_owner': 'task {id} no owner.', 'task_window.instead_owner': 'owner={owner}', 'task_window.owner_hint': 'main',
  'task_window.hint_rel': '.h/{sid}.hint', 'task_window.hint_ttl_ms': 600000,
  'task_window.lock_rel': '.h/{sid}.lock', 'task_window.lock_group': 'g', 'task_window.lock_wait_ms': 1,
  'task_window.store_dir': ['.s'], 'task_window.store_format': 1,
  'task_guard.priority_slot_re': '\\[(P?\\d)\\]', 'task_guard.priority_ok_re': '^P[0-3]$', 'task_guard.priority_default_rank': 1,
  'taskkit.session_id_unsafe': '[^A-Za-z0-9_-]',
  'taskstate.done_statuses': ['completed'], 'taskstate.in_progress_statuses': ['in_progress'], 'taskstate.open_statuses': ['pending', 'in_progress'],
  'tasklist_hygiene.create_tool': 'TaskCreate', 'tasklist_hygiene.delete_trigger': ['deleted'],
};

function context(now) {
  const files = {};
  const ctx = {
    ah: {
      cfg: k => config[k], cfgNum: k => config[k], home: () => '/h', clock: { now: () => now.v }, metric() {}, commit() {},
      settings: { bool: k => k === 'task_window.setting' || k === 'task_window.owner_setting', num: () => 1 },
      project: { repoRoot: () => null },
      state: { readText: r => (r in files ? files[r] : null), writeAtomic: (r, s) => { files[r] = s; return true; }, flock: () => ({}), unlock() {} },
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])) },
    ahHost: { tasksStoreSession: () => null },
    jx: { isObj: x => x !== null && typeof x === 'object' && !Array.isArray(x), re: (k, f) => new RegExp(config[k], f) },
    tk: { oneLine: (s, m) => s.slice(0, m), tasksOf: () => ({ tasks: [] }), statusLc: t => t.status, isDone: t => t.status === 'completed' },
  };
  vm.createContext(ctx);
  vm.runInContext(fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/tasklist-hygiene.js'), 'utf8'), ctx);
  return ctx;
}

const p = { session_id: 's1', transcript_path: '/t', cwd: 'rel' };

test('creates refused in one batch are each told a different number and the whole subject', () => {
  const now = { v: 1000 };
  const ctx = context(now);
  const long = 'x'.repeat(120);
  const told = ['one', 'two', 'three', long].map(t => ctx.twPre(p, 'TaskCreate', { subject: t }).instead);
  const nums = told.map(i => /T-(\d+) \[P1\]/.exec(i)[1]);
  assert.deepEqual(nums, ['1', '2', '3', '4']);
  assert.ok(told[3].includes(long), 'the title is not cut');
});

test('a hint older than its ttl no longer holds a number', () => {
  const now = { v: 1000 };
  const ctx = context(now);
  ctx.twPre(p, 'TaskCreate', { subject: 'a' });
  now.v += 700000;
  assert.match(ctx.twPre(p, 'TaskCreate', { subject: 'b' }).instead, /T-1 /);
});

test('a priority the subject already names is kept', () => {
  const ctx = context({ v: 1 });
  assert.match(ctx.twPre(p, 'TaskCreate', { subject: '[P0] fix' }).instead, /T-1 \[P0\] fix/);
});

test('an in-progress update with no owner is advice, not a refusal', () => {
  const ctx = context({ v: 1 });
  const r = ctx.twPre(p, 'TaskUpdate', { taskId: '3', status: 'in_progress' });
  assert.equal(r, null); // target not in the (empty) live list: nothing to say
  ctx.tk.tasksOf = () => ({ tasks: [{ id: '3', content: 'T-3 [P1] t', status: 'pending', owner: '' }] });
  const r2 = ctx.twPre(p, 'TaskUpdate', { taskId: '3', status: 'in_progress' });
  assert.ok(r2.notice && !r2.what, 'a notice, no block');
});

// ---- Stop hold: an owner that names another live session counts as owned ----
function laneCtx(sessions, pids, over) {
  const cfg = {
    'task_guard.lane_owner': true, 'task_guard.lane_owner_min': 3, 'task_guard.lane_file_max': 65536,
    'agent_tracker.paths': { sessions: '.claude/sessions', json_ext: '.json' },
    'agent_tracker.registry': { pid: 'pid', session: 'sessionId', cwd: 'cwd', name: 'name' },
    ...over,
  };
  const ctx = {
    ah: {
      cfg: k => cfg[k], cfgNum: k => cfg[k], home: () => '/h',
      fs: { readdir: () => Object.keys(sessions), readText: p => sessions[p.split('/').pop()] },
      proc: { list: () => (pids === null ? null : { rows: pids.map(pid => ({ pid })) }) },
    },
    jx: { isObj: x => x !== null && typeof x === 'object' && !Array.isArray(x) },
  };
  ctx.tk = {};
  vm.createContext(ctx);
  const src = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/lib/60-guards.js'), 'utf8');
  const start = src.indexOf('  laneAttended: function');
  const end = src.indexOf('  // The app database\'s workspaces');
  vm.runInContext('tk.laneAttended = ' + src.slice(start, end).replace('  laneAttended: ', '').trim().replace(/,$/, ''), ctx);
  return ctx.tk;
}
const sess = (o) => JSON.stringify(o);

test('a live lane named by its folder, its name or its path end owns the task', () => {
  const s = { '1.json': sess({ pid: 11, sessionId: 'a', cwd: '/w/repo/fix-login/', name: 'Login' }) };
  const t = laneCtx(s, [11]);
  assert.equal(t.laneAttended('fix-login'), true);
  assert.equal(t.laneAttended('repo/fix-login'), true);
  assert.equal(t.laneAttended('LOGIN'), true);
});

test('a dead, unknown, unreadable-process-table, own or too-short lane stays unowned', () => {
  const s = { '1.json': sess({ pid: 11, sessionId: 'a', cwd: '/w/repo/fix-login', name: 'Login' }) };
  assert.equal(laneCtx(s, [99]).laneAttended('fix-login'), false);   // process gone
  assert.equal(laneCtx(s, [11]).laneAttended('other-lane'), false);  // names no session
  assert.equal(laneCtx(s, null).laneAttended('fix-login'), false);   // process table unreadable
  assert.equal(laneCtx(s, [11]).laneAttended('fix-login', 'a'), false); // this session itself
  assert.equal(laneCtx(s, [11]).laneAttended('fi'), false);          // below the minimum
  assert.equal(laneCtx({ '1.json': 'not json' }, [11]).laneAttended('fix-login'), false);
  assert.equal(laneCtx(s, [11], { 'task_guard.lane_owner': false }).laneAttended('fix-login'), false);
});

// ---- disk block: small compile/check commands pass above the light floor ----
function diskCtx() {
  const toml = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/defaults/disk_watch.toml'), 'utf8');
  const get = k => {
    const m = new RegExp('^\\[disk_watch\\.' + k + '\\]\\n(?:doc = .*\\n)?value = (.*)$', 'm').exec(toml);
    const v = m[1];
    return v.startsWith("'") ? v.slice(1, -1) : v.startsWith('"') ? JSON.parse(v) : Number(v);
  };
  const cfg = k => get(k.replace('disk_watch.', ''));
  const ctx = { ah: { cfg, cfgNum: cfg, re: {
    test: (src, flags, t) => new RegExp(src, flags).test(t),
    find: (src, flags, t) => { const m = new RegExp(src, flags).exec(t); return m ? [m.index, m.index + m[0].length] : null; },
  } } };
  vm.createContext(ctx);
  const src = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/procwatch-advisory.js'), 'utf8');
  const a = src.indexOf('function pwFreeGb'), b = src.indexOf('function pwDiskInstead');
  vm.runInContext(src.slice(a, b), ctx);
  return ctx;
}

test('a small Gradle or cargo check passes above the light floor, large builds and clones never do', () => {
  const ctx = diskCtx();
  const low = free => [{ path: '/', free, level: 'critical' }];
  assert.equal(ctx.pwHeavy('cd app && gradlew -q :app:compileDebugKotlin', low('27.4 GB')), false);
  assert.equal(ctx.pwHeavy('cargo check -p x', low('27.4 GB')), false);
  assert.equal(ctx.pwHeavy('gradlew assembleRelease', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('cargo build --release', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('cargo build', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('git clone x y', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('git worktree add ../w', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('cargo check && git clone x', low('27.4 GB')), true);
  assert.equal(ctx.pwHeavy('gradlew :app:compileDebugKotlin', low('3.0 GB')), true);   // under the light floor
  assert.equal(ctx.pwHeavy('gradlew :app:compileDebugKotlin', low('640 MB')), true);
  assert.equal(ctx.pwHeavy('gradlew :app:compileDebugKotlin', low('weird')), true);    // unreadable: held back
  assert.equal(ctx.pwHeavy('ls -la', low('1.0 GB')), false);                              // not heavy at all
});

// ---- wide search: a find with a tiny depth limit is not wide, whatever its other flags ----
function wideGuard() {
  const toml = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/defaults/lane_waste.toml'), 'utf8');
  const raw = k => new RegExp('^\\[wide_search\\.' + k + '\\]\\n(?:doc = .*\\n)?value = (.*)$', 'm').exec(toml)[1];
  const val = k => { const v = raw(k); return v.startsWith("'") ? v.slice(1, -1) : JSON.parse(v); };
  const find = { style: 'paths-first', depth_flags: ['-maxdepth'], skip_flags: ['-H', '-L', '-P'], safe_flags: { '-print': '0', '-name': 'sep', '-type': 'sep' } };
  const cfg = k => {
    const n = k.replace('wide_search.', '');
    if (n === 'commands') return { find };
    if (n === 'depth_allow_max_by_root') return { '/': 1 };
    if (n === 'sw_depth_bound') return true;
    if (n === 'msg_what' || n === 'msg_why' || n === 'msg_instead' || n === 'msg_instead_no_repo' || n === 'msg_override' || n === 'guard_name') return 'x';
    return val(n);
  };
  const ctx = {
    ah: { cfg, cfgNum: cfg, re: { test: (s, f, t) => new RegExp(s).test(t) }, settings: { bool: k => k === 'wide_search.sw_depth_bound', skipped: () => false }, metric() {} },
    text: { message: () => 'BLOCK', blockJson: x => x, render: t => t },
    spawn: { osHome: () => '/Users/me' }, shellScan: { basename: w => w.split('/').pop() },
    laneWaste: { commandsAll: c => c.split(/\s*(?:&&|;)\s*/).map(s => ({ words: s.trim().split(/\s+/) })), shown: w => w.join(' ') },
  };
  vm.createContext(ctx);
  const core = fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/lib/00-core.js'), 'utf8');
  const i = core.indexOf('var wideWalk = {');
  vm.runInContext(core.slice(i, core.indexOf('\n};', i) + 3) + '\n' + fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/wide-search-guard.js'), 'utf8'), ctx);
  return c => vm.runInContext('decide({cwd:"/Users/me/p",tool_input:{command:' + JSON.stringify(c) + '}})', ctx) === 'allow';
}

test('find with a limit at or below depth_any_max is allowed with any other flag; exec, deeper and unlimited stay blocked', () => {
  const ok = wideGuard();
  for (const c of ['find /Users/me -maxdepth 0', 'find /Users/me -maxdepth 0 -ls', 'find /Users/me -maxdepth 1 -newer x', 'find /Users/me -maxdepth 0 -mtime -1', 'find ~ -maxdepth 0 -name x']) assert.equal(ok(c), true, c);
  for (const c of ['find /Users/me -ls', 'find /Users/me -maxdepth 2 -ls', 'find /Users/me -maxdepth 0 -exec grep -r x {} +', 'find / -exec find {} -maxdepth 1 \;',
    'find /Users/me -name -maxdepth 0', 'find /Users/me -maxdepth 0 -maxdepth 6 -ls', 'find /Users/me -maxdepth x -ls', 'find ~ -maxdepth 5 -name x']) assert.equal(ok(c), false, c);
});
