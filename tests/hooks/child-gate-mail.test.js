'use strict';
// T-1169: the mail duty of the child Stop gate under Orca. The real gate script runs in a vm with the real defaults and the real Orca
// adapter values; the host calls (mailbox, budget files, mesh count) are stubs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { ENGINE, parseToml, defaults, load, libObject } = require('./support/engine-host');

const cfg = defaults();
const inboxOp = parseToml(fs.readFileSync(path.join(ENGINE, 'defaults/harness/orca.toml'), 'utf8'))['ops.msg.inbox'];
const LIMIT = inboxOp.defaults.limit;
const TERMINAL = { terminal_handle: 'term_1' }, CHAT = { session_id: 'c-1' };
const handled = (n) => Array.from({ length: n }, () => ({ read: true }));
const answer = (rows) => ({ ok: true, rows, truncated: false });
const failed = { ok: false, rows: [], truncated: false };

// A session of one child workspace. `s` holds what the host answers and may change between two stops: inbox, peek (op answers),
// durableUnknown (the mesh store cannot be read), beat (a fresh heartbeat exists), opDefault (the adapter's default of an op's placeholder).
function session(identity, s) {
  const files = { '/h/.anti-hall/devswarm/workspaces/child.json': '{"inboxPath":"/i"}' }, start = 1.8e12;
  let now = start; // moves only while a hanging host call waits (s.hang)
  const C = (k) => { if (!(k in cfg)) throw new Error('missing cfg ' + k); return cfg[k]; };
  const jx = {
    read: (p) => (p in files ? { text: files[p] } : {}),
    parse: (t) => { try { return { v: JSON.parse(t) }; } catch { return { invalid: true }; } },
    isObj: (v) => !!v && typeof v === 'object' && !Array.isArray(v), loneSurrogate: () => false,
  };
  let out;
  const ah = {
    cfg: C, cfgNum: C, env: { get: (k) => (k === 'HOME' ? '/h' : null) }, unable() {}, metric() {}, commit() {}, sha1: (x) => x, clock: { now: () => now },
    settings: { bool: (k) => !(s.off || []).includes(k), num: (k) => C(k).default, enum: () => 'auto', skipped: () => false },
    fs: { isFile: (p) => p in files, lstat: (p) => (p in files ? {} : null), realpath: (p) => p, readdir: () => [], isDir: () => false },
    path: { resolveAbs: (x) => x }, repo: { context: () => ({ root: null }) },
    state: {
      writeAtomic: (r, b) => { files['/h/' + r] = b; return true; }, readText: (r) => files['/h/' + r] ?? null,
      remove: (r) => { delete files['/h/' + r]; }, op: (h, w, r, b) => { files[h + '/' + r] = b; },
    },
    ownerNamed: (t) => typeof t === 'string' && /\bowner\b/i.test(t),
    transcript: { agents: () => ({ rows: s.agents || [] }), trackedAgents: () => s.tracked || [], trackedLiveness: () => s.live ?? null, trackedCovers: () => false, trackedIdle: () => !!s.idle, tasks: () => null },
    mesh: { countFor: () => ({ known: !s.durableUnknown, unknown: !!s.durableUnknown, unread: 0 }), readerNonce: () => null, repoKeyDetail: () => ({ key: null }) },
    harness: {
      name: () => 'orca', inWorkspace: () => true, envIdentity: (f) => identity[f] ?? null, opIs: () => false,
      opDefault: (op, arg) => ('opDefault' in s ? s.opDefault : op === 'msg.inbox' && arg in inboxOp.defaults ? String(inboxOp.defaults[arg]) : null),
      run: (op, args, opts) => {
        // calls: the mailbox reads; lookups: the lineage and mail lookups
        (op === 'msg.inbox' || op === 'msg.peek' ? out.calls : out.lookups).push(op);
        if (s.hang && s.hang.includes(op)) { now += opts.timeoutMs; out.waited += opts.timeoutMs; return failed; }
        if (op === 'msg.inbox') return s.inbox;
        if (op === 'msg.peek') return s.peek || failed;
        return s.ops && op in s.ops ? s.ops[op] : answer([]); // the lineage and mail lookups: nothing found
      },
    },
  };
  const gate = load(['devswarm-child-gate.js'], {
    ah, jx, console, ahHost: { ctArchived: () => '{}' }, posix: {}, waste: { note() {} }, hookProc: { cwd: () => '/w', home: () => '/h', base: () => '/' },
    text: {
      render: (t, a) => t.replace(/\{([^{}]*)\}/g, (m, n) => (Object.hasOwn(a, n) ? String(a[n]) : m)),
      message: (k, g, p) => { out.what = p.what; out.body = p.extra[0]; return p.what; }, saveDetails: () => null,
      blockJson: (reason) => JSON.stringify({ decision: 'block', reason }) + '\n',
    },
    stopReblock: { finish: (g, p, r) => r }, cb: { handoverTurn: () => s.turn || null, finishes: () => true },
    spawn: { childServed: () => true, selfIdServed: () => 'child', harnessServed: () => ({ workspaceId: 'child' }) },
    dwEngineCmd: () => 'ah-engine', dwShWord: (x) => x, dwNodeRoot: () => '/r', dwJudgeChild: () => false, dwWakeCron: () => '',
    dwLaunchersNative: () => ({ home: '/h', cli: 'ah-engine mesh', bin: 'ah-engine', verb: 'mesh' }),
  });
  // the task reading and the hold clock are the shipped ones; only the store they read is the test's
  const vm = require('node:vm');
  Object.assign(gate.jx, { re: (k, f) => new RegExp(C(k), f || '') });
  for (const name of ['holdClock', 'tk']) vm.runInContext(libObject('lib/60-guards.js', name), gate);
  gate.tk.tasksOf = () => ({ tasks: s.tasks || [], unsure: !!s.tasksUnsure });
  gate.dedupe = { stateRel: () => 'd', readState: () => (s.startedAgo === undefined ? {} : { [cfg['emit_dedupe.reset_key']]: { resetAt: now - s.startedAgo } }) };
  return () => {
    const beat = '/h/.anti-hall/devswarm/heartbeats/child.json';
    if (s.beat) files[beat] = JSON.stringify({ id: 'child', ts: now }); else delete files[beat];
    now = start + (s.later || 0);
    out = { calls: [], lookups: [], waited: 0, what: '', body: '' };
    const r = gate.decide({ session_id: 's', cwd: '/w', transcript_path: '/t' }, { plugin_root: '/r' }, 'Stop');
    out.block = !!r.exact && r.exact.out !== '';
    return out;
  };
}
const verdict = (o) => (/unread parent/.test(o.what) ? 'unread' : /unreadable/.test(o.what) ? 'unknown' : 'none');

