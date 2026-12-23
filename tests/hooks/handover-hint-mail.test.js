'use strict';
// A subagent's report that only names handover checks is not a request for a handover; the owner's words are.
const assert = require('node:assert/strict');
const test = require('node:test');
const { session } = require('./support/clear-host.js');

const REPORT = 'T-1175 fixed and committed, not pushed.\n\nReaders:\n- Fixed: getContextPct, so auto-handover, pause-nag and handover-hygiene.\n- Please update the handover notes of the readers before the release.';

const run = (fn) => { const s = session({}); try { fn(s); } finally { s.close(); } };

test('a subagent report that names the handover checks gets no handover hint', () => run((s) => {
  for (const prompt of [`<agent-message from="ctx-size-fix">\n${REPORT}\n</agent-message>`, `Another Claude session sent a message:\n<agent-message from="ctx-size-fix">\n${REPORT}\n</agent-message>`, `<task-notification>\n${REPORT}\n</task-notification>`]) {
    assert.doesNotMatch(s.prompt(prompt), /load .*handover skill/, prompt.slice(0, 40));
  }
}));

test('the same words from the owner still get the hint', () => run((s) => {
  assert.match(s.prompt(REPORT), /load .*handover skill/);
  assert.match(s.prompt('write a handover please'), /load .*handover skill/);
}));
