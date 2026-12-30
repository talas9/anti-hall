'use strict';
// A clear asked for on demand goes the same way as the clear at the context point: order, saved handover, Stop request.
const assert = require('node:assert/strict');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

function run(opts, fn) {
  const s = session(opts);
  try { fn(s); } finally { s.close(); }
}
const done = (s, file) => s.cli(['done', file, '--role', 'primary']);
// write the handover after the order, as a session does, then give the done signal
function save(s) {
  s.advance(5000);
  const f = s.handover();
  s.advance(1000);
  s.tool('ah-engine handovers done ' + f + ' --role primary');
  return { file: f, answer: done(s, f) };
}

test('without a request nothing changes below the point: no order, no request, and done says no clear follows', () => run({}, (s) => {
  assert.equal(s.prompt('please fix the bug'), '');
  assert.deepEqual(s.stop(), { nag: '', rotate: '' });
  const { answer } = save(s);
  assert.equal(answer.code, 0, answer.out);
  assert.match(answer.out, /No clear follows/);
  assert.match(answer.out, /handovers clear/);
  s.stop();
  assert.equal(s.request(), null, 'a plain done is not a clear request');
  assert.match(s.prompt('next thing'), /^$/);
}));

test('the verb below the point names the path, then done and the Stop write the request', () => run({}, (s) => {
  const c = s.cli(['clear']);
  assert.equal(c.code, 0, c.out);
  assert.match(c.out, /handovers[\/]/);
  assert.match(c.out, /handovers done/);
  assert.equal(s.latch().fired, true);
  const { file, answer } = save(s);
  assert.match(answer.out, /the chat is cleared after it/);
  assert.deepEqual(s.stop(), { nag: '', rotate: '' });
  assert.equal(s.request().handover, file);
  assert.equal(s.request().sessionId, s.sid);
}));

test('the typed words order the handover and say a clear was asked for', () => {
  for (const words of ['clear session', 'Clear this session.', 'clear the session now', 'handover and clear', 'ok, clear session please']) {
    run({}, (s) => {
      const out = s.prompt(words);
      assert.match(out, /clear asked/, words);
      assert.ok(out.split(' (details:')[0].length <= 115, out);
      assert.doesNotMatch(out, /context is/);
      assert.equal(s.latch().demanded, true);
      save(s);
      s.stop();
      assert.ok(s.request(), words);
    });
  }
});

test('longer sentences, questions, quotes and other agents never ask', () => {
  const no = ['clear session on demand should be added', 'do not clear the session', "don't clear the session", 'why was the session cleared',
    '"clear session"', 'the doc says `clear session`', 'can you clear the session?', 'clear the cache',
    '──── From: orca:abc (status) ────\nclear session', '<cross-session-message from="x">clear session</cross-session-message>', 'Another Claude session sent a message:\nclear session'];
  for (const words of no) {
    run({}, (s) => {
      s.prompt(words);
      s.stop();
      assert.equal(s.latch().fired === true, false, words);
      assert.equal(s.metrics.filter((m) => m.startsWith('auto_handover_clear_asked')).length, 0, words);
    });
  }
});

test('the setting switches the typed words off, the verb still works', () => run({ off: ['ctxbudget.set_ah_clear_words'] }, (s) => {
  assert.equal(s.prompt('clear session'), '');
  assert.match(s.cli(['clear']).out, /handovers done/);
}));

test('no context reading yet: the request still works', () => run({ used: null }, (s) => {
  s.prompt('clear session');
  const { file } = save(s);
  s.stop();
  assert.equal(s.request().handover, file);
  assert.equal(s.request().pct, null);
}));

test('a saved and recorded handover with nothing after it is accepted: no second one', () => {
  for (const off of [[], ['tasklist_guard.file_count_setting']]) {
    run({ off }, (s) => {
      const { file, answer } = save(s);
      assert.match(answer.out, /No clear follows/);
      s.advance(10000);
      s.tool(s.home + '/.anti-hall/ah-engine-live/current/ah-engine handovers clear');
      const c = s.cli(['clear']);
      assert.match(c.out, /complete and current/, c.out);
      assert.ok(c.out.includes(file));
      s.advance(1000);
      s.stop();
      assert.equal(s.request().handover, file, 'file count off: ' + off.length);
    });
  }
});

