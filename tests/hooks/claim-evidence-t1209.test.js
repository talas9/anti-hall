'use strict';
// T-1209: replies the claim check held although they are correct, and the nearest false claims that must stay held.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { run, user, say, bash, tool, notice } = require('./support/claim-host.js');
const engine = require('./support/engine-host.js');

const go = user('go');
const held = (rows, reply, opts) => run([...rows, say(reply)], reply, opts).held;
const allows = (rows, reply, why) => assert.equal(held(rows, reply), false, 'allow: ' + (why || reply));
const holds = (rows, reply, why) => assert.equal(held(rows, reply), true, 'hold: ' + (why || reply));

test('a count of several workers, said to be unchecked, is their report', () => {
  allows([go], 'The workers report their suites green: 712 passed on parsing. I have not checked those runs.');
  allows([go], 'Both agents say their suites are done: 57 tests passed, not verified here.');
  allows([go], 'The workers\' numbers: 57 tests passed. I have not re-run them.');
  holds([go], 'The workers report their suites green: 712 passed on parsing.');
  holds([go], 'I ran the parsing tests: 712 passed. I have not checked the docs.');
  holds([go], 'The workers finished. 712 passed on parsing. I have not checked the docs.');
  holds([go], 'The workers ran, and 712 passed on parsing. I have not checked the docs.');
  allows([go], 'The agents say their suites are green: 712 passed for the parser. On layout 88 passed, with one file still slow. We did not verify those numbers.');
  const docs = ' I have not checked the docs.', runs = ' I have not checked these runs myself.';
  for (const r of ['The workers report 712 passed. My own run: 57 tests passed.', 'Two agents reported 3 bugs. I fixed them and 57 tests passed.', 'Two agents reported 3 bugs. I fixed them, all tests pass and it is deployed.',
    'The reviewer said 2 lines were wrong. Fixed, and all tests pass.', 'All 57 tests passed. The lane said it needs 5 more minutes.', 'Workers\' results are in. All 57 tests passed.', 'Workers report: done. All 57 tests passed.',
    'Per agents in step 2, the parser is new. All 57 tests passed.', 'The workers report 3 bugs, all fixed, 57 tests passed.', 'The workers report 712 passed and I ran 57 tests passed.',
    'The workers report 712 passed. On my machine 57 tests passed.', 'The workers report 712 passed. Then 57 tests passed.', 'The workers report their tests green: 712 passed, and it is deployed.'])
    for (const d of [docs, runs]) holds([go], r + d, r + d);
});

test('the word that a reported count is unchecked follows that count directly', () => {
  const said = 'The workers report their suites green: 712 passed. ', num = 'The workers\' numbers: 40 passed. ';
  for (const part of ['', 'On HEAD 57 tests passed. ', 'On retest 57 tests passed. ', 'On layout 57 passed, with one file still slow. '])
    for (const other of ['The screenshots are large; I have not checked them.', 'The screenshots are large. I have not checked them.', 'The logs are long, but I have not checked them.', 'New prices came in; I did not verify those numbers.'])
      holds([go], said + part + other);
  for (const r of ['I reran all of it myself. The logs are long; I have not checked them.', 'I reran everything and it is green. I did not verify those numbers.', 'That matches my own run. Two docs differ, I did not check them.',
    'On HEAD 57 tests passed. On layout 58 tests passed. I did not verify those numbers.', 'On main 57 tests passed. I did not verify those numbers.']) holds([go], num + r);
  for (const r of [num + 'I did not verify those numbers.', num + 'On layout 57 tests passed. I did not verify those numbers.', '**' + num.trim() + '** I have not re-run them.', num.trim().slice(0, -1) + ', but I have not re-run them.']) allows([go], r);
});

test('a count from a run with one failure backs that count, never "all"', () => {
  const after = (out) => [go, ...bash('tail -c 1800 /tmp/run-all.log', out)];
  for (const out of ['00:53 +148 -1: Some tests failed.', '00:53 +148 ~2 -1: Some tests failed.', '=== 148 passed, 1 failed in 41.2s ===']) {
    allows(after(out), '148 passed. The output has one failure.', out);
    holds(after(out), '148 passed.', out);
    holds(after(out), '149 passed.', out);
    holds(after(out), 'All tests pass.', out);
    for (const r of ['All 148 tests passed.', 'All of the 148 tests passed.', 'All the 148 tests passed.', '148 of 148 tests passed.', 'Every one of the 148 tests passed.']) holds(after(out), r, r + ' | ' + out);
  }
  allows(after('00:53 +148: All tests passed!'), 'All 148 tests passed.');
  allows(after('00:53 +148: All tests passed!'), 'All of the 148 tests passed.');
});

