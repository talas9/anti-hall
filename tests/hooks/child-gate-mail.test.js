'use strict';
// T-1169: the mail duty of the child Stop gate under Orca. The real gate script runs in a vm with the real defaults and the real Orca
// adapter values; the host calls (mailbox, budget files, mesh count) are stubs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { ENGINE, parseToml, defaults, load } = require('./support/engine-host');

const cfg = defaults();
const inboxOp = parseToml(fs.readFileSync(path.join(ENGINE, 'defaults/harness/orca.toml'), 'utf8'))['ops.msg.inbox'];
const LIMIT = inboxOp.defaults.limit;
const TERMINAL = { terminal_handle: 'term_1' }, CHAT = { session_id: 'c-1' };
const handled = (n) => Array.from({ length: n }, () => ({ read: true }));
const answer = (rows) => ({ ok: true, rows, truncated: false });
const failed = { ok: false, rows: [], truncated: false };

// A session of one child workspace. `s` holds what the host answers and may change between two stops: inbox, peek (op answers), durable
// (the mesh count), beat (a fresh heartbeat exists), opDefault (the adapter's default of an op's placeholder).
function session(identity, s) {
  const files = { '/h/.anti-hall/devswarm/workspaces/child.json': '{"inboxPath":"/i"}' }, now = 1.8e12;
  const C = (k) => { if (!(k in cfg)) throw new Error('missing cfg ' + k); return cfg[k]; };
  const jx = {
    read: (p) => (p in files ? { text: files[p] } : {}),
    parse: (t) => { try { return { v: JSON.parse(t) }; } catch { return { invalid: true }; } },
    isObj: (v) => !!v && typeof v === 'object' && !Array.isArray(v), loneSurrogate: () => false,
  };
  let out;
  const ah = {
    cfg: C, cfgNum: C, env: { get: (k) => (k === 'HOME' ? '/h' : null) }, unable() {}, metric() {}, commit() {}, sha1: (x) => x, clock: { now: () => now },
    settings: { bool: () => true, num: (k) => C(k).default, enum: () => 'auto', skipped: () => false },
    fs: { isFile: (p) => p in files, lstat: (p) => (p in files ? {} : null), realpath: (p) => p, readdir: () => [], isDir: () => false },
    path: { resolveAbs: (x) => x }, repo: { context: () => ({ root: null }) },
    state: { writeAtomic: (r, b) => { files['/h/' + r] = b; return true; } },
    mesh: { countFor: () => ({ known: !s.durableUnknown, unread: s.durable || 0 }), readerNonce: () => null, repoKeyDetail: () => ({ key: null }) },
    harness: {
      name: () => 'orca', inWorkspace: () => true, envIdentity: (f) => identity[f] ?? null, opIs: () => false,
      opDefault: (op, arg) => ('opDefault' in s ? s.opDefault : op === 'msg.inbox' && arg in inboxOp.defaults ? String(inboxOp.defaults[arg]) : null),
      run: (op) => { out.calls.push(op); return op === 'msg.inbox' ? s.inbox : s.peek || failed; },
    },
  };
  const gate = load(['devswarm-child-gate.js'], {
    ah, jx, console, ahHost: { ctArchived: () => '{}' }, posix: {}, waste: { note() {} }, hookProc: { cwd: () => '/w', home: () => '/h', base: () => '/' },
    text: {
      render: (t, a) => t.replace(/\{([^{}]*)\}/g, (m, n) => (Object.hasOwn(a, n) ? String(a[n]) : m)),
      message: (k, g, p) => { out.what = p.what; out.body = p.extra[0]; return p.what; },
      blockJson: (reason) => JSON.stringify({ decision: 'block', reason }) + '\n',
    },
    stopReblock: { finish: (g, p, r) => r }, cb: { handoverTurn: () => null },
    spawn: { childServed: () => true, selfIdServed: () => 'child', harnessServed: () => ({ workspaceId: 'child' }) },
    dwEngineCmd: () => 'ah-engine', dwShWord: (x) => x, dwNodeRoot: () => '/r', dwJudgeChild: () => false, dwWakeCron: () => '',
    dwLaunchersNative: () => ({ home: '/h', cli: 'ah-engine mesh', bin: 'ah-engine', verb: 'mesh' }),
  });
  return () => {
    const beat = '/h/.anti-hall/devswarm/heartbeats/child.json';
    if (s.beat) files[beat] = JSON.stringify({ id: 'child', ts: now }); else delete files[beat];
    out = { calls: [], what: '', body: '' };
    const r = gate.decide({ session_id: 's', cwd: '/w' }, { plugin_root: '/r' }, 'Stop');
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
