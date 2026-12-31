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
  // the agents still have time, so nothing tells the chat to stop them
  assert.equal(order, '');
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

test('past the hard stop the order names the waits only, with the minutes the agents really have', () => at({}, (s) => {
  grow(s, HARD);
  const order = stop(s, agent, { id: 'bg1', type: 'shell', description: 'wait' });
  assert.match(order, /bg1/);
  assert.doesNotMatch(order, /ag1/);
  assert.match(order, new RegExp(`agents get ${LOCKED / MIN} min`));
}));

test('one wait ordered before the hard stop leaves the order that names the agent for when the time is over', () => at({}, (s) => {
  assert.match(stop(s, agent, { id: 'bg1', type: 'shell', description: 'wait' }), /bg1/);
  grow(s, HARD);
  assert.equal(stop(s, agent), '');
  s.advance(LOCKED);
  assert.match(stop(s, agent), /ag1 build it/);
}));

test('a locked chat whose agent ends early gets its clear at once', () => at({ used: HARD }, (s) => {
  stop(s, agent);
  s.advance(3 * MIN);
  stop(s); // the agent's result started this turn
  assert.equal(s.request().notBefore - s.request().requestedAt, DELAY);
  assert.deepEqual(s.request().runningIds, []);
}));

test('an idle locked chat has a request that falls due with its agents still named', () => at({ used: HARD }, (s) => {
  const locked = s.now();
  assert.equal(stop(s, agent), '');
  // no further Stop: the job sends this request when it is due, and the new context is told the agent
  assert.equal(s.request().notBefore, locked + LOCKED);
  assert.equal(s.request().running.length, 1);
  assert.match(s.request().running[0], /ag1/);
}));

test('a refused hard stop says to let the agents finish', () => at({ used: HARD }, (s) => {
  const out = refusal(s);
  assert.doesNotMatch(out, /an agent may run on only if/);
  assert.match(out, /not agents|let your agents finish/);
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
  assert.doesNotMatch(out, /45 min/);
  assert.doesNotMatch(out, /an agent may run on only if/);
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
  const order = stop(s, agent, { id: 'bg1', type: 'shell', description: 'wait' });
  const action = base['auto_rotate.stop_order_instead'].replace('{min}', String(LOCKED / MIN));
  assert.ok(action.length <= 115, action);
  assert.ok(order.includes(action), order);
}));

// ---- asking for the clear during the locked wait ----
const ask = (s) => s.cli([base['auto_rotate.clear_verb']]);

test('asking for the clear while locked never moves the end later, however often', () => at({ used: HARD }, (s) => {
  const end = s.now() + LOCKED;
  stop(s, agent);
  stop(s, agent);
  assert.equal(s.request().notBefore, end);
  s.advance(4 * MIN);
  let last = end;
  for (let i = 0; i < 3; i++) {
    ask(s);
    stop(s, agent);
    stop(s, agent);
    // a clear asked for by hand has its own shorter wait: it may bring the end closer, never move it away
    assert.ok(s.request().notBefore <= last, 'request ' + i);
    last = s.request().notBefore;
    s.advance(10000);
  }
  // past the end a repeat gives no new time either
  s.advance(LOCKED);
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
  told(2 * MIN - 1000, (out) => assert.match(out, /before 1 min/));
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

test('a message to an own running agent, by id or name, does not use up the reports to the parent', () => {
  const agents = [{ id: 'ag1', spawnInput: { name: 'builder' } }];
  at({ used: HARD, agents }, (s) => {
    const send = (to) => { reading(s, HARD); return s.pretool('SendMessage', { to, message: 'finish and report' }); };
    for (const to of ['ag1', 'builder', 'ag1']) assert.equal(send(to), 'allow', to);
    for (let i = 0; i < 3; i++) assert.equal(send('main'), 'allow', 'report ' + i);
    assert.notEqual(send('main'), 'allow', 'the reports are used up');
    assert.notEqual(send('ag1'), 'allow', 'messages to agents have their own limit');
  });
});

test('a refused hard stop says to save with Edit/Write and to run the done command alone', () => at({ used: HARD }, (s) => {
  const out = refusal(s);
  assert.match(out, /Edit\/Write/);
  assert.match(out, /alone/);
}));

// ---- the agent ends after the locked time: the Stop of its result's turn asks, with no hold and no order ----
test('an agent that ends after the locked time gets the clear after the delay, with no order', () => {
  // while the job still retries, and after it gave up in case the prompt of the give-up started no turn (no Stop in between)
  for (const gaveUp of [false, true]) {
    at({ used: HARD }, (s) => {
      stop(s, agent);
      if (gaveUp) giveUp(s);
      else s.advance(LOCKED + 3 * MIN);
      const before = s.request().requestedAt;
      assert.equal(stop(s), '', 'gaveUp ' + gaveUp);
      const req = s.request();
      assert.ok(req.requestedAt > before && !req.cancelledAt, 'gaveUp ' + gaveUp);
      assert.equal(req.notBefore - req.requestedAt, DELAY, 'gaveUp ' + gaveUp);
      assert.deepEqual(req.runningIds, []);
    });
  }
});

test('at the latest rotation point no text promises the agents the locked time', () => at({ used: 990000 }, (s) => {
  stop(s, agent);
  reading(s, 990000);
  const out = JSON.parse(s.pretool('WebSearch', { query: 'x' })).exact.err;
  const texts = [out, s.prompt('one more thing')];
  for (const t of texts) {
    assert.doesNotMatch(t, /never TaskStop one|not agents/, t);
    assert.doesNotMatch(t, new RegExp(`${LOCKED / MIN} min`), t);
  }
  assert.match(texts.join(' '), /TaskStop/);
}));

test('a subagent past its point gets no second count for a message to a running agent', () => {
  const agents = [{ id: 'ag1', spawnInput: { name: 'builder' } }];
  at({ used: HARD, agents }, (s) => {
    const dir = path.join(s.home, base['ctxbudget.state_root'], base['ctxbudget.latch_dir']);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'sub1' + base['ctxbudget.agent_state_ext']), JSON.stringify({ at: s.now(), used: 10, point: 5, order: true, good: s.now() }));
    const send = (to) => s.pretool('SendMessage', { to, message: 'x' }, { agent_id: 'sub1' });
    for (let i = 0; i < base['ctxbudget.fresh_block_report_max']; i++) assert.equal(send('main'), 'allow', 'report ' + i);
    assert.notEqual(send('ag1'), 'allow');
  });
});
