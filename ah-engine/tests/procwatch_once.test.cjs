'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, textContext, load } = require('./common/plugin_logic.cjs');

function fixture() {
  const context = textContext({ cfg: config, cfgNum: config, home: () => null, settings: { bool: () => false },
    re: { find: (re, f, s) => new RegExp(re, f).exec(s)?.[0] ?? null } });
  load(context, 'procwatch-advisory.js');
  const st = { last: {}, disk: {} };
  return resource => { const parts = []; context.pwResource({ resource }, 's', 1, st, parts); return parts.join('\n'); };
}
const proc = (pid, usage) => ({ kind: 'cpu', pid, name: 'x', session_pid: 1, usage, limit: 'l', ts_s: 1 });
const pressure = usage => ({ kind: 'pressure', usage, limit: 'l', ts_s: 1 });

test('one warning per state, with the pid to look at; a new pid, a worse level and a relapse warn again', () => {
  const say = fixture();
  assert.match(say([proc(7, '90%')]), /ps -o pid,etime,command -p 7/);
  assert.equal(say([proc(7, '95%')]), '');
  assert.match(say([proc(8, '95%')]), /-p 8/);
  assert.match(say([proc(7, '95%'), proc(8, '95%')]), /-p 7/);
  assert.match(say([pressure('level 2')]), /no new heavy build/);
  assert.equal(say([pressure('level 2')]), '');
  assert.match(say([pressure('level 4')]), /level 4/);
  say([]);
  assert.match(say([proc(7, '90%')]), /-p 7/);
});