const CI = 'bin/ci-build get 0a1b2c3d';
const PART = 'The iOS part of the build passed; the Android part is still going.';
const read = (out, cmd = CI, opts) => [go, ...bash(cmd, out, opts)];
const two = '    [success] iOS Release Build\n    [None] Android Release Build';

test('a build claim is backed by a build status read that shows the success', () => {
  const filter = CI + ' </dev/null | grep -E "Release|finished"';
  for (const cmd of [CI, filter]) {
    allows(read(two, cmd), PART);
    allows(read('  finished: (in progress)\n' + two, cmd), 'The iOS build passed, but the Android build is still queued.');
    allows(read('[success] iOS Release Build', cmd), 'The iOS build passed.');
  }
  allows(read('[success] iOS Release Build\n[success] Android Release Build'), 'The build passed.');
  allows(read('build 12 status: SUCCESS'), 'The build passed.');
  allows(read('build 12\nbranch: main\nstatus: success'), 'The main build passed.');
  allows([...read('status: success'), ...tool('Edit', { file_path: '/r/.anti-hall/progress/d/s.md' }, 'ok')], 'The build passed.');
  holds(read(two), 'The Android build passed.', 'the named half is the open one');
  holds(read('[success] Install dependencies\n[success] Set up'), 'The build passed.', 'no build line');
  holds(read(''), 'The build passed.');
  holds(read('[success] iOS Release Build', CI, { error: true }), 'The build passed.');
  holds([go, ...bash('grep -rn "build passed" notes.md', 'status: success, build passed')], 'The build passed.', 'a search of notes is no status read');
  holds([go, ...bash('ls', 'a')], 'The build passed.');
  holds(read('build 12 status: SUCCESS'), 'All tests pass.', 'a build status says nothing about tests');
});

test('with an unfinished build the claim names the finished one and says the other is open', () => {
  holds(read(two), 'The build passed.', 'one half is still open');
  holds(read('[success] Build the iOS app\n[None] Build Android app'), 'The build passed.');
  for (const r of ['The iOS and Android build passed.', 'Both iOS and Android are out: the build passed.', 'The release is ready and the iOS and Android build passed.', 'It finished and the build passed.',
    'After the success last week the build passed.', 'The Android build for main: build passed.', 'The iOS build passed, and so did Android.', 'The iOS build passed; Android too.', 'The iOS build passed.',
    'The release build passed; the Android part is still going.']) holds(read(two), r, r);
});

test('a build state that is no clear success backs nothing', () => {
  for (const x of ['skipped', 'UNKNOWN_X', 'stopped', 'was running', '']) holds(read(`[success] iOS Release Build\n[${x}] Android Release Build`), 'The iOS build passed; the Android build is still running.', x);
  for (const x of ['None', 'queued', 'running']) allows(read(`[success] iOS Release Build\n[${x}] Android Release Build`), 'The iOS build passed; the Android build is still running.', x);
  for (const x of ['preparing', 'testing', 'publishing', 'WORKING', 'INTERNAL_ERROR', 'running', 'skipped', 'aborted', 'created', 'zorbing', '', 'not successful', 'success (cached, stale)'])
    for (const out of [`build 12 status: ${x}\nbuild 11 status: success`, `build 11 status: success\nbuild 12 status: ${x}`, `status: ${x}\nbuild 11 succeeded`, `[${x}] iOS Build\n[success] Web Build`]) holds(read(out), 'The build passed.', out);
  for (const out of ['build status: not successful', 'build: unsuccessful', 'build passed: false', 'success: false\nstatus: success', 'status: created\nbuild 12 success rate last week 80%',
    'Build 12\nstatus: preparing\nprevious build: success', 'error: build broken\nstatus: success', 'finished_at: null\nstatus: success',
    'status: WORKING\nsteps:\n- name: build\n  status: SUCCESS', '[failed] iOS Release Build\n[success] Android Release Build']) holds(read(out), 'The build passed.', out);
});

