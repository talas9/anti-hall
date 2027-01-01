'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const host = require('../../tests/hooks/support/engine-host.js');

const defaults = host.defaults();
const sid = 'session-1';
const cwd = '/workspace/project';
const other = '/workspace/elsewhere';
const rel = '.anti-hall/handovers/2027-01-02/session-1/HANDOVER.md';
const chat = 'chat-aaaa1111';
const stopOrder = '[Orca: mail from your workers, whole in orca_mail. If you have not handled one and its text is not there, you have not read it yet; read it with: orca orchestration inbox --id <id> --full]\nPlease stop and wait';
const afterHandover = '1970-01-01T00:00:02.000Z';
const mailRows = [
  { type: 'event_msg', payload: { type: 'user_message', message: stopOrder } },
  ...['user', 'developer'].map((role) => ({ type: 'response_item', payload: {
    type: 'message', role, content: [{ type: 'input_text', text: stopOrder }],
    internal_chat_message_metadata_passthrough: { content_item_metadata: [{
      provenance: role === 'user' ? { type: 'user', kind: 'text' } : { type: 'orca_mail' },
    }] },
  } })),
].map((row) => ({ ...row, timestamp: afterHandover }));

function fixture() {
  const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js', 'handover-hygiene.js', 'auto-rotate.js'], {
    ahHost: new Proxy({}, { get: () => () => null }),
  });
  const state = new Map();
  Object.assign(ctx.ah, {
    cfg: (key) => defaults[key], cfgNum: (key) => Number(defaults[key]), cfgGen: () => 1, metric() {}, unable() {},
    clock: { now: () => 1000 }, env: { get: () => null }, re: host.re,
    home: () => '/home/test', path: { isAbsolute: path.isAbsolute, join: path.join },
    harness: { envIdentity: () => chat },
    fs: { isFile: () => true, mtimeMs: () => 1000, realpath: (p) => p, readdir: () => null },
    settings: { bool: () => true, skipped: () => false },
    state: {
      readText: (key) => state.get(key) ?? null,
      writeAtomic: (key, value) => (state.set(key, value), true),
      appendFile: (key, value) => (state.set(key, (state.get(key) ?? '') + value), true),
      lock: () => 1, unlock() {},
    },
  });
  ctx.ho.sessionProjectRoot = (dir) => dir;
  ctx.cb.localDate = () => '2027-01-02';
  return { ctx, state };
}

test('proof covers a 50 MiB rollout from its first row without retaining the transcript', (t) => {
  const { ctx } = fixture();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-rollout-proof-'));
  t.after(() => fs.rmSync(dir, { recursive: true }));
  const rollout = path.join(dir, 'rollout.jsonl');
  const open = { type: 'event_msg', payload: { type: 'task_started', turn_id: 'first-turn' } };
  const filler = JSON.stringify({ type: 'event_msg', payload: { type: 'token_count', output: 'x'.repeat(20_000) } }) + '\n';
  fs.writeFileSync(rollout, JSON.stringify(open) + '\n');
  const count = Math.ceil(50 * 1024 * 1024 / filler.length);
  const block = filler.repeat(32);
  for (let i = 0; i < count; i += 32) fs.appendFileSync(rollout, block);
  const size = fs.statSync(rollout).size;
  Object.assign(ctx.ah.fs, {
    size: () => size, tailLines: () => assert.fail('proof read the tail'),
  });
  ctx.ah.transcript.scanLines = (file, each) => {
    const fd = fs.openSync(file, 'r');
    const chunk = Buffer.alloc(64 * 1024);
    let partial = '';
    try {
      for (let n; (n = fs.readSync(fd, chunk)) > 0;) {
        const lines = (partial + chunk.toString('utf8', 0, n)).split('\n');
        partial = lines.pop();
        if (!lines.every(each)) return false;
      }
      return partial === '' || each(partial);
    } finally { fs.closeSync(fd); }
  };
  ctx.wd.tmpdir = () => dir;
  const proof = ctx.cb.rolloutProof({ transcript_path: rollout, cwd }, 1000);
  assert.equal(proof?.fresh, true);
  assert.equal(proof.turn, 'first-turn');
  assert.equal(proof.size, size);
});

