'use strict';
// Tests for injection-profile.js: normalisation, hooks.json command lookup, listing counting
// rule.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const P = require('./injection-profile.js');

test('REP_ROOT is exactly 64 chars and expandRoot uses it', () => {
  assert.equal(P.REP_ROOT.length, 64);
  assert.equal(P.charsOf('<ROOT>/x'), 64 + 2);
});

test('normalise: paths, ISO timestamps, dates, epoch-ms', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ip-test-'));
  try {
    const ctx = { home, cwd: path.join(home, 'work'), root: path.join(home, 'plug') };
    const real = fs.realpathSync.native(home);
    const t = [
      'cwd ' + ctx.cwd + ' root ' + ctx.root + ' home ' + home,
      'real ' + path.join(real, 'work'),
      'at 2026-10-04T12:34:56.789Z on 2026-10-04 ms 1759581296789',
    ].join('\n');
    const n = P.normalise(t, ctx);
    assert.match(n, /cwd <CWD> root <ROOT> home <HOME>/);
    assert.match(n, /real <CWD>/);
    assert.match(n, /at <TS> on <DATE> ms <EPOCH>/);
    assert.ok(!n.includes(home) && !n.includes(real));
  } finally { fs.rmSync(home, { recursive: true, force: true }); }
});

test('normalise: missing descendants through an arbitrary symlink', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ip-symlink-'));
  try {
    const alias = path.join(home, 'alias');
    fs.symlinkSync(home, alias, 'dir');
    const cwd = path.join(alias, 'missing', 'work');
    const root = path.join(alias, 'missing', 'plug');
    const real = fs.realpathSync.native(home);
    const n = P.normalise(path.join(real, 'missing', 'work', 'file') + ' ' +
      path.join(real, 'missing', 'plug', 'file'), { home, cwd, root });
    assert.equal(n, '<CWD>/file <ROOT>/file');
  } finally { fs.rmSync(home, { recursive: true, force: true }); }
});

test('normalise: paths with TMPDIR=/tmp', () => {
  const result = spawnSync(process.execPath, ['-e', `
    const assert = require('node:assert/strict');
    const fs = require('node:fs');
    const os = require('node:os');
    const path = require('node:path');
    const P = require(${JSON.stringify(require.resolve('./injection-profile.js'))});
    const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ip-tmpdir-'));
    try {
      const cwd = path.join(home, 'missing', 'work');
      const root = path.join(home, 'missing', 'plug');
      const real = fs.realpathSync.native(home);
      assert.equal(P.normalise(path.join(real, 'missing', 'work', 'file') + ' ' +
        path.join(real, 'missing', 'plug', 'file'), { home, cwd, root }),
        '<CWD>/file <ROOT>/file');
    } finally { fs.rmSync(home, { recursive: true, force: true }); }
  `], { env: { ...process.env, TMPDIR: '/tmp' }, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr || result.error?.message);
});

test('normalise: /private/var and /var forms of the same dir both collapse', () => {
  const ctx = { home: '/private/var/folders/aa/h', cwd: '/private/var/folders/aa/c', root: '/x/root' };
  const n = P.normalise('/var/folders/aa/h/a /private/var/folders/aa/h/b /var/folders/aa/c/z', ctx);
  assert.equal(n, '<HOME>/a <HOME>/b <CWD>/z');
});

test('findCommand matches by script basename and keeps args', () => {
  const hooks = { hooks: { Stop: [{ hooks: [
    { command: 'node "${CLAUDE_PLUGIN_ROOT}/hooks/git-guard.js" --audit' },
    { command: 'node "${CLAUDE_PLUGIN_ROOT}/hooks/task-guard.js"' } ] }] } };
  assert.match(P.findCommand(hooks, 'Stop', 'git-guard.js'), /--audit$/);
  assert.equal(P.findCommand(hooks, 'Stop', 'guard.js'), null);
  assert.equal(P.findCommand(hooks, 'Start', 'task-guard.js'), null);
});

test('frontmatterScalars: counting rule unquotes description + when_to_use', () => {
  const f = P.frontmatterScalars('---\nname: x\ndescription: "a \\"q\\" b"\nwhen_to_use: \'it\'\'s\'\n---\nbody');
  assert.equal(f.description, 'a "q" b');
  assert.equal(f.when_to_use, "it's");
});