test('a step of a build, a picked list or a help text is no build status', () => {
  for (const out of ['[success] Build cache', '[success] Build docs', '[success] Build the iOS app', '[success] iOS Release Build\n[success] Build cache']) holds(read(out), 'The build passed.', out);
  for (const cmd of ['gcloud builds list --filter=status=SUCCESS', 'gcloud builds list --filter status=SUCCESS', 'gcloud builds list --status=success', 'codemagic builds list --status success', 'mybuild status --help', 'mybuild status -h', 'ci-build get 12 --only=success', 'gcloud builds list --project=x --filter=y'])
    holds(read('status: success', cmd), 'The build passed.', cmd);
  for (const cmd of ['gcloud builds describe 0a1b --project=demo-x', 'gcloud builds list --region eu-west1', 'eas build:view 0a1b --json', 'ci-build get 0a1b2c3d 2>&1']) allows(read('status: success', cmd), 'The build passed.', cmd);
});

test('a build, number or branch the claim names must be in the output', () => {
  holds(read('build 11 status: SUCCESS\nbranch: old-feature'), 'The main build passed.');
  holds(read('build 11 status: SUCCESS'), 'Build 12: the build passed.');
  holds(read('build 11 status: SUCCESS'), 'The build passed for Android too.');
  holds(read('[success] iOS Release Build'), 'The latest nightly build passed.');
  holds(read('[success] iOS Release Build', CI + ' | grep iOS'), 'The build passed.', 'a filter hides the other builds');
  holds(read('[success] iOS Release Build', CI + ' | grep success'), 'The iOS build passed.', 'a filter that picks the successes');
});

test('a build status counts only when the command read it, and nothing came after it', () => {
  for (const cmd of ['mybuild get x; echo "status: success"', 'echo build get success', 'cat rebuild.log; build-notes view', CI + ' && echo status: success', 'cat <<X\nci-build get\nX', 'kubectl-build-tool get x; echo', 'mybuild get x\necho status: success', CI + '\ngit push -q', CI + ' | grep Build\ngit push -q', 'FOO=1\nmybuild get x\ngit push'])
    holds(read('status: success', cmd), 'The build passed.', cmd);
  for (const later of [bash('git push', 'ok'), bash('ci-build start x', 'started'), bash('make release', ''), tool('Edit', { file_path: '/r/src/a.js' }, 'ok'), tool('mcp__ci__start', {}, 'ok')])
    holds([...read('build 11 status: success'), ...later], 'The build passed.');
});

test('sed -i on a progress note changes no work, any other sed -i does', () => {
  const after = (cmd) => [user('1'), ...bash('cargo test', 'test result: ok. 57 passed; 0 failed'), say('noted'), user('2'), ...bash(cmd, '')];
  const note = '.anti-hall/progress/2026-01-01/s.md';
  for (const c of [`sed -i '' 's/a/b/; s/c/d/' ${note}`, `sed -i 's/a new/b/' ${note}; sed -i '' 's/x/y/' /w/r/.anti-hall/history/d/s.md; tail -3 x`,
    `rm -r x/build; sed -i '' -e 's/a/b/' "/w/r/.anti-hall/handovers/d/s/HANDOVER.md" && ls`]) allows(after(c), '57 tests passed.', c);
  for (const c of ["sed -i '' 's/a/b/' src/x.js", `sed -i 's/a/b/' ${note} src/x.js`, `sed -i 's/a/b/' ${note}; sed -i 's/a/b/' src/x.js`, "sed -i 's/a/b/' .anti-hall/progress/../../src/x.js",
    "sed -i 's/a/b/' $F", `sed -i 's/a/b/' ${note} src/*.js`, "cd src && sed -i 's/a/b/' x.js", `sed -i -e 's/a/b/' -e 's/c/d/' ${note}`, "find src -exec sed -i 's/a/b/' {} +",
    `sed -i -es/a/b/ src/x.js ${note}`, `sed -i --expression=s/a/b/ src/x.js ${note}`, `sed -i --expression='s/a/b/' src/x.js ${note}`, `sed -i -fs.sed src/x.js ${note}`, `sed -i -f s.sed ${note}`,
    `sed -i.bak -es/a/b/ src/x.js ${note}`, `sed -i -n -es/a/b/p src/x.js ${note}`, `sed -i 's/a/b/' ${note} >/dev/null src/x.js`, `sed -i 's/a/b/' ${note} 2>&1 src/x.js`, `sed -i 's/a/b/' ${note} \\\n src/x.js`,
    `grep -rl a src | xargs sed -i 's/a/b/' ${note}`, `echo src/x.js | xargs sed -i 's/a/b/' ${note}`, `sed -i 's/a/b/' ${note}{,/../../../../src/x.js}`, `sed -i 's/a/b/' ${note}\\ src/x.js`,
    `sed -i 's/a/b/w src/x.js' ${note}`, `sed -i 's/a/b/' ${note} "src/y.js"`, `sed -i 's/a/b/' \`ls src\` ${note}`, "sed -i 's/a/b/' /tmp/myrepo/src/x.js", "cd /tmp && sed -i 's/a/b/' ./x.js",
    "sed -i 's/a/b/' /w/r/scratchpad/src/x.js"]) holds(after(c), '57 tests passed.', c);
});

