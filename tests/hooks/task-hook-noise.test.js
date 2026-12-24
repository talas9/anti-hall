'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const shipped = require('./engine-config.js').engineConfig();
const config = {
  'task_window.setting': true,
  'task_window.states': { window: 'window', backlog: 'backlog', blocked: 'blocked', done: 'done', dropped: 'dropped' },
  'task_window.subject_re': '^T-(\\d+) \\[P([0-3])\\] (\\S.*)$',
  'task_window.backlog_re': '^T-∞ Backlog:',
  ...Object.fromEntries(['title_strip_re', 'id_re', 'instead_desc', 'desc_detail', 'native_id_re', 'cut_tail_re'].map(k => ['task_window.' + k, shipped['task_window.' + k]])),
  'task_window.bare_priority_re': '^\\s*P([0-3])\\s+(\\S[\\s\\S]*)$',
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
      settings: { bool: k => k === 'task_window.setting' || k === 'task_window.owner_setting', num: k => (k === 'ctxbudget.set_h_task_subject' ? 60 : 1) },
      project: { repoRoot: () => null },
      state: { readText: r => (r in files ? files[r] : null), writeAtomic: (r, s) => { files[r] = s; return true; }, flock: () => ({}), unlock() {} },
    },
    text: { render: (t, a) => t.replace(/\{(\w+)\}/g, (_, k) => String(a[k])) },
    ahHost: { tasksStoreSession: () => null },
    jx: { isObj: x => x !== null && typeof x === 'object' && !Array.isArray(x), re: (k, f) => new RegExp(config[k], f) },
    tk: { oneLine: (s, m) => s.slice(0, m), tasksOf: () => ({ tasks: [] }), statusLc: t => t.status, isDone: t => t.status === 'completed', isOpen: t => ['pending', 'in_progress'].includes(t.status) },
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
  const answers = ['one', 'two', 'three', long].map(t => ctx.twPre(p, 'TaskCreate', { subject: t }));
  const told = answers.map(a => a.instead);
  const nums = told.map(i => /T-(\d+) \[P1\]/.exec(i)[1]);
  assert.deepEqual(nums, ['1', '2', '3', '4']);
  assert.ok(/subject="([^"]*)"/.exec(told[3])[1].length <= 60, 'the subject fits the limit');
  assert.ok(answers[3].extra.join(' ').includes(long), 'the whole title is kept for the description');
});