test('owner input after the handover or without a timestamp holds clear', () => {
  const { ctx } = fixture();
  const count = { type: 'event_msg', payload: { type: 'token_count' } };
  const event = { type: 'event_msg', payload: { type: 'user_message', message: 'Please stop and wait' } };
  const message = { type: 'response_item', payload: {
    type: 'message', role: 'user', content: [{ type: 'input_text', text: 'Please stop and wait' }],
  } };
  const later = afterHandover;
  const earlier = '1970-01-01T00:00:00.500Z';
  const injected = { ...message, payload: { ...message.payload,
    internal_chat_message_metadata_passthrough: {
      content_item_metadata: [{ provenance: { type: 'harness', hook: true } }],
    },
  } };
  const completed = { type: 'event_msg', payload: { type: 'item_completed', item: { type: 'UserMessage' } } };
  let rows;
  ctx.ah.fs.size = () => 100;
  ctx.wd.tmpdir = () => '/tmp';
  ctx.ah.transcript.scanLines = (_file, each) => rows.every((row) => each(JSON.stringify(row)));
  const proof = (row) => {
    rows = [count, row];
    return ctx.cb.rolloutProof({ transcript_path: '/session/rollout.jsonl', cwd }, 1000)?.fresh;
  };
  for (const row of [event, message, completed]) {
    assert.equal(proof({ ...row, timestamp: later }), false, row.type);
    assert.equal(proof({ ...row, timestamp: earlier }), true, row.type);
    assert.ok(proof(row) == null, row.type);
    assert.ok(proof({ ...row, timestamp: 'unreadable' }) == null, row.type);
  }
  assert.equal(proof(injected), true);
  assert.equal(proof({ ...injected, payload: { ...injected.payload, role: 'developer' } }), true);
  const verdicts = mailRows.map(proof);
  assert.deepEqual(verdicts, [false, false, false]);
  assert.deepEqual(mailRows.map(({ payload, ...row }) => proof({ ...row, payload: {
    ...payload, message: undefined, content: payload.content?.map(() => null),
  } })), [false, false, false]);
  assert.deepEqual(mailRows.map((row) => proof({ ...row, timestamp: earlier })), [true, true, true]);
  assert.equal(proof({ ...message, timestamp: later, payload: { ...message.payload,
    content: [{ type: 'input_text', text: '[Orca: mail from your workers,] Please stop' }],
  } }), false);
});

test('an unreadable spawn result holds even after the handover overtakes the call', () => {
  const { ctx } = fixture();
  const proto = defaults['agent_nudge.rollout'];
  const spawn = { type: 'response_item', timestamp: afterHandover, payload: {
    type: 'function_call', name: proto.spawn, call_id: 'spawn',
  } };
  const output = (value) => ({ type: 'response_item', timestamp: afterHandover, payload: {
    type: 'function_call_output', call_id: 'spawn', output: value,
  } });
  const proof = (rows) => {
    ctx.ah.transcript.scanLines = (_file, each) => rows.every((row) => each(JSON.stringify(row)));
    return ctx.cb.rolloutProof({ transcript_path: '/session/rollout.jsonl', cwd }, 2500);
  };
  ctx.ah.fs.size = () => 100;
  ctx.wd.tmpdir = () => '/tmp';
  assert.equal(proof([output(null)])?.fresh, true);
  assert.equal(proof([spawn, output(null)]), null);
  assert.equal(proof([spawn, output('unreadable')]), null);
  assert.equal(proof([spawn, output('{"task_name":"helper"}')]), null);
  assert.equal(proof([spawn, output('{}')])?.fresh, true);
});

