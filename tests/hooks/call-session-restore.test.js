'use strict';
// ahEntry remembers the hook call's session id around a check; a nested entry restores the outer id, it does not clear it.
const assert = require('node:assert/strict');
const test = require('node:test');
const host = require('./support/engine-host.js');

const ctx = host.load(['lib/00-core.js'], { ahHost: new Proxy({}, { get: () => () => null }), console });

test('a nested entry restores the outer session id, also after a throw', () => {
  const seen = [];
  const note = () => seen.push(ctx.ahCall.session);
  const inner = ctx.ahEntry(() => { note(); });
  const thrower = ctx.ahEntry(() => { throw new Error('inner'); });
  ctx.ahEntry(() => {
    note();
    inner({ session_id: 'inner' });
    note();
    assert.throws(() => thrower({}), /inner/);
    note();
  })({ session_id: 'outer' });
  note();
  assert.deepEqual(seen, ['outer', 'inner', 'outer', 'outer', '']);
});