test('the shipped Orca adapter sends a row limit above the 100 rows Orca returns by default', () => {
  const at = inboxOp.argv.indexOf('--limit');
  assert.ok(at > 0 && inboxOp.argv[at + 1] === '{' + cfg['devswarm_gates.cg_inbox_limit_arg'] + '}');
  assert.ok(LIMIT > 100);
});

test('a page below the limit is the whole mailbox: handled mail is no duty, one old unhandled row is', () => {
  for (const who of [TERMINAL, CHAT]) {
    let o = session(who, { inbox: answer(handled(150)) })();
    assert.equal(verdict(o), 'none');
    assert.deepEqual(o.calls, ['msg.inbox'], 'no peek, which the host may refuse');
    o = session(who, { inbox: answer([...handled(149), { read: false }]) })();
    assert.equal(verdict(o), 'unread');
  }
});

test('a page at the limit, or one that proves nothing, is never an empty mailbox', () => {
  for (const who of [TERMINAL, CHAT]) {
    const full = session(who, { inbox: answer(handled(LIMIT)) })();
    assert.deepEqual([verdict(full), full.calls], ['unknown', ['msg.inbox', 'msg.peek']]);
    assert.equal(verdict(session(who, { inbox: answer([{ id: 'no read mark' }]) })()), 'unknown');
    assert.equal(verdict(session(who, { inbox: { ...answer([]), truncated: true } })()), 'unknown');
    // a harness file with no limit of its own: Orca's 100 rows may be a full page
    assert.equal(verdict(session(who, { inbox: answer(handled(100)), opDefault: null })()), 'unknown');
    assert.equal(verdict(session(who, { inbox: answer([]), opDefault: null })()), 'none');
  }
});

const NEVER = /not repeat/;

test('a failing probe is said once and stays said when the report turns stale', () => {
  const s = { inbox: failed, beat: true }, stop = session(CHAT, s);
  const first = stop();
  assert.equal(first.what, 'workspace duty unfinished: inbox state unreadable.');
  assert.match(first.body, /does not repeat while the probe keeps failing/);
  assert.equal(stop().block, false);
  s.beat = false;
  for (let i = 0; i < 2; i++) {
    const o = stop();
    assert.equal(o.what, 'workspace duty unfinished: for 15 min no heartbeat or report sent.');
    assert.match(o.body, /^Heartbeat: before you stop/);
    assert.doesNotMatch(o.body, /NATIVE unread count/);
  }
  assert.equal(stop().block, false);
});

