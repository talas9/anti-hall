'use strict';
// T-1217: a chat whose clear is pending is told so (what it waits for, until when, that it happens by itself), so it never asks its owner
// to type /clear. Only a session nothing can clear names the command.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

const MIN = 60000, LEAD = base['auto_rotate.agent_wait_ms'], LOCKED = base['auto_rotate.agent_wait_locked_ms'], DELAY = base['auto_rotate.set_delay_ms'].default;
const POINT = 410000, HARD = 450000, LAST = 960000;
const agent = { id: 'ag1', type: 'subagent', description: 'build it' };
const NO_ASK = /do not ask the owner to type \/clear/i;
// the test host's local time is UTC; the minute shown is never before the time itself
const clock = (ms) => new Date(Math.ceil(ms / MIN) * MIN).toISOString().slice(11, 16);

function reading(s, used) {
  const dir = path.join(s.home, '.anti-hall', 'context-pct');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, s.sid + '.json'), JSON.stringify({ pct: used / 10000, usedTokens: used, maxTokens: 1000000, ts: s.now() }));
}
function at(opts, fn) {
  const s = session({ used: POINT, ...opts });
  try { reading(s, opts.used || POINT); s.prompt('go on'); s.advance(5000); fn(s); } finally { s.close(); }
}
const done = (s, extra) => s.cli(['done', s.handover(), '--role', 'primary'], extra).out;
const stop = (s, ...tasks) => s.stop({ background_tasks: tasks }).rotate;
const refusal = (s, used) => { s.usage(used); reading(s, used); const v = s.pretool('WebSearch', { query: 'x' }); assert.notEqual(v, 'allow'); return JSON.parse(v).exact.err; };

test('done with a running agent: how many, until when, by itself, no question to the owner', () => at({ agents: [{ id: 'ag1' }, { id: 'ag2' }] }, (s) => {
  const out = done(s);
  assert.match(out, /waits for 2 running/);
  assert.ok(out.includes(clock(s.now() + LEAD)), out);
  assert.match(out, /by itself/);
  assert.match(out, NO_ASK);
}));

test('done past the hard stop names the short time, counted from the lock', () => at({ used: HARD, agents: [{ id: 'ag1' }] }, (s) => {
  const locked = s.now();
  refusal(s, HARD);
  s.advance(2 * MIN);
  const out = done(s);
  assert.ok(out.includes(clock(locked + LOCKED)), out);
}));

test('done keeps the end of a request already pending', () => at({ agents: [{ id: 'ag1' }] }, (s) => {
  done(s);
  stop(s, agent);
  const end = s.request().notBefore;
  s.advance(20 * MIN);
  assert.ok(done(s).includes(clock(end)));
}));

test('done with no agent, only a watch, or past the latest rotation point: no wait is named', () => {
  for (const opts of [{}, { agents: [{ id: 'w', taskType: 'monitor' }] }, { used: LAST, agents: [{ id: 'ag1' }] }]) {
    at(opts, (s) => {
      const out = done(s);
      assert.match(out, /the chat is cleared after it/);
      assert.match(out, NO_ASK);
      assert.doesNotMatch(out, /waits for/);
    });
  }
});

test('the hard stop with a clear pending says what it waits for and until when', () => at({}, (s) => {
  done(s);
  stop(s, agent);
  s.advance(MIN);
  const out = refusal(s, HARD);
  assert.match(out, /waits for 1 running/);
  assert.ok(out.includes(clock(s.now() + LOCKED)), out);
  assert.match(out, /by itself/);
  assert.match(out, NO_ASK);
}));

test('the hard stop with no clear pending yet says it follows, in every zone', () => {
  for (const used of [HARD, LAST]) {
    at({ used }, (s) => {
      const out = refusal(s, used);
      assert.match(out, /by itself/);
      assert.match(out, NO_ASK);
      assert.doesNotMatch(out, /waits for/);
    });
  }
});

test('a request that was cancelled is not called pending', () => at({}, (s) => {
  done(s);
  stop(s, agent);
  s.put('request-chat-0001.json', { ...s.request(), cancelledAt: s.now() });
  assert.doesNotMatch(refusal(s, HARD), /waits for/);
}));

test('a prompt between the handover and the clear says not to ask the owner', () => at({}, (s) => {
  done(s);
  assert.match(s.prompt('one more thing'), NO_ASK);
}));

test('where nothing can send the clear the owner is still named the command', () => {
  at({ surface: 'terminal', used: HARD }, (s) => {
    const texts = [done(s), refusal(s, HARD)];
    for (const t of texts) { assert.match(t, /Type \/clear/); assert.doesNotMatch(t, NO_ASK); }
  });
  // a clear given up for good: the hard stop makes no promise
  at({ used: HARD }, (s) => {
    s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() + 1 });
    const out = refusal(s, HARD);
    assert.doesNotMatch(out, NO_ASK);
  });
});

test('done in the turn that crossed the hard stop names the time the next Stops hold to', () => at({ agents: [{ id: 'ag1' }] }, (s) => {
  done(s);
  stop(s, agent);
  s.advance(20 * MIN);
  s.usage(HARD); // no tool call was refused, so nothing noted the lock yet
  const end = s.now() + LOCKED, out = done(s);
  assert.ok(out.includes(clock(end)), out);
  s.advance(1000);
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, end);
}));

test('a worker terminal, whose clear waits for no time, is named none', () => at({ surface: 'terminal', worker: 'worker-1', agents: [{ id: 'ag1' }] }, (s) => {
  assert.doesNotMatch(done(s), /waits for/);
}));

test('done after the clear was given up promises none and names the request, which works', () => at({ used: HARD, agents: [{ id: 'ag1' }] }, (s) => {
  done(s);
  stop(s, agent);
  stop(s, agent);
  s.advance(LOCKED + 10 * MIN);
  s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() });
  s.advance(1000);
  const out = done(s), verb = base['auto_rotate.clear_verb'];
  assert.doesNotMatch(out, NO_ASK);
  assert.doesNotMatch(out, /is pending|is cleared after it|no tool call/);
  assert.ok(out.includes('handovers ' + verb), out);
  const before = s.request().requestedAt;
  s.cli([verb]);
  s.advance(1000);
  stop(s);
  stop(s);
  assert.ok(s.request().requestedAt > before && !s.request().cancelledAt, 'the clear is asked for again');
}));
