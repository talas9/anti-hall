'use strict';
// Spawn warnings: naming a handover is not writing one, and an agent sent into its own clone shares no tree.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
const ahHost = new Proxy({}, { get: () => () => null });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, home: () => '/home/u', metric() {},
  path: require('node:path').posix, settings: { bool: (k) => get(k).default !== false },
  fs: { realpath: () => null },
});
Object.assign(ctx.ah.path, { resolveAbs: (p) => require('node:path').posix.resolve(p), isAbsolute: require('node:path').posix.isAbsolute });
require('node:vm').runInContext(host.read('swarm-guard.js'), ctx);
const tree = { dirs: ['/home/u/Projects/repo'] };
const shares = (prompt) => ctx.swgSharesTree({ prompt, subagent_type: 'general-purpose' }, tree);

const handover = (t) => ['model_routing.handover_object_re', 'model_routing.handover_path_re'].some((k) => new RegExp(cfg[k], 'i').test(t));

test('a brief that only names the word handover and the done command writes no handover', () => {
  assert.equal(handover('Goal: two small fixes around clearing a chat after its handover.\nFix B: the context hard stop refuses `ah-engine handovers done <path>`. Write code and tests now.'), false);
  for (const real of ['write the session handover to .anti-hall/handovers/2026-12-23/x/HANDOVER.md', 'Prepare a handover for the next session.']) assert.equal(handover(real), true, real);
});

test('a brief that sends its agent into its own clone elsewhere shares no tree', () => {
  for (const own of [
    'Workspace: make your own clone: `git clone --no-hardlinks /home/u/work/fix-braces /home/u/work/clear-gaps`, then in it `git checkout -b fix/x abc`. Work only there.',
    'Work only in your own clone, `git clone ~/work/clear-gaps ~/work/misfires`, then `git checkout -b fix/y abc`.',
    'Make your own clone first: git clone -q "/home/u/work/src" "/home/u/work/dst"\nFix the bug there and commit.',
  ]) assert.equal(shares(own), false, own);
});

test('a clone that gives no other working tree still shares it', () => {
  for (const shared of [
    'Fix the bug and commit.',
    'Make your own clone: `git clone /home/u/work/src`. Then fix the bug.',
    'Make your own clone: `git clone /home/u/work/src /home/u/Projects/repo/sub`. Fix the bug.',
    'Make your own clone: `git clone --depth 1 /home/u/work/src /home/u/Projects/repo/sub`. Fix the bug.',
    'Do not make your own clone with `git clone /home/u/work/src /home/u/work/dst`, fix the bug here and commit.',
    'The release script runs git clone /home/u/work/src /home/u/work/dst; fix it and commit.',
    'Make your own clone: `git clone /home/u/work/src /home/u/work/dst`, but edit the files in the session repo.',
  ]) assert.equal(shares(shared), true, shared);
});

test('a flag such as --no-checkout negates nothing; a real negation beside a flag still warns', () => {
  const nested = (t) => ctx.swgSharesTree({ prompt: t, subagent_type: 'general-purpose' }, tree);
  assert.equal(nested('Setup: git worktree add --no-checkout .wt/x main then fix the bug there and commit.'), false);
  for (const no of ['Do not git worktree add --no-checkout .wt/x, fix the bug here and commit.', 'No worktree: never cd into .wt/x, run git status --short and commit.',
    'Do not make a worktree at .wt/x. Fix the bug and commit.']) assert.equal(nested(no), true, no);
  const bool = ctx.ah.settings.bool;
  ctx.ah.settings.bool = (k) => k === 'swarm_guard.named_tree_bare_setting' || bool(k);
  try {
    assert.equal(nested('Clone into /home/u/work/dst and run the tests with --no-cache.'), false);
    assert.equal(nested('Never clone into /home/u/work/dst with --no-hardlinks, fix it here.'), true);
    assert.equal(nested('No new clone into /home/u/work/dst, run with --no-cache and commit.'), true);
  } finally { ctx.ah.settings.bool = bool; }
});

test('"your checkout, work only there: <path>" states the working place', () => {
  const real = ctx.ah.fs.realpath, repo = ctx.ah.repo;
  ctx.ah.fs.realpath = (p) => p;
  ctx.ah.repo = { context: (d) => ({ unsure: false, toplevel: d, root: d }) };
  const at = (prompt) => ctx.swgCheckout({ prompt, subagent_type: 'general-purpose' }, tree);
  try {
    for (const said of ['Your checkout, work only there: /home/u/work/a', 'Your checkout (work there): /home/u/work/a', 'Your own checkout, edit only there: /home/u/work/a'])
      assert.equal(at(said + '\nFix the bug and commit.'), '/home/u/work/a', said);
    assert.notEqual(at('Your checkout, work only there: /home/u/work/a'), at('Your checkout, work only there: /home/u/work/b'), 'two places, two trees');
    assert.equal(at('Your checkout, work only there: /home/u/work/a'), at('Your checkout, work only there: /home/u/work/a'), 'the same place is shared');
    for (const none of ['Fix the bug and commit.', 'The checkout, never edit it: /home/u/work/a', 'Do not use your checkout, work only there: /home/u/work/a',
      'Read the checkout, then the log: /home/u/work/a', 'Checkout, edit only here: /home/u/work/a', "Lane B's checkout, work is going on there: /home/u/work/a. Fix this repo.", "The lead's checkout, work happens there: /home/u/work/a",
      "Another agent's checkout (working there): /home/u/work/a. Leave it alone.", 'The other checkout, work is done there: /home/u/work/a. Yours is this one.', 'This is not your checkout, work only there: /home/u/work/a'])
      assert.equal(at(none), tree.dirs[0], none);
  } finally { ctx.ah.fs.realpath = real; ctx.ah.repo = repo; }
});

