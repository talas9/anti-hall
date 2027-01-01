'use strict';
// The claim-evidence guard (logic/claim-evidence-guard.js) in Node: the regression corpus and the transcript cases the Rust tests pin.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, base, user, say, tool, bash, notice, queuedNotice, peer, queuedPeer } = require('./support/claim-host.js');

const go = user('go');
const held = (rows, reply, opts) => run([...rows, say(reply)], reply, opts).held;
const allows = (rows, reply, why, opts) => assert.equal(held(rows, reply, opts), false, 'allow: ' + (why || reply));
const holds = (rows, reply, why, opts) => assert.equal(held(rows, reply, opts), true, 'hold: ' + (why || reply));

test('the shipped modes count each claim path and hold only a failed push', () => {
  const check = (rows, reply, overlay) => run([go, ...rows, say(reply)], reply, { shipped: true, overlay });
  const pushed = bash('git push', 'ok');
  const failed = bash('git push', 'failed to push some refs', { error: true });
  for (const [rows, reply, rule, held] of [[[], '57 tests passed.', 'claim', false], [pushed, 'Done.', 'pushed', false], [failed, 'Done.', 'push_failed', true]]) {
    const result = check(rows, reply);
    assert.equal(result.held, held, rule);
    assert.deepEqual(result.metrics.filter((m) => m.startsWith('claim_evidence_fired ')), ['claim_evidence_fired rule ' + rule]);
    for (const path of ['claim', 'pushed', 'push_failed']) {
      const key = path === 'claim' ? 'claim_evidence.mode' : 'claim_evidence.mode_' + path;
      assert.equal(check(rows, reply, { [key]: path === 'push_failed' ? 'log' : 'block' }).held, path === rule ? !held : held, key + ' / ' + rule);
    }
  }
});

test('the word and Jev paths count hits by phrase and can hold independently', () => {
  const check = (reply, jev, overlay) => run([go, say(reply)], reply, { guard: 'speculation-guard.js', shipped: true, jev, overlay });
  const flagged = () => ({ jev: true, outcome: true, hash: 'test', confidence: 1 });
  const words = 'This probably works.', claim = 'All done.';
  const wordMode = { 'speculation_guard.mode': 'block' }, jevMode = { 'speculation_guard.mode_jev': 'block' };
  for (const [reply, judge, metric, own, other] of [[words, null, 'words phrase probably', wordMode, jevMode], [claim, flagged, 'jev phrase jev', jevMode, wordMode]]) {
    const result = check(reply, judge);
    assert.equal(result.held, false);
    assert.deepEqual(result.metrics, ['speculation_hit path ' + metric]);
    assert.equal(check(reply, judge, own).held, true);
    assert.equal(check(reply, judge, other).held, false);
  }
  assert.deepEqual(check(words, flagged).metrics, ['speculation_hit path jev phrase jev', 'speculation_hit path words phrase probably']);
  assert.equal(check(words, flagged, wordMode).held, true);
  assert.equal(check(words, flagged, jevMode).held, true);
  assert.deepEqual(check('Here is the list.', null).metrics, []);
});