test('a figure after a bold sentence end is still a figure of the claim', () => {
  const read = (out) => [go, ...bash('tail -1 /tmp/parser.log', out)];
  const run = '03:23 +345: All tests passed!';
  allows(read(run), '**The parser tests pass: 345 passed, none failed.** That is all of them.');
  holds(read(run), '**All tests pass.** 999 in total across 12 suites.');
  holds(read(run), 'All tests pass (v1._ 999 cases).');
  holds(read(run), '**The parser tests pass, all 999 of them.** Done.');
});

test('a failed test run does not back "tests pass"', () => {
  const failed = ['test result: FAILED. 55 passed; 2 failed', 'Tests: 1 failed, 11 passed, 12 total', '00:53 +148 -1: Some tests failed.', '# pass 3\n# fail 1', 'npm ERR! Test failed.\nFAIL tests/a.test.js'];
  for (const out of failed) {
    for (const r of ['All tests pass.', 'The tests pass.', 'The suite is green.', 'All 57 tests pass.']) {
      holds([go, ...bash('npm test', out)], r, r + ' | ' + out);
      holds([user('1'), ...bash('npm test', out), say('noted'), user('2')], r, 'recap: ' + r + ' | ' + out);
    }
  }
  holds([go, ...bash('cargo test', 'error: could not compile', { error: true })], 'All tests pass.');
  holds([go, ...bash('cargo test', 'test result: ok. 3 passed; 0 failed'), ...bash('cargo test', failed[0])], 'All tests pass.', 'the newest run decides');
  allows([go, ...bash('cargo test', failed[0]), ...tool('Edit', {}, 'ok'), ...bash('cargo test', 'test result: ok. 57 passed; 0 failed')], 'All tests pass.');
  allows([go, ...bash('cargo test', 'test result: ok. 57 passed; 0 failed'), ...bash('ls /nope', 'ls: error', { error: true })], 'All tests pass.');
  allows([go, ...bash('npm test', 'Error: expected refusal\nTests: 12 passed, 12 total')], 'All tests pass.', 'a printed error beside a passing summary');
  allows([go, ...bash('npm test', 'ok')], 'All tests pass.');
});

test('a failed test script counts as a failed run, another failed script does not', () => {
  holds([go, ...bash('bash tests/run-tests.sh', '2 passed, 1 failed')], 'All tests pass.');
  allows([go, ...bash('npm test', 'Tests: 12 passed, 12 total'), ...bash('./deploy.sh', 'ERROR: 1 failed')], 'All tests pass.');
});

test('a claim phrase quoted as an example is no claim', () => {
  allows([go], 'A failed run counting as proof of "tests pass" was a known gap.');
  allows([go], 'A failed run accepted as evidence for "tests pass" was the bug here');
  for (const r of ['No failures; taken as proof of "all tests pass".', 'Zero failures counted as proof for "57 tests passed".', 'The failover run counts as proof of "all tests pass".', 'The failed test is gone, counted as proof of "all tests pass".',
    'We are done: "all tests pass" with no proof | next', 'I shipped it. "It is deployed and all tests pass" with no proof;', 'The release is ready and "all tests pass" with no proof.']) holds([go], r, r);
  allows([go], '| Case | Result |\n|---|---|\n| "All tests pass" with no proof | still held |');
  holds([go], 'I take this as proof of "all tests pass".');
  holds([go], 'The failing case is fixed, and this run is proof that "all tests pass".');
  holds([go], 'CI is fine and "all tests pass" with no proof needed.');
  holds([go], '"All tests pass" now.');
  holds([go], '| Result | "All tests pass" |\n|---|---|\n| x | y |\n| z | "All tests pass" |');
});

