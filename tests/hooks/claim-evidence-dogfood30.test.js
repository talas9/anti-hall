'use strict';
// T-1209, second round: replies the claim check held although they are correct, and the nearest false claims that must stay held.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { run, user, say, bash, tool, notice } = require('./support/claim-host.js');

const go = user('go');
const held = (rows, reply, opts) => run([...rows, say(reply)], reply, opts).held;
const allows = (rows, reply, why) => assert.equal(held(rows, reply), false, 'allow: ' + (why || reply));
const holds = (rows, reply, why) => assert.equal(held(rows, reply), true, 'hold: ' + (why || reply));

test('a relay names the lead chat, the babysitter, a team or the deployer, in the usual word orders', () => {
  for (const r of ['The two maps are live per the Primary, who opened both.', 'The Primary reports the site is live.', 'The linter check passed (per the babysitter).',
    'The banner is merged per the babysitter; nobody opened it.', 'The team reports the bundle is released.', 'By the deployer report, the endpoint is live.',
    'The new menu is live, according to the lane (build 4.0).', 'The patch is up, tests passed by the lane\'s report.', 'The web side went in (PR 7, CI green as that lane reports).',
    'All the parser tests pass, says the search lane, and nobody else looked.']) allows([go], r);
  for (const r of ['The two apps are live.', 'The two apps are live, and the Primary waits for them.', 'The banner is merged; the babysitter is still busy.', 'The parser tests pass, say what you like.',
    'The tests pass, as reported.', 'Reportedly the endpoint is live.', 'I asked the Primary and the endpoint is live.', 'The Primary waits, but the endpoint is live.',
    'The primary server list is long and the endpoint is live.']) holds([go], r);
});

const worker = (text) => [go, notice('a1', 'w1', text)];
const relayed = (n) => `The worker reports ${n} tests passed.`;

test('a relayed count is read from the message forms a worker writes its result in', () => {
  for (const [n, text] of [[610, 'Done. npm test 610/610, lint 0 errors.'], [610, 'Guarded. runall.sh 610/0, 2 of 4 mutations caught.'], [610, 'Green: unitpack 610/0, python 205/0.'],
    [44, 'Related tests 44/44, compat OK.'], [44, 'New tests 44/44, all green.'], [44, 'npm test: 44/44'], [212, 'run.sh printed gate x (212 tests), all tests passed, EXIT 0.'],
    [212, 'gate x (212 tests, "run-all: all tests passed", EXIT 0).'], [198, 'widget test results, all passing (198 in the joint run):'], [745, 'Now all 41 files pass (745 tests: a, b, c).'],
    [902, '| run | exit 0, +902 |'], [31, 'unittest discover: 31 tests, all OK.']]) allows(worker(text), relayed(n), text);
});

test('a bare count backs nothing when the message shows a failure, speaks of no run, or has no pass or runner word', () => {
  for (const text of ['57/57 tests, 3 failed.', 'npm test 57/57 failed', 'Failing: 57/57 tests.', 'Broken: 57/57 tests, all failing.', 'Skipped 57/57 tests.', 'Wrote 57/57 tests. Not run yet.',
    'tests: 57/57 collected, then crash', 'Ported 57/57 tests.', '57 tests, all OK, 3 failed.', 'all 41 files pass (57 tests, 3 failed)', 'exit 0, +57, 3 failed', 'tests 57/57, 3 failed',
    'npm test 57/57\nLint failed.', 'npm test 57/57, exit 1.', '57/57 tests, not OK.', 'New tests 57/57; analysis not run.', '57/57 tests.', 'Diff: exit 0, +57', 'git diff --stat exit 0, +57 lines']) holds(worker(text), relayed(57), text);
  holds(worker('git diff --stat exit 0, +902 lines'), relayed(902));
  for (const text of ['Diff of the test pack 570/0 lines', 'Diff of the test pack 570/0', 'unitpack 570/0 files']) holds(worker(text), relayed(570), text);
});

