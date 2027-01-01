'use strict';
// T-1180: the pause of a report-only agent (the tracker's marker field report_only) asks for its report, not for a commit, and the report
// lifts it, sent to the lead or written. The check's own source and the real text helpers run with the real defaults.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const LONG = 'The cause is the marker the tracker writes again at every tick; see signals.rs, mark_breaker, and the lift in facts.rs.';

// One decision of the check for an agent whose marker is `marker`: the verdict, the removed files and the saved details files.
function decide(marker, tool, input) {
  const removed = [], saved = {};
  const ctx = host.load(['burn-breaker.js'], {
    ah: {
      cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; }, re: host.re, home: () => '/h', clock: { now: () => 0 }, metric() {},
      state: { remove: (f) => removed.push(f), writeAtomic: (f, t) => { saved[f] = t; return true; } },
    },
    ahHost: { shellTokenize: (s) => s.split(/\s+/), shellSplit: (s) => [[s], ['end']], shellSubstitutions: () => [] },
    bbMarker: () => ({ marker, rel: 'breaker/a1.json' }),
  });
  require('node:vm').runInContext(host.libObject('lib/00-core.js', 'text'), ctx);
  const out = ctx.decide({ tool_name: tool, tool_input: input, agent_id: 'a1', session_id: 's1' }, {}, 'PreToolUse');
  return { out, removed, saved: Object.values(saved).join('\n') };
}
const burn = { ts: 0, source: 'burn', tokens: 4e6, tokens_text: '4.0M' };
const only = { ...burn, report_only: true };

test('a report-only agent is asked for its report, never for a commit', () => {
  for (const m of [only, { ...only, source: 'waste', score: 900, hard: 600, reason: 'r' }]) {
    const { out, removed, saved } = decide(m, 'Bash', { command: 'python3 x.py' });
    assert.equal(out.exact.code, 2);
    assert.ok(out.exact.err.includes(cfg['burn.msg_instead_report'].replaceAll('`', '')), out.exact.err);
    assert.doesNotMatch(out.exact.err + saved, /commit/i);
    assert.deepEqual(removed, []);
  }
  assert.ok([...cfg['burn.msg_instead_report']].length <= 115);
  const to = cfg['agent_tracker.report_to'];
  assert.ok(cfg['burn.msg_instead_report'].includes(to.min_chars + '+ characters') && to.names.includes('main'), 'the order names the rule of a report');
});

test('an agent with work to commit keeps the commit order', () => {
  for (const m of [burn, { ...burn, report_only: false }]) {
    assert.match(decide(m, 'Bash', { command: 'python3 x.py' }).out.exact.err, /git -C \/path commit/);
  }
});

test('a report sent to the lead lifts the pause of a report-only agent, a ping or a peer message does not', () => {
  const to = (name, message) => ({ to: name, message });
  assert.deepEqual(decide(only, 'SendMessage', to('main', LONG)), { out: 'allow', removed: ['breaker/a1.json'], saved: '' });
  assert.equal(decide(only, 'SendMessage', to(' Team-Lead ', LONG)).removed.length, 1);
  for (const [m, input] of [[only, to('main', 'still working')], [only, to('fix-tasks', LONG)], [only, to('main', { type: LONG })], [only, {}], [burn, to('main', LONG)]]) {
    assert.deepEqual(decide(m, 'SendMessage', input), { out: 'allow', removed: [], saved: '' }, JSON.stringify(input));
  }
});

test('a written report lifts the pause, and every place the order names is one', () => {
  const places = cfg['burn.msg_instead_report'].match(/[\w./-]+\/<name>\.md/g);
  assert.ok(places.length > 0);
  for (const p of places) assert.equal(decide(only, 'Write', { file_path: '/w/' + p.replace('<name>', 'x'), content: LONG }).removed.length, 1, p);
});

test('a report file shorter than a report passes and lifts nothing; the same length as a sent report lifts', () => {
  const min = cfg['agent_tracker.report_to'].min_chars, path = '/w/reports/r.md';
  const write = (extra) => decide(only, 'Write', { file_path: path, ...extra });
  const edit = (s) => decide(only, 'Edit', { file_path: path, old_string: 'a', new_string: s });
  const shell = (s, op = '>') => decide(only, 'Bash', { command: `echo '${s}' ${op} ${path}` });
  const short = 'y'.repeat(min - 1), full = 'y'.repeat(min);
  for (const got of [write({ content: 'x' }), write({ content: ' '.repeat(min) }), write({}), edit(short), shell(short), shell('x', '>>')]) {
    assert.deepEqual(got, { out: 'allow', removed: [], saved: '' });
  }
  for (const got of [write({ content: full }), edit(full), shell(full), shell(full, '>>')]) assert.equal(got.removed.length, 1);
});

test('a role with no send or write tool is told to end, never to send or write', () => {
  for (const m of [{ ...only, final_reply: true }, { ...only, final_reply: true, source: 'waste', score: 900, hard: 600, reason: 'r' }]) {
    const { out, saved } = decide(m, 'Bash', { command: 'python3 x.py' });
    assert.ok(out.exact.err.includes(cfg['burn.msg_instead_final']), out.exact.err);
    assert.match(out.exact.err, /end now: your final reply is the report/);
    assert.doesNotMatch(out.exact.err + saved, /SendMessage|reports\/|commit what/i);
    assert.ok([...out.exact.err].length < 800, String([...out.exact.err].length));
  }
  assert.ok([...cfg['burn.msg_instead_final']].length <= 115);
  assert.deepEqual(cfg['burn.final_reply_types'], ['AH-reviewer', 'AH-critic', 'AH-auditor', 'AH-investigator', 'AH-verifier', 'AH-reader']);
  const other = decide({ ...only, final_reply: false }, 'Bash', { command: 'python3 x.py' }).out.exact.err;
  assert.match(other, /SendMessage/);
  assert.ok([...other].length < 800, String([...other].length));
});