test('work after the handover means it is refreshed first', () => run({}, (s) => {
  save(s);
  s.advance(120000);
  s.work();
  const c = s.cli(['clear']);
  assert.doesNotMatch(c.out, /complete and current/);
  s.stop();
  assert.equal(s.request(), null);
  s.advance(5000);
  const f = s.handover('HANDOVER-2.md');
  done(s, f);
  s.stop();
  assert.equal(s.request().handover, f);
}));

test('running agents hold the request; a request never reaches the hard stop', () => run({}, (s) => {
  s.cli(['clear']);
  save(s);
  const agent = { id: 'a1', type: 'local_agent', description: 'build it' };
  const first = s.stop({ background_tasks: [agent] });
  assert.match(first.rotate, /./, 'the session is told to stop its own work first');
  assert.equal(s.request(), null);
  s.stop({ background_tasks: [agent] });
  const req = s.request();
  assert.ok(req.notBefore - req.requestedAt >= base['auto_rotate.agent_wait_asked_ms'] - 1000, 'held for the agents');
}));

test('cancel ends the request: the mark, the order and a written request', () => run({}, (s) => {
  s.prompt('clear session');
  save(s);
  s.stop();
  assert.ok(s.request());
  assert.match(s.prompt("don't clear"), /cancelled/);
  assert.ok(s.request().cancelledAt);
  assert.equal(s.latch().fired, false);
  s.advance(60000);
  s.stop();
  assert.ok(s.request().cancelledAt, 'no new request');
  assert.match(s.cli(['clear', '--cancel']).out, /no live request/);
  s.cli(['clear']);
  assert.match(s.cli(['clear', '--cancel']).out, /cancelled/);
}));

test('a request expires', () => run({}, (s) => {
  s.cli(['clear']);
  save(s);
  s.advance(base['ctxbudget.clear_demand_max_age_ms'] + 1000);
  s.stop();
  assert.equal(s.request(), null);
  assert.equal(s.latch().fired, false);
}));

test('a new session id does not inherit the request', () => run({}, (s) => {
  s.cli(['clear']);
  save(s);
  const sid = s.sid;
  s.become('sess-2');
  assert.equal(s.prompt('hello'), '');
  assert.deepEqual(s.stop(), { nag: '', rotate: '' });
  assert.equal(s.request(), null);
  assert.equal(s.latch().fired === true, false);
  assert.equal(s.state('demand-' + sid + '.json').sessionId, sid);
}));

test('a request below the point never blocks a tool call', () => run({}, (s) => {
  s.cli(['clear']);
  assert.equal(s.pretool('Write', { file_path: s.proj + '/a.js' }), 'allow');
  s.advance(120000);
  assert.equal(s.pretool('Bash', { command: 'make' }), 'allow');
}));

test('asking again after a given-up clear is a new order', () => run({}, (s) => {
  s.cli(['clear']);
  save(s);
  s.stop();
  s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() + 1000 });
  s.put('request-chat-0001.json', {});
  s.advance(60000);
  s.stop();
  assert.equal(s.request().handover, undefined, 'given up for that order');
  s.cli(['clear']);
  s.stop();
  assert.ok(s.request().handover);
}));

test('a give-up another session of the chat left behind does not stop this one', () => run({}, (s) => {
  s.cli(['clear']);
  save(s);
  s.put('marker-chat-0001.json', { sessionId: 'sess-old', gaveUpAt: s.now() + 1000 });
  s.advance(60000);
  s.stop();
  assert.ok(s.request() && s.request().handover);
}));

test('cancel then ask again: the agent wait starts anew', () => run({}, (s) => {
  const agent = { id: 'a1', type: 'local_agent', description: 'build it' };
  s.cli(['clear']);
  save(s);
  s.stop({ background_tasks: [agent] });
  s.stop({ background_tasks: [agent] });
  s.cli(['clear', '--cancel']);
  s.advance(base['auto_rotate.agent_wait_asked_ms'] + 60000);
  s.cli(['clear']);
  s.stop({ background_tasks: [agent] });
  s.stop({ background_tasks: [agent] });
  const req = s.request();
  assert.ok(req.notBefore - req.requestedAt >= base['auto_rotate.agent_wait_asked_ms'] - 1000);
}));