test('a failing probe beside a missing report is said once too, and the report keeps its own budget', () => {
  const stop = session(CHAT, { inbox: failed });
  const first = stop();
  assert.equal(first.what, 'workspace duty unfinished: for 15 min no heartbeat or report sent; inbox state unreadable.');
  assert.match(first.body, /NATIVE unread count is UNKNOWN[\s\S]*Heartbeat: before you stop/);
  assert.equal(stop().what, 'workspace duty unfinished: for 15 min no heartbeat or report sent.');
  assert.equal(stop().block, false);
});

test('the warning is due again after the mailbox was read as empty', () => {
  const s = { inbox: failed, beat: true }, stop = session(CHAT, s);
  assert.equal(stop().block, true);
  s.inbox = answer([]);
  assert.equal(stop().block, false);
  s.inbox = failed;
  assert.equal(stop().block, true);
});

test('unread mail keeps two reminders of its own, and an unreadable mesh store too', () => {
  const s = { inbox: answer([{ read: false }]) }, stop = session(CHAT, s);
  stop(); stop(); // both budgets spent
  assert.equal(stop().block, false);
  const late = { inbox: answer([]) }, stopLate = session(CHAT, late);
  assert.deepEqual([stopLate().what, stopLate().what], Array(2).fill('workspace duty unfinished: for 15 min no heartbeat or report sent.'));
  late.inbox = answer([{ read: false }]);
  for (let i = 0; i < 2; i++) {
    const o = stopLate();
    assert.equal(o.what, 'workspace duty unfinished: unread parent messages.');
    assert.match(o.body, /^Inbox: /);
    assert.doesNotMatch(o.body, /Heartbeat: before you stop/);
    assert.doesNotMatch(o.body, NEVER);
  }
  assert.equal(stopLate().block, false);
  const store = session(CHAT, { inbox: answer([]), beat: true, durableUnknown: true });
  assert.deepEqual([store(), store(), store()].map((o) => o.block), [true, true, false]);
});

// T-1188: under Orca, mail to the parent is a report.
const ago = (ms) => new Date(1.8e12 - ms).toISOString();
const row = (id, from, to, at = 60000, thread = null) => ({ id, from, to, thread, at: ago(at) });
const OWN = 'orca_session_id:c-1', DAD = 'orca_session_id:p-1';
const lineage = (mail) => ({
  'agent.list': answer([{ session_id: 'c-1', worktree_id: 'w-c' }, { session_id: 'p-1', worktree_id: 'w-p' }, { session_id: 's-1', worktree_id: 'w-s' }]),
  'terminal.list': answer([{ handle: 'term_p', worktree_id: 'w-p' }]),
  'workspace.info': answer([{ id: 'w-c', parent: 'w-p' }]),
  'msg.log': mail,
});
const owed = (s) => session(CHAT, { inbox: answer([]), ...s })();

test('a message or a threaded reply to the parent is a report', () => {
  for (const mail of [
    [row('a', OWN, DAD)],
    [row('a', OWN, 'term_p')],
    [row('b', OWN, 'run:r1', 60000, 'q'), row('q', DAD, OWN, 120000)],
    [row('b', OWN, DAD, 60000, 'q'), row('q', DAD, OWN, 120000)],
  ]) assert.equal(owed({ ops: lineage(answer(mail)) }).block, false, JSON.stringify(mail));
});

test('other mail is no report', () => {
  for (const mail of [
    [],
    [row('a', OWN, 'orca_session_id:s-1')],
    [row('a', OWN, 'run:r1')],
    [row('a', OWN, DAD, 3600000)],
    [row('a', DAD, OWN)],
    [row('b', OWN, 'run:r1', 60000, 'q'), row('q', 'orca_session_id:s-1', OWN, 120000)],
    [row('b', OWN, 'orca_session_id:s-1', 60000, 'q'), row('q', DAD, OWN, 120000)],
  ]) assert.equal(owed({ ops: lineage(answer(mail)) }).what, 'workspace duty unfinished: for 15 min no heartbeat or report sent.', JSON.stringify(mail));
});

test('a failed mail lookup does not hold the report duty; the setting off asks no lookup', () => {
  assert.equal(owed({ ops: lineage(failed) }).block, false);
  assert.equal(owed({ ops: { 'agent.list': failed } }).block, false);
  const off = owed({ ops: lineage(answer([row('a', OWN, DAD)])), off: ['devswarm_gates.sw_orca_mail'] });
  assert.equal(off.block, true);
  assert.deepEqual(off.lookups, []);
});

