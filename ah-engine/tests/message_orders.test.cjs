'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, textContext } = require('./common/plugin_logic.cjs');

function text(home = '/h') {
  return textContext({ cfg: config, home: () => home, state: { writeAtomic: () => true } }).text;
}
const guard = 'handover-hygiene';

test('a long order is shown whole and the description is shortened instead', () => {
  const order = 'run /home/x/.anti-hall/bin/ah-engine handovers index in /home/x/some/very/long/project/folder/name then check the file it names';
  const out = text().message('order', guard, { what: 'a problem '.repeat(40), instead: order }, 's');
  assert.ok(out.includes(order), out);
  assert.ok(out.includes('…'), out);
});

test('an order over the order limit keeps whole sentences and links the rest', () => {
  const first = 'Do the first step.';
  const out = text().message('warn', guard, { what: 'w', instead: `${first} ${'Another long sentence here. '.repeat(60)}` }, 's');
  assert.ok(out.includes(first), out);
  assert.ok(/here\. \(details: ~\//.test(out), out);
});

test('a details file that cannot be saved costs the link, never the order', () => {
  const out = text(null).message('order', guard, { what: 'w', instead: 'read /a/b before continuing.', details: true }, 's');
  assert.ok(out.includes('read /a/b before continuing.'), out);
  assert.ok(!out.includes('details'), out);
});

test('a shortened description never ends in half a path', () => {
  const t = text();
  const out = t.short(`the file ${'/abc'.repeat(30)}`, 60);
  assert.equal(out, 'the file…');
});
