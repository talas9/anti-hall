'use strict';
// The hard stop on a subagent whose context cannot be read: a failed reading says nothing. The last good figures of that agent stand, and
// with none every call is allowed; no message ever states a 0K reading or limit.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session, base } = require('../../tests/hooks/support/clear-host.js');

const AGENT = 'agent-1';
// A subagent with its own transcript. `reply(used)` adds a reply at `used` tokens, `unreadable()` leaves a transcript with no usage (the
// reading fails), `call()` is one tool call after the measuring interval.
function agent(fn) {
  const s = session({});
  try {
    const tp = path.join(s.root, 'agent.jsonl');
    const usage = (used) => JSON.stringify({ type: 'assistant', isSidechain: true, message: { id: 'a' + used, role: 'assistant', model: 'claude-opus-4-7[1m]', usage: { input_tokens: used, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }, content: [] } }) + '\n';
    const state = path.join(s.home, '.anti-hall', base['ctxbudget.latch_dir'], AGENT + base['ctxbudget.agent_state_ext']);
    const said = [];
    fn({
      state,
      reply: (used) => fs.writeFileSync(tp, usage(used)),
      unreadable: () => fs.writeFileSync(tp, '{}\n'),
      call: () => {
        s.advance(base['ctxbudget.fresh_pretool_interval_ms'] + 1);
        const v = s.pretool('Bash', { command: 'make' }, { agent_id: AGENT, agent_transcript_path: tp });
        said.push(v);
        return v;
      },
    });
    for (const v of said) assert.doesNotMatch(v, /\b0K/, v);
  } finally { s.close(); }
}
const refused = (v) => /"code":2/.test(v) && /your context is ~900K tokens/.test(v);

test('an order given, no reading and no earlier figure: allowed', () => agent((a) => {
  fs.mkdirSync(path.dirname(a.state), { recursive: true });
  fs.writeFileSync(a.state, JSON.stringify({ at: 0, used: null, point: null, order: true }));
  a.unreadable();
  assert.equal(a.call(), 'allow');
  assert.equal(a.call(), 'allow');
}));

test('a failed reading keeps the last good figure at or over the point: still refused, with its numbers', () => agent((a) => {
  a.reply(900000);
  assert.notEqual(a.call(), 'allow'); // the order
  const first = a.call();
  assert.ok(refused(first), first);
  a.unreadable();
  for (let i = 0; i < 2; i++) {
    const v = a.call();
    assert.ok(refused(v), v);
  }
}));

test('a failed reading keeps a good figure under the point: allowed', () => agent((a) => {
  a.reply(900000);
  a.call();
  const point = JSON.parse(fs.readFileSync(a.state, 'utf8')).point;
  const under = point - 1000;
  a.reply(under);
  assert.equal(a.call(), 'allow');
  a.unreadable();
  assert.equal(a.call(), 'allow');
  assert.equal(JSON.parse(fs.readFileSync(a.state, 'utf8')).used, under);
}));
