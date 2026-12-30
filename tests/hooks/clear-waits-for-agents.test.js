'use strict';
// T-1217: the clear waits for agents. The Stop order names only background waits and commands until the wait is over.
const assert = require('node:assert/strict');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

const MIN = 60000, LEAD = 45 * MIN, SHORT = 2 * MIN;
const agent = { id: 'ag1', type: 'subagent', description: 'build it' };
const agent2 = { id: 'ag2', type: 'subagent', description: 'review it' };
const shell = { id: 'bg1', type: 'shell', description: 'wait for the build' };
const shell2 = { id: 'bg2', type: 'shell', description: 'wait for the checks' };

function save(s) {
  s.advance(5000);
  const f = s.handover();
  s.advance(1000);
  s.tool('ah-engine handovers done ' + f + ' --role primary');
  s.cli(['done', f, '--role', 'primary']);
}
// a session past its context point (400K) but not its hard stop (420K), ordered, with a saved and recorded handover
function at(opts, fn) {
  const s = session({ used: 410000, ...opts });
  try { s.prompt('go on'); save(s); fn(s); } finally { s.close(); }
}
const stop = (s, ...tasks) => s.stop({ background_tasks: tasks }).rotate;
const held = (s) => s.request().notBefore - s.request().requestedAt;

test('(a) only agents run: no stop order, the request is held for 45 minutes', () => at({}, (s) => {
  assert.equal(stop(s, agent), '');
  assert.equal(held(s), LEAD);
  assert.deepEqual(s.request().running, ['ag1 build it']);
}));

test('(b) an agent and a wait: the order names only the wait', () => at({}, (s) => {
  const out = stop(s, agent, shell);
  assert.match(out, /bg1 wait for the build/);
  assert.doesNotMatch(out, /ag1/);
  assert.equal(s.request(), null);
}));

test('(c) a Stop after an agent result keeps the first start time', () => at({}, (s) => {
  stop(s, agent, agent2);
  const first = s.request().askedAt;
  s.advance(10 * MIN);
  save(s);
  assert.equal(stop(s, agent2), '');
  assert.equal(s.request().askedAt, first);
  assert.equal(s.request().notBefore, first + LEAD);
  // an order for a new wait cancels the request, the start time still stays
  s.advance(MIN);
  assert.match(stop(s, agent2, shell), /bg1/);
  assert.ok(s.request().cancelledAt);
  s.advance(MIN);
  stop(s, agent2);
  assert.equal(s.request().askedAt, first);
}));

test('(d) the wait is over: the order names the agent', () => at({}, (s) => {
  stop(s, agent);
  s.advance(LEAD);
  const out = stop(s, agent);
  assert.match(out, /ag1 build it/);
  assert.match(out, /agents too/);
}));

test('a second new wait leaves the late order, which names an agent never listed', () => at({}, (s) => {
  assert.match(stop(s, agent, shell), /bg1/);
  s.advance(MIN);
  assert.equal(stop(s, agent, shell2), '', 'the last order is kept for the end of the wait');
  s.advance(LEAD);
  const out = stop(s, agent, shell2);
  assert.match(out, /ag1 build it/);
  assert.match(out, /bg2/);
}));

test('(e) past the latest rotation point nothing holds: the order names the agent, the request has no hold', () => at({ used: 990000 }, (s) => {
  assert.match(stop(s, agent), /ag1 build it.*agents too/s);
  stop(s, agent);
  assert.equal(held(s), base['auto_rotate.set_delay_ms'].default);
}));

// a given-up clear, as the job marks it once it gives up
const giveUp = (s) => { s.advance(1000); s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() }); s.advance(1000); };

test('(f) a clear asked for by hand holds for 2 minutes', () => {
  const s = session();
  try {
    s.cli(['clear']);
    save(s);
    stop(s, agent);
    assert.equal(stop(s, agent), '');
    assert.equal(held(s), SHORT);
  } finally { s.close(); }
});

test('(g) given up while an agent ran: the Stop after it ends asks for the clear again', () => at({}, (s) => {
  stop(s, agent);
  s.advance(LEAD);
  giveUp(s);
  const before = s.request().requestedAt;
  assert.equal(stop(s), '');
  assert.ok(s.request().requestedAt > before);
  assert.equal(held(s), base['auto_rotate.set_delay_ms'].default);
  s.advance(MIN);
  stop(s);
  assert.ok(!s.request().cancelledAt, 'the old mark does not cancel the new request');
}));

test('(h) given up with two agents, one ends: the late order names the other', () => at({}, (s) => {
  stop(s, agent, agent2);
  s.advance(LEAD);
  giveUp(s);
  const out = stop(s, agent2);
  assert.match(out, /ag2 review it/);
  assert.match(out, /agents too/);
  assert.doesNotMatch(out, /ag1/);
}));

test('(i) given up and the agents unchanged: the mark still counts', () => at({}, (s) => {
  stop(s, agent);
  s.advance(LEAD);
  giveUp(s);
  const before = s.request().requestedAt;
  assert.equal(stop(s, agent), '');
  assert.equal(s.request().requestedAt, before);
}));

test('(j) a clear by hand orders the agents stopped at the first Stop', () => {
  const s = session();
  try {
    s.cli(['clear']);
    save(s);
    const out = stop(s, agent, shell);
    assert.match(out, /ag1 build it; bg1 wait for the build/);
    assert.match(out, /ends within 2 min/);
  } finally { s.close(); }
});

test('a worker keeps the former behaviour: the order names its agents at once', () => at({ surface: 'terminal', worker: 'worker-1' }, (s) => {
  const out = stop(s, agent);
  assert.match(out, /ag1 build it/);
  assert.match(out, /ends within 2 min/);
}));

test('the idle recheck waits 45 minutes from the first time the clear was asked for', () => at({}, (s) => {
  const recheck = () => JSON.parse(s.cli(['recheck', 'chat-0001'], { json: true, [base['auto_rotate.recheck_caller_field']]: true }).out);
  stop(s, agent);
  const first = s.request().askedAt;
  s.advance(30 * MIN);
  stop(s, agent);
  s.advance(14 * MIN);
  assert.equal(recheck().decision, 'wait');
  s.advance(2 * MIN);
  assert.equal(recheck().decision, 'asked');
  assert.equal(s.request().askedAt, first);
}));


test('a prompt before the clear tells a lead to let its agents finish', () => at({}, (s) => {
  assert.match(s.prompt('one more thing'), /let your agents finish \(never TaskStop one before 45 min/);
}));