test('projected tool input keeps older helper and turn evidence and holds recent or undated work', () => {
  const { ctx } = fixture();
  const proto = defaults['agent_nudge.rollout'];
  const old = '1970-01-01T00:00:00.500Z';
  const id = '68ce1d80-9f2d-4aa5-bcaf-3563d5dcb239';
  const start = { type: 'event_msg', payload: { type: 'task_started', turn_id: 'open-turn' } };
  const helper = { type: 'event_msg', timestamp: old, payload: { type: 'item_completed', item: {
    type: proto.activity, [proto.thread]: id, [proto.kind]: proto.start,
  } } };
  const row = { type: 'response_item', payload: {
    type: 'custom_tool_call', name: proto.wrapper, call_id: 'wrapper', work_not_judged: true,
  } };
  const complete = { type: 'event_msg', payload: { type: 'task_complete', turn_id: 'open-turn' } };
  const proof = (input, last = []) => {
    ctx.ah.transcript.scanLines = (_file, each) => [start, helper, input, ...last].every((item) => each(JSON.stringify(item)));
    return ctx.cb.rolloutProof({ transcript_path: '/session/rollout.jsonl', cwd }, 1000);
  };
  ctx.ah.fs.size = () => 100;
  ctx.wd.tmpdir = () => '/tmp';
  ctx.cb.helperTurn = () => ({ running: true });
  const older = proof({ ...row, timestamp: old });
  assert.equal(older.fresh, true);
  assert.equal(older.turn, 'open-turn');
  assert.deepEqual(Array.from(older.tasks, (task) => task.id), [id]);
  assert.equal(proof({ ...row, timestamp: afterHandover }, [complete])?.fresh, false);
  assert.equal(proof(row), null);
});

test('done in a different shell directory uses the chat project for ownership and the refusal path', () => {
  const { ctx, state } = fixture();
  ctx.ah.env.get = (key) => key === 'CLAUDE_CODE_SESSION_ID' ? sid : null;
  ctx.cb.codexLead = () => true;
  ctx.cb.ownChat = () => chat;
  ctx.cb.complete = () => true;
  ctx.cb.doneRole = () => 'primary';
  ctx.hhClearFollows = () => ({ follows: false });
  state.set(ctx.cb.codexOrderRel(chat), JSON.stringify({ session_id: sid, cwd, transcript_path: '/session/rollout.jsonl' }));
  const wrong = ctx.opDone({ cwd: other, args: ['done', other + '/' + rel, '--role', 'primary'] }).exact;
  assert.equal(wrong.code, 1);
  assert.ok(wrong.err.includes(cwd + '/.anti-hall/handovers/'), wrong.err);
  assert.equal(state.has(ctx.cb.doneRel(sid)), false);
  const get = ctx.ah.env.get;
  ctx.ah.env.get = () => null;
  const unbound = ctx.opDone({ cwd: other, args: ['done', cwd + '/' + rel, '--role', 'primary'] }).exact;
  assert.equal(unbound.code, 1);
  assert.ok(unbound.err.includes(cwd), unbound.err);
  ctx.ah.env.get = get;
  const right = ctx.opDone({ cwd: other, args: ['done', cwd + '/' + rel, '--role', 'primary'] }).exact;
  assert.equal(right.code, 0, right.err);
  assert.equal(ctx.cb.doneHandover({ session_id: sid, cwd }).filePath, cwd + '/' + rel);
});

