'use strict';
// Two first calls of one session from two folders at the same moment, each in its own process, with a real lock between them.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { scratch } = require('./support/task-host.js');

test('two simultaneous first creates from two folders write one store', async (t) => {
  const s = scratch(t), folders = [s.repo('a'), s.repo('b')];
  const runs = folders.map((cwd, i) => new Promise((done) => {
    const child = spawn(process.execPath, [path.join(__dirname, 'support/task-race-child.js'), s.top, cwd, String(i + 1)], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (d) => { out += d; });
    child.stderr.on('data', (d) => { out += d; });
    child.on('close', (code) => done({ code, out }));
  }));
  for (const r of await Promise.all(runs)) assert.equal(r.code, 0, r.out);
  const stores = folders.map((f) => s.store(f)).filter((st) => st !== null);
  assert.equal(stores.length, 1, 'one store, whichever folder won');
  assert.deepEqual(stores[0].tasks.map((r) => r.n).sort(), [1, 2], 'no row is lost');
});
