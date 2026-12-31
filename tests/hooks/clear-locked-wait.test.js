'use strict';
// T-1217, T-1176: past its hard stop a chat can do nothing, so its agents hold the clear only auto_rotate.agent_wait_locked_ms from then on.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

const MIN = 60000, LEAD = base['auto_rotate.agent_wait_ms'], LOCKED = base['auto_rotate.agent_wait_locked_ms'], DELAY = base['auto_rotate.set_delay_ms'].default;
const POINT = 410000, HARD = 450000; // the point is 400K, the hard stop 420K, the latest rotation point is far above
const agent = { id: 'ag1', type: 'subagent', description: 'build it' };

function save(s) {
  s.advance(5000);
  const f = s.handover();
  s.advance(1000);
  s.tool('ah-engine handovers done ' + f + ' --role primary');
  return { file: f, answer: s.cli(['done', f, '--role', 'primary']).out };
}
// the stored reading the tool check decides from
function reading(s, used) {
  const dir = path.join(s.home, '.anti-hall', 'context-pct');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, s.sid + '.json'), JSON.stringify({ pct: used / 10000, usedTokens: used, maxTokens: 1000000, ts: s.now() }));
}
const grow = (s, used) => { s.usage(used); reading(s, used); };
function at(opts, fn) {
  const s = session({ used: POINT, ...opts });
  try { reading(s, opts.used || POINT); s.prompt('go on'); save(s); fn(s); } finally { s.close(); }
}
const stop = (s, ...tasks) => s.stop({ background_tasks: tasks }).rotate;
const refusal = (s) => { reading(s, HARD); const v = s.pretool('WebSearch', { query: 'x' }); assert.notEqual(v, 'allow'); return JSON.parse(v).exact.err; };

test('a chat held for 45 minutes that reaches its hard stop is held only the locked time from then on', () => at({}, (s) => {
  stop(s, agent);
  assert.equal(s.request().notBefore, s.request().askedAt + LEAD, 'before the hard stop nothing changes');
  s.advance(10 * MIN);
  grow(s, HARD);
  const locked = s.now(), order = stop(s, agent);
  // an idle chat gets no Stop at the end of the wait, so the agents are named at once
  assert.match(order, /ag1 build it/);
  assert.match(order, /within 5 min/);
  s.advance(1000);
  assert.equal(stop(s, agent), '');
  assert.equal(s.request().notBefore, locked + LOCKED);
  s.advance(MIN);
  stop(s, agent);
  assert.equal(s.request().notBefore, locked + LOCKED, 'a later Stop does not start the time over');
}));

test('the time runs from the first refused tool call when that came before the Stop', () => at({}, (s) => {
  stop(s, agent);
  grow(s, HARD);
  const locked = s.now();
  refusal(s);
  s.advance(MIN);
  refusal(s);
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, locked + LOCKED);
}));

test('the hard stop never makes the first wait longer', () => at({}, (s) => {
  stop(s, agent);
  const asked = s.request().askedAt;
  s.advance(LEAD - 2 * MIN);
  grow(s, HARD);
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, asked + LEAD);
}));

test('once the locked time is over the next Stop asks for the clear with no hold', () => at({ used: HARD }, (s) => {
  stop(s, agent);
  stop(s, agent);
  s.advance(LOCKED + MIN);
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore - s.request().requestedAt, DELAY);
}));

test('one wait ordered before the hard stop leaves the order that names the agent', () => at({}, (s) => {
  assert.match(stop(s, agent, { id: 'bg1', type: 'shell', description: 'wait' }), /bg1/);
  grow(s, HARD);
  assert.match(stop(s, agent), /ag1 build it/);
}));

test('a new order does not take over the lock time of the last one', () => at({ used: HARD }, (s) => {
  stop(s, agent);
  s.advance(20 * MIN);
  grow(s, 1000);
  s.prompt('small again');
  grow(s, HARD);
  s.prompt('large again');
  save(s);
  const locked = s.now();
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, locked + LOCKED);
}));

test('the idle recheck holds a locked chat for the same time', () => at({ used: HARD }, (s) => {
  const recheck = () => JSON.parse(s.cli(['recheck', 'chat-0001'], { json: true, [base['auto_rotate.recheck_caller_field']]: true }).out);
  stop(s, agent);
  stop(s, agent);
  s.advance(LOCKED - MIN);
  assert.equal(recheck().decision, 'wait');
  s.advance(MIN);
  assert.equal(recheck().decision, 'asked');
}));

test('a clear asked for by hand keeps its own shorter wait past the hard stop', () => at({ used: HARD }, (s) => {
  s.cli(['clear']);
  s.stop({ background_tasks: [agent] });
  stop(s, agent);
  assert.equal(s.request().notBefore, s.request().askedAt + base['auto_rotate.agent_wait_asked_ms']);
}));

test('a prompt to a locked chat names the locked time, not the 45 minutes', () => at({ used: HARD }, (s) => {
  const out = s.prompt('one more thing');
  assert.match(out, /within 5 min/);
  assert.doesNotMatch(out, /45 min/);
}));