test('a hanging host CLI: the lookups end at their own budget and leave the unread probe its time in the Stop request', () => {
  const budget = cfg['devswarm_gates.cg_orca_mail_budget_ms'], stop = cfg['daemon.request_hard_event_ms'].Stop;
  const lookups = ['agent.list', 'terminal.list', 'workspace.info', 'msg.log'];
  for (const op of lookups) {
    const o = owed({ ops: lineage(answer([])), hang: [op] });
    assert.equal(o.waited, budget, op);
    assert.deepEqual(o.lookups, lookups.slice(0, lookups.indexOf(op) + 1), op + ': nothing is asked after it');
  }
  assert.ok(owed({ ops: lineage(answer([])), hang: [...lookups, 'msg.inbox'] }).waited < stop);
  const sent = session(CHAT, { inbox: answer([]), beat: true })();
  assert.deepEqual(sent.lookups, [], 'a fresh heartbeat asks no lookup');
});

test('the missing-report headline names the window a report must fall in', () => {
  assert.match(session(CHAT, { inbox: answer([]) })().what, /^workspace duty unfinished: for 15 min no heartbeat or report sent\.$/);
});

// T-1188: the report duty while the wait of the lead is known.
const REPORT = /^workspace duty unfinished: for 15 min no heartbeat or report sent/;
const MIN = 60000, HOLD = cfg['nudges.hold'].hold_max_ms;
const task = (id, more) => ({ id, content: 'P1: task ' + id, status: 'pending', blockedBy: [], ...more });
const quiet = (s) => session(CHAT, { inbox: answer([]), ...s })();
const agent = { id: 'a1', description: 'review', spawnInput: { name: 'rev-1' } };

test('a session that started less than 15 minutes ago owes no report yet; an older one does', () => {
  assert.equal(quiet({ startedAgo: 93000 }).block, false);
  assert.match(quiet({ startedAgo: 16 * MIN }).what, REPORT);
  assert.match(quiet({}).what, REPORT, 'no start recorded');
  assert.match(quiet({ startedAgo: -5 * MIN }).what, REPORT, 'a start in the future proves nothing');
});

test('a running agent is a known wait; a finished or idle one, a shell or a mail watch is not', () => {
  assert.equal(quiet({ agents: [agent] }).block, false);
  const mate = { ...agent, teammate: true };
  assert.equal(quiet({ agents: [mate], live: true }).block, false);
  assert.match(quiet({ agents: [mate], live: true, idle: true }).what, REPORT);
  for (const shellKind of ['shell', 'monitor']) assert.match(quiet({ agents: [{ id: 'b1', description: 'mail watch', shellKind }], live: true }).what, REPORT);
  assert.match(quiet({ agents: [] }).what, REPORT);
});

test('a recorded wait of every open task is known: the owner, an agent, another task', () => {
  const owner = task('1', { blockedOn: 'owner: yes or no to the merge' });
  assert.equal(quiet({ tasks: [owner] }).block, false);
  assert.equal(quiet({ tasks: [owner, task('2', { blockedBy: ['1'] }), task('3', { status: 'completed' })] }).block, false);
  assert.match(quiet({ tasks: [owner, task('2')] }).what, REPORT, 'one task is free to work');
  assert.match(quiet({ tasks: [task('1', { status: 'in_progress' })] }).what, REPORT);
  assert.match(quiet({ tasks: [task('3', { status: 'completed' })] }).what, REPORT, 'nothing open: the lead is done and must say so');
  assert.match(quiet({ tasks: [owner], tasksUnsure: true }).what, REPORT);
});

test('a recorded wait lapses with its hold: a silent lead is caught', () => {
  const s = { inbox: answer([]), tasks: [task('1', { blockedOn: 'owner: yes or no' })] }, stop = session(CHAT, s);
  assert.equal(stop().block, false);
  s.later = HOLD - MIN;
  assert.equal(stop().block, false);
  s.later = HOLD + MIN;
  assert.match(stop().what, REPORT);
});

test('a known wait never hides unread mail, and the report after a saved handover stays owed', () => {
  const o = quiet({ agents: [agent], inbox: answer([{ read: false }]) });
  assert.equal(o.what, 'workspace duty unfinished: unread parent messages.');
  assert.doesNotMatch(o.body, /Heartbeat: before you stop/);
  assert.match(quiet({ agents: [agent], turn: 'saved' }).what, REPORT);
});
