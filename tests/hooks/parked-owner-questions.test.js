'use strict';
// A list of yes/no questions waiting for the owner is no work to dispatch (nudges.parallel_parked over the reply's gap lists).
// gapItems mirrors gap_items of ah-agents signals.rs, which only cargo can run.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const parked = (t) => cfg['nudges.parallel_parked'].some((p) => host.re.test(p, '', t));
function gapItems(reply) {
  const out = [];
  let on = false;
  for (const l of reply.split('\n').map((x) => x.trim())) {
    if (cfg['nudges.parallel_gap_phrases'].some((p) => l.toLowerCase().includes(p))) { on = !parked(l); continue; }
    if (!on || !l) continue;
    const m = /^(?:[-*]|\d+[.)] )\s*(.*)$/.exec(l);
    if (!m) { on = false; continue; }
    if (m[1] && !parked(m[1])) out.push(m[1]);
  }
  return out;
}

test('questions waiting for the owner open no work list', () => {
  for (const head of [
    'Two items are still open, and I recommend yes:',
    '**Both yeses are still open:**',
    'Still open (your decisions):',
    'Still open, your answers:',
    'Still open, questions for you:',
  ]) assert.deepEqual(gapItems(`${head}\n\n1. **Cleanup:** delete the merged copies.\n2. Reset the four old devices.`), [], head);
  assert.deepEqual(gapItems('Still open:\n- Cleanup: delete the copies? I recommend yes.'), []);
});

test('work listed as open still counts', () => {
  for (const head of ['Still open:', 'Next steps after your decisions:', 'Next steps, I recommend this order:', 'Still open, no yes needed from you:', 'Remaining work on your settings page:']) {
    assert.deepEqual(gapItems(`${head}\n- wire the codex port`), ['wire the codex port'], head);
  }
  for (const subject of ['Rename the tab to Your calls', 'Write up the decisions for the owner', 'Count the yeses in the survey']) assert.equal(parked(subject), false, subject);
  assert.deepEqual(gapItems('Still open:\n- answer the reviewer questions\n- show the yes button'), ['answer the reviewer questions', 'show the yes button']);
});
