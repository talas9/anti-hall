'use strict';
// The advisor-mode review rule: a title naming a review of a PR, diff, commits or a branch is a review whatever its brief says, unless
// the title itself says to write.
const assert = require('node:assert/strict');
const test = require('node:test');
const vm = require('node:vm');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js'], { ahHost: new Proxy({}, { get: () => () => null }), console });
Object.assign(ctx.ah, { cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re });
vm.runInContext(host.read('model-routing.js'), ctx);
const repair = (title) => ctx.mrRepairBrief(title, 'Fix the leak, commit and push.', title + ' Fix the leak, commit and push.');

test('a review named after other words is still a review', () => {
  for (const title of ['Final review of PR 12', 'Code review: PR 12', 'Second re-review of the diff', 'Adversarial review of commits abc..def', 'Deep review, branch fix/x', 'Final review of #40', 'Code review: commit abc123', 'Final review (commit abc123)', 'Code review: fix/r25-scripts branch']) {
    assert.equal(repair(title), false, title);
  }
});

test('a title that says to write stays a repair brief', () => {
  for (const title of ['Fix the review findings on PR 12', 'Address review comments on PR 12', 'Apply the review of PR 12', 'Final review of PR 12 and fix it', 'Add a review button to the branch picker', 'Review queue drops rows']) {
    assert.equal(repair(title), true, title);
  }
});

test('a leading review of a PR is a review even when the title also says to write', () => {
  assert.equal(repair('Review PR 12 and fix it'), false);
});

test('the whole spawn check refuses a later review title on sonnet', () => {
  Object.assign(ctx.ah, {
    home: () => '/home/u', metric() {}, sha1: host.sha1, fnv: host.sha1, settings: { bool: () => true, skipped: () => false, enum: (k) => get(k).default },
    fs: { kind: () => null }, state: { writeAtomic: () => true, prune() {} }, jev: { mode: () => 'off' }, clock: { now: () => 0 },
    path: require('node:path').posix, transcript: { tailEntries: () => null },
  });
  Object.assign(ctx, { mrSpawnBan: () => false, adv: { metric() {} }, advisorKit: { locked: (p, f) => f(), load: () => ({}), save: () => true, trim() {}, fold: () => null, present: () => true } });
  const said = (description) => {
    const v = ctx.decide({ session_id: 's1', parent_model: 'claude-opus-4', tool_input: { description, prompt: 'Fix the leak, commit and push.', subagent_type: 'general-purpose', model: 'sonnet' } }).routed.verdict;
    return v !== 'allow' && v.exact.out.includes(get('model_routing.msg_floor_review_what').split('{model}')[0].trim().slice(0, 20));
  };
  for (const title of ['Final review of PR 12', 'Code review: PR 12']) assert.equal(said(title), true, title);
  assert.equal(said('Fix the review findings on PR 12'), false);
});

test('in a review title, commit after/before and change to a path are no write signs', () => {
  const said = (title, prompt) => ctx.mrRepairBrief(title, prompt, title + ' ' + prompt);
  const title = 'Review the parser changes';
  for (const prompt of ['Read each commit after abc123 and report defects.', 'Change to /repo and review the parser.', 'Read the commits before v2 and report.', 'Change to ~/work/x, then review it.']) {
    assert.equal(said(title, prompt), false, prompt);
  }
  for (const prompt of ['Read each commit after abc123, then fix the bugs and push.', 'Change to /repo and fix the parser.', 'Change to const in every file.', 'Run git commit after the edit.', 'Commit the fix and push.']) {
    assert.equal(said(title, prompt), true, prompt);
  }
  // other titles read the same words as before
  assert.equal(said('Parser work', 'Change to /repo and review the parser.'), true);
  assert.equal(said('Parser work', 'Read each commit after abc123 and report defects.'), true);
});
