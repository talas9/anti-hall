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

// ---- the lead past its latest rotation point, where Read is refused ----
const handoverDir = (s) => path.join(s.proj, '.anti-hall', 'handovers', new Date(s.now()).toISOString().slice(0, 10), s.sid);
// A session past its latest rotation point with the order already given.
function late(opts, fn) {
  const s = session({ used: 990000, ...opts });
  try {
    const dir = path.join(s.home, '.anti-hall', 'context-pct');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, s.sid + '.json'), JSON.stringify({ pct: 99, usedTokens: 990000, maxTokens: 1000000, ts: s.now() }));
    s.pretool('Bash', { command: 'make' });
    fn(s);
  } finally { s.close(); }
}

// The host's rows that name a Codex session as the lead of an Orca chat and give its reading.
function codexLead(s) {
  const file = path.join(s.root, 'rollout-lead.jsonl');
  const meta = { type: 'session_meta', payload: { id: s.sid, source: 'vscode', originator: 'orca_desktop' } };
  const count = { type: 'event_msg', payload: { type: 'token_count', info: { last_token_usage: { total_tokens: 199000 }, model_context_window: 200000 } } };
  fs.writeFileSync(file, [meta, count].map((r) => JSON.stringify(r)).join('\n') + '\n');
  return { turn_id: 't1', model: 'gpt-5-codex', transcript_path: file };
}

test('past the latest rotation point the refusal is whole in the message, at most 800 units, with no details link', () => {
  const sid = '01234567-89ab-cdef-0123-456789abcdef';
  for (const codex of [false, true]) {
    late({ sid }, (s) => {
      const file = s.handover();
      const v = s.pretool('WebSearch', { query: 'x' }, codex ? codexLead(s) : {});
      const reason = JSON.parse(JSON.parse(v).exact.out).reason;
      const action = reason.slice(reason.indexOf('Do instead: ') + 'Do instead: '.length);
      assert.match(action, /^pause all actions\./, reason);
      assert.doesNotMatch(reason, /details|…/);
      const writes = codex ? ['apply_patch the handover', 'INDEX.md'] : ['Write/Edit/MultiEdit the handover', 'INDEX.md', 'progress notes'];
      for (const part of [...writes, 'git status, git add, git commit, git push, ps', 'handovers done ' + file]) assert.ok(action.includes(part), part + ' in ' + action);
      assert.equal(action.split(file).length, 2, 'the path is written once: ' + action);
      assert.match(action, /last and end your turn\.$/);
      // measured as if the path were 160 characters long
      const units = action.length + Math.max(0, 160 - file.length);
      assert.ok(units <= 800, `${units} units: ${action}`);
    });
  }
});

test('past the latest rotation point: the handover, its index, progress notes and one plain ps or git command pass', () => late({}, (s) => {
  const dir = handoverDir(s);
  const allowed = [
    ['Write', { file_path: path.join(dir, 'HANDOVER.md') }], ['Edit', { file_path: path.join(s.proj, '.anti-hall', 'handovers', 'INDEX.md') }],
    ['Write', { file_path: path.join(s.proj, '.anti-hall', 'progress', '2030-01-01', s.sid + '.md') }],
    ['Bash', { command: 'ps' }], ['Bash', { command: 'ps aux' }], ['Bash', { command: 'git status' }],
  ];
  for (const [tool, input] of allowed) assert.equal(s.pretool(tool, input), 'allow', tool + ' ' + JSON.stringify(input));
  const refused = [
    ['Bash', { command: 'ps aux | grep x' }], ['Bash', { command: 'ps > f' }], ['Bash', { command: 'ps; rm x' }], ['Bash', { command: 'psql' }],
    ['Bash', { command: 'git add a && git commit -m x' }], ['Bash', { command: 'echo x >> .anti-hall/progress/n.md' }],
    ['Edit', { file_path: path.join(s.proj, 'src.js') }],
  ];
  for (const [tool, input] of refused) assert.notEqual(s.pretool(tool, input), 'allow', tool + ' ' + JSON.stringify(input));
}));
