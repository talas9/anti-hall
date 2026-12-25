'use strict';
// Model routing: a repair brief with "review" in its title is no review.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('../../tests/hooks/support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };

function engine() {
  const files = new Set();
  const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js'], { ahHost: new Proxy({}, { get: () => () => null }), console });
  Object.assign(ctx.ah, {
    cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => '/home/u', metric() {}, sha1: host.sha1, fnv: host.sha1,
    settings: { bool: () => true, skipped: () => false, enum: (k) => get(k).default },
    fs: { kind: (p) => (files.has(p) ? 'file' : null) },
    state: { writeAtomic: (rel) => { files.add('/home/u/' + rel); return true; }, prune() {} },
    jev: { mode: () => 'off' }, clock: { now: () => 0 },
    path: require('node:path').posix, transcript: { tailEntries: () => null },
  });
  Object.assign(ctx, {
    mrSpawnBan: () => false, adv: { metric() {} },
    advisorKit: { locked: (p, f) => f(), load: () => ({}), save: () => true, trim() {}, fold: () => null, present: () => true },
  });
  require('node:vm').runInContext(host.read('model-routing.js'), ctx);
  return ctx;
}

function spawn(e, input, more = {}) {
  const v = e.decide({ session_id: 's1', tool_input: input, parent_model: 'claude-opus-4', ...more }).routed.verdict;
  return v === 'allow' ? '' : v.exact.out;
}

const REVIEW = /review or plan work was spawned/;
const what = get('advisor.msg_review_what').split('{model}')[0].trim();
const blocked = (out) => out.includes(what.slice(0, 20));
const sonnet = (description, prompt, subagent_type = 'general-purpose') => blocked(spawn(engine(), { description, prompt, subagent_type, model: 'sonnet' }));

test('a repair brief with "review" in its title is no review', () => {
  for (const type of ['general-purpose', 'anti-hall:AH-worker']) {
    assert.equal(sonnet('Review entry takes later holder', 'The review list keeps the first holder. Edit the code so the later holder wins, add a test and commit the fix.', type), false, type);
    assert.equal(sonnet('Review queue drops rows', 'Fix the sort in review.js so no row is lost.', type), false, type);
  }
  assert.equal(sonnet('Fix the review queue', 'The queue drops rows.'), false);
});

test('a real review is still caught on sonnet', () => {
  assert.equal(sonnet('Review PR 12', 'Read the diff and report the defects.'), true);
  assert.equal(sonnet('Review PR 12', 'Read each commit, run the tests, and do not edit files, commit or push. Changelog included.'), true);
  assert.equal(sonnet('Review PR 12', 'The PR claims to fix the leak. Say whether it does.'), true);
  for (const type of ['anti-hall:AH-reviewer', 'anti-hall:AH-critic']) {
    assert.equal(sonnet('Check the change', 'Commit the fix and push the branch.', type), true, type);
  }
});
