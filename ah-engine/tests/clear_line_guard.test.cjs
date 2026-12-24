'use strict';
// compact-advice-guard and the closing line of a handover ("Handover saved: <path>. Type /clear now ..."): ordered or asked for, it passes;
// given unasked at low context or over the handover budget, it is blocked like compact advice.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const { after } = test;
const { config, guards, load } = require('./common/guard_logic.cjs');

const home = fs.mkdtempSync(path.join(os.tmpdir(), 'clear-line-'));
after(() => fs.rmSync(home, { recursive: true, force: true }));
const line = (key) => config(key).replace('{path}', '/w/.anti-hall/handovers/2030-01-01/s/HANDOVER.md').replace('{clear}', '/clear');
const LINE = line('ctxbudget.ah_clear_line');

// {pct, fired, asked, via, tasks}: the context percent, a fired latch, a recorded clear request, the context point reached, the task list.
function run(reply, { pct = 20, fired = false, asked = false, via = null, tasks = [] } = {}) {
  const ctx = guards({ env: { HOME: home } });
  Object.assign(ctx.ah, {
    log() {}, useHome() {}, sha1: (s) => String(s.length), transcript: { turnText: () => null },
    settings: { bool: (k) => config(k).default, num: (k) => config(k).default, skipped: () => false },
  });
  Object.assign(ctx.ah.fs, { tailLines: () => [], tailHasAny: () => true, size: () => null, readText: () => null });
  load(load(ctx, 'lib/73-state.js'), 'compact-advice-guard.js');
  Object.assign(ctx.cb, {
    getContextPct: () => ({ pct }), readLatch: () => (fired ? { fired: true, firedAt: 1, firedVia: config('ctxbudget.ah_via_asked') } : {}), demanded: () => asked,
  });
  // the real ones read settings, records and the transcript
  Object.assign(ctx.cb, { resolveEffective: () => ({ enabled: true }), freshness: () => ({ via }) });
  ctx.tk = { tasksOf: () => ({ tasks }) };
  ctx.text.message = (_, guard, f) => `${guard}: ${f.what} | ${f.instead}`;
  const out = ctx.decide({ session_id: 's1', cwd: home, transcript_path: path.join(home, 't.jsonl'), last_assistant_message: reply });
  return out === 'allow' ? 'allow' : JSON.parse(out.exact.out).reason;
}
const done = [{ content: 'a', status: 'completed' }];

test('the ordered or asked-for closing line passes, at any context and with an unfinished list', () => {
  for (const reply of [LINE, line('ctxbudget.ah_new_chat_line')]) {
    assert.equal(run(reply, { pct: 90, fired: true, tasks: done }), 'allow', reply);
    assert.equal(run(reply, { fired: true }), 'allow', reply);
    assert.equal(run(reply, { asked: true, tasks: done }), 'allow', reply);
  }
});

test('a session at its context point passes before any latch: handovers done orders the line there', () => {
  for (const tasks of [[], done]) assert.equal(run(LINE, { pct: 40, via: 'tokens', tasks }), 'allow');
  assert.match(run(LINE, { pct: 40, via: 'pct-unknown-window' }), /tells the owner to clear/);
});

test('the closing line given unasked is blocked at low context, with its own wording', () => {
  for (const reply of [LINE, `Done.\n\n${line('ctxbudget.ah_new_chat_line')}`, `**Handover saved**: x. Type /clear now.`]) {
    const reason = run(reply);
    assert.match(reason, /tells the owner to clear/, reply);
    assert.match(reason, /context is 20%/);
    assert.ok(reason.includes(config('ctxbudget.ca_clear_instead')));
  }
  assert.equal(run(LINE, { pct: 65 }), 'allow');
});

test('the closing line given unasked needs the consolidated task list', () => {
  assert.match(run(LINE, { pct: 65, tasks: done }), /not consolidated: 1 finished tasks/);
});

test('quoted, retracted and proactive wordings are not the closing line', () => {
  for (const reply of [
    `The line is \`${LINE}\``, `> ${LINE}`, `\`\`\`\n${LINE}\n\`\`\``, `The skill ends with "${LINE}"`,
    `${LINE}\nRETRACT: more work is needed.`,
    '📝 **Handover saved** (proactive, context 20%): no need to clear now; continue working, or /clear when you choose.',
  ]) assert.equal(run(reply), 'allow', reply);
});

test('compact advice is judged as before, latched or not asked', () => {
  assert.match(run('Safe to compact.'), /recommends compacting/);
  assert.match(run(`Safe to compact.\n\n${LINE}`, { asked: true }), /recommends compacting/);
  assert.match(run('Safe to compact.', { pct: 90, fired: true, tasks: done }), /not consolidated/);
});
