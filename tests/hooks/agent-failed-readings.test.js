'use strict';
// A subagent ordered to hand back is refused for stale figures only when its readings keep failing, not for time with no reading (the
// other side, a reading that stays unreadable, is agent-stale-reading.test.js).
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session } = require('./support/clear-host.js');

const MIN = 60000;
function agent(t) {
  const s = session();
  t.after(() => s.close());
  const file = path.join(s.root, 'agent.jsonl');
  const rel = path.join('.anti-hall', s.cfg['ctxbudget.latch_dir'], 'a1' + s.cfg['ctxbudget.agent_state_ext']);
  const good = () => {
    const usage = { input_tokens: 360000, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 };
    fs.writeFileSync(file, JSON.stringify({ type: 'assistant', timestamp: new Date(s.now()).toISOString(), message: { id: 'u' + s.now(), role: 'assistant', model: 'claude-opus-4-7[1m]', usage, content: [{ type: 'text', text: 'ok' }] } }) + '\n');
  };
  return {
    s, good, bad: () => fs.writeFileSync(file, ''),
    read: () => s.pretool('WebSearch', { query: 'x' }, { agent_id: 'a1', agent_transcript_path: file }),
    state: () => JSON.parse(fs.readFileSync(path.join(s.home, rel), 'utf8')),
    put: (o) => fs.writeFileSync(path.join(s.home, rel), JSON.stringify(o)),
  };
}
const refused = (v) => v !== 'allow' && /could not be measured/.test(v);
function ordered(t) {
  const a = agent(t);
  a.good();
  const first = a.read();
  assert.ok(first !== 'allow' && a.state().order === true, first);
  a.s.advance(MIN);
  assert.equal(a.read(), 'allow', 'under the point with a good reading');
  return a;
}

test('one failed reading after a long quiet time is allowed; failures lasting past the limit are refused', (t) => {
  const a = ordered(t);
  a.s.advance(60 * MIN);
  a.bad();
  assert.equal(a.read(), 'allow');
  a.s.advance(MIN);
  assert.equal(a.read(), 'allow', 'two failures, one minute apart');
  a.s.advance(5 * MIN);
  const v = a.read();
  assert.ok(refused(v), v);
  // the minutes are those of the failing readings, not the age of the last good one
  assert.match(v, /could not be measured for 6 min/);
});

test('a good reading forgets the failures before it', (t) => {
  const a = ordered(t);
  a.s.advance(MIN);
  a.bad();
  assert.equal(a.read(), 'allow');
  a.s.advance(MIN);
  a.good();
  assert.equal(a.read(), 'allow');
  assert.equal(a.state().bad, undefined);
  a.s.advance(60 * MIN);
  a.bad();
  assert.equal(a.read(), 'allow');
});

test('a state written by 0.3.66 starts counting at the first failed reading', (t) => {
  const a = ordered(t);
  const st = a.state();
  a.put({ at: st.at, used: st.used, point: st.point, order: true, good: st.good });
  a.s.advance(60 * MIN);
  a.bad();
  assert.equal(a.read(), 'allow');
  assert.equal(a.state().fails, 1);
  a.s.advance(6 * MIN);
  const v = a.read();
  assert.ok(refused(v), v);
});
