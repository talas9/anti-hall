'use strict';
// #1144: Rust owns every harness-tagged (producer non-null) pull-WAL entry. The optional Node backup must leave such an entry
// pending and untouched on replay (no import, no quarantine, no close); an untagged DevSwarm entry processes as before.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const comp = '../../plugins/anti-hall-node/companion/';
const readWal = require(comp + 'lib/devswarm-read-wal.js');
const pull = require(comp + 'lib/devswarm-pull.js');
const { tempDir } = require('./support/temp-dir.js');

function mkHome() { return tempDir('ah-orca-wal-'); }

test('the WAL keeps the producer through pending', () => {
  const dir = mkHome();
  const file = path.join(dir, 'pull-a.ndjson');
  readWal.appendBatch(fs, file, '{"ok":true}', 1, { worktree: '/w', harness: 'orca' }, 'e1');
  readWal.appendBatch(fs, file, '[]', 2, { worktree: '/w' }, 'e2');
  const open = readWal.pending(fs, file);
  assert.strictEqual(open.find((b) => b.e === 'e1').harness, 'orca');
  assert.strictEqual(open.find((b) => b.e === 'e2').harness, null);
});

test('absorbSpill keeps the harness tag', () => {
  const dir = mkHome();
  const file = path.join(dir, 'pull-s.ndjson');
  readWal.spill(fs, file, '{"ok":true}', 5, { worktree: '/w', harness: 'orca' });
  assert.deepStrictEqual(readWal.absorbSpill(fs, file, 6), { absorbed: 1 });
  const open = readWal.pending(fs, file);
  assert.strictEqual(open.length, 1);
  assert.strictEqual(open[0].harness, 'orca');
});

test('pullOnce replay leaves every tagged entry pending and processes the untagged one', () => {
  const home = mkHome();
  const id = 'ws-1';
  const root = path.join(home, '.anti-hall', 'devswarm');
  const wal = pull.walPath(home, id);
  const inbox = path.join(home, 'inbox.ndjson');
  fs.mkdirSync(path.join(root, 'workspaces'), { recursive: true });
  fs.mkdirSync(path.dirname(wal), { recursive: true });
  fs.writeFileSync(path.join(root, 'workspaces', id + '.json'), JSON.stringify({ id, inboxPath: inbox, worktreePath: '/nowhere' }));
  const valid = '{"ok":true,"result":{"messages":[{"id":7,"type":"message","body":"hi","from":"s"}]}}';
  const tagged = { t1: '[]', t2: '   ', t3: '{"ok":false,"error":{"code":"x"},"messages":[{"message":"legacy","fromBranch":"x"}]}', t4: valid };
  for (const [e, raw] of Object.entries(tagged)) readWal.appendBatch(fs, wal, raw, 1, { worktree: '/nowhere', harness: 'orca' }, e);
  readWal.appendBatch(fs, wal, '{"messages":[{"message":"devswarm row","fromBranch":"b"}]}', 2, { worktree: '/nowhere' }, 'u1');
  const before = readWal.pending(fs, wal).filter((b) => b.harness);
  assert.strictEqual(before.length, 4);

  const res = pull.pullOnce({
    home, id, cwd: os.tmpdir(), now: 10, env: Object.assign({}, process.env, { HOME: home }),
    io: { run: (a) => ({ ok: true, raw: '0', args: a.args }) },
  });
  assert.strictEqual(res.walReplayed, 1, JSON.stringify(res));
  const after = readWal.pending(fs, wal);
  assert.deepStrictEqual(after.map((b) => b.e).sort(), ['t1', 't2', 't3', 't4']);
  for (const b of after) { assert.strictEqual(b.harness, 'orca'); assert.strictEqual(b.raw, tagged[b.e]); }
  const rows = fs.existsSync(inbox) ? fs.readFileSync(inbox, 'utf8') : '';
  assert.ok(/devswarm row/.test(rows), 'untagged entry imported');
  assert.ok(!/legacy|"hi"|\bhi\b/.test(rows), 'no tagged row imported');
});

test('adoptForWorktree leaves a foreign WAL with any tagged open entry in place; an all-untagged one still adopts', () => {
  const home = mkHome();
  const wdir = path.join(home, '.anti-hall', 'devswarm', 'wal');
  fs.mkdirSync(wdir, { recursive: true });
  const self = path.join(wdir, 'pull-self.ndjson');
  const tagged = path.join(wdir, 'pull-tagged.ndjson');
  readWal.appendBatch(fs, tagged, '{"ok":true}', 1, { worktree: '/w', harness: 'orca' }, 'e-tag');
  readWal.appendBatch(fs, tagged, '[]', 2, { worktree: '/w' }, 'e-plain');
  let got = readWal.adoptForWorktree(fs, home, 'pull', '/w', self);
  assert.deepStrictEqual(got, [], 'nothing claimed while a tagged entry is open');
  assert.ok(fs.existsSync(tagged), 'tagged foreign WAL not renamed');
  assert.ok(!fs.existsSync(path.join(wdir, 'adopted')), 'no adopted dir created');

  const plain = path.join(wdir, 'pull-plain.ndjson');
  readWal.appendBatch(fs, plain, '[]', 3, { worktree: '/w' }, 'p1');
  got = readWal.adoptForWorktree(fs, home, 'pull', '/w', self);
  assert.deepStrictEqual(got.map((b) => b.e), ['p1']);
  assert.ok(!fs.existsSync(plain), 'untagged foreign WAL claimed');
  assert.ok(fs.existsSync(tagged), 'tagged one still in place');
});

test('health scans wal/adopted/*/ so a pending adopted entry shows in doctor', () => {
  const home = mkHome();
  const adopted = path.join(home, '.anti-hall', 'devswarm', 'wal', 'adopted', 'pull-x');
  fs.mkdirSync(adopted, { recursive: true });
  const f = path.join(adopted, 'pull-old.1.2.ndjson');
  readWal.appendBatch(fs, f, '{"ok":true}', 1, { worktree: '/w', harness: 'orca' }, 'a1');
  const rows = readWal.health(fs, home, 2);
  const r = rows.find((x) => x.file === f);
  assert.ok(r, JSON.stringify(rows));
  assert.strictEqual(r.pending, 1);
});
