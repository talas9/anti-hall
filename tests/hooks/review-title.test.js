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
  for (const title of ['Final review of PR 12', 'Code review: PR 12', 'Second re-review of the diff', 'Adversarial review of commits abc..def', 'Deep review, branch fix/x', 'Final review of #40']) {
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
