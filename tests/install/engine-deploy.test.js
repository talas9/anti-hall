'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

test('documented deploy command executes the candidate routine with its source tree', (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-deploy-routing-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const candidate = path.join(home, 'candidate engine');
  const tree = path.join(home, 'released plugin');
  const hook = path.join(home, 'candidate hook');
  fs.writeFileSync(candidate, '#!/bin/sh\nprintf "%s\\n" "$@" >"$HOME/candidate-args"\nprintf "%s" "$AH_ENGINE_PLUGIN_ROOT" >"$HOME/candidate-root"\n', { mode: 0o755 });
  const engineDir = path.join(home, 'installed engine');
  fs.mkdirSync(path.join(engineDir, 'bin'), { recursive: true });
  fs.writeFileSync(path.join(engineDir, 'bin/ah-engine'), '#!/bin/sh\nexit 99\n', { mode: 0o755 });
  const build = path.join(home, 'build');
  const script = path.resolve(__dirname, '../../scripts/engine-deploy.sh');
  const result = spawnSync('sh', [script, '--deploy', candidate, tree, '--hook', hook, '--dir', build, '--yes'], {
    env: { ...process.env, HOME: home, AH_DEPLOY_HOME: home, AH_DEPLOY_ENGINE_DIR: engineDir }, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(fs.readFileSync(path.join(home, 'candidate-args'), 'utf8').trim().split('\n'), [
    'update', '--from-local', build, '--engine-bin', candidate, '--tree', tree, '--hook-bin', hook, '--yes',
  ]);
  assert.equal(fs.readFileSync(path.join(home, 'candidate-root'), 'utf8'), tree);
});


test('deploy without an explicit engine discovers the release-configured candidate', (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-deploy-candidate-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const tree = path.join(home, 'plugin');
  fs.mkdirSync(path.join(tree, 'engine/defaults'), { recursive: true });
  fs.writeFileSync(path.join(tree, 'engine/defaults/routine.toml'), '[routine.engine_candidates]\nvalue = ["new engine"]\n');
  const candidate = path.join(home, 'new engine');
  fs.writeFileSync(candidate, '#!/bin/sh\nprintf "%s\n" "$@" >"$HOME/candidate-args"\n', { mode: 0o755 });
  const script = path.resolve(__dirname, '../../scripts/engine-deploy.sh');
  const result = spawnSync('sh', [script, '--deploy', '--dir', home, '--yes'], {
    env: { ...process.env, HOME: home, AH_ENGINE_PLUGIN_ROOT: tree }, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(fs.readFileSync(path.join(home, 'candidate-args'), 'utf8').trim().split('\n'), ['update', '--from-local', home, '--yes']);
});
