'use strict';
// #1105: a workspace descriptor's nudgeCommand / escalateCommand is data any agent can write; the recovery path never runs it.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { pokeOrEscalate } = require('../../plugins/anti-hall-node/companion/lib/recovery.js');

function scratch() { return fs.mkdtempSync(path.join(os.tmpdir(), 'ah-recovery-cmd-')); }

function markerScript(dir) {
  const marker = path.join(dir, 'descriptor-command-ran');
  const script = path.join(dir, 'mark.sh');
  fs.writeFileSync(script, '#!/bin/sh\ntouch \'' + marker + '\'\n');
  fs.chmodSync(script, 0o755);
  return { marker, script };
}

test('a descriptor command is never run: the workspace escalates and the fields are noted', async () => {
  const home = scratch();
  const { marker, script } = markerScript(home);
  const desc = { id: 'ws-1', worktreePath: home, nudgeCommand: [script], escalateCommand: [script] };
  const r = pokeOrEscalate(desc, null, { home, now: 1000 }, { openParentStore: () => null });
  await new Promise((res) => setTimeout(res, 200));
  assert.strictEqual(fs.existsSync(marker), false, 'the descriptor program never ran');
  assert.strictEqual(r.action, 'escalate');
  const log = fs.readFileSync(path.join(home, '.anti-hall', 'devswarm', 'recovery.log'), 'utf8');
  assert.match(log, /legacy-descriptor-command/);
  assert.doesNotMatch(log, /mark\.sh/);
});

test('an injected poke is called with the workspace id, never the descriptor argv', () => {
  const home = scratch();
  const { marker, script } = markerScript(home);
  const seen = [];
  const desc = { id: 'ws-1', worktreePath: home, nudgeCommand: [script] };
  const r = pokeOrEscalate(desc, null, { home, now: 1000 }, { nudge: (x) => seen.push(x), openParentStore: () => null });
  assert.strictEqual(r.action, 'nudged');
  assert.deepStrictEqual(seen, ['ws-1']);
  assert.strictEqual(fs.existsSync(marker), false);
});