test('a bare leading P0-P3 is the priority of the suggested subject, and the malformed subject is still refused', () => {
  const ctx = context({ v: 1000 });
  const told = (s) => ctx.twPre(p, 'TaskCreate', { subject: s });
  assert.match(told('P0 Confidential duties').instead, /\[P0\] Confidential duties"/);
  assert.match(told('T-165 P0 Confidential duties').instead, /\[P0\] Confidential duties"/);
  assert.match(told('[P1] P1 Fix login').instead, /\[P1\] Fix login"/);
  assert.match(told('[P1] P0 incident follow-up').instead, /\[P1\] P0 incident follow-up"/);
  assert.match(told('P4 rollout').instead, /\[P1\] P4 rollout"/);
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
    'task_guard.lane_owner': true, 'task_guard.lane_owner_min': 3, 'task_guard.lane_id_fields': ['sessionId'], 'task_guard.lane_id_prefix_min': 8, 'task_guard.lane_file_max': 65536,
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

// ---- the real shell libraries (lib/00-core.js) with every shipped default, for the disk and wide-search checks ----
// The defaults are read with python3 tomllib; without it these tests are skipped.
const { execFileSync } = require('node:child_process');
const root = path.join(__dirname, '../../plugins/anti-hall/engine');
function realLibs() {
  let defaults;
  try {
    const py = 'import tomllib,json,glob,sys\nout={}\ndef walk(p,n):\n for k,v in n.items():\n  if isinstance(v,dict) and "value" in v and "doc" in v: out[p+k]=v["value"]\n  elif isinstance(v,dict): walk(p+k+".",v)\nfor f in glob.glob(sys.argv[1]+"/*.toml"): walk("",tomllib.load(open(f,"rb")))\nprint(json.dumps(out))';
    defaults = JSON.parse(execFileSync('python3', ['-I', '-c', py, path.join(root, 'defaults')], { maxBuffer: 1 << 28 }).toString());
  } catch (e) { return null; }
  const ctx = { ahHost: { shellSubstitutions: () => [] } };
  vm.createContext(ctx);
  vm.runInContext(fs.readFileSync(path.join(root, 'logic/lib/00-core.js'), 'utf8') + '\n;this.__ah = ah;', ctx);
  const cfg = k => { if (!(k in defaults)) throw new Error('no key ' + k); return defaults[k]; };
  Object.assign(ctx.__ah, {
    cfg, cfgNum: cfg, cfgGen: () => 0, metric() {},
    re: { test: (s, f, t) => new RegExp(s, (f || '').replace('r', '')).test(t), find: (s, f, t) => { const m = new RegExp(s, (f || '').replace('r', '')).exec(t); return m ? [m.index, m.index + m[0].length] : null; } },
    settings: { bool: k => k === 'wide_search.sw_depth_bound', num: () => 0, skipped: () => false },
  });
  ctx.spawn.osHome = () => '/Users/me';
  ctx.text.message = () => 'BLOCK'; ctx.text.blockJson = x => x;
  return ctx;
}
const libs = realLibs();
const real = { skip: libs === null && 'python3 tomllib missing' };

test('disk block judges what is executed: text inside notes, mails, greps and heredocs is never heavy', real, () => {
  const ctx = libs;
  vm.runInContext(fs.readFileSync(path.join(root, 'logic/procwatch-advisory.js'), 'utf8').replace("'use strict';", ''), ctx);
  const low = free => [{ path: '/', free, level: 'critical' }];
  const heavy = (c, f = '27.4 GB') => ctx.pwHeavy(c, low(f));
  const text = [
    "cat >> notes.md <<'E'\nVerified: app built, cargo build ok, gradlew assembleRelease\nE",
    "python3 - <<'E'\np='test/x_test.dart'\nprint('cargo build')\nE",
    'grep -rn "geo.API_KEY" android/app/src android/app/build.gradle*',
    "find ~/.gradle /opt/homebrew -name 'kotlin-compiler*.jar'",
    'ps aux | grep -E "gradle|xcodebuild|flutter test" | grep -v grep',
    'orca orchestration reply --body "see build.gradle (a JUnit test dependency) and cargo build"',
    'echo git clone x',
  ];
  for (const c of text) assert.equal(heavy(c, '3.0 GB'), false, c);
  // what runs is still judged, through wrappers and paths
  assert.equal(heavy('./gradlew assembleRelease'), true);
  assert.equal(heavy('/opt/app/gradlew assembleRelease'), true);
  assert.equal(heavy('nice -n 5 env X=1 cargo build --release'), true);
  assert.equal(heavy("taskpolicy -c utility bash -c 'git clone x y'"), true);
  assert.equal(heavy('sh -c "cargo build"'), true);
  assert.equal(heavy("eval 'git worktree add ../w'"), true);
  assert.equal(heavy("bash <<'E'\ncargo build\nE"), true);
  assert.equal(heavy('echo hi && git clone x y'), true);
  // the light class on top: small checks pass above the floor and are held below it
  assert.equal(heavy('cd app && ./gradlew -q :app:compileDebugKotlin'), false);
  assert.equal(heavy('taskpolicy -c utility ./gradlew :app:compileDebugKotlin'), false);
  assert.equal(heavy('cargo check -p x'), false);
  assert.equal(heavy('cargo check -p x', '3.0 GB'), true);
  assert.equal(heavy('./gradlew :app:compileDebugKotlin', '640 MB'), true);
  assert.equal(heavy('cargo check && git clone x y'), true);
  // every small check of the light class reaches the floor (clippy, fmt and metadata were left out of the heavy filter)
  for (const c of ['cargo clippy -p x --all-targets', 'cargo fmt --check', 'cargo metadata --no-deps']) {
    assert.equal(heavy(c), false, c);
    assert.equal(heavy(c, '3.0 GB'), true, c);
  }
  assert.equal(heavy('ls -la', '1.0 GB'), false);
});

test('a search with a tiny depth limit is allowed with any other flag or redirection; exec, deeper and unlimited stay blocked', real, () => {
  const ctx = libs;
  vm.runInContext(fs.readFileSync(path.join(root, 'logic/wide-search-guard.js'), 'utf8').replace("'use strict';", ''), ctx);
  const ok = c => vm.runInContext('decide({cwd:"/Users/me/p",tool_input:{command:' + JSON.stringify(c) + '}})', ctx) === 'allow';
  for (const c of ['find /Users/me -maxdepth 0', 'find /Users/me -maxdepth 0 >/dev/null', 'find / -maxdepth 0 >/dev/null', 'find /Users/me -maxdepth 0 2>/dev/null',
    'find /Users/me -maxdepth 0 >/dev/null 2>&1', 'find / -maxdepth 0 > /dev/null 2>&1', 'find /Users/me -maxdepth 3 -name x 2>/dev/null', 'find /Users/me -maxdepth 0 -ls',
    'find /Users/me -maxdepth 1 -newer x', 'find /Users/me -maxdepth 0 -mtime -1', 'find ~ -maxdepth 0 -name x']) assert.equal(ok(c), true, c);
  for (const c of ['find /Users/me -ls', 'find /Users/me -name x 2>/dev/null', 'find /Users/me -maxdepth 2 -ls', 'find /Users/me -maxdepth 9 -name x > out.txt',
    'find /Users/me -maxdepth 0 -exec grep -r x {} + >/dev/null', 'find / -exec find {} -maxdepth 1 \\;', 'find /Users/me -name -maxdepth 0', 'find /Users/me -maxdepth 0 -maxdepth 6 -ls',
    'find /Users/me -maxdepth x -ls', 'find ~ -maxdepth 1 -fprint out', 'find ~ -maxdepth 1 -name x stray', 'find ~ -maxdepth 5 -name x']) assert.equal(ok(c), false, c);
});

test('an owner holding the first 8 characters of a live session id names that lane', () => {
  const s = { '1.json': sess({ pid: 11, sessionId: 'ab12cd34-1111-2222-3333-444455556666', cwd: '/w/x', name: 'some chat title' }) };
  const t = laneCtx(s, [11]);
  assert.equal(t.laneAttended('orca-lane-ab12cd34'), true);
  assert.equal(t.laneAttended('Orca-Lane-AB12CD34 (review)'), true);
  assert.equal(t.laneAttended('orca-lane-ab12cd3'), false);          // 7 characters
  assert.equal(t.laneAttended('orca-lane-ffffffff'), false);         // another id
  assert.equal(laneCtx(s, [99]).laneAttended('orca-lane-ab12cd34'), false); // dead
  assert.equal(t.laneAttended('orca-lane-ab12cd34', 'ab12cd34-1111-2222-3333-444455556666'), false); // itself
});

test('the free-space helpers have their own names, and the history of a volume keeps its free space', real, () => {
  const ctx = libs;
  vm.runInContext(fs.readFileSync(path.join(root, 'logic/procwatch-advisory.js'), 'utf8').replace("'use strict';", ''), ctx);
  assert.equal(ctx.pwFreeGb('38.0 GB'), 38);
  assert.equal(ctx.pwLeastFreeGb([{ free: '12.5 GB' }, { free: '640 MB' }]) < 1, true);
  const st = { disk: {}, last: {}, dirty: false };
  const low = free => [{ path: '/', free, level: 'warn' }];
  assert.equal(ctx.pwDiskDue(st, 's', low('27.4 GB'), 100, 0), true);
  assert.equal(st.disk['s:/'].free, 27.4, 'the volume history lost its free space');
  assert.doesNotThrow(() => ctx.pwDiskDue(st, 's', low('20.0 GB'), 200, 0));
  assert.equal(ctx.pwHeavy('cargo check', low('3.0 GB')), true);
});

test('a quoted literal > in a search is a plain word and hides no depth option', real, () => {
  const ctx = libs;
  vm.runInContext(fs.readFileSync(path.join(root, 'logic/wide-search-guard.js'), 'utf8').replace("'use strict';", ''), ctx);
  const ok = c => vm.runInContext('decide({cwd:"/Users/me/p",tool_input:{command:' + JSON.stringify(c) + '}})', ctx) === 'allow';
  assert.equal(ok("rg '>' --max-depth 1 /Users/me"), true);
  assert.equal(ok('rg ">" --max-depth 1 /Users/me'), true);
  assert.equal(ok("rg 'x' --max-depth 1 /Users/me"), true);
  // a real redirection is still skipped, and a deep or missing limit is still blocked
  assert.equal(ok("rg x --max-depth 1 /Users/me > /dev/null"), true);
  assert.equal(ok("rg '>' --max-depth 9 /Users/me"), false);
  assert.equal(ok("rg '>' /Users/me"), false);
});

test('an in-progress update with no owner that also blocks keeps its owner advice', () => {
  const ctx = context({ v: 1 });
  const bool = ctx.ah.settings.bool;
  ctx.ah.settings.bool = k => k === 'task_window.blocked_setting' || bool(k);
  ctx.tk.tasksOf = () => ({ tasks: [{ id: '3', content: 'T-3 [P1] t', status: 'pending', owner: '' }] });
  const r = ctx.twPre(p, 'TaskUpdate', { taskId: '3', status: 'in_progress', addBlockedBy: ['2'] });
  assert.ok(r && r.notice && !r.what && /no owner/.test(r.notice), JSON.stringify(r));
});