// ---- a locked chat whose agent never ends ----
// the job tried the clear until it gave up
const giveUp = (s) => { s.advance(LOCKED + 10 * MIN); s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() }); s.advance(1000); };

test('given up while locked: the last stop order goes out once, and the Stop after it asks again', () => {
  // `wait`: a background wait was ordered stopped before the lock, so both ordinary orders are used; `ask`: the clear was asked for by hand
  for (const opts of [{}, { wait: true }, { ask: true }]) {
    at({}, (s) => {
      if (opts.wait) stop(s, agent, { id: 'bg1', type: 'shell', description: 'wait' });
      grow(s, HARD);
      if (opts.ask) s.cli([base['auto_rotate.clear_verb']]);
      stop(s, agent);
      stop(s, agent);
      giveUp(s);
      const before = s.request().requestedAt, order = stop(s, agent);
      assert.match(order, /ag1 build it/, JSON.stringify(opts));
      assert.match(order, /agents too/);
      s.advance(1000);
      assert.equal(stop(s), '');
      assert.ok(s.request().requestedAt > before && !s.request().cancelledAt, JSON.stringify(opts));
    });
  }
});

test('given up while locked and the agent is left running: no second order, no loop', () => at({ used: HARD }, (s) => {
  stop(s, agent);
  stop(s, agent);
  giveUp(s);
  assert.match(stop(s, agent), /agents too/);
  const before = s.request().requestedAt;
  for (let i = 0; i < 3; i++) { s.advance(1000); assert.equal(stop(s, agent), ''); }
  assert.equal(s.request().requestedAt, before);
}));

test('given up below the hard stop: no order is added', () => at({}, (s) => {
  stop(s, agent);
  s.advance(LEAD);
  s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() });
  s.advance(1000);
  assert.equal(stop(s, agent), '');
}));

test('the locked order says first which agents may finish, and is shown whole', () => at({ used: HARD }, (s) => {
  const order = stop(s, agent), action = 'Let an agent finish only if it ends within 5 min; TaskStop the rest';
  assert.ok(order.includes(action), order);
  assert.ok(base['auto_rotate.stop_order_instead_now'].replace('{min}', '5').length <= 115);
}));

// ---- asking for the clear during the locked wait ----
const ask = (s) => s.cli([base['auto_rotate.clear_verb']]);

test('asking for the clear while locked never moves the end later, however often', () => at({ used: HARD }, (s) => {
  const end = s.now() + LOCKED;
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, end);
  s.advance(4 * MIN);
  for (let i = 0; i < 3; i++) {
    ask(s);
    stop(s, agent);
    stop(s, agent);
    assert.equal(s.request().notBefore, end, 'request ' + i);
    s.advance(10000);
  }
  // past the end a repeat gives no new time either
  s.advance(MIN);
  for (let i = 0; i < 2; i++) {
    ask(s);
    stop(s, agent);
    stop(s, agent);
    assert.equal(s.request().notBefore - s.request().requestedAt, DELAY, 'late request ' + i);
    s.advance(MIN);
  }
}));

test('repeats early in the locked wait keep the end the first one set', () => at({ used: HARD }, (s) => {
  stop(s, agent);
  ask(s);
  stop(s, agent);
  stop(s, agent);
  const end = s.request().notBefore;
  assert.ok(end <= s.now() + base['auto_rotate.agent_wait_asked_ms']);
  for (let i = 0; i < 4; i++) {
    s.advance(20000);
    ask(s);
    ask(s);
    stop(s, agent);
    assert.equal(s.request().notBefore, end);
  }
}));

test('cancel drops the wait end a request carried over to the automatic order', () => at({}, (s) => {
  stop(s, agent);
  stop(s, agent);
  s.advance(MIN);
  s.cli([base['auto_rotate.clear_verb']]);
  assert.equal(typeof s.latch().holdBy, 'number', 'the running wait is carried over');
  s.cli([base['auto_rotate.clear_verb'], '--cancel']);
  assert.equal(s.latch().holdBy, undefined);
  assert.equal(s.latch().fired, true, 'the automatic order stays');
}));

test('a locked chat is never promised more than is left of its wait', () => {
  // `left`: what remains of the locked time when the chat is first told
  const told = (left, fn) => at({ used: HARD }, (s) => { stop(s, agent); stop(s, agent); s.advance(LOCKED - left); fn(s.prompt('one more'), s); });
  told(2 * MIN - 1000, (out) => assert.match(out, /within 1 min/));
  told(MIN - 1000, (out, s) => {
    assert.match(out, /agents too/);
    assert.doesNotMatch(out, /within \d+ min/);
    assert.match(stop(s, { ...agent, id: 'ag2' }), /TaskStop them all, agents too/);
  });
});

test('with less than a minute of the wait left the visible order no longer spares the agents', () => at({}, (s) => {
  stop(s, agent);
  stop(s, agent);
  s.advance(LEAD - 30000);
  s.work();
  const out = s.prompt('one more');
  assert.ok(out.includes(base['ctxbudget.ah_brief_chat_now']), out);
  assert.ok(!out.includes(base['ctxbudget.ah_brief_chat']), out);
}));
