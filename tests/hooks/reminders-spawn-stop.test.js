'use strict';
// T-1210: the tracker must not order new agents while a spawn guard refuses them, and the agent-cap Stop text states no order to spawn.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const host = require('./support/engine-host.js');

const cfg = host.defaults();

// Runs the check over one queue for session s1: the delivered text (null: nothing said), the cursor, and how often the guard was asked.
function run(rows, stop) {
  const written = {};
  let asked = 0;
  const queue = rows.map((r, i) => JSON.stringify({ id: String(i), ts: 1, ...r })).join('\n') + '\n';
  const ctx = host.load(['agent-reminders.js'], {
    ah: {
      cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; },
      re: host.re,
      settings: { bool: () => true, skipped: () => false },
      env: { get: () => '/home/u' },
      path,
      clock: { now: () => 0 },
      fs: { size: (f) => (f.endsWith('s1.ndjson') ? queue.length : null), readText: (f) => (f.endsWith('s1.ndjson') ? queue : null) },
      state: { writeAtomic: (f, t) => { written.cursor = t; return true; }, appendFile: () => true },
    },
    sess: { wakeWatchLive: () => false },
    sd: { can_spawn: () => { asked++; if (stop instanceof Error) throw stop; return { allowed: stop === null, stop }; } },
  });
  const v = ctx.decide({ hook_event_name: 'UserPromptSubmit', session_id: 's1', prompt: 'go on' });
  return { text: v === 'allow' ? null : JSON.parse(v.advisory).hookSpecificOutput.additionalContext, asked, ...written };
}
const launch = { agent: 's1', signal: 'underparallel', text: 'launch every independent piece' };
const other = { agent: 'abc', signal: 'hung', text: 'abc is hung' };

test('a launch reminder is dropped while spawns are refused, and the other reminders still arrive', () => {
  const r = run([launch, other, launch], { kind: 'ceiling', n: 3, ceiling: 3 });
  assert.ok(r.text.includes('abc is hung') && !r.text.includes('launch every'), r.text);
  assert.deepEqual([r.cursor, r.asked], ['3', 1], 'consumed, and the guard asked once');
  assert.equal(run([launch], { kind: 'usage' }).text, null);
});

test('a stop that refuses one kind of task, not every spawn, drops nothing', () => {
  assert.match(run([launch], { kind: 'routing' }).text, /launch every independent piece/);
});

test('it is delivered when spawning is allowed, and when the guard cannot answer', () => {
  assert.match(run([launch], null).text, /launch every independent piece/);
  assert.match(run([launch], new Error('no reading')).text, /launch every independent piece/);
  assert.equal(run([other], { kind: 'burn' }).asked, 0, 'no launch row, no question');
});

test('the agent-cap Stop action does not invite another spawn', () => {
  assert.equal(cfg['nudges.kinds'].agent_cap.action, 'start no more agents until one ends');
});