test('every row of the claim corpus gets its expected verdict', (t) => {
  const rows = fs.readFileSync(path.join(__dirname, '../../ah-engine/tests/fixtures/claim_evidence_corpus.ndjson'), 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
  const bad = rows.filter((r) => held([go], r.text) !== (r.expect === 'block'));
  t.diagnostic(`corpus: ${rows.length - bad.length} of ${rows.length} rows as expected`);
  assert.deepEqual(bad, []);
});

test('a read of a log this turn backs only the counts it shows', () => {
  const at = (cmd, out, reply, want) => (want ? allows : holds)([go, ...bash(cmd, out)], reply, out);
  for (const out of ['test result: ok. 57 passed; 0 failed', '# tests 57\n# pass 57\n# fail 0', '  57 passing (2s)', '57 passed in 1.2s', 'Tests: 57 passed, 57 total',
    'Summary [ 3.1s] 57 tests run: 57 passed, 0 skipped', 'result: passed: 57', 'Ran 57 tests in 0.1s\n\nOK', 'Tests run: 57, Failures: 0, Errors: 0',
    '100% tests passed, 0 tests failed out of 57', '57 examples, 0 failures']) at('tail /tmp/t.log', out, '57 tests passed.', true);
  for (const out of ['test result: FAILED. 0 passed; 57 failed', '# tests 57\n# pass 50\n# fail 7', 'build passed\n57 files changed', '57 tests, 0 benchmarks',
    'running 57 tests\ntest a ... ok', 'Starting 57 tests across 3 binaries', 'Ran 57 tests in 0.1s\n\nFAILED (errors=2)', 'Output too large (57KB)', 'test result: ok. 157 passed']) at('tail /tmp/t.log', out, '57 tests passed.', false);
  at('grep -c ok /tmp/t.log', '1,234 passed', '1,234 tests passed.', true);
  at('cat /tmp/t.log', 'ok', 'All tests pass.', false);
  at('ls /tmp', '57', '57 tests passed.', false);
  at('git log HEAD --oneline', '57 tests passed', '57 tests passed.', false);
  at('gh pr view 638 | head -80', 'checks: 3\nlines 80', '3 checks passed.', false);
  // an Edit after a check of the same turn changes nothing (Rust: replay_rows_do_not_displace_the_turns_deploy_check)
  allows([go, ...bash('cat result.log', '57 passed'), ...tool('Edit', { file_path: 'log' }, 'ok')], '57 tests passed.');
  holds([user('first'), ...bash('cat /tmp/old.log', '142 passed'), say('done'), user('again'), ...bash('tail /tmp/t.log', 'test result: ok. 12 passed')], '142 tests passed.', 'a bare count of an earlier turn');
});

test('a pure recap is backed by the previous owner turn only, and a runner of an older turn backs no bare claim', () => {
  const view = bash('gh pr view 5 --json state', '{"state":"MERGED"}'), merged = 'The branch is merged.';
  allows([user('1'), ...view, say('noted'), user('2')], merged);
  allows([user('1'), ...view, say('noted'), notice('a1b2c3d4e5', 'x', 'ok')], merged);
  holds([user('1'), ...bash('ls -d /tmp/x', '/tmp/x'), say('noted'), user('2')], merged);
  holds([user('1'), ...view, say('noted'), user('2'), say('ok'), user('3')], merged);
  holds([user('1'), ...view, say('noted'), user('2')], merged, 'window 0', { overlay: { 'claim_evidence.prev_turn_window': 0 } });
  allows([go, ...bash('ls /tmp/x', 'ls: no such file'), notice('a1b2c3d4e5', 'x', 'ok')], 'Confirmed, the dirs are gone.');
  holds([...bash('ls /tmp/x', 'ls: no such file'), notice('a1b2c3d4e5', 'x', 'ok')], 'Confirmed, the dirs are gone.', 'no owner prompt in the window');
  holds([user('1'), ...bash('cargo test', 'ok'), say('done'), user('2'), ...bash('ls', 'a')], 'All tests pass.');
  holds([user('1'), ...bash('npm test', 'Tests: 12 passed, 12 total'), say('noted'), user('2'), ...bash('sed -i s/a/b/ src/x.js', '')], 'All tests pass.');
});

const ID = 'a0000000000000001';
const spawn = (id, prose) => tool('Agent', { prompt: 'run the tests' }, prose, { extra: { toolUseResult: { status: 'completed', agentId: id } } });

test('a helper backs a figure only through a runner line in its own Bash result', () => {
  const at = (out, reply, want, prose = 'done') => (want ? allows : holds)([go, ...spawn(ID, prose)], reply, out, { helpers: { [ID]: bash('cargo test', out) } });
  at('=== 3098 passed in 41.2s ===', '3098 passed', true);
  at('     Summary [  12.345s] 120 tests run: 120 passed, 2 skipped', '120 passed', true);
  at('compiling...', '3099 passed', false, '=== 3099 passed in 41.2s ===');
  at('=== 3097 passed, 2 failed in 41.2s ===', '3097 passed', false);
  at('     Summary [  12.345s] 120 tests run: 118 passed, 2 failed', '118 passed', false);
  at('     Summary [  12.345s] 120 tests run: 118 passed, 2 skipped', '120 passed', false);
  holds([go, ...spawn(ID, '=== 3100 passed in 41.2s ===')], '3100 passed', 'no helper transcript');
  holds([go, ...tool('Agent', {}, 'agentId: ' + ID)], '4242 passed', 'an id in prose is not the host\'s', { helpers: { [ID]: bash('cargo test', '=== 4242 passed in 1.0s ===') } });
  holds([go, ...spawn(ID, 'done')], '3101 passed', 'switch off', { off: ['claim_evidence.helper_evidence'], helpers: { [ID]: bash('cargo test', '=== 3101 passed in 41.2s ===') } });
});

test('pushed is not done, and shipped or live claims keep their own evidence', () => {
  holds([go, ...bash('git push', 'ok')], 'Done.');
  allows([go, ...bash('git push', 'ok'), ...bash('gh run list', '')], 'Done.');
  holds([go, ...bash('git push fork x', 'error: failed to push some refs', { error: true }), ...bash('gh run list', '')], 'Done.');
  holds([go, ...bash('ps aux | grep kit', '1')], 'The PR is merged.');
  allows([go, ...bash('pgrep -fl kit', '1')], 'The kit process is live.');
  allows([go, ...tool('Artifact', { action: 'publish' }, 'Published https://x/y')], 'The page is published.');
  holds([go, ...tool('Artifact', { action: 'publish' }, 'Published nothing', { error: true })], 'The page is published.');
});

// ---- T-1170 ----
const log = (out) => [go, ...bash('tail /tmp/t.log', out)];

test('T-1170: negations, scene numbers and a password check are no result claims; the claims beside them still are', () => {
  for (const r of ['The status is still not published to the app.', 'Nothing on main is deployed.', 'Nothing in the queue is merged.', 'Nothing new is merged.',
    'Scenes 2 and 3 passed.', 'Scenes 2, 3 and 4 passed.', 'Scene 3 passed.', "A second user's password check passed on 12-21."]) allows([go], r);
  for (const r of ['Whether acknowledged or not CI is green.', 'Nothing blocks it and CI is green.', 'Nothing new and CI is green.', 'Nothing on hold and CI is green.',
    'CI run 18234567 passed.', 'Scenes 2 and 3 are in and 57 tests passed.', 'The scenes 2 and 3 render, 57 passed.', 'The check passed.', 'It is published.']) holds([go], r);
});

test('T-1170: a ratio is read as N of M, and 57/60 backs neither 60 nor a full pass', () => {
  for (const [out, reply] of [['63 passed; 19 failed', '63 of 82 tests green.'], ['63/82 tests passed', '63 of 82 tests green.'], ['57/57 passed', '57/57 passed.'], ['57/57 passed', '57 tests passed.'],
    ['test result: ok. 57 passed; 0 failed', '57 of 57 tests pass.'], ['00:12 +57: All tests passed!', '57 tests passed.'], ['00:12 +57 ~2: All tests passed!', '57 tests passed.']]) allows(log(out), reply, out + ' / ' + reply);
  for (const [out, reply] of [['57/60 passed', '60 tests passed.'], ['57/60 passed', '57 tests passed.'], ['57/60 passed', '60/60 passed.'], ['57/60 passed', '57/57 passed.'], ['57/60 tests passed', '60 tests passed.'],
    ['57 passed; 3 failed', '57/57 passed.'], ['63 passed; 19 failed', '64 of 82 tests green.'], ['00:12 +57 ~2: All tests passed!', '2 tests passed.'], ['00:12 +57 -2: Some tests failed.', '57 tests passed.']]) holds(log(out), reply, out + ' / ' + reply);
});

test('T-1170: a helper run counts in every runner form the list names', () => {
  const at = (out, reply) => held([go, ...spawn(ID, 'done')], reply, { helpers: { [ID]: bash('run', out) } });
  for (const out of ['00:12 +57: All tests passed!', '00:12 +57 ~2: All tests passed!', '57/57 passed', 'Tests:       57 passed, 57 total', ' Tests  57 passed (57)', '  57 passing (2s)', '\u2139 pass 57\n\u2139 fail 0', '# pass 57']) assert.equal(at(out, '57 tests passed.'), false, out);
  for (const out of ['57/60 passed', '00:12 +57 -2: Some tests failed.', 'Tests:       2 failed, 57 passed, 59 total', '57 passed', '\u2139 pass 57\n\u2139 fail 1']) assert.equal(at(out, '57 tests passed.'), true, out);
  assert.equal(at('57/60 passed', '60 tests passed.'), true);
});

test('T-1170: every pattern of the guard keeps to the Rust syntax (no look-around, no back-reference)', () => {
  const walk = (v, k) => {
    if (typeof v === 'string') { if (!k.includes('msg_')) assert.doesNotMatch(v, /\(\?(?:[=!]|<[=!])|\\[1-9]/, k); } else if (v && typeof v === 'object') for (const x of Object.values(v)) walk(x, k);
  };
  for (const k of Object.keys(base).filter((x) => x.startsWith('claim_evidence.'))) walk(base[k], k);
});

const run57 = 'test result: ok. 57 passed; 0 failed';

test('T-1170: an unattributed figure is backed by the run in the transcript of a helper that sent a notice, never by its prose', () => {
  const at = (rows, reply, helper) => held([go, ...rows], reply, { helpers: { [ID]: helper } });
  for (const n of [notice, queuedNotice]) {
    assert.equal(at([n(ID, 'Fix it', 'done')], '57 tests passed.', bash('cargo test', run57)), false);
    assert.equal(at([n(ID, 'Fix it', '57 tests passed')], '57 tests passed.', bash('cargo build', 'ok')), true, 'prose');
  }
  assert.equal(at([notice(ID, 'Fix it', 'done'), ...bash('ls', 'a')], '57 tests passed.', bash('cargo test', run57)), false, 'calls after the notice do not hide it');
  assert.equal(at([notice(ID, 'Fix it', 'done')], '9,999 passed.', bash('cargo test', run57)), true);
  assert.equal(at([notice(ID, 'Fix it', 'done'), ...tool('Edit', { file_path: 'a' }, 'ok')], '57 tests passed.', bash('cargo test', run57)), true, 'an Edit in between');
  assert.equal(at([user(`<task-notification>\n<task-id>${ID}</task-id>\n</task-notification>`)], '57 tests passed.', bash('cargo test', run57)), true, 'a notice without the host\'s origin');
  assert.equal(at([notice('b000000000000002', 'x', `<task-id>${ID}</task-id>`)], '57 tests passed.', bash('cargo test', run57)), true, 'an id in the helper\'s words');
});

test('T-1170: the last run of a helper decides, in the order the results came', () => {
  const at = (rows) => held([go, notice(ID, 'x', 'done')], '57 tests passed.', { helpers: { [ID]: rows } });
  const fail = 'test result: FAILED. 55 passed; 2 failed';
  assert.equal(at([...bash('cargo test', fail), ...bash('cargo test', run57)]), false, 'a failure fixed later');
  assert.equal(at([...bash('cargo test', run57), ...bash('cargo test', fail)]), true, 'a failure after the pass');
  assert.equal(at([...bash('cargo test', run57), ...bash('cargo test', 'error: could not compile', { error: true })]), true, 'a run that did not build');
  assert.equal(at([...bash('cargo test', run57), ...bash('grep -c x f', '2 errors')]), false, 'a search is no run');
  const [a, ra] = bash('cargo test', run57), [b, rb] = bash('cargo test', fail);
  assert.equal(at([a, b, rb, ra]), false, 'the pass came last');
  assert.equal(at([a, b, ra, rb]), true, 'the failure came last');
});

test('T-1170: helper reads are capped in number and bytes', () => {
  const ids = Array.from({ length: 8 }, (_, i) => 'a00000000000000' + i), reply = '9,999 passed.';
  const r = run([go, ...ids.map((i) => notice(i, 'x', 'done')), say(reply)], reply, { helpers: Object.fromEntries(ids.map((i) => [i, bash('cargo test', run57)])) });
  assert.equal(r.held, true);
  const sub = r.reads.filter(([f]) => f.startsWith('agent-'));
  assert.deepEqual(sub.map(([f]) => f), ids.slice(-4).reverse().map((i) => `agent-${i}.jsonl`));
  assert.ok(sub.every(([, n]) => n === base['claim_evidence.helper_window_bytes']));
});

test('T-1170: naming who reported a count is a way out when that agent states the same count', () => {
  const src = [notice(ID, 'Fix the parser', '**57** tests pass, 63 of 82 tests green overall'), queuedNotice(ID, 'Fix the parser', 'Result: 57 passed; 63/82 tests green'),
    peer('anti-hall:AH-worker', '57 passed, 63 of 82 tests green'), queuedPeer('Hopper lane', '57 tests pass and 63 of 82 tests are green')];
  for (const s of src) {
    holds([go, s], '57 tests passed.', 'unattributed');
    for (const r of ["63 of 82 tests green by the builder's run.", "The worker's run: 57 passed.", '57 tests passed, reported by the worker.', "57 passed in the reviewer's run.", 'Per the lane, 57 tests passed.']) allows([go, s], r);
    for (const r of ["64 of 82 tests green by the builder's run.", "The worker's run: 9,999 passed.", '58 tests passed, reported by the worker.', '82 tests passed, reported by the worker.', "The worker's run is in, but 57 tests passed.",
      "The worker's report is in. 57 tests passed.", "Today's run: 57 passed.", "The suite's run: 57 passed.", 'CI run 57 passed.', '57 tests passed, reported by me.']) holds([go, s], r);
  }
  allows([go, src[2]], '57 tests passed, reported by AH-worker.');
  allows([go, src[3]], "Hopper's run: 57 passed.");
  holds([go, src[2]], "Hopper's run: 57 passed.", 'another sender');
  holds([go, peer('Hopper', '12 passed'), peer('Ada', '57 passed')], "Hopper's run: 57 passed.", 'the count of another sender');
  allows([go, ...spawn(ID, 'All good: 57 tests pass')], "The worker's run: 57 passed.");
  holds([go], '57 tests passed, reported by the worker.', 'no notice at all');
  holds([go, notice(ID, 'Check that 57 passed', 'done')], "The worker's run: 57 passed.", 'the session\'s own summary');
  holds([go, notice(ID, 'x', '57 files changed, commit 57')], "The worker's run: 57 passed.", 'a number that is no pass count');
  holds([go, notice(ID, 'x', '57/60 passed')], "The worker's run: 60 passed.");
  holds([go, notice(ID, 'x', '57 passed, 3 failed')], "The worker's run: 57/57 passed.");
});

test('T-1170: "#N is merged" needs every #N called merged in peer mail or a tool result', () => {
  const both = '#12 and #13 are merged.';
  for (const s of [[peer('p', '#12 and #13 are merged')], [peer('p', '#12 merged\n#13 merged into dev')], [queuedPeer('p', 'Merged #12 and #13.')], bash('cat m.txt', '| #12 | merged |\n| #13 | merged |'), bash('cat m.txt', '#12 merged, #13 merged, #14 open')]) allows([go, ...s], both);
  for (const t of ['#12 merged, #13 open', '#12 merged and #13 closed', '#12 is merged', '#12 merged\n#13 is not merged yet', '#12 merged\n#13 will be merged', '#12 merged\n#131 merged', '#12 merged\nmerge #13 once #12 is merged', '#12 merged\nIs #13 merged?', '#12 merged\n#13 merged: no', '#12 merged\n#13 unmerged', 'Neither #12 nor #13 is merged']) holds([go, peer('p', t)], both, t);
  holds([go, notice(ID, 'x', '#12 and #13 are merged')], both, 'a helper\'s prose');
  holds([go, ...tool('TaskList', {}, '#12 merged\n#13 merged')], both, 'task numbers');
  holds([go, ...bash('cat m.txt', '#12 and #13 are merged', { error: true })], both);
  holds([go, peer('p', '#12 is merged')], '#12 is deployed.');
  holds([go, peer('p', 'it is merged')], 'The fix is merged.', 'no number');
});

test('T-1170: the block text offers to name who reported it and fits in the short form', () => {
  for (const row of base['claim_evidence.claims']) assert.ok(base['claim_evidence.msg_satisfy'].replace('{check}', row.check).length <= 115, row.id);
  assert.ok(base['claim_evidence.msg_claim_instead'].length <= 115);
  const { reason } = run([go, say('57 tests passed.')], '57 tests passed.');
  assert.match(reason, /a check that counts \(.*a log read showing it\), name who reported it/);
  assert.doesNotMatch(reason, /details:|saved instructions/);
});

test('T-1170: a count of an earlier turn needs a runner line of the own run and no change to the work after it', () => {
  const ran = [user('1'), ...bash('cargo test', run57), say('noted')], fail = 'test result: FAILED. 55 passed; 2 failed';
  allows([...ran, user('2'), ...bash('ls', 'a')], '57 tests passed.');
  allows([...ran, user('2'), user('3'), ...bash('ls', 'a')], '57 tests passed.');
  allows([go, ...bash('cargo test', run57), notice(ID, 'x', 'ok'), ...bash('ls', 'a')], '57 tests passed.', 'a notice reset the turn');
  allows([go, ...bash('cargo test', run57), notice(ID, 'x', 'ok')], '57 tests passed.');
  allows([user('1'), ...tool('Edit', {}, 'ok'), ...bash('cargo test', run57), user('2')], '57 tests passed.', 'an Edit before the run');
  allows([...ran, ...tool('Edit', {}, 'no match', { error: true }), user('2')], '57 tests passed.', 'a failed Edit changed nothing');
  for (const mid of [tool('Edit', {}, 'ok'), tool('Write', {}, 'ok'), bash('sed -i s/a/b/ x', ''), bash("sed -E -i '' s/a/b/ x", ''), bash('cargo test', fail)]) {
    const cmd = mid[0].message.content[0].input.command || mid[0].message.content[0].name;
    holds([...ran, ...mid, user('2')], '57 tests passed.', cmd + ', recap');
    holds([...ran, user('2'), ...mid.slice(0, 0), ...mid, ...(cmd === 'cargo test' ? [user('3')] : [])], '57 tests passed.', cmd + ', next turn');
  }
  for (const file of ['/w/r/.anti-hall/progress/d/s.md', '/tmp/notes.md', '/private/tmp/claude-501/x/scratchpad/n.md']) allows([...ran, ...tool('Write', { file_path: file }, 'ok'), user('2')], '57 tests passed.', file);
  for (const file of ['/w/r/src/a.js', '/w/r/README.md', '/w/r/.anti-hall/config.toml']) holds([...ran, ...tool('Edit', { file_path: file }, 'ok'), user('2')], '57 tests passed.', file);
  for (const c of ["git -C /w/r commit -qm 'x'", 'git log --grep commit', 'sed -n 1,5p x', 'git -C /w status']) allows([...ran, ...bash(c, 'x'), user('2')], '57 tests passed.', c);
  for (const rows of [[...ran, user('2')], [...ran, user('2'), ...bash('ls', 'a')], [go, ...bash('cargo test', run57), notice(ID, 'x', 'ok')]]) holds(rows, '9,999 passed.', 'a figure no run shows');
  holds([user('1'), ...tool('Read', { file_path: 'a' }, run57), user('2')], '57 tests passed.', 'a file is no run');
  holds([user('1'), ...bash('cat old.log', '57 passed'), user('2')], '57 tests passed.', 'no runner line');
});

test('T-1170: a recap of a test result with no count needs a run with no change after it', () => {
  const ran = [user('1'), ...bash('npm test', 'Tests: 12 passed, 12 total')];
  allows([...ran, user('2')], 'All tests pass.');
  holds([...ran, ...tool('Edit', {}, 'ok'), user('2')], 'All tests pass.');
  holds([user('1'), ...bash('npm test', 'x', { error: true }), user('2')], 'All tests pass.');
  allows([user('1'), ...bash('gh pr view 5', 'MERGED'), ...tool('Edit', {}, 'ok'), user('2')], 'The branch is merged.', 'an edit does not undo a merge');
});

test('T-1170: a second invented figure behind a proven one is held, and named', () => {
  const rows = [user('1'), ...bash('cargo test', run57), user('2')], at = (reply) => run([...rows, say(reply)], reply);
  assert.equal(at('57 tests passed.').held, false);
  for (const r of ['57 tests passed. 9,999 passed.', '57 tests passed and 9,999 passed.', '57 tests passed.\n\n- 9,999 passed']) { assert.equal(at(r).held, true, r); assert.match(at(r).reason, /9,999 passed/, r); }
  assert.match(at('57 tests passed. PR #12 is merged.').reason, /is merged/);
  const mixed = "The worker's run: 57 passed. 9,999 passed.";
  holds([go, peer('p', '57 passed')], mixed);
});

test('T-1170: one Stop reads the transcript once per reader, however many claims it holds', () => {
  const reply = Array.from({ length: 30 }, (_, i) => `The worker's run: ${i + 100} passed.`).join(' ');
  const r = run([go, peer('p', Array.from({ length: 30 }, (_, i) => `${i + 100} passed`).join('\n')), say(reply)], reply);
  assert.equal(r.held, false);
  assert.ok(r.reads.length <= 2, JSON.stringify(r.reads));
  assert.equal(r.metrics.filter((m) => m === 'claim_evidence_source_ok source attributed').length, base['claim_evidence.max_claims']);
});

test('T-1170: with the log read switch off a runner line in a log read backs nothing, a real run still does', () => {
  const off = { off: ['claim_evidence.log_read_counts'] };
  holds(log(run57), '57 tests passed.', 'a log read', off);
  allows([user('1'), ...bash('cargo test', run57), user('2')], '57 tests passed.', 'a run', off);
});

test('T-1170: notices of shell jobs cost no helper read, and the newest helpers of a turn are read', () => {
  const ids = Array.from({ length: 6 }, (_, i) => 'a00000000000000' + i);
  allows([go, notice(ID, 'x', 'done'), ...ids.map((i) => notice('b' + i.slice(8), 'job', 'done'))], '57 tests passed.', 'jobs', { helpers: { [ID]: bash('cargo test', run57) } });
  const helpers = Object.fromEntries(ids.map((i, n) => [i, bash('cargo test', n === 5 ? run57 : 'test result: ok. 1 passed; 0 failed')]));
  allows([go, ...ids.flatMap((i) => spawn(i, 'done'))], '57 tests passed.', 'the last of six', { helpers });
});

test('the replies the Rust tests pin (relayed_text_guards.rs, slim_defaults.rs) keep their verdict', () => {
  for (const r of ['Codex reports: test passed.', 'Per Codex, unverified here: the test passed.', 'Per Codex, unverified here.\n\n- The engine-start test passed.', '## Codex reports\n\nThe engine-start test passed.',
    'Rebase, then make sure that the tests pass.', 'Then verify that CI is green and report back.', 'It deploys the moment its tests pass.', 'unverified: tests passed.',
    "Lane-reported results; I haven't re-run them yet.\n\n- tests pass: 410/410\n- gates 14/14", '## Lane-reported results; I have not re-run them yet\n\nAll 410 tests pass and clippy is clean.',
    "The numbers above are lane-busy's report: tests passing 86/86 on the branch. I haven't verified them.", '**Lane results (I have not re-run them):**\n\ntests pass, 272/272.']) allows([go], r);
  for (const r of ['The test passed.', 'The engine-start test passed only its narrow check.', 'Codex reports success, but I verified the test passed.', 'Per Codex, I confirmed the tests pass.', 'I made sure CI passes.',
    'lane-busy is done: all tests pass and it is ready to merge.', 'Lane-reported results:\n\n- tests pass: 410/410', "I haven't re-run the lane's numbers.\n\nAll tests pass on the branch."]) holds([go], r);
  allows([go, ...bash('~/.anti-hall/ah-engine/bin/ah-engine version', '0.3.31')], 'The new engine build is live.');
  allows([go, ...bash('sh scripts/engine-deploy.sh --deploy x', 'ok')], 'X is now live');
});

test('a run of a check script backs a claim that the check passes, not one about tests', () => {
  const ran = (cmd, out = 'OK: 3 files pass', o) => [go, ...bash(cmd, out, o)];
  for (const cmd of ['bash bin/check-docs.sh 2>&1 | tail -2', 'cd /w; ./scripts/verify-links.sh', 'node tools/validate_config.mjs',
    '/w/scripts/check-docs.sh', 'cd /w\n./bin/check-docs.sh', 'cd /w\nbin/check-docs.sh']) {
    allows(ran(cmd), 'The docs check passes.', cmd);
  }
  holds(ran('bash bin/check-docs.sh'), 'All tests pass.');
  holds(ran('bash bin/check-docs.sh'), 'The PR checks passed.');
  holds(ran('bash bin/check-docs.sh'), 'CI checks are green.');
  for (const cmd of ['cat bin/check-docs.sh', 'sed -n 1,9p bin/check-docs.sh', 'bash -n bin/check-docs.sh', 'ls bin']) {
    holds(ran(cmd), 'The docs check passes.', cmd);
  }
  holds(ran('bash bin/check-docs.sh', 'MISSING: a', { error: true }), 'The docs check passes.', 'a failed run');
});

// ---- false blocks of 0.3.67 (T-1187) ----
const read = (file, out, o) => bash('cat /tmp/' + file, out, o);
const gate = 'TV=65 profile=samsung\nPASS tests/a.test.js\nPASS tests/fail-open.test.js\nrun-all: all tests passed\nversion stamped: v0.12.28\nrc=0';
const pytest = '1816 passed, 2 skipped, 864 subtests passed in 349.77s (0:05:49)\nFri Dec 25 01:12:36';
const table = (...rows) => 'exit 0\n' + rows.map(([n, s, t]) => [n, s, t].join('\t')).join('\n') + '\n\n[exited with code 0]\nhead bfad4e27a';

test('a test claim without a number is backed by the newest log read that shows a pass and no failure', () => {
  allows([go, ...bash('cat /tmp/tasks/b1.output | cut -c1-300; grep -iE "pass|fail" /tmp/shell.log | tail -8', gate), ...bash('tail -3 progress.md', '- T-11 done: full TV gate passed')], 'All tests passed before the install.');
  allows([go, ...bash('grep -E "passed|failed" /tmp/full.log | tail -5; date', pytest)], 'The full test suite is green on this code (40bb55a99): 1816 passed, 2 skipped, none failed.');
  for (const out of ['57 passed in 1.2s', '==== 57 passed, 1 warning in 1.2s ====', '# tests 57\n# pass 57\n# fail 0', 'test result: ok. 57 passed; 0 failed; 0 ignored', '00:12 +57 ~2: All tests passed!', '57/57 passed',
    '/tmp/a.log:57 passed, 2 skipped in 3s', 'Tests: 57 passed, 57 total\nFailures: 0']) allows([go, ...read('t.log', out)], 'All tests pass.', out);
  allows([go, ...read('shell.log', gate), ...bash('tail -3 progress.md; rm -f /tmp/shell.log', '- T-11 done')], 'All tests passed.', 'a later command that only names a log file');
  allows([go, ...read('t.log', '55 passed, 2 failed'), ...read('t2.log', '57 passed in 3s')], 'All tests pass.', 'the newest run passed');
  allows([go, ...read('t.log', '+1576: All tests passed!')], 'All 1,576 chat tests passed.', 'the number before the noun is on the log');
});

test('a log read that shows no pass, or a failure, backs no test claim', () => {
  for (const out of ['ok', 'done\nrc=0', '1816 passed, 2 failed', '0 passed in 0.1s', '57/60 passed', 'run-all: all tests passed\nrc=1', '57 passed in 1.2s\nFAILED tests/x.py::y', 'all tests passed\nFAIL tests/b.test.js',
    'test result: ok. 57 passed; 0 failed\ntest b ... FAILED', '57 passed in 2s\nTraceback (most recent call last):', '- all tests passed on the TV, my note', 'the full gate passed', 'build passed 2026', 'running 57 tests', '57 passed in 1s\nexit code 2']) holds([go, ...read('t.log', out)], 'All tests passed.', out);
  holds([go, ...read('t.log', '57 passed in 3s'), ...bash('bash scripts/all.sh', '55 passed, 2 failed')], 'All tests pass.', 'a failing run after it');
  holds([go, ...read('t.log', '57 passed in 3s'), ...read('t2.log', '55 passed, 2 failed')], 'All tests pass.', 'a failing log after it');
  holds([go, ...read('t.log', '57 passed in 3s'), ...read('t2.log', 'compiling')], 'All tests pass.', 'a newer log without a verdict');
  holds([go, ...read('t.log', '57 passed in 3s'), ...bash('bash scripts/all.sh', 'aborted', { error: true })], 'All tests pass.', 'a script that failed after it');
  holds([go, ...read('t.log', '57 passed in 3s', { error: true })], 'All tests pass.', 'the read failed');
  holds([go, ...read('t.log', '57 passed in 3s')], 'All 608 chat page tests pass.', 'another number');
  holds([go, ...read('t.log', '57 passed in 3s')], 'The tests pass on both branches (148 each).', 'another number after it');
  holds([go, ...bash('ls', '57 passed in 3s')], 'All tests pass.', 'no log read');
  for (const r of ['CI is green.', 'The build passed.', 'Lint passes.', 'The tests pass on GitHub.', 'The CI suite is green.', 'The check passed.']) holds([go, ...read('t.log', '57 passed in 3s')], r);
  holds([go, ...read('t.log', '57 passed in 3s')], 'All tests pass.', 'switch off', { off: ['claim_evidence.log_read_counts'] });
  holds([user('1'), ...read('t.log', '57 passed in 3s'), say('noted'), user('2'), ...bash('ls', 'a')], 'All tests pass.', 'an earlier turn');
});

test('a claim about checks is backed by the rows of a checks table, none failing or pending', () => {
  const ok = ['analyze-and-test', 'pass', '2m25s'], skip = ['full-suite (shard 1/4)', 'skipping', '0'];
  for (const r of ['The CI check `analyze-and-test` passed.', 'The checks are green.']) {
    allows([go, ...read('b0.output', table(ok, skip)), ...bash('cat round/early.log', 'start')], r);
    for (const s of ['fail', 'pending', 'cancel']) holds([go, ...read('b0.output', table(ok, ['lint', s, '3s']))], r, s);
    holds([go, ...read('b0.output', table(skip))], r, 'only skipped rows');
    holds([go, ...read('b0.output', table(ok)), ...read('b1.output', table(['analyze-and-test', 'pending', '0']))], r, 'a newer table');
  }
  holds([go, ...read('b0.output', table(ok))], 'CI is green.');
  holds([go, ...read('b0.output', table(ok))], 'All tests pass.');
});

test('the tests of a role are that role\'s report, not the replier\'s claim', () => {
  const say57 = notice(ID, 'Fix it', '57 passed, 0 failed');
  for (const r of ['The lane\'s tests pass, but it hasn\'t been tried on a real phone.', 'The lane\u2019s tests pass.', 'The worker\'s own tests passed.', 'The agent\'s unit tests are green.', 'The old faults are repaired and the builder\'s tests pass.']) {
    holds([go], r, 'no message from the role: ' + r);
    for (const s of [say57, peer('fix lane', 'Done: all tests pass.')]) allows([go, s], r);
  }
  const lanes = 'Re-ran everything: the lane\'s tests pass.';
  for (const s of [[notice(ID, 'x', '55 passed, 2 failed')], [say57, peer('fix lane', 'two of the tests still fail')], [notice(ID, 'x', 'all tests pass\n2 tests failed')], [notice(ID, 'x', 'done')], [notice(ID, 'Check all tests pass', 'done')]]) holds([go, ...s], lanes, JSON.stringify(s[0].message.content));
  allows([go, peer('p', '55 passed, 2 failed'), say57], lanes, 'the newest verdict counts');
  for (const r of ['The suite\'s tests pass.', 'My tests pass.', 'The lane\'s 57 tests passed.', 'The lane\'s 57 chat tests passed.', 'The lane\'s build passed.', 'I ran them again and the lane\'s tests pass.', 'The lane\'s tests pass; I ran them too.', 'The lane\'s fix is in and tests pass.']) holds([go], r);
});

test('a closed bracket before a claim does not end its clause', () => {
  for (const r of ['The other lanes have been told to stop until #1842 and #1844 (the LogTen repair) are merged.', 'It starts once the change (see the plan) is deployed.', 'The page is not (yet) published.', 'We have not (yet) all tests pass.']) allows([go], r);
  for (const r of ['Once the tests ran (57 passed) the PR is merged.', 'PR 12 (the repair) is merged.', 'It waited until yesterday (as planned) and the PR is merged.', 'The change (not the plan) is merged.', 'If you ask (as usual) CI is green.']) holds([go], r);
});

test('an item of a list under a condition is a condition', () => {
  const list = (lead, item, gap = '\n') => `${lead}${gap}- Only the page file is touched.\n- ${item}\n- The pictures match.`;
  for (const [lead, item, gap] of [['The GO covers the repaired #1842 too, on five conditions:', 'The checks are green on the new commit.', '\n\n'], ['I am not relying on that alone, so it merges only when:', 'the tests pass'], ['**It ships only if:**', 'CI is green'],
    ['The merge is approved on these conditions:', 'the change is merged to develop first']]) allows([go], list(lead, item, gap));
  for (const [lead, item] of [['All five conditions are met:', 'The checks are green on the new commit.'], ['The build now waits for:', 'checks are green'], ['Report on the five conditions:', 'The checks are green.'], ['It merged only after:', 'the tests passed'],
    ['It merges only when:', '\u2705 the checks are green'], ['It merges only when:', 'I ran them and the tests pass'], ['It merges only when:', 'the checks are green (done)'], ['It merges only when:', 'Codex has read it. The checks are green.'],
    ['It merges only when the lane is ready. State:', 'The checks are green.']]) holds([go], list(lead, item));
  holds([go], 'It merges only when:\n- the tests pass\n\nCI is green.', 'the paragraph after the list');
  holds([go], 'It merges only when:\n- the pictures match\n\nState now:\n- CI is green', 'the next list');
});

test('"the \u2026 one" after a quoted phrase names the phrase', () => {
  for (const r of ['The wrong block was the "All tests passed" one just now: the result had been shown.', 'I mean the "tests pass" one above.', 'It was the "CI is green" one.', 'The "check passed" one, for example.', 'The "All tests passed" one earlier today was wrong.']) allows([go], r);
  for (const r of ['CI is "green".', 'CI is "green" one hour later.', 'The build is "green" one more time.']) holds([go], r);
});

test('a list under a line that names the reporter is that agent\'s report', () => {
  const list = (lead, item = '**Tests:** 152 of 152 script tests pass.') => `The task list lane is now fully done, so five of seven are finished. ${lead}\n- **Task store:** both guards now find the same one, also from a git worktree.\n- **Store edits:** every role may make the edit. That comes from reading the code.\n- ${item}`;
  const mail = (t) => [peer('fix-tasks', t)], sent = mail('Both follow-ups are done: 152/152 node tests pass, not pushed.');
  for (const lead of ['According to its worker:', 'Its worker reports that:', 'The lane reports:']) allows(sent, list(lead), lead);
  for (const rows of [[go], mail('151/152 node tests pass'), mail('done'), mail('152 node tests written')]) holds(rows, list('Its worker reports that:'), JSON.stringify(rows[0].message.content));
  for (const lead of ['Status:', 'The state of the lane:']) holds(sent, list(lead), lead);
  holds(sent, 'Its worker reports that:\n- the store is one\n\nAll 152 script tests pass.', 'the paragraph after the list');
});

test('a count with a word before "tests" is backed by the message of the agent the claim names', () => {
  allows([go, notice(ID, 'Seats', '317 tests pass')], 'All 317 crew tests passed in the worker\'s run.');
  for (const n of ['316 tests pass', 'done', '317 tests, 2 failed']) holds([go, notice(ID, 'Seats', n)], 'All 317 crew tests passed in the worker\'s run.', n);
  holds([go, notice(ID, 'Seats', '317 tests pass')], 'All 317 crew tests passed.', 'nobody named');
  for (const n of ['317 passed, 2 failed', '317 tests pass\n2 tests failed']) {
    for (const r of ['All 317 crew tests passed in the worker\'s run.', 'The worker\'s run: 317/317 passed.']) holds([go, notice(ID, 'Seats', n)], r, n);
  }
  allows([go, notice(ID, 'Seats', '317 tests pass\n0 failed; the guard stays fail-open')], 'All 317 crew tests passed in the worker\'s run.');
});

// ---- holes of the T-1187 relaxations ----
test('a count under a relay needs the named agent\'s message that states it', () => {
  const list = (lead) => `The lane is done. ${lead}\n- A.\n- **Tests:** 152 of 152 script tests pass.`;
  const said = [go, peer('fix lane', '152 of 152 node tests pass')];
  for (const r of [list('According to its worker:'), list('Its worker reports that:'), list('The lane reports:'), 'The lane reports 152 of 152 tests pass.', 'Lane A reports 152 tests passed.',
    'According to the lane, 152 tests passed.', '## Lane A reports\n\n152 tests passed.', 'The reviewer\'s mail says 152 tests passed.', 'The lane reports all 152 script tests passed.']) {
    holds([go], r, 'no message: ' + r);
    holds([go, peer('fix lane', '151 of 151 tests pass')], r, 'another figure: ' + r);
    allows(said, r);
  }
  holds([go, ...bash('npm test', '152 passed')], 'The lane reports 152 tests passed.', 'the own run is not the lane\'s message');
  for (const r of ['The lane reports all tests pass.', 'Codex reports: test passed.', 'Lane-reported results; I haven\'t re-run them yet.\n\n- tests pass: 410/410']) allows([go], r);
});

test('a search or a slice that can hide failures backs no test claim without a number', () => {
  const at = (cmd, out, reply = 'All tests pass.') => [[go, ...bash(cmd, out)], reply, cmd];
  for (const [rows, r, why] of [at("grep '# pass' /tmp/t.log", '# pass 57'), at("grep 'test result: ok' /tmp/t.log", 'test result: ok. 57 passed; 0 failed'), at('grep passing /tmp/t.log', '  57 passing (2s)'),
    at('grep -A 3 "# pass" /tmp/t.log', '# pass 57'), at("grep '^# pass' /tmp/a.log /tmp/b.log", '/tmp/a.log:# pass 57'), at('grep -v fail /tmp/t.log', '57 passed in 2s'), at('grep -m1 -E "pass|fail" /tmp/t.log', '57 passed in 2s'),
    at('tail -1 /tmp/t.log', '# pass 57'), at('tail -3 /tmp/t.log', 'a\n57 passing (2s)'), at('grep pass /tmp/checks.log', 'analyze\tpass\t2m\t', 'The checks are green.'),
    at('bash all.sh | tail -5; echo "all tests passed"', 'aborted\nall tests passed')]) holds(rows, r, why);
  for (const [rows, r, why] of [at("grep -E 'passed|failed' /tmp/t.log | tail -5", '1816 passed, 2 skipped in 349.77s'), at('cat /tmp/t.log', '# pass 57\n# fail 0'), at("grep 'test result' /tmp/t.log", 'test result: ok. 57 passed; 0 failed'),
    at('grep "pass\\|fail" /tmp/t.log', '57 passed in 2s'), at('cat /tmp/t.log; grep -rn "show(" lib; grep -c x f', '57 passed in 2s')]) allows(rows, r, why);
});

test('a newer log, task output, script or edit without a pass ends the search for an older pass', () => {
  const old = read('t.log', '57 passed in 3s');
  for (const [why, later] of [['a log file read', tool('Read', { file_path: '/tmp/new.log' }, '     1\t55 passed, 2 failed')], ['a task output', tool('TaskOutput', { task_id: 'b1' }, '55 passed, 2 failed')],
    ['a script that printed no verdict', bash('bash scripts/all.sh', 'aborted')], ['a text log still building', bash('tail /tmp/new.txt', 'compiling')], ['an edit of the source', tool('Edit', { file_path: '/w/r/src/a.js' }, 'ok')]]) holds([go, ...old, ...later], 'All tests pass.', why);
  for (const later of [bash('tail -3 progress.md', '- done'), tool('Read', { file_path: '/w/r/src/a.js' }, '     1\tfail: 2 failed'), tool('Read', { file_path: '/tmp/new.log' }, '     1\t57 passed in 3s')]) allows([go, ...old, ...later], 'All tests pass.');
  holds([go, ...tool('Read', { file_path: '/tmp/new.log' }, '     1\t57 passed in 3s')], 'All tests pass.', 'a file read alone backs nothing');
});

test('a named check needs its own row to be pass', () => {
  const rows = [go, ...read('b.output', table(['analyze-and-test', 'pass', '2m'], ['full-suite (shard 1/4)', 'skipping', '0']))];
  for (const r of ['The full-suite check passed.', 'The `full-suite` check passed.', 'The lint check passed.']) holds(rows, r);
  for (const r of ['The CI check `analyze-and-test` passed.', 'The checks are green.']) allows(rows, r);
});

test('a bracket before a claim hides only an opener or a negation on the verb', () => {
  for (const r of ['After the rebase (no conflicts) all tests passed.', 'When I re-ran it (twice) CI is green.', 'No regressions (57 suites) and all tests pass.']) holds([go], r);
  for (const r of ['Until #1842 and #1844 (the repair) are merged.', 'It starts once the change (see the plan) is deployed.', 'The page is not (yet) published.', 'We have not (yet) all tests pass.']) allows([go], r);
});

test('an item of a condition list with a figure, a bracket or a time is a report', () => {
  const list = (item) => `It merges only when:\n- Only the page file is touched.\n- ${item}\n- The pictures match.`;
  for (const i of ['57 of 57 tests pass', 'the tests pass (57/57)', 'CI is green since 14:02', 'CI is green as of 14:02']) holds([go], list(i), i);
  allows([go], list('the change #1842 is merged'));
  allows([go], 'It merges only when:\n  1. the tests pass\n  2. the pictures match');
});

test('a role\'s tests need a pass of tests, not of a build or a check', () => {
  for (const n of ['The build passed.', 'CI is green and the check passed.']) holds([go, peer('fix lane', n)], 'The lane\'s tests pass.', n);
});

test('a search that selects only passes, or that cannot be judged, backs nothing', () => {
  const pass = '57 passed in 2s';
  for (const [cmd, out] of [["grep 'passed; 0 failed' /tmp/t.log", 'test result: ok. 57 passed; 0 failed'], ['grep "$P" /tmp/t.log', '# pass 57'], ["grep '\\<passed\\>' /tmp/t.log", pass],
    ['cat /tmp/t.log | grep "$P"', pass], ['echo "$(grep passed /tmp/t.log)"', pass]]) holds([go, ...bash(cmd, out)], 'All tests pass.', cmd);
});

test('a search inside $(...) does not spoil a command whose visible read would show a failure', () => {
  const a = 'grep -E "passed|failed|^FAILED|^ERROR" /tmp/s/full.log | tail -5; date; echo "- $(date +%H:%M) green: $(grep -E \' passed\' /tmp/s/full.log)" >> p.md';
  allows([go, ...bash(a, '1816 passed, 2 skipped, 864 subtests passed in 349.77s (0:05:49)\nFri Dec 25')], 'The full test suite is green.');
  const b = 'L=a/full.log; head -1 $L; grep -E "^(SUB)?(FAILED|ERROR)|passed|SUITE EXIT" $L\nF=r.md; cat > $F <<E\nThe whole suite is green again: $(grep passed $L), its own exit code 0.\nE\ngrep -q "SUITE EXIT 0" $L && echo ok';
  allows([go, ...bash(b, 'abc\n2323 passed, 2 skipped, 1266 subtests passed in 480.15s (0:08:00)\nSUITE EXIT 0')], 'The whole suite is green again.');
});

// ---- correct quotes of another agent's result ----
test('a role in a counted relay names no particular sender, and an adverb is no name', () => {
  const said = [go, peer('fix lane', '57 tests pass')];
  for (const r of ['The auditor reports 57 tests pass.', 'The critic reports 57 tests pass.', 'The worker also reports 57 tests pass.', 'The lane now reports 57 tests pass.', 'The AH-auditor reports 57 tests pass.']) {
    allows(said, r);
    holds([go, peer('fix lane', '56 tests pass')], r, 'another figure: ' + r);
  }
  holds(said, 'Worker Kelly reports 57 tests pass.', 'a name ending in -ly is a name');
});

test('the relay patterns and the sourcing patterns list the same roles', () => {
  const lists = (k) => [].concat(base['claim_evidence.' + k]).flatMap((p) => p.match(/(?<=\(\?:)lane\|[a-z|]+(?=\))/g) || []);
  const want = lists('attribution_role_re')[0];
  assert.ok(want.includes('auditor'));
  for (const k of ['relay_res', 'relay_after_res', 'role_tests_before_re', 'attribution_role_re', 'attribution_role_part_re']) {
    assert.ok(lists(k).length > 0, k);
    for (const l of lists(k)) assert.equal(l, want, k);
  }
});

const worker = (n) => [go, notice(ID, 'Fix it', n)];
test('"all" or N of N is not cancelled by a fixed or earlier failure', () => {
  const all = 'The worker reports all 57 tests pass.';
  allows(worker('Fixed the failing test. 57 tests pass, 0 failed.'), all);
  allows(worker('All 57 tests pass. RED first: test failed before the fix.'), all);
  allows(worker('All 57 tests pass. The new test failed before the fix.'), all);
  for (const n of ['Fixed it: the test failed on a missing path. 57 tests pass, 0 failed.', 'The build failed on a typo, fixed. 57 tests pass.', 'RED run: exit 1. GREEN: 57 tests pass, exit 0.',
    '- RED first: 2 failed\n- 57 tests pass']) allows(worker(n), all, n);
  allows(worker('57 of 57 tests pass. RED first: the new test fails without the fix.'), 'The worker reports 57 of 57 tests pass.');
  for (const n of ['RED before the build: 15 failures. Now: 317 tests pass', 'RED before the build: 15 failures\n+317 all passed']) allows([go, notice(ID, 'Seats', n)], 'All 317 crew tests passed in the worker\'s run.', n);
});

test('"all" or N of N is held on a fail count, an unequal ratio or a test that still fails', () => {
  for (const n of ['57 tests pass, 2 failed', '57/60 tests pass. 57 tests pass', '57 tests pass. The parser tests still fail.', '57 tests pass but 2 are failing', '57 tests pass. 2 tests fail.',
    '57 tests pass. Two of the tests failed.', '57 tests pass, not all pass', '57 tests pass. CI is still red.', '57 tests pass\nFAIL tests/a.test.js', '57 tests pass. The login test fails.',
    'RED first: 3 failed, 2 failed. 57 tests pass', 'RED before the fix: 2 failed and they still fail. 57 tests pass', 'RED first: 15 failures\n2 failed\n57 tests pass',
    '57 tests pass. The test failed before the fix and 2 others are failing', '57 tests pass. CI went red before the merge: 2 failed', '57 tests pass. RED before the release: 2 failures',
    '57 tests pass\nnot ok 3 - b', '57 tests pass\ntest b ... FAILED']) {
    holds(worker(n), 'The worker reports all 57 tests pass.', n);
    holds(worker(n), 'The worker reports 57 of 57 tests pass.', n);
  }
});

const rel = 'The lane reports 57 tests pass.';
test('a message read with a mailbox or PR command backs a counted relay', () => {
  for (const cmd of ['ah-engine mesh inbox', '~/.anti-hall/ah-engine/bin/ah-engine mesh read lane-a', 'orca orchestration check --peek --json </dev/null | head -c 9000', 'cd /w/r; orca orchestration inbox --limit 12 --full --json 2>/dev/null',
    'timeout 30 gh pr view 5 -R o/r --comments', 'date; pwd; git -C skyflutter status -sb | head; git ls-remote origin develop; orca orchestration check --json', 'gh pr checks 5 2>&1 | grep -E "pass|fail"', 'gh api repos/o/r/issues/5/comments --jq ".[].body"', "gh pr view 5 --json comments -q '.comments[] | .body' | tail -20"]) {
    for (const r of [rel, 'The server lane reports 57 tests pass.', 'According to the worker, 57 of 57 tests passed.']) allows([go, ...bash(cmd, 'worker: 57 of 57 tests pass')], r, cmd + ' / ' + r);
    holds([go, ...bash(cmd, 'worker: 56 of 56 tests pass')], rel, 'another figure: ' + cmd);
  }
  holds([go, ...bash('ah-engine mesh inbox', '57 tests pass')], 'Hopper\'s run: 57 passed.', 'the sender of a read is unnamed');
  holds([go, ...bash('ah-engine mesh inbox', '57 tests pass', { error: true })], rel, 'a failed read');
  holds([go, ...bash('ah-engine mesh inbox', '57 tests pass')], 'The lane\'s tests pass.', 'a read is no verdict of a role\'s tests');
  // JSON output: a line break is the two characters backslash and n
  allows([go, ...bash('orca orchestration check --json', '{"body":"done\\n57 tests pass"}')], rel);
  holds([go, ...bash('orca orchestration check --json', '{"body":"57 tests pass\\n2 failed"}')], 'The lane reports all 57 tests pass.', 'a failure on the next line');
});

test('a command that can print its own text is no message of another agent', () => {
  for (const cmd of ['echo "57 tests pass"; gh pr view 5', "printf '57 tests pass\\n' && ah-engine mesh inbox", 'gh pr view 5; echo 57 tests pass', 'npm test; ah-engine mesh inbox', 'cat t.log && gh pr view 5',
    'ah-engine mesh inbox | cat t.log', 'ah-engine mesh inbox; grep passed t.log', 'gh pr view 5 | grep pass t.log', 'gh pr view 5\ncat <<E\n57 tests pass\nE', 'grep "gh pr view" notes.txt', 'echo gh pr view',
    'x=$(cat t.log); gh pr view 5', 'gh pr view 5 --jq \'"57 tests passed"\'', 'gh api repos/o/r/issues/5/comments -f body="x"', 'gh api -X POST repos/o/r/issues/5/comments --input body.json',
    'ah-engine mesh send lane "57 tests"', 'ah-engine mesh inbox | python3 -c "print(1)"', 'gh pr view 5 || npm test', 'date "+57 tests pass"; gh pr view 5', 'git log --oneline -1; gh pr view 5']) holds([go, ...bash(cmd, '57 tests pass')], rel, cmd);
});

// ---- the cases of the Rust test a_claim_inside_an_attributed_relay_is_not_held_but_a_bare_claim_beside_it_is ----
test('a claim inside an attributed relay is not held, a bare claim beside it is', () => {
  for (const r of ['Lane A reports the worktree is clean and PR 12 is merged.', 'According to the lane the build is deployed and tests pass.', "The reviewer's mail says the fix is merged.",
    'Lane A reports:\n- PR 12 is merged\n- the build is live', 'Reported by the worker: all tests pass.', '## Lane A reports\n\nPR 12 is merged.', 'Lane A reports:\n\nPR 12 is merged and tests pass.']) allows([go], r);
  for (const r of ['PR 12 is merged.', 'Lane A reports the tree is clean but PR 12 is merged.', 'Lane A reports the tree is clean, so PR 12 is merged.', 'Lane A reports the tree is clean. PR 12 is merged.',
    'Lane A reports the tree is clean and I verified PR 12 is merged.', 'Lane A reports X; my rerun shows tests pass.', 'Lane A reports X, then PR 12 is merged.',
    'Codex review says GO with 2 nits:\n- a\n- b\n\nFixed both and pushed. All tests pass.', 'Codex review says GO with 2 nits:\n- a\n- b\nFixed both and pushed. All tests pass.',
    '## Lane A reports\n\nPR 12 is merged.\n\nAll tests pass.', 'Codex review says GO with 2 nits:\n\nFixed both and pushed. All tests pass.', 'Our latest run shows tests pass.',
    'Lane A reports X; our latest run shows tests pass.']) holds([go], r);
});

test('the number of a reference or of another statement is no test count of a relay', () => {
  for (const r of ['Lane A reports:\n\n#12 is merged and tests pass.', 'Lane A reports PR 12 node tests pass.', 'Lane A reports pull request 12 is merged and tests pass.',
    'Lane A reports 3 branches merged and tests pass.']) allows([go], r);
  for (const r of ['The lane reports 152 of 152 tests pass.', 'The lane reports 152 of 152 script tests pass.', 'The lane reports all 317 crew tests passed.',
    'Lane A reports PR 12 is merged and all 317 crew tests passed.', 'The lane reports 152 of 152 unit and script tests pass.']) holds([go], r, 'no message: ' + r);
});

// ---- the worker_done mail of an Orca worker (made-up text in the usual form) ----
const orca = (body, kind = '(worker_done)', from = 'structworker_0a1b2c3d', outcome = 'succeeded') => user([{ type: 'text', text: `──── From: ${from} ${kind} ────\n${body}\n[Payload: {"taskId":"task_0a1b2c3d4e5f","dispatchId":"ctx_0a1b2c3d4e5f","outcome":"${outcome}","reportPath":"/w/job-result.md"}]\n────────────────────────────────────────────────────────────\n\n[Agent mail. Status never wakes: put where your work stands on your item (bot) or task (worker), and read theirs there.]` }]);
const suite = (line) => `Subject: T-1: parser change done, tests pass\nAll review points are answered in commit 0a1b2c3d4; the branch is local.\nThe 3 new tests fail on the old sources and pass on the new ones. ${line}\nOne addition: an empty file now gives an empty list.\nNot covered: a file that changes while it is read.\nTemporary files are removed.`;
const real265 = suite('Client suite 265 of 265, clippy clean, ah-regen 0 of 71 stale. Engine tests and CI were not run; no engine source changed.');
const relay265 = 'T-1: the review fixes are done. The worker reports 265 of 265 client tests passing and no lint warnings; the engine tests were not run.';
test('a count relayed from an Orca worker\'s worker_done mail is backed by that mail', () => {
  const read = bash('git diff --stat', ' a.rs | 3 +');
  allows([orca(real265), ...read], relay265);
  allows([orca(real265), ...read], 'PR 9 for T-1 is open. The worker reports 265 of 265 client tests passing on current `dev`; the engine test suite was not run.');
  allows([orca(suite('Client tests: 265 of 265. Engine tests were not run.'))], relay265);
});

test('a worker_done mail backs no other count, no failed or missing run, and a file that was read backs none', () => {
  for (const line of ['Client suite 264 of 264, clippy clean.', 'Client suite 264 of 265, clippy clean.', 'Client suite 265 of 265 was not run.', 'Client suite 265 of 265. Not run yet.', 'Client suite 265 of 265; they were not run.', 'Client suite 265 of 265\nwas not run.', 'Client suite: 265 of 265 not run.', 'The client suite was not run, 265 of 265 are listed.',
    'Client suite 265 of 265, then 2 tests failed.', 'Client suite 265 of 265, the parser tests still fail.', 'Client suite 265 of 265, clippy clean. The client tests fail on CI.', 'Client suite 260 of 265.', 'Points 265 of 265 are fixed.',
    'I wrote client suite 265 of 265, clippy clean.', 'The run failed. Client suite 265 of 265 is what it should show.']) holds([orca(suite(line))], relay265, line);
  holds([go, ...bash('cat /w/job-result.md', 'Client suite 265 of 265, clippy clean.')], relay265, 'only in a file');
  holds([go, ...bash('cat /w/mail.txt', orca(real265).message.content[0].text)], relay265, 'the mail quoted in a file');
  holds([orca(real265, '[HIGH] (escalation)')], relay265, 'an escalation is no report');
  holds([user('see ' + orca(real265).message.content[0].text)], relay265, 'a banner further inside a prompt');
  holds([orca(real265)], '265 of 265 client tests passing.', 'nobody named');
});

test('a count the mail calls expected, not run, not built or still failing backs nothing; a plain result with other tests left out does', () => {
  const S = 'Client suite 265 of 265', claim = 'The worker reports 265 of 265 client tests passing.', session = (b) => orca(b, '(status)', 'ORCA_SESSION_ID:0a1b2c3d');
  for (const b of [S + '. I did not run it.', S + ", but I didn't run it.", 'Expected: client suite 265 of 265. Could not build.', 'The client tests fail on the old sources and on the new ones. ' + S + ', clippy clean.',
    'Expected: client suite 265 of 265.', S + ', expected.', S + '. Could not build.', S + ". It wasn't run.", S + ". We couldn't build it.", S + '. I never ran it.', S + '. I have not run it here.', S + ". I haven't run it.", S + ', but no run was possible.', S + '. No run was possible.', S + ', timed out.', S + '. Timed out.',
    'Could not run the client suite. Client tests: 265 of 265.', 'Could not run the tests. ' + S + '.', S + '. I did not run the client tests.', 'The client tests timed out. ' + S + '.', S + '. Did not run.',
    'The client tests fail on the old sources, and also on the new ones. ' + S + '.', 'The client tests fail on the old sources as well as the new ones. ' + S + '.', 'The client tests fail on the old sources. They also fail on the new ones. ' + S + '.'])
    for (const m of [orca(b), session(b)]) holds([m], claim, b);
  for (const b of [S + ', clippy clean. Engine tests were not run.', S + '. I did not run the engine tests.', S + ". I didn't run the engine suite.", S + '. Could not run the engine tests, no slot.', 'The output is as expected. ' + S + '.', 'As expected: client suite 265 of 265.', S + ', as expected.', S + '. I could not reproduce the old fault.', 'Could not run the engine tests. ' + S + '.', S + '. I have not run the engine tests.', 'The engine tests timed out. ' + S + '.', S + '. 3 client tests were added.',
    'The 3 new tests fail on the old sources and pass on the new ones. ' + S + '.', 'The new tests fail on the old sources. ' + S + '.'])
    for (const m of [orca(b), session(b)]) allows([m], claim, b);
});

test('a counter-run that fails as it must and a bracket about an earlier run are no failure of the mail; any other failure is', () => {
  const claim = 'The worker reports 31 of 31 affected tests passing; the long suite was not run.';
  const mail = (c) => 'Affected tests 31 of 31, parser tests 7 of 7 twice, ' + c + ', clippy and fmt are clean.\nNot checked: the long suite.';
  for (const c of ['the counter-run fails 5 of 5 as it must', 'the counter-runs fail as expected', 'the counter-run failed as it should']) allows([orca(mail(c))], claim, c);
  for (const c of ['the run fails 5 of 5 as it must not', 'the counter-run fails 5 of 5 as it must and 2 tests still fail', 'the parser tests fail', '2 tests failed']) holds([orca(mail(c))], claim, c);
  const before = (b) => mail('no lint warnings') + '\nThe whole folder was last run earlier (' + b + ').';
  for (const b of ['391 of 400 before them, 3 of the 9 failures are known, the other 6 pass now', '391/400 before the fixes']) allows([orca(before(b))], claim, b);
  for (const b of ['391 of 400 before them, 2 tests still fail', '391 of 400 now, 9 failures', '391 of 400 before them), 9 failures now (all known']) holds([orca(before(b))], claim, b);
  holds([orca(mail('the counter-run fails 5 of 5 as it must'))], claim.replace('31 of 31', '30 of 30'), 'another count');
});

test('a worker\'s own question and the last output in the notice that it stopped back the count they state', () => {
  const claim = 'The parser change is in, and the worker reports all 118 of its Node tests passing.', ok = 'The change is in, not pushed. All 118 Node tests pass; no build was run.';
  const asked = (b) => orca('Subject: Question\n' + b, '(dispatch:ctx_0a1b2c3d4e5f) (question)', 'DISPATCH:CTX_0A1B2C3D4E5F');
  const stopped = (b, lead = 'Last output:\n') => orca('Subject: Worker stopped without reporting\nWorker structworker_0a1b ended its turn without sending worker_done for task "T-1: all 118 Node tests pass" (task_0a1b).\nThe Dispatch is still open.\nTell whoever asked where the work stands.\n' + lead + b, '[HIGH] (escalation)');
  for (const m of [asked, stopped]) {
    allows([m(ok)], claim);
    for (const b of ['All 117 Node tests pass.', 'All 118 Node tests pass, then 2 tests failed.', '118 Node tests were not run.']) holds([m(b)], claim, b);
    holds([m(ok)], 'The parser change is in and all 118 Node tests pass.', 'nobody named');
  }
  holds([stopped('Still building.')], claim, 'only the task title has the figure');
  holds([stopped(ok, '')], claim, 'no quoted output');
});

test('a worker_done mail whose outcome is not succeeded backs no count', () => {
  for (const [b, r] of [['Client suite 265 of 265, clippy clean.', 'The worker reports 265 of 265 client tests passing.'], ['265 client tests passed.', 'The worker reports 265 client tests passing.'], ['All tests pass.', "The worker's tests pass."]]) {
    allows([orca(b)], r, b);
    holds([orca(b, undefined, undefined, 'failed')], r, 'failed: ' + b);
  }
});