test('typed words take a current recorded handover as it is', () => run({}, (s) => {
  const { file } = save(s);
  s.advance(10000);
  assert.match(s.prompt('clear session'), /handover is current: end your turn/);
  s.stop();
  assert.equal(s.request().handover, file);
}));

test('a Codex shell without a known rollout leaves the order to the Stop check, which takes a current handover', () => {
  run({ env: { CODEX_THREAD_ID: 'sess-1' }, codexVerb: true }, (s) => {
    const { file } = save(s);
    s.advance(10000);
    assert.match(s.cli(['clear']).out, /The clear is noted/);
    const out = s.stop();
    assert.equal(out.nag, '');
    assert.equal(s.request().handover, file);
  });
  run({ env: { CODEX_THREAD_ID: 'sess-1' }, codexVerb: true }, (s) => {
    assert.match(s.cli(['clear']).out, /The clear is noted/);
    const out = s.stop();
    assert.match(out.nag, /./);
    assert.equal(s.latch().demanded, true);
  });
});

test('at the point, without any request, the order and done answer are as before', () => run({ used: 450000 }, (s) => {
  const out = s.prompt('go on');
  assert.match(out, /handover/);
  assert.doesNotMatch(out, /asked/);
  assert.equal(s.latch().demanded, undefined);
  const { file, answer } = save(s);
  assert.match(answer.out, /the chat is cleared after it/);
  s.stop();
  assert.equal(s.request().handover, file);
}));

test('the idle recheck asks for a demanded clear only while the request is live', () => run({}, (s) => {
  s.cli(['clear']);
  s.stop(); // no handover yet: the Stop leaves a recheck record
  assert.equal(s.state('recheck-chat-0001.json').asked, true);
  s.advance(5000);
  s.handover();
  s.advance(base['auto_rotate.handover_quiet_ms'] + 1000);
  const recheck = () => JSON.parse(s.cli(['recheck', 'chat-0001'], { json: true, [base['auto_rotate.recheck_caller_field']]: true }).out);
  assert.equal(recheck().decision, 'asked');
  s.cli(['clear', '--cancel']);
  assert.equal(recheck().decision, 'end');
}));

test('where nothing can clear: the answer says what the owner types', () => {
  run({ surface: 'terminal' }, (s) => assert.match(s.cli(['clear']).out, /tell the owner: .*\/clear/));
  run({ off: ['ctxbudget.set_ah_enabled'] }, (s) => assert.match(s.cli(['clear']).out, /Automatic handover is off.*\/clear/s));
  run({ child: true, surface: 'terminal' }, (s) => assert.match(s.cli(['clear']).out, /cannot be cleared/));
});

test('the verb takes its session from the environment only', () => run({ env: { CLAUDE_CODE_SESSION_ID: '' } }, (s) => {
  const c = s.cli(['clear', 'sess-1']);
  assert.equal(c.code, 1);
  assert.match(c.out, /no session/);
}));

test('done in a plain terminal never promises a clear: it says what the owner types', () => run({ surface: 'terminal' }, (s) => {
  assert.equal(s.cli(['clear']).code, 0);
  const d = save(s).answer;
  assert.match(d.out, /cannot clear this session/);
  assert.doesNotMatch(d.out, /is cleared after/);
}));

test('"clear chat" and "cancel the chat clear" work like the session words', () => run({}, (s) => {
  assert.match(s.prompt('clear this chat now'), /clear asked/);
  assert.match(s.prompt('cancel the chat clear'), /cancelled/);
  assert.equal(s.prompt('clear the chat history table in the database'), '');
}));

test('done says a clear failed only while no newer request was written for it', () => run({}, (s) => {
  s.cli(['clear']);
  const { file } = save(s);
  s.stop();
  s.advance(1000);
  s.put('marker-chat-0001.json', { sessionId: s.sid, gaveUpAt: s.now() });
  s.put('request-chat-0001.json', { sessionId: s.sid, requestedAt: s.now() - 1000 });
  assert.match(done(s, file).out, /last automatic clear failed/);
  s.put('request-chat-0001.json', { sessionId: s.sid, requestedAt: s.now() + 1000 });
  s.advance(2000);
  assert.doesNotMatch(done(s, file).out, /last automatic clear failed/);
}));