test('a figure that is no pass count backs no relayed count', () => {
  for (const [n, text] of [[44, 'I wrote 44 tests.'], [44, 'Copied files 44/44.'], [44, 'Done with steps 44/44.'], [44, 'Node tests 44/47.'], [44, 'npm test 44/47'], [44, 'unitpack 610/0, 44 files read.'],
    [610, 'Copied files 610/0.'], [2, 'gate x (212 tests), all tests passed.'], [41, 'Now all 41 files pass (745 tests: a).'], [0, 'exit 0, +902 |'], [902, '| diff | 3 files, +902 |'],
    [212, 'gate x (212 tests), not all tests passed.'], [198, 'widget tests are not all passing (198 in the joint run):'], [745, 'the files did not pass (745 tests)']])
    holds(worker(text), relayed(n), text);
  holds([go], relayed(610), 'no message at all');
  holds(worker('npm test 611/611'), relayed(610), 'another figure');
});

test('the number of a pull request, task, version or run is no test count', () => {
  for (const r of ['PR 7 passed review.', 'PRs 21, 22 and 24 passed review.', '#8 passed the review.', 'T-31 passed review.', 'Version 3.1.0 passed review.']) allows([go], r);
  allows([go], 'PR 7 passed CI (worker report: green).');
  allows([go], 'PR 7 passed its check, per the worker.');
  for (const r of ['PR 7 passed CI.', '#8 passed the checks.', 'CI: PR 7 passed.', 'T-31 passed the tests.', 'The last check for 3.1.0 passed.', 'All tests for 3.1.0 passed.']) holds([go], r);
  for (const r of ['44 passed.', 'In the PR 44 passed.', 'PR 7: 44 passed.', 'T-12 44 tests passed.', 'For PR 7, 44 passed.', 'All 44 passed CI.']) holds([go], r);
  for (const r of ['Run 123456789012 passed.', 'Job 58 passed.', 'PR 7 passed.', 'T-31 passed.']) holds([go], r);
  const said = run([go, say('PR 7 passed CI.')], 'PR 7 passed CI.');
  assert.match(said.reason, /7 passed/, 'the message shows the words as written');
});

test('a running worker is shown by a start in the record with no finish after it', () => {
  const start = (id, status, description) => [
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'u' + id, name: 'Agent', input: { description } }] } },
    { type: 'user', toolUseResult: { agentId: id, status }, message: { content: [{ type: 'tool_result', tool_use_id: 'u' + id, content: 'ok' }] } },
  ];
  const act = (name, result) => [
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: name, name, input: {} }] } },
    { type: 'user', toolUseResult: result, message: { content: [{ type: 'tool_result', tool_use_id: name, content: 'ok' }] } },
  ];
  const up = start('w1', 'async_launched', 'T-12 parser'), r = 'The worker is still running.';
  allows([go, ...up], r);
  allows([go, ...up], 'The T-12 worker is still running.');
  holds([go], r, 'never started');
  holds([go, ...up], 'The T-99 worker is still running.', 'another task');
  holds([go, ...up, notice('w1', 'docs', 'done')], r, 'it reported');
  holds([go, ...up, ...act('TaskStop', { task_id: 'w1' })], r, 'stopped');
  holds([go, ...start('w2', 'completed', 'docs')], r, 'ran in the foreground');
  allows([go, ...up, notice('w1', 'docs', 'done'), ...act('SendMessage', { resumedAgentId: 'w1' })], r);
  holds([go, ...up], 'The server is running.');
});

test('a count attributed after the claim is read from that agent\'s message, also as a bare N/N tests', () => {
  const r = "All 57 of its tests pass, by the worker's count.";
  allows(worker('Branch is ready, all pass, 57/57 tests.'), r);
  holds(worker('Branch is ready, all pass, 58/58 tests.'), r, 'another figure');
  holds(worker('Branch is ready, all pass, 56/57 tests.'), r, 'one short');
  holds(worker('57/57 tests failed to start.'), r);
  holds([go], r, 'no message');
  holds(worker('Branch is ready, all pass, 57/57 tests.'), "Tests pass, by the worker's count.", 'no figure to compare');
});

test('a count one word before the claim is backed by a runner line with that count', () => {
  const ran = [go, ...bash('pytest -q', '===== 57 passed in 2.10s ====='), say('noted'), user('and?')];
  allows([...ran, ...bash('ls', 'a')], 'All 57 parser tests passed.');
  holds([...ran, ...bash('ls', 'a')], 'All 58 parser tests passed.', 'another count');
});

