'use strict';
// #1144 item 3: the optional Node backup keeps a WAL entry's producer and reads an Orca batch only through the strict envelope
// reader: a top-level `messages` of an `ok:false` envelope is never imported. An untagged (DevSwarm) batch reads as before.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const comp = '../../plugins/anti-hall-node/companion/';
const { parseOrcaEnvelope, normalizeMonitorPayload, ORCA_PRODUCER } = require(comp + 'devswarm-ingest.js');
const readWal = require(comp + 'lib/devswarm-read-wal.js');

const top = '"messages":[{"message":"legacy row","fromBranch":"x"}]';

test('an Orca ok:false envelope never imports its top-level messages', () => {
  const raw = '{"ok":false,"error":{"code":"x"},' + top + '}';
  assert.deepStrictEqual(parseOrcaEnvelope(raw), { messages: [], recognized: false });
  // the legacy reader (untagged DevSwarm batches) is unchanged
  assert.strictEqual(normalizeMonitorPayload(raw).length, 1);
});

test('an Orca envelope is strict: boolean ok, a list of objects, blank text is unreadable', () => {
  for (const bad of ['', '  ', '[]', '{"ok":"true","result":{"messages":[]}}', '{"ok":1,"result":{"messages":[]}}',
    '{"ok":true,"result":{"messages":{"id":1}}}', '{"ok":true,"result":{"messages":null}}', '{"ok":true,"result":{"messages":[null]}}',
    '{"ok":true,"result":{"messages":[1]}}']) {
    assert.strictEqual(parseOrcaEnvelope(bad).recognized, false, JSON.stringify(bad));
  }
  assert.deepStrictEqual(parseOrcaEnvelope('{"ok":true,"result":{"messages":[]}}'), { messages: [], recognized: true });
  assert.deepStrictEqual(parseOrcaEnvelope('{"ok":true}'), { messages: [], recognized: true });
  const one = parseOrcaEnvelope('{"ok":true,"result":{"messages":[{"id":7,"type":"message","body":"hi","from":"s"}]},' + top + '}');
  assert.strictEqual(one.messages.length, 1);
  assert.strictEqual(one.messages[0].message, 'hi');
});

test('the WAL keeps the producer through pending', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-orca-wal-'));
  const file = path.join(dir, 'pull-a.ndjson');
  readWal.appendBatch(fs, file, '{"ok":true}', 1, { worktree: '/w', harness: ORCA_PRODUCER }, 'e1');
  readWal.appendBatch(fs, file, '[]', 2, { worktree: '/w' }, 'e2');
  const open = readWal.pending(fs, file);
  assert.strictEqual(open.find((b) => b.e === 'e1').harness, ORCA_PRODUCER);
  assert.strictEqual(open.find((b) => b.e === 'e2').harness, null);
});
