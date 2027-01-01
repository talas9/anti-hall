'use strict';
// Model routing: a repair brief with "review" in its title is no review (T-1189), the custom-agent flagship notice is said once per
// session, type and model, and a brief that writes to a path is not sent to Explore.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('../../tests/hooks/support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };

function engine() {
  const files = new Set(), pruned = [];
  const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js'], { ahHost: new Proxy({}, { get: () => () => null }), console });
  Object.assign(ctx.ah, {
    cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => '/home/u', metric() {}, sha1: host.sha1, fnv: host.sha1,
    settings: { bool: () => true, skipped: () => false, enum: (k) => get(k).default },
    fs: { kind: (p) => (files.has(p) ? 'file' : null) },
    state: { writeAtomic: (rel) => { files.add('/home/u/' + rel); return true; }, prune: (prefix, keep) => { pruned.push([prefix, keep]); } },
    jev: { mode: () => 'off' }, clock: { now: () => 0 },
    path: require('node:path').posix, transcript: { tailEntries: () => null },
  });
  Object.assign(ctx, {
    mrSpawnBan: () => false, adv: { metric() {} },
    advisorKit: { locked: (p, f) => f(), load: () => ({}), save: () => true, trim() {}, fold: () => null, present: () => true },
  });
  require('node:vm').runInContext(host.read('model-routing.js'), ctx);
  ctx.pruned = pruned;
  return ctx;
}

function spawn(e, input, more = {}) {
  const v = e.decide({ session_id: 's1', tool_input: input, parent_model: 'claude-opus-4', ...more }).routed.verdict;
  return v === 'allow' ? '' : v.exact.out;
}

const REVIEW = /review or plan work was spawned/;
const what = get('advisor.msg_review_what').split('{model}')[0].trim();
const floor = get('model_routing.msg_floor_what').split('{agent}')[1].split('{model}')[0].trim(); // a reviewer seat is held by its type
const blocked = (out) => out.includes(what.slice(0, 20)) || out.includes(floor);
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
  // a title that names what is reviewed (a PR, a diff, commits, a branch) is a review whatever its brief quotes
  assert.equal(sonnet('Review the commits after abc123', 'Read the diff and report.'), true);
  assert.equal(sonnet('Review PR 12', 'The PR updates the config and the tests.'), true);
  assert.equal(sonnet('Review PR 12', 'Change to /x and read the diff.'), true);
  assert.equal(sonnet('Review PR 12', 'Write findings to /tmp/r.md and commit the fixes it needs to the notes.'), true);
  assert.equal(sonnet('Review pull request #40', 'Fix nothing; say what breaks.'), true);
  for (const type of ['anti-hall:AH-reviewer', 'anti-hall:AH-critic']) {
    assert.equal(sonnet('Check the change', 'Commit the fix and push the branch.', type), true, type);
  }
});

const FLAG = get('model_routing.msg_row3_what').slice(0, 30);
const mech = { description: 'List files', prompt: 'run git status and list files', subagent_type: 'custom-x', model: 'opus' };

test('the custom-agent flagship notice is said once per session, type and model', () => {
  const e = engine();
  const says = (input, more) => spawn(e, input, more).includes(FLAG);
  assert.equal(says(mech), true);
  assert.equal(says(mech), false);
  assert.equal(says({ ...mech, prompt: 'run git log and list files' }), false, 'another brief, same type and model');
  assert.equal(says({ ...mech, model: 'fable' }), true, 'another model');
  assert.equal(says({ ...mech, subagent_type: 'custom-y' }), true, 'another type');
  assert.equal(says(mech, { session_id: 's2' }), true, 'another session');
  assert.equal(says(mech, { session_id: undefined }), true);
  assert.equal(says(mech, { session_id: undefined }), true, 'no session id: nothing to remember it under');
  // the engine's sweep removes `<prefix>-*`, so the saved file must be named that way to ever go
  assert.ok(e.pruned.length > 0);
  for (const [prefix, keep] of e.pruned) assert.ok(keep.startsWith(prefix + '-') && !prefix.endsWith('-') && keep.endsWith('.json'), `${prefix} ${keep}`);
});

const explore = (prompt) => spawn(engine(), { description: 'Look into timings', prompt, subagent_type: 'general-purpose', model: 'sonnet' }).includes('use an Explore agent');

test('a brief that writes to a path is not sent to Explore, even beside "read-only"', () => {
  for (const p of [
    'Read-only research of the hooks. Write your notes to /tmp/x/notes.md.',
    'Investigate the latency, read-only. Save the measuring scripts as ./scripts/measure',
    'Investigate the latency (read-only) and write the timings to ~/work/timings.txt',
    'Read-only survey.\n- Save each measurement to out/run1',
    'Read-only audit: no edits, write notes to notes.md',
    'Research this, read only. You should save what you find as `report.md`.',
  ]) assert.equal(explore(p), false, p);
});

test('a pure search brief is still sent to Explore', () => {
  for (const p of [
    'Find where the timeout is set and report the file and line. Read-only.',
    'Read-only. Find the functions that write state to ~/.anti-hall/state.',
    'Read-only research. Do not write to /tmp/x, do not save anything as a file.',
    'Search where settings are stored on disk and explain it.',
  ]) assert.equal(explore(p), true, p);
});
