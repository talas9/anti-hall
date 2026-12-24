'use strict';
// A program the shell builds is not an engine stop because quoted code after it holds braces; a call that can be one stays refused.
const assert = require('node:assert/strict');
const vm = require('node:vm');
const test = require('node:test');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
const subs = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
const ahHost = new Proxy({}, { get: (_t, k) => (k === 'shellSubstitutions' ? subs : () => null) });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, home: () => '/home/u', metric() {}, unable() {}, log() {},
  env: { get: () => null }, settings: { bool: (k) => get(k).default !== false, skipped: () => false, enum: (k) => get(k).default, str: (k) => get(k).default },
});
ctx.text.blockJson = (t) => t;
vm.runInContext(host.read('engine-role-guard.js'), ctx);
const verdict = (command) => ctx.decide({ agent_id: 'a1', session_id: 's', cwd: '/home/u/p', tool_name: 'Bash', tool_input: { command } }, {});
test('quoted code with braces after a built program is not a stop', () => {
  for (const command of [
    `for c in one two; do /opt/p/python/$c/venv/bin/python -c 'import sys,m;[print(x, end=" ") for x in [f"{d}={m.v(d)}" for d in ["a","b"]]]'; done`,
    `"$PY" -c 'd = {1: 2, 3: 4}; print(d)'`,
    `"$PY" -c 'import x; print(f"{x.a}, {x.b}")'`,
    `"$PY" -c 'print({1:2})'`, `"$AWK" '{print $1}' f`, `"$BIN" '{"a": 1}'`,
  ]) assert.equal(verdict(command), 'allow', command);
});

test('a stop that is or can be one stays refused', () => {
  for (const command of [
    'ah-engine agents stop --force', "sh -c 'ah-engine agents stop --force'", 'X=ah-engine; $X agents stop --force',
    'for c in ah-engine; do $c agents stop --force; done', '$X agents stop --force', '$D/ah-engine agents stop --force',
    '$X {agents,stop} --force', '$X {agents,stop,--force,"a b"}', '$X ag{ents,"x y"} stop', '$X {a..z}', '$X ${VERB} --force',
  ]) assert.notEqual(verdict(command), 'allow', command);
});