// T-1189: the briefs of the 30 Dec 2026 reports, shortened. `apart` runs with every named folder present and each one its own checkout.
const apart = (fn) => {
  const real = ctx.ah.fs.realpath, repo = ctx.ah.repo;
  ctx.ah.fs.realpath = (p) => p;
  ctx.ah.repo = { context: (d) => ({ unsure: false, toplevel: d, root: d }) };
  try { fn((prompt) => ctx.swgCheckout({ prompt, subagent_type: 'general-purpose' }, tree)); } finally { ctx.ah.fs.realpath = real; ctx.ah.repo = repo; }
};
const writes = (prompt, type = 'codex:codex-rescue') => ctx.swgWriteCapable({ prompt, description: 'lane', subagent_type: type });

test('an agent whose brief says it changes nothing is no writer, whatever its type', () => {
  for (const t of [
    'Read-only review, no edits, copies or downloads. Checkout /home/u/Projects/repo, range a..b.',
    'Read-only, edit and rename nothing. Repo /home/u/Projects/repo.',
    'Work alone and list what you see. Read-only: change, stage and push nothing in the checkout.',
    'Narrow re-review, read only. Checkout /home/u/Projects/repo; check the fix commits.',
    'Code review only (read-only: no edits, commits, deploys). Fix C moved the timer.',
    'Review PR 1000 (worktree /home/u/Projects/repo/.wt/x, read only; diff a..b).',
    'READ-ONLY: no edits, commits, uploads, pushes. Judge the menu commit.',
    'Use Codex at high effort, read-only. Attack the plan.',
    'Read-only query on production: count the users of plan X. Change nothing.',
    'Find the newest versions. Do not edit any files. Report the numbers.',
    'Read-only review. Port 8080 is the server. Merge commit abc is the base.',
    'Read-only review of the build. Build output is in /tmp/x. Report.',
    'Repo /home/u/repo. Change nothing. Report the callers.',
    'Repo /home/u/r, change nothing. Count the callers.',
  ]) assert.equal(writes(t), false, t);
});

test('a writer stays a writer: a scoped or conditional prohibition, or a fix order beside a read-only part', () => {
  for (const t of [
    'Fix the bug and commit.',
    'Read-only on production. Fix the two findings in the script and commit.',
    'Read-only first: list the callers. Then fix them and push.',
    'Do not edit anything outside lib/chat. Move the list screen.',
    'Write nothing to production. Build the admin page with tests.',
    'If the page already shows it, change nothing and report where. Else add the row.',
    'Read only parts of files (grep, then line ranges). Finish the view.',
    'The other checkout /home/u/b is read only. Build the parser here.',
    'Do not change files before the other run is over. Continue the repair.',
    'Port the three hooks to Rust. When done, ask for a read-only review.',
    'Finish the parser. When done, ask for a read-only review.',
    'Do not edit any files. Merge main into the branch, resolve the conflicts.',
    'Read-only query on production first. Then build the admin page, add tests and deploy it.',
    'Add four settings to the app. Then, in ../other-modules (the admin web, change nothing): does the page show them?',
    'Finish the page. Then, in ../other-modules (the admin web, change nothing): does it show?',
    'Compare with /home/u/old, change nothing there. The settings page needs four rows here.',
  ]) assert.equal(writes(t, 'general-purpose'), true, t);
});

test('two writers whose briefs name different checkouts share none', () => {
  apart((at) => {
    const root = '/home/u/Projects/repo';
    for (const [said, place] of [
      ['Checkout /home/u/Projects/repo/wt/a, branch fb/x. Two jobs, commit each.', root + '/wt/a'],
      ['W=/home/u/Projects/repo. Worktree (no new one): W/qa/b (clean). Repair the script.', root + '/qa/b'],
      ['W=/home/u/Projects/repo\nCheckout, yours alone: W/wt/c\nBuild it.', root + '/wt/c'],
      ['Work ONLY in the checkout E = /home/u/Projects/repo/sub/wt-d (clean). Go on.', root + '/sub/wt-d'],
      ['Implementation. In /home/u/Projects/repo/wt/e, branch fb/y: merge main into it.', root + '/wt/e'],
      ['Continue the task in the worktree /home/u/Projects/repo/qa/f, branch z.', root + '/qa/f'],
      ['Fix the PR (branch x, worktree /home/u/Projects/repo/wt/g). No force push.', root + '/wt/g'],
    ]) assert.equal(at(said), place, said);
  });
});

test('two writers in one checkout still collide, and a tree of somebody else gives no place', () => {
  apart((at) => {
    assert.equal(at('Checkout /home/u/Projects/repo/wt/a, fix the test.'), at('W=/home/u/Projects/repo. Worktree: W/wt/a. Fix the parser.'));
    for (const none of ['Fix the bug and commit.', 'Another agent edits in the web checkout /home/u/Projects/repo/web. Fix the parser.',
      'The other worktree /home/u/Projects/repo/wt/a is busy. Fix this repo.', 'Do not work in /home/u/Projects/repo/wt/a. Fix this repo.'])
      assert.equal(at(none), tree.dirs[0], none);
  });
  assert.equal(shares('Checkout /home/u/Projects/repo, fix the test and commit.'), true);
});
