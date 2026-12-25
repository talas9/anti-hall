'use strict';
// A subagent that was ordered to hand back, under its point, whose context cannot be read any more: the last good figures are trusted
// only for a configured time; after it only saving and finishing pass.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

const AGENT = 'agent-1';
const MAX = base['ctxbudget.agent_reading_max_age_ms'];
const STEP = base['ctxbudget.fresh_pretool_interval_ms'] + 1;

function agent(fn) {
  const s = session({});
  try {
    const tp = path.join(s.root, 'agent.jsonl');
    const reply = (used) => fs.writeFileSync(tp, JSON.stringify({ type: 'assistant', isSidechain: true, message: { id: 'a' + used, role: 'assistant', model: 'claude-opus-4-7[1m]', usage: { input_tokens: used, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }, content: [] } }) + '\n');
    const state = path.join(s.home, '.anti-hall', base['ctxbudget.latch_dir'], AGENT + base['ctxbudget.agent_state_ext']);
    const call = (tool = 'Bash', input = { command: 'make' }, wait = STEP) => { s.advance(wait); return s.pretool(tool, input, { agent_id: AGENT, agent_transcript_path: tp }); };
    // the order, then a last good reading under the point
    reply(900000);
    call();
    const point = JSON.parse(fs.readFileSync(state, 'utf8')).point;
    reply(point - 1000);
    assert.equal(call(), 'allow');
    fn({ s, call, reply, unreadable: () => fs.writeFileSync(tp, '{}\n'), used: point - 1000 });
  } finally { s.close(); }
}

test('failed readings past the age refuse everything but saving and finishing', () => agent(({ s, call, unreadable }) => {
  unreadable();
  // calls at every interval keep renewing the measure time; the age counts from the first failed one (t = 0)
  for (let t = 0; t < MAX; t += STEP) assert.equal(call(), 'allow', String(t));
  const v = call();
  assert.match(v, /"code":2/);
  assert.match(v, /could not be measured for \d+ min/);
  assert.doesNotMatch(v, /at the \d+K limit/);
  assert.match(call('Read', { file_path: path.join(s.proj, 'src.js') }), /"code":2/);
  assert.match(call('Write', { file_path: path.join(s.proj, 'src.js') }), /"code":2/);
  assert.equal(call('Bash', { command: 'git commit -m done' }), 'allow');
  const note = path.join(s.proj, '.anti-hall', 'handovers', new Date(s.now()).toISOString().slice(0, 10), s.sid, 'agent-1.md');
  assert.equal(call('Write', { file_path: note }), 'allow');
}));

test('a good reading under the point ends the refusal', () => agent(({ call, reply, unreadable, used }) => {
  unreadable();
  assert.equal(call(), 'allow');
  assert.match(call('Bash', { command: 'make' }, MAX), /"code":2/);
  reply(used);
  assert.equal(call(), 'allow');
  unreadable();
  assert.equal(call(), 'allow');
}));
