'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const { config, corePart, textContext } = require('./common/plugin_logic.cjs');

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

// One runtime as the engine builds it: the shared lib, then the entry wrapped by the shipped script.check_scope template.
function runtime(env = {}) {
  const files = new Map();
  const context = vm.createContext({
    ah: { cfg: config, home: () => '/h', env: { get: (n) => env[n] ?? null }, state: { writeAtomic: (rel, t) => files.set(rel, t) } },
  });
  vm.runInContext(corePart('var ahCall', '// `req`:') + corePart('var text = {', '// ==== 20-spawn'), context);
  const source = `function decide(p) { if (p.boom) throw new Error('boom'); return text.message('order', '${guard}', { what: 'w', instead: 'read it.', details: true }, p.explicit); }`;
  const entry = vm.runInContext(config('script.check_scope').replace('{source}', source).replaceAll('{entry}', 'decide'), context);
  return { files, entry, context };
}
const name = (id) => `.anti-hall/block-details/${guard}-${id}.md`;
const A = 'aaaaaaaa-1111-2222-3333-444444444444';
const B = 'bbbbbbbb-1111-2222-3333-444444444444';

test('two sessions give two details files and the message names the whole path', () => {
  const r = runtime();
  const a = r.entry({ session_id: A }, {}, 'Stop');
  const b = r.entry({ session_id: B }, {}, 'Stop');
  assert.deepEqual(Array.from(r.files.keys()), [name('aaaaaaaa-1111-2222-3333-44444444'), name('bbbbbbbb-1111-2222-3333-44444444')]);
  assert.ok(a.includes(`(details: ~/${name('aaaaaaaa-1111-2222-3333-44444444')})`), a);
  assert.ok(b.includes(`(details: ~/${name('bbbbbbbb-1111-2222-3333-44444444')})`), b);
});

test('a remembered id never reaches the next call, also after a thrown error', () => {
  const r = runtime();
  r.entry({ session_id: 'A' }, {}, 'Stop');
  r.files.clear();
  r.entry({}, {}, 'Stop');
  assert.deepEqual(Array.from(r.files.keys()), [name('session')]);
  assert.throws(() => r.entry({ session_id: 'A', boom: true }, {}, 'Stop'), /boom/);
  r.files.clear();
  r.context.text.saveDetails(guard, {});
  assert.deepEqual(Array.from(r.files.keys()), [name('session')]);
});

test('the explicit id wins, then the payload, then the environment, and every id is cleaned', () => {
  const r = runtime({ CODEX_THREAD_ID: 'thread/1' });
  for (const p of [{ explicit: 'x', session_id: 'y' }, { session_id: '../y' }, {}]) r.entry(p, {}, 'Stop');
  assert.deepEqual(Array.from(r.files.keys()), [name('x'), name('.._y'), name('thread_1')]);
});

test('both check templates wrap the entry', () => {
  for (const key of ['script.check_scope', 'script.module_entry']) assert.ok(config(key).includes('ahEntry({entry})'), key);
});