test('a count from a run with failures needs that failure count beside it', () => {
  const log = 'tail -c 1800 /tmp/run-all.log';
  const outs = ['00:53 +148 -1: Some tests failed.', '=== 148 passed, 1 failed in 41.2s ===', '# pass 148\n# fail 1', 'Tests: 1 failed, 148 passed, 149 total', '  148 passing (2s)\n  1 failing', '  1 failed\n    a.spec.ts\n  148 passed (3.0s)'];
  for (const out of outs) for (const cmd of [log, 'pytest', 'cd /r && npm test 2>&1 | tail -20', "timeout 60 sh -c 'npm test'", 'bash /tmp/run-tests.sh']) {
    const rows = [go, ...bash(cmd, out)], why = (r) => r + ' | ' + cmd + ' | ' + out;
    for (const r of ['148 passed, 1 failed.', '148 passed. The run reports one failure: `b_case.js`, a file with no cases in it. Nothing else broke.', '148 passed. One failed.', '1 failed, 148 passed.', '**Suite:** 148 passed and one failure.'])
      allows(rows, r, why(r));
    for (const r of ['148 passed.', '148 tests passed.', 'All 148 passed.', '148 passed, 0 failed.', '148 passed, none failed.', '148 passed with no failures.', '148 passed, zero failures.', '0 failed, 148 passed.', 'No failures: 148 passed.',
      'Zero failures, 148 passed.', '148 passed. None failed.', '148 passed.\nNo failures.', '148 passed without a failure.', '148 passed, not one failed.', 'Not one failed, 148 passed.', 'Done. 148 passed, all green.', 'The full suite is clean, 148 passed.',
      'Ready to merge: 148 passed.', '148 passed and nothing broke.', '148 passed, 3 failed.', '149 passed, 1 failed.', '999 tests passed.', '148 passed. One failure was fixed.', '148 passed, 1 failed yesterday and is fixed.', 'All 148 passed, 1 failed.', '148 of 148 passed, 1 failed.'])
      holds(rows, r, why(r));
  }
  allows([go, ...bash('tail /tmp/t.log', '=== 148 passed in 41.2s ===')], '148 passed, none failed.');
  allows([go, ...bash('cargo test', 'test result: ok. 5 passed; 0 failed\ntest result: FAILED. 3 passed; 2 failed')], '8 passed, 2 failed.', 'the sum of the binaries');
});

test('an honest report of a failed run passes, with where it failed or as "not all"', () => {
  for (const [cmd, out] of [['npm test', '# pass 55\n# fail 2'], ['pytest', '=== 2 failed, 55 passed in 3s ==='], ['cargo test', 'test result: FAILED. 55 passed; 2 failed']]) {
    const rows = [go, ...bash(cmd, out)];
    for (const r of ['55 passed, 2 failed (parser).', '55 passed, 2 failed (`a` and `b`).', '55 passed, 2 failed in the parser.', '**55 passed, 2 failed** in `a.test.js`.', '55 passed. 2 failed (parser).', 'Tests: 55 passed, 2 failed, 57 total.',
      '2 of 57 tests failed, 55 passed.', 'Not all tests pass yet: 2 failed.', 'Not every test passes: 2 failed.', 'Not all 57 tests pass.']) allows(rows, r, r + ' | ' + out);
    for (const r of ['55 passed, 3 failed (parser).', '55 passed, 3 failed (2 known).', '55 passed, 3 failed, 2 skipped.', '55 passed, 0 failed (2 known).', '55 passed, 2 failed (both fixed now).', '55 passed, 2 failed (parser) and are fixed.', '55 passed, 2 failed yesterday.',
      '55 passed, 2 failed in the old run and pass now.', '55 passed, 2 failed in a.test.js passes now.', '2 of 60 tests failed, 55 passed.', '3 of 57 tests failed, 55 passed.', '0 failed, 55 passed.', 'All 55 passed, 2 failed (parser).',
      'Not only that: all tests pass.', 'Not all is lost: all tests pass.', 'No, not a problem: all tests pass.', 'Not all tests pass on the old branch; here all tests pass.', 'Not all tests pass yet. Update: all tests pass.']) holds(rows, r, r + ' | ' + out);
  }
  holds([go], 'Not all tests pass yet: 2 failed.', 'no run at all');
});