test('Codex done requires a verified chat order and Claude can use its shell directory', () => {
  const { ctx, state } = fixture();
  ctx.cb.codexLead = () => true;
  ctx.cb.ownChat = () => chat;
  ctx.cb.complete = () => true;
  ctx.cb.doneRole = () => 'primary';
  ctx.hhClearFollows = () => ({ follows: false });
  ctx.ah.env.get = (key) => key === 'CODEX_THREAD_ID' ? sid : null;
  const record = () => ctx.opDone({ cwd: other, args: ['done', other + '/' + rel, '--role', 'primary'] }).exact;
  const order = ctx.cb.codexOrderRel(chat);
  for (const contents of [undefined, 'not JSON', JSON.stringify({ session_id: sid, cwd: '.', transcript_path: '/session/rollout.jsonl' }),
    JSON.stringify({ session_id: 'other-session', cwd: other, transcript_path: '/session/rollout.jsonl' })]) {
    state.set(order, contents);
    const result = record();
    assert.equal(result.code, 1, result.err);
    assert.match(result.err, /verified Codex chat order/);
    assert.match(result.err, /Keep the saved handover.*tell the lead.*run this command again in the owning chat/);
    assert.equal(state.has(ctx.cb.doneRel(sid)), false);
  }
  state.set(order, JSON.stringify({ session_id: sid, cwd: other, transcript_path: '/session/rollout.jsonl' }));
  assert.equal(record().code, 0);
  state.clear();
  ctx.ah.env.get = (key) => key === 'CLAUDE_CODE_SESSION_ID' ? sid : null;
  assert.equal(record().code, 0);
});

test('request and done writes require true from the host', () => {
  const { ctx, state } = fixture();
  const p = { session_id: sid, cwd };
  const request = ctx.cb.rotFile('auto_rotate.request_prefix', chat);
  const done = ctx.cb.doneRel(sid);
  const write = ctx.ah.state.writeAtomic;
  const failures = [];
  ctx.ah.unable = (reason) => failures.push(reason);
  ctx.ah.env.get = (key) => key === 'CLAUDE_CODE_SESSION_ID' ? sid : null;
  ctx.cb.codexLead = () => true;
  ctx.cb.ownChat = () => chat;
  ctx.cb.ownWorker = () => null;
  ctx.cb.complete = () => true;
  ctx.cb.doneRole = () => 'primary';
  ctx.hhClearFollows = () => ({ follows: false });
  state.set(ctx.cb.codexOrderRel(chat), JSON.stringify({ session_id: sid, cwd, transcript_path: '/session/rollout.jsonl' }));
  const ask = () => ctx.cb.askClear(p, chat, cwd + '/' + rel, null, 0, []);
  const record = () => ctx.opDone({ cwd, args: ['done', cwd + '/' + rel, '--role', 'primary'] }).exact.code;
  for (const fail of [() => false, () => { throw new Error('write failed'); }]) {
    ctx.ah.state.writeAtomic = (key, value) => key === request || key === done ? fail() : write(key, value);
    assert.equal(ask(), false);
    assert.equal(record(), 1);
    assert.equal(state.has(request), false);
    assert.equal(state.has(done), false);
  }
  assert.deepEqual(failures, [
    'auto-rotate:request_write', 'handovers:done_record',
    'auto-rotate:request_write', 'handovers:done_record',
  ]);
  ctx.ah.state.writeAtomic = write;
  assert.equal(ask(), true);
  assert.equal(record(), 0);
});