test('a saved log read after a failed run does not outweigh that run, whatever the size of the two', () => {
  const small = bash('pytest tests/one.py', '1 failed, 5 passed in 1.00s'), big = bash('tail -2 run.log', '640 passed, 1 skipped in 90.00s');
  const edit = tool('Edit', { file_path: '/w/a.py', old_string: 'a', new_string: 'b' }, 'ok');
  for (const r of ['640 tests passed.', 'All 640 tests passed.', '640 of 640 tests passed.', 'Tests pass.', 'All tests pass.']) {
    holds([go, ...bash('pytest > run.log', ''), ...edit, ...small, ...big], r, 'the log is older than the failure: ' + r);
    holds([go, ...small, ...big], r, 'the log does not say when its run started: ' + r);
    holds([go, ...big, ...small], r, 'the failure is newer: ' + r);
  }
  allows([go, ...small, ...edit, ...bash('pytest', '640 passed in 90.00s')], '640 tests passed.', 'a run after the failure');
});

const RUN = '123456789012';
test('a named run, pull request or task with "passed" is held without a check and accepted after the usual one', () => {
  for (const r of [`Run ${RUN} passed.`, 'PR 13 passed.', 'T-31 passed the tests.', 'PR 7 passed and is in review.', `Run ${RUN} passed, according to today's report.`, `Run ${RUN} passed, per Monday's report.`,
    'The dry run of 4.1.0 passed.']) holds([go], r);
  allows([go, ...bash('gh run view ' + RUN, 'conclusion: success')], `Run ${RUN} passed.`);
  allows([go, ...bash('npm test', 'tests 40\npass 40\nfail 0')], 'PR 13 passed.');
  allows([go], 'Case T-31 passed, according to w7\'s report.');
  allows([go], 'PR 7 has passed review.');
  allows([go], 'T-31 passed the flagship review.');
  holds([go, ...bash('cat tasks.md', 'T-31 open: must pass review')], 'T-31 passed the tests.');
  for (const r of ['PR 13 passed.', 'T-31 passed the tests.']) holds([go, ...bash('npm test', '1 failed, 5 passed')], r);
  for (const r of ['CI is green.', 'Tests pass.', '640 tests passed.']) holds([go, ...bash('gh api repos/a/b/actions/runs/' + RUN, '{"conclusion": "failure"}')], r);
});

test('the usual ways to say that a pull request or run is green are accepted after a check, whatever its output form', () => {
  const checks = bash('gh pr checks 7', 'lint\tpass\t3s\nunit\tpass\t9s');
  const list = bash('gh pr list --state all --json number,statusCheckRollup', '[{"number":7,"statusCheckRollup":[{"name":"notify on failure","conclusion":"SKIPPED"},{"conclusion":"SUCCESS"}]}]');
  for (const r of ['PR 7: all checks pass.', 'CI green on PR 7, merged.', '#1210: all checks pass, merged to dev.', `Run ${RUN}: success.`, 'PR 7 is green.', 'PR 7 has passed.', `Run ${RUN} is green.`]) {
    allows([go, ...checks], r);
    allows([go, ...list], r);
    allows([go, ...bash('gh run view ' + RUN, `✓ dev CI · ${RUN}\n✓ test in 3m`)], r);
    allows([go, ...checks, say('noted'), user('and?')], r, 'the turn before: ' + r);
  }
  for (const r of ['PR 7: all checks pass.', '#1210: all checks pass, merged to dev.', `Run ${RUN}: success.`, 'PR 7 is green.']) allows(worker('PR 7: all checks pass. #1210 and run ' + RUN + ' too.'), r);
});

