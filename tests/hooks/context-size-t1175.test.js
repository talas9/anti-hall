'use strict';
// T-1175: a statusline reading holds a percent of Claude Code's auto-compact window (450000 here) beside a 1000000 window size, with no
// token count. The session's size comes from the transcript; the percent is only a ceiling (mid-turn) and, converted with the
// auto-compact window, the fallback when the transcript says nothing.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session } = require('./support/clear-host.js');

const WINDOW = { ANTIHALL_CONTEXT_WINDOW_TOKENS: '1000000', CLAUDE_CODE_AUTO_COMPACT_WINDOW: '450000' };

function run(opts, fn) {
  const s = session({ surface: 'terminal', env: WINDOW, used: 255482, ...opts });
  try { fn(s); } finally { s.close(); }
}
// the statusline's record, as phasebar.rs writes it
function stored(s, pct, extra) {
  const dir = path.join(s.home, '.anti-hall', 'context-pct');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, s.sid + '.json'), JSON.stringify({ pct, usedTokens: null, maxTokens: 1000000, ts: s.now(), ...extra }));
}
const transcript = (s) => s.payload().transcript_path;
const addRow = (s, o) => fs.appendFileSync(transcript(s), JSON.stringify({ timestamp: new Date(s.now()).toISOString(), ...o }) + '\n');
const edit = (s) => s.pretool('Edit', { file_path: path.join(s.proj, 'src.js'), old_string: 'a', new_string: 'b' });

function quiet(s) {
  assert.equal(edit(s), 'allow');
  assert.equal(s.prompt('please go on'), '');
  assert.deepEqual(s.stop(), { nag: '', rotate: '' });
  assert.notEqual(s.latch().fired, true);
}

test('the measured case: 57 percent of the auto-compact window is 255K, no order and no hard stop', () => run({}, (s) => {
  stored(s, 57);
  quiet(s);
}));

test('the measured case with the order already given: the hard stop does not refuse at 255K', () => run({}, (s) => {
  stored(s, 57);
  fs.mkdirSync(path.join(s.home, '.anti-hall', 'auto-handover'), { recursive: true });
  fs.writeFileSync(path.join(s.home, '.anti-hall', 'auto-handover', s.sid + '.json'), JSON.stringify({ fired: true, firedAt: s.now(), child: false }));
  assert.equal(edit(s), 'allow');
}));

test('a transcript past the hard stop still blocks', () => run({ used: 400000 }, (s) => {
  stored(s, 89);
  assert.match(edit(s), /400K/); // the first call carries the order, every later one is refused
  assert.match(edit(s), /"decision\\*":\\*"block.*400K.*Edit is refused/);
}));

test('a transcript past the point still orders the handover on a prompt', () => run({ used: 375000 }, (s) => {
  stored(s, 83);
  assert.match(s.prompt('please go on'), /handover/i);
  assert.equal(s.latch().fired, true);
}));

test('an advisor turn counts its last message iteration, not the billing sum', () => run({ used: null }, (s) => {
  const it = (type, n) => ({ type, input_tokens: n, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 });
  addRow(s, { type: 'assistant', message: { id: 'adv', role: 'assistant', model: 'claude-opus-4-7[1m]', usage: { input_tokens: 505482, cache_creation_input_tokens: 0, cache_read_input_tokens: 0, iterations: [it('message', 250000), it('advisor_message', 260000), it('message', 255482)] }, content: [{ type: 'text', text: 'ok' }] } });
  stored(s, 57);
  quiet(s);
}));

test('a stored percent well under the limit reads no transcript before a tool call', () => run({}, (s) => {
  stored(s, 20);
  s.reads.length = 0;
  assert.equal(edit(s), 'allow');
  assert.deepEqual(s.reads, []);
}));

test('no transcript usage: the stored percent is converted with the auto-compact window', () => run({ used: null }, (s) => {
  stored(s, 57); // 256.5K
  quiet(s);
  s.advance(120000); // past the mid-turn check's rate limit
  stored(s, 90); // 405K
  assert.match(edit(s), /405K/);
}));

test('no transcript usage and no auto-compact window: the percent is of the stated window', () => run({ used: null, env: { ANTIHALL_CONTEXT_WINDOW_TOKENS: '1000000' } }, (s) => {
  stored(s, 57);
  assert.match(s.prompt('please go on'), /handover/i);
}));

test('a stored token count is taken as it is', () => run({ used: null }, (s) => {
  stored(s, 57, { usedTokens: 255482 });
  quiet(s);
}));

test('after a compaction the earlier usage and the older reading say nothing', () => run({ used: 400000 }, (s) => {
  stored(s, 89);
  s.advance(5000);
  addRow(s, { type: 'system', subtype: 'compact_boundary' });
  s.advance(1000);
  quiet(s);
}));

test('a Codex reading is the rollout token count, whatever a stored record says', () => run({ used: null }, (s) => {
  const rollout = path.join(s.home, 'rollout-x.jsonl');
  const count = (n) => fs.writeFileSync(rollout, JSON.stringify({ type: 'event_msg', payload: { type: 'token_count', info: { last_token_usage: { total_tokens: n }, model_context_window: 1000000 } } }) + '\n');
  stored(s, 90);
  count(100000);
  const r = s.reading(rollout);
  assert.deepEqual([r.used, r.max, r.source], [100000, 1000000, 'codex-transcript']);
}));

// Codex: a statusline-form record at 190K of 200K, the order already given, an Edit call. `rows` are the rollout's lines; null: no rollout file.
function codexEdit(s, rows) {
  const rollout = path.join(s.home, '.codex', 'sessions', 'rollout-x.jsonl');
  fs.mkdirSync(path.dirname(rollout), { recursive: true });
  if (rows) fs.writeFileSync(rollout, rows.map((r) => JSON.stringify(r) + '\n').join(''));
  stored(s, 95, { usedTokens: 190000, maxTokens: 200000 });
  fs.mkdirSync(path.join(s.home, '.anti-hall', 'auto-handover'), { recursive: true });
  fs.writeFileSync(path.join(s.home, '.anti-hall', 'auto-handover', s.sid + '.json'), JSON.stringify({ fired: true, firedAt: s.now(), child: true }));
  return s.pretool('Edit', { file_path: '/elsewhere/f.rs', old_string: 'a', new_string: 'b' }, { turn_id: 't1', transcript_path: rollout });
}
const CODEX = { used: null, child: true, env: {} };
const iso = (ms) => new Date(ms).toISOString();

test('Codex: a rollout that cannot be read does not lift the hard stop', () => run(CODEX, (s) => {
  assert.match(codexEdit(s, null), /190K.*Edit is refused/);
}));

test('Codex: a compaction since the stored reading voids it, an older one does not', () => {
  for (const row of [(at) => ({ timestamp: at, type: 'compacted', payload: {} }), (at) => ({ timestamp: at, type: 'event_msg', payload: { type: 'context_compacted' } })]) {
    run(CODEX, (s) => assert.equal(codexEdit(s, [row(iso(s.now() + 1000))]), 'allow'));
    run(CODEX, (s) => assert.match(codexEdit(s, [row(iso(s.now() - 60000))]), /190K.*Edit is refused/));
  }
});

test('Codex: a readable rollout figure still outranks the stored one', () => run(CODEX, (s) => {
  const count = { timestamp: iso(s.now()), type: 'event_msg', payload: { type: 'token_count', info: { last_token_usage: { total_tokens: 30000 }, model_context_window: 200000 } } };
  assert.equal(codexEdit(s, [count]), 'allow');
}));