for (const row of mailRows) test(`Stop rechecks ${row.payload.role || row.type} input before recovery`, () => {
  const { ctx, state } = fixture();
  const file = cwd + '/' + rel;
  const p = { session_id: sid, cwd, transcript_path: '/session/rollout-test.jsonl' };
  const request = ctx.cb.rotFile('auto_rotate.request_prefix', chat);
  state.set(ctx.cb.doneRel(sid), JSON.stringify({ sessionId: sid, chatId: chat, cwd, handover: file }));
  const old = { chatId: chat, sessionId: sid, requestedAt: 900 };
  state.set(request, JSON.stringify(old));
  ctx.arAdopt = () => true;
  const cfg = { enabled: true };
  ctx.cb.resolveEffective = () => cfg;
  ctx.cb.getContextPct = () => ({ pct: 90, source: 'codex-transcript' });
  ctx.cb.freshness = () => ({ action: defaults['ctxbudget.fresh_actions'].rotate, cfg });
  ctx.cb.codexLead = () => true;
  ctx.cb.agentsFinish = () => false;
  ctx.cb.ownChat = () => chat;
  ctx.cb.ownWorker = () => null;
  ctx.cb.complete = () => true;
  ctx.cb.doneRole = () => 'primary';
  ctx.ah.settings.num = () => 0;
  ctx.wd.tmpdir = () => '/tmp';
  let mtime = 1000;
  ctx.cb.sessionHandovers = () => [{ filePath: file, real: file, mtimeMs: mtime }];
  ctx.cb.writeLatch(ctx.cb.sessionTag(p), { fired: true, firedAt: 800 });
  const rows = [JSON.stringify({ type: 'event_msg', payload: { type: 'token_count' } })];
  ctx.ah.fs.tailLines = () => rows;
  ctx.ah.fs.size = () => Buffer.byteLength(rows.join('\n'));
  let scanAvailable = false, scanThrows = false;
  ctx.ah.transcript.scanLines = (_file, each) => {
    if (scanThrows) throw new Error('test proof failure');
    return scanAvailable && rows.every(each);
  };
  assert.ok(ctx.decide(p).exact);
  assert.deepEqual(JSON.parse(state.get(request)), { ...old, cancelledAt: 1000 });
  assert.equal(ctx.decide(p), 'allow');
  scanThrows = true;
  for (let i = 0; i < 2; i++) assert.equal(ctx.decide(p), 'allow');
  scanThrows = false;
  scanAvailable = true;
  rows.push(JSON.stringify(row));
  assert.ok(ctx.decide(p).exact);
  assert.deepEqual(JSON.parse(state.get(request)), { ...old, cancelledAt: 1000 });
  assert.equal(ctx.decide(p), 'allow');
  mtime = 2500;
  ctx.ah.clock.now = () => 3000;
  assert.equal(ctx.decide(p), 'allow');
  const recovered = JSON.parse(state.get(request));
  assert.equal(recovered.requestedAt, 3000);
  assert.equal(recovered.handover, file);
  assert.equal(recovered.rolloutBytes, ctx.ah.fs.size());
  assert.equal(recovered.cancelledAt, undefined);
  const lines = state.get(defaults['auto_rotate.dir'] + '/ledger.ndjson').trim().split('\n').map(JSON.parse);
  assert.equal(lines.length, 3);
  assert.ok(lines.every((row) => row.sessionId === sid && row.chatId === chat));
  assert.deepEqual(lines.map((row) => row.detail), ['unknown_rollout', 'check_error', 'stale_rollout']);
});

test('rollout ID and diagnostics limits use the engine defaults', () => {
  const { ctx, state } = fixture();
  const rolloutKey = 'auto_rotate.rollout_id_max', errorKey = 'auto_rotate.failure_error_max';
  assert.equal(defaults[rolloutKey], 1024);
  assert.equal(defaults[errorKey], 240);
  assert.equal(ctx.cb.rolloutId('x'.repeat(1024)), true);
  assert.equal(ctx.cb.rolloutId('x'.repeat(1025)), false);
  const p = { session_id: sid, cwd };
  state.set(ctx.cb.doneRel(sid), JSON.stringify({ sessionId: sid, chatId: chat, handover: cwd + '/' + rel }));
  const error = new Error('x'.repeat(241));
  assert.equal(ctx.arDoneFailure(p, 'default-check', error), true);
  const cfgNum = ctx.ah.cfgNum;
  ctx.ah.cfgNum = (key) => key === rolloutKey ? 8 : key === errorKey ? 6 : cfgNum(key);
  assert.equal(ctx.cb.rolloutId('x'.repeat(8)), true);
  assert.equal(ctx.cb.rolloutId('x'.repeat(9)), false);
  assert.equal(ctx.arDoneFailure(p, 'overridden-check', error), true);
  const lines = state.get(defaults['auto_rotate.dir'] + '/ledger.ndjson').trim().split('\n').map(JSON.parse);
  assert.deepEqual(lines.map((row) => row.error.length), [240, 6]);
});