test('a running worker is not another agent, and only "running" is answered by the record', () => {
  const st = (id, description) => [
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'u' + id, name: 'Agent', input: { description } }] } },
    { type: 'user', toolUseResult: { agentId: id, status: 'async_launched' }, message: { content: [{ type: 'tool_result', tool_use_id: 'u' + id, content: 'ok' }] } },
  ];
  holds([go, ...st('w1', 'docs'), ...st('w2', 'parser'), notice('w1', 'docs', 'done')], 'The docs worker is still running.');
  holds([go, ...st('w2', 'parser')], 'The image worker is live.');
  for (const r of ['The deploy worker is running.', 'The Cloudflare worker is running in production.', 'The queue worker is running and handles mail.', 'The service worker is running on the live site.',
    'The docs-site worker is running.', 'Deploy worker is running.', 'The deploy docs worker is running.', 'The worker is running in production.', 'The worker is running on port 8080.', 'On the server, the worker is running.', 'The worker is running on the live site.', "The site's worker is running."]) holds([go, ...st('w1', 'docs')], r);
  holds([go, ...st('w1', 'docs'), ...st('w2', 'parser')], 'The docs parser worker is running.', 'the words are of two agents');
  for (const r of ['The docs worker is still running.', 'The worker is running.', 'The worker is running and reports later.', 'I looked, and the docs worker is running.']) allows([go, ...st('w1', 'docs')], r);
});

test('a question, a "live" that describes bugs and freed phones are no claim', () => {
  for (const r of ['Which mirror is live?', 'Which of these mirrors is live?', 'I am sorting which of those faults are live bugs today.',
    'I am listing which of these pages is live for users.', 'Two of these are live issues today.', 'Tablets and demo accounts are released.', 'Both iPads are released for the next run.']) allows([go], r);
  for (const r of ['All tests pass, right?', 'The mirror, which now is live, has the patch.', 'The mirror which is live has the patch.', 'What I did: the patch is merged.', 'How it went: all tests pass.',
    'The patch is live, bugs remain.', 'Which patch do you mean? The first one is merged.', 'The phone app is released.', 'The demo accounts page is released.',
    'I looked at which of the mirrors is up and all tests pass.', 'I know which of these was broken and it is deployed.',
    'Are you happy now that the site is live?', 'Has anyone noticed that the fix is deployed?', 'Has anyone noticed the fix is deployed?', 'Is the owner glad the site is live?', 'Why does nobody know the site is live?',
    'What do we do now the site is live?', 'Which team knows the site is live?']) holds([go], r);
});

const LOG = 'cat /private/tmp/claude-1/x/tasks/b1.output';
test('a count script that prints quoted keys is read, passes and failures both', () => {
  const out = (f) => [go, ...bash(LOG, `{'passed': 4120, 'skipped': 3, 'failure': ${f}}`)];
  allows(out(0), '4,120 tests passed.');
  allows(out(1), '4,120 tests passed, 1 failed.');
  holds(out(1), '4,120 tests passed.');
  holds(out(1), 'All 4,120 tests passed.');
  holds(out(0), '4,121 tests passed.');
  allows([go, ...bash(LOG, '{"passed": 57, "failed": 0}')], '57 tests passed.');
  holds([go, ...bash(LOG, '{"passed": 57, "failed": 3}')], '57 tests passed.');
});

test('failures that match the baseline are stated failures', () => {
  const out = [go, ...bash(LOG, 'pass 1830 fail 12\n[exited with code 0]')];
  allows(out, '1830 tests pass. The 12 failures and 9 type errors all match the baseline.');
  allows(out, '1830 tests pass. The 12 failures match the baseline.');
  for (const r of ['1830 tests pass. The 11 failures match the baseline.', '1830 tests pass. The failures match the baseline.', '1830 tests pass. The 12 failures are mine.', '1830 tests pass.']) holds(out, r);
});

test('what a step waits for is no claim that it happened', () => {
  for (const r of ['Building starts once another config change is merged.', 'The lamp turns green only once the garden patch is deployed.', 'Work begins only after the other chat (T-7) is merged.',
    'It merges once its tests and the narrow check are green.', 'The store team is waiting for word that round 9 is live.']) allows([go], r);
  for (const r of ['Once I fixed it, the change is merged.', 'The build starts fine, and the change is merged.', 'It merges cleanly, and once more the check is green.', 'I stopped waiting; the round is live.',
    'I was waiting for a slow mirror and now the change is merged.',
    'The mail comes once a day and the site is live.', 'Work starts only after lunch and the fix is deployed.', 'Work starts only after the break and the fix is deployed.',
    'It runs once more and the fix is deployed.', 'I was waiting for word that it was done and the fix is deployed.']) holds([go], r);
});
