'use strict';
// T-1210: under a harness that locks owner-level verbs against agents, the role note lists those verbs as on the owner's request, matching
// what the role guard then answers. Nothing about what may run changes.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, guards, load } = require('./common/guard_logic.cjs');

function note(lock) {
  const ctx = guards({ env: { HOME: '/ah-test-home' } });
  Object.assign(ctx.ah, { harness: { name: () => 'none' }, settings: { bool: (k) => k !== 'roles.sw_note_short', skipped: () => false, enum: () => 'off' } });
  ctx.ah.cfg = (k) => (k === 'roles.note_max' ? 100000 : config(k));
  load(ctx, 'engine-role-note.js');
  ctx.spawn.harness = () => (lock ? { ownerAgentLock: true, child: false, primary: true, unresolved: false, agentOwnerAllow: [], proofActive: false, requireResolvedLookup: false } : null);
  const v = ctx.decide({ hook_event_name: 'SessionStart' }, {});
  const said = JSON.parse(v.advisory).hookSpecificOutput.additionalContext;
  const list = /Engine verbs you may run: (.*?)\. Full guide/.exec(said)[1];
  const [open, owner = ''] = list.split("; only on the owner's request: ");
  return { open: open.split(', '), owner: owner === '' ? [] : owner.split(', '), ctx };
}

test('without the lock the note lists every verb of the role as before', () => {
  const r = note(false);
  assert.deepEqual(r.owner, []);
  assert.deepEqual(r.open, [...r.ctx.roles.verbsFor('main')]);
});

test('under the lock a verb the guard refuses is listed as on request, and every other stays open', () => {
  const r = note(true);
  assert.ok(r.owner.includes('account-usage'), r.owner.join());
  assert.deepEqual([...r.open, ...r.owner].sort(), [...r.ctx.roles.verbsFor('main')].sort(), 'the same verbs, only sorted apart');
  for (const v of r.owner) assert.match(String(r.ctx.roles.refusal('main', v, [])), /only on the owner's request/, v);
  for (const v of r.open) assert.doesNotMatch(String(r.ctx.roles.refusal('main', v, [])), /is an owner-level verb/, v);
});
