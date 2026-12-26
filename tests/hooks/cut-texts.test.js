'use strict';
// T-1210: three texts that reached the agent cut: the switch lines, the tracker's parallel reminder and the handover quick check, which
// gave a count and no file.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const host = require('./support/engine-host.js');
const clear = require('./support/clear-host.js');

const cfg = host.defaults();

test('a claim marked keepWhat is shown whole, any other is still shortened', () => {
  const ctx = vm.createContext({ ah: { cfg: (k) => cfg[k], home: () => null } });
  vm.runInContext(host.libObject('lib/00-core.js', 'text'), ctx);
  const what = 'Guards skipped for this session: ' + 'one-guard, '.repeat(20) + 'the-last-guard.';
  const say = (extra) => ctx.text.message('tip', 'session-switches', { what, ...extra });
  assert.ok(say({ keepWhat: true }).endsWith('the-last-guard.'), say({ keepWhat: true }));
  assert.ok(!say({}).includes('the-last-guard'), say({}));
  assert.match(host.read('switch-notice.js'), /msg_clear'\) : content, keepWhat: true \}/);
});

test('the parallel reminder fits its cap with every item at full length', () => {
  const lim = cfg['nudges.parallel_limits'];
  const items = Array(lim.items_shown).fill('x'.repeat(lim.item_chars)).join(lim.joiner);
  const said = cfg['msg.agent_underparallel'].replace('{n}', '999').replace('{items}', items).replace('{running}', '99').replace('{cap}', '99');
  assert.ok(said.length <= cfg['agent_tracker.spam'].max_text, String(said.length));
  assert.match(said, /launch every independent piece/);
});

test('the quick check lists the first files behind the recorded count in its details', () => {
  const s = clear.session();
  try {
    for (const name of ['HANDOVER.md', 'HANDOVER-2.md']) s.handover(name, '');
    s.cli(['index']);
    const out = JSON.stringify(s.call('handover-hygiene.js', s.payload({ hook_event_name: 'SessionStart', source: 'startup' }), 'SessionStart'));
    const file = /details: ~\/([^)\\"]+)/.exec(out);
    assert.ok(file, out);
    const details = fs.readFileSync(path.join(s.home, file[1]), 'utf8');
    assert.match(details, /recorded in the index/);
    assert.match(details, /empty \S*HANDOVER\.md/);
    assert.match(details, /empty \S*HANDOVER-2\.md/);
  } finally { s.close(); }
});