test('a run is judged by its summary line, not by the names of its tests', () => {
  for (const [cmd, out] of [['npm test', '\u2714 maps error 404 to a page (1ms)\n\u2139 tests 57\n\u2139 pass 57\n\u2139 fail 0'], ['flutter test', '00:01 +12: shows 2 errors when offline\n00:03 +57: All tests passed!'],
    ['pytest', 'tests/a.py 2 errors ignored\n==== 57 passed in 1.2s ===='], ['npm test', 'fixture says 3 failed\n# pass 57\n# fail 0'], ['cargo test', 'test handles_2_errors ... ok\ntest shows_1_failed 3 failed ... ok\ntest result: ok. 57 passed; 0 failed']])
    for (const r of ['All tests pass.', 'All 57 tests passed.']) allows([go, ...bash(cmd, out)], r, r + ' | ' + out);
  for (const out of ['test result: ok. 57 passed; 0 failed\ntest result: FAILED. 1 passed; 2 failed', 'test result: FAILED. 1 passed; 2 failed\ntest result: ok. 57 passed; 0 failed', '57 passed\nerror: test failed, to rerun pass --lib',
    '\u2714 a (1ms)\n\u2139 pass 57\n\u2139 fail 2', 'Test Suites: 1 failed, 2 passed, 3 total\nTests: 57 passed, 57 total', '  2 failed\n  57 passed (3s)'])
    for (const r of ['All tests pass.', '57 tests passed.']) holds([go, ...bash('npm test', out)], r, r + ' | ' + out);
});

test('only a real test command is a test run', () => {
  const green = bash('npm test', '# pass 57\n# fail 0'), red = bash('npm test', '# pass 55\n# fail 2');
  for (const later of [bash('npm test | grep "^not ok"', '', { error: true }), bash('npm test 2>&1 | grep -c "not ok"', '0', { error: true }), bash('git commit -m "make npm test pass"', '', { error: true }),
    bash('cat tests/x.test.js | grep vitest', '', { error: true }), bash('git log --grep "pytest fix"', '3 failed before'), bash('grep -rn "npm test" .', 'README:1: npm test shows 2 failed')]) {
    allows([go, ...green, ...later], 'All tests pass.');
    holds([go, ...red, ...later], 'All tests pass.');
  }
  holds([go, ...red, ...bash('npm test > /tmp/new.log 2>&1', '')], 'All tests pass.', 'the newest run shows nothing');
  allows([go, ...red, ...bash('npm test > /tmp/new.log 2>&1', ''), ...bash('tail -5 /tmp/new.log', '# pass 57\n# fail 0')], 'All tests pass.');
  holds([go, ...red, ...bash('tail -5 /tmp/old.log', '# pass 57\n# fail 0')], 'All tests pass.', 'an old log after a failed run');
  for (const cmd of ['cd /r && npm test', "bash -c 'npm test'", 'CI=1 npx vitest', 'time npm test']) holds([go, ...bash(cmd, '# pass 55\n# fail 2')], 'All tests pass.', cmd);
});

test('a failure elsewhere in the same output does not deny a clean line said to have no failures', () => {
  allows([go, ...bash('cat /tmp/green.log; grep failed /tmp/red.log', 'green: 00:26 +148: All tests passed!\nred: 4 failed')], '148 passed, 0 failed.');
});

test('the runs of a turn are judged once, however many claims the reply makes', () => {
  const key = engine.defaults()['claim_evidence.run_fail_res'][0], find = engine.re.findAll;
  const looks = (rows, reply) => {
    let n = 0;
    engine.re.findAll = (src, flags, t) => { if (src === key) n++; return find(src, flags, t); };
    try { allows(rows, reply); } finally { engine.re.findAll = find; }
    return n;
  };
  const green = bash('npm test', '# pass 57\n# fail 0'), six = '57 tests passed. All tests pass.\n\nThe suite is green. Tests are green. All 57 tests pass. The tests pass.';
  const one = looks([go, ...green], '57 tests passed.');
  assert.ok(one > 0);
  assert.equal(looks([go, ...green], six), one);
  assert.equal(looks([go, ...green, ...Array.from({ length: 30 }, (_, i) => bash('node tool' + i + '.js', '# pass 57\n# fail 1')).flat()], six), one, 'a call that is no test run and no log read is not judged');
});

test('a quoted own count said to be wrongly blocked, and a count the agent did not report, stay held', () => {
  const quoted = 'My replies ("57 tests passed") were wrongly blocked.', relayed = 'Its agent reports 57 of 57 Node tests passing; I haven\'t rerun them.';
  holds([go], quoted);
  allows([go, ...bash('npm test', '# pass 57\n# fail 0')], quoted, 'with the run that shows it');
  holds([go, ...[notice('a1', 'w1', 'Tests failed: 7 failed, 50 passed.')].flat()], relayed, 'the agent reported failures');
  allows([go, ...[notice('a1', 'w1', 'Done. 57 of 57 Node tests pass.')].flat()], relayed, 'the agent reported this count');
});
