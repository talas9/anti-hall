'use strict';
// T-1170: a nag about a child is out of date in the very prompt that carries the child's completion notice.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const notice = (id, status, result = 'done') => `<task-notification>\n<task-id>${id}</task-id>\n<tool-use-id>toolu_1</tool-use-id>\n<status>${status}</status>\n<summary>Agent ended</summary>\n<result>${result}</result>\n</task-notification>`;

// Runs the check over a queue of `rows` for session s1: the delivered text (null: nothing said) and the cursor written.
function run(rows, prompt, event = 'UserPromptSubmit') {
  const written = {};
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
      state: { writeAtomic: (f, t) => { written.cursor = t; return true; }, appendFile: (f, t) => { written.delivered = t; } },
    },
    sess: { wakeWatchLive: () => false },
  });
  const v = ctx.decide({ hook_event_name: event, session_id: 's1', prompt });
  return { text: v === 'allow' ? null : JSON.parse(v.advisory).hookSpecificOutput.additionalContext, ...written };
}
const nag = (agent, signal = 'nudge') => ({ agent, signal, text: `${agent} looks unhealthy (${signal})` });

test('a nag about a child whose completion is in the prompt is dropped and the cursor moves on', () => {
  for (const status of ['completed', 'failed', 'killed', 'Completed']) {
    const r = run([nag('abc'), nag('abc', 'looping')], notice('abc', status));
    assert.deepEqual([r.text, r.cursor, r.delivered], [null, '2', undefined], status);
  }
  assert.equal(run([nag('abc')], `<system-reminder>\n${notice('abc', 'completed')}\n</system-reminder>`).text, null, 'wrapped in a system reminder');
  assert.equal(run([nag('abc'), nag('def')], notice('abc', 'completed') + '\n' + notice('def', 'completed')).text, null, 'two notices');
});

test('every other nag is delivered', () => {
  const said = (rows, prompt, event) => assert.match(String(run(rows, prompt, event).text), /looks unhealthy/, prompt);
  said([nag('def')], notice('abc', 'completed'));
  said([nag('abc')], notice('abc', 'running'));
  said([nag('abc')], notice('def', 'completed', '<task-id>abc</task-id> <status>completed</status>'));
  said([nag('abc')], 'what does this mean? ' + notice('abc', 'completed'));
  said([nag('abc')], 'status?');
  said([nag('abc')], undefined, 'PostToolUse');
  said([nag('s1')], notice('s1', 'completed'));
  said([nag('abc', 'false_claim')], notice('abc', 'completed'));
  const mixed = run([nag('abc'), nag('def')], notice('abc', 'completed'));
  assert.ok(mixed.text.includes('def') && !mixed.text.includes('abc'), mixed.text);
  assert.equal(mixed.cursor, '2');
});
