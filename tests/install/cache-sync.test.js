'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { syncCache, renderHuman } = require('../../plugins/anti-hall-node/skills/update/scripts/update.js');

function fixture(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-cache-sync-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const paths = { cacheRoot: path.join(home, 'cache'), pluginSrcDir: path.join(home, 'source') };
  const previousState = process.env.AH_CACHE_TEST_STATE;
  process.env.AH_CACHE_TEST_STATE = path.join(home, 'state');
  t.after(() => { if (previousState === undefined) delete process.env.AH_CACHE_TEST_STATE; else process.env.AH_CACHE_TEST_STATE = previousState; });
  fs.mkdirSync(paths.cacheRoot);
  fs.mkdirSync(path.join(paths.pluginSrcDir, 'engine/defaults'), { recursive: true });
  fs.mkdirSync(path.join(paths.pluginSrcDir, 'engine/logic/lib'), { recursive: true });
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/engine.toml'), '[env.dir]\nvalue = \"AH_CACHE_TEST_STATE\"\n[rollback.bin_dir]\nvalue = \"bin\"\n[install.member_engine]\nvalue = \"ah-engine\"\n[updater.retired_label]\nvalue = \"plugin-update\"\n[updater.missing_engine_warning]\nvalue = \"native install check skipped: engine binary is absent\"\n[updater.owner_paths]\nvalue = ["engine/defaults", "web.toml"]\n[updater.defaults_path]\nvalue = "engine/defaults"\n[updater.defaults_manifest]\nvalue = "engine/defaults.pristine/index.sha256"\n');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/routine.toml'), '[routine.retired_dir]\nvalue = \"retired\"\n[routine.release_owned_trees]\nvalue = ["engine/logic", "engine/defaults.pristine"]\n');
  fs.appendFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/routine.toml'), '[routine.line_retired_usage]\nvalue = "{dir}: {files} retained files, {bytes} bytes"\n[routine.line_retired_usage_failed]\nvalue = "{dir}: retained-file summary unavailable: {why}"\n');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/logic/lib/current.js'), 'current');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/install-check.toml'), '[install.doctor_args]\nvalue = [\"doctor\", \"--install-check\"]\n');
  return paths;
}

test('same-version cache repair removes dropped release files and retains owner edits', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/dropped.js'), 'throw new Error("stale")');
  fs.writeFileSync(path.join(installed, 'engine/defaults/local.toml'), 'owner edits');
  fs.writeFileSync(path.join(installed, 'web.toml'), 'owner web');
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.deepEqual(result.extraFiles, ['engine/logic/lib/dropped.js']);
  assert.equal(fs.existsSync(path.join(installed, 'engine/logic/lib/dropped.js')), false);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/defaults/local.toml'), 'utf8'), 'owner edits');
  assert.equal(fs.readFileSync(path.join(installed, 'web.toml'), 'utf8'), 'owner web');
  assert.equal(fs.existsSync(path.join(result.retired, 'engine/logic/lib/dropped.js')), true);
  assert.equal(result.retiredUsage.files, 1);
  assert.equal(result.retiredUsage.bytes, Buffer.byteLength('throw new Error("stale")'));
  assert.equal(fs.readdirSync(paths.cacheRoot).some((name) => name.endsWith('.previous')), false);
});

test('copy failure leaves the previous cache tree available', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'previous');
  const broken = Object.create(fs);
  broken.cpSync = () => { throw new Error('injected copy failure'); };
  const result = syncCache(paths, '1.0.0', broken, () => {});
  assert.equal(result.synced, false);
  assert.match(result.reason, /injected copy failure/);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'previous');
});

test('failed atomic switch restores the previous cache tree', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'previous');
  const broken = Object.create(fs);
  broken.renameSync = (from, to) => {
    if (to === installed && !from.endsWith('.previous')) throw new Error('injected switch failure');
    return fs.renameSync(from, to);
  };
  const result = syncCache(paths, '1.0.0', broken, () => {});
  assert.equal(result.synced, false);
  assert.match(result.reason, /injected switch failure/);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'previous');
});


test('failed doctor leaves the previous tree intact', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'previous');
  const result = syncCache(paths, '1.0.0', undefined, () => { throw new Error('doctor failure'); });
  assert.equal(result.synced, false);
  assert.match(result.reason, /doctor failure/);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'previous');
});

test('cache sync skips an absent manager cache root', (t) => {
  const paths = fixture(t);
  paths.cacheRoot = path.join(paths.cacheRoot, 'absent');
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, false);
  assert.match(result.reason, /cache root absent/);
});

test('owner symlinks survive a fresh replacement without changing their target', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/dropped.js'), 'stale');
  const owner = path.join(paths.cacheRoot, 'owner.toml');
  fs.writeFileSync(owner, 'owner config');
  fs.symlinkSync(owner, path.join(installed, 'web.toml'));
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.equal(fs.readlinkSync(path.join(installed, 'web.toml')), owner);
  assert.equal(fs.readFileSync(owner, 'utf8'), 'owner config');
});


test('pristine-identical defaults upgrade while new files and owner edits survive', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.mkdirSync(path.join(installed, 'engine/defaults.pristine'), { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/defaults/released.toml'), 'old release');
  fs.writeFileSync(path.join(installed, 'engine/defaults.pristine/released.toml'), 'old release');
  fs.writeFileSync(path.join(installed, 'engine/defaults/edited.toml'), 'owner edit');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/released.toml'), 'new release');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/new.toml'), 'new file');
  fs.writeFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/edited.toml'), 'release edit');
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'old logic');
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/defaults/released.toml'), 'utf8'), 'new release');
  assert.equal(fs.readFileSync(path.join(installed, 'engine/defaults/new.toml'), 'utf8'), 'new file');
  assert.equal(fs.readFileSync(path.join(installed, 'engine/defaults/edited.toml'), 'utf8'), 'owner edit');
});


test('cache update with no native engine succeeds and reports the skipped install check', (t) => {
  const paths = fixture(t);
  const result = syncCache(paths, '1.0.0');
  assert.equal(result.synced, true, result.reason);
  assert.deepEqual(result.warnings, ['native install check skipped: engine binary is absent']);
});

test('a user skill under an owned tree is kept in retired after replacement', (t) => {
  const paths = fixture(t);
  const routine = path.join(paths.pluginSrcDir, 'engine/defaults/routine.toml');
  fs.writeFileSync(routine, fs.readFileSync(routine, 'utf8').replace('"engine/logic",', '"skills", "engine/logic",'));
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.mkdirSync(path.join(installed, 'skills/my-skill'), { recursive: true });
  fs.writeFileSync(path.join(installed, 'skills/my-skill/SKILL.md'), 'user skill');
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.equal(fs.existsSync(path.join(installed, 'skills/my-skill/SKILL.md')), false);
  assert.equal(fs.readFileSync(path.join(result.retired, 'skills/my-skill/SKILL.md'), 'utf8'), 'user skill');
});


test('retirement copy failure leaves the live tree unchanged', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'previous');
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/dropped.js'), 'user work');
  const broken = Object.create(fs);
  broken.cpSync = (from, to, options) => {
    if (to.includes(path.join('state', 'retired'))) throw new Error('retirement unavailable');
    return fs.cpSync(from, to, options);
  };
  const result = syncCache(paths, '1.0.0', broken, () => {});
  assert.equal(result.synced, false);
  assert.match(result.reason, /retirement unavailable/);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'previous');
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/dropped.js'), 'utf8'), 'user work');
});


test('cache verification uses release arguments despite preserved old defaults', (t) => {
  const paths = fixture(t);
  fs.appendFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/engine.toml'), '[install.doctor_args]\nvalue = ["doctor", "--check"]\n[env.plugin_root]\nvalue = "AH_ENGINE_PLUGIN_ROOT"\n[updater.run_timeout_s]\nvalue = 10\n');
  const bin = path.join(process.env.AH_CACHE_TEST_STATE, 'bin/ah-engine');
  fs.mkdirSync(path.dirname(bin), { recursive: true });
  fs.writeFileSync(bin, '#!/bin/sh\n[ "$1 $2" = "doctor --install-check" ]\n', { mode: 0o755 });
  const result = syncCache(paths, '1.0.0');
  assert.equal(result.synced, true, result.reason);
});


test('cleanup failure after activation reports a successful sync with a warning', (t) => {
  const paths = fixture(t);
  const installed = path.join(paths.cacheRoot, '1.0.0');
  fs.cpSync(paths.pluginSrcDir, installed, { recursive: true });
  fs.writeFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'previous');
  fs.appendFileSync(path.join(paths.pluginSrcDir, 'engine/defaults/engine.toml'), '[updater.previous_cleanup_warning]\nvalue = "previous cache cleanup failed: {why}"\n');
  const broken = Object.create(fs);
  broken.rmSync = () => { throw new Error('injected cleanup failure'); };
  const result = syncCache(paths, '1.0.0', broken, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.match(result.warnings.join('\n'), /injected cleanup failure/);
  assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'current');
  assert.equal(fs.readdirSync(paths.cacheRoot).some((name) => name.endsWith('.previous')), true);
});


test('retired summary uses the release template and counts dangling links without following them', (t) => {
  const paths = fixture(t);
  const routine = path.join(paths.pluginSrcDir, 'engine/defaults/routine.toml');
  fs.writeFileSync(routine, fs.readFileSync(routine, 'utf8').replace('{dir}: {files} retained files, {bytes} bytes', 'kept {files} / {bytes} at {dir}'));
  const retired = path.join(process.env.AH_CACHE_TEST_STATE, 'retired');
  fs.mkdirSync(retired, { recursive: true });
  fs.symlinkSync('missing\n', path.join(retired, 'owner-link'));
  const result = syncCache(paths, '1.0.0', undefined, () => {});
  assert.equal(result.synced, true, result.reason);
  assert.equal(result.retiredUsage.files, 1);
  assert.equal(result.retiredUsage.bytes, Buffer.byteLength('missing\n'));
  assert.match(renderHuman({ retiredUsage: result.retiredUsage }, ''), /kept 1 \/ 8 at /);
  assert.equal(fs.readlinkSync(path.join(retired, 'owner-link')), 'missing\n');
});

for (const lookup of ['routine.retired_dir', 'routine.line_retired_usage']) {
  test(`summary config failure for ${lookup} after activation preserves success`, (t) => {
    const paths = fixture(t);
    const installed = path.join(paths.cacheRoot, '1.0.0');
    const broken = Object.create(fs);
    let activated = false;
    broken.renameSync = (from, to) => {
      fs.renameSync(from, to);
      if (to === installed) activated = true;
    };
    broken.readFileSync = (file, ...args) => {
      const text = fs.readFileSync(file, ...args);
      if (activated && file === path.join(paths.pluginSrcDir, 'engine/defaults/routine.toml')) {
        return text.replace('[' + lookup + ']', '[removed]').replace('[routine.line_retired_usage_failed]', '[removed_failure]');
      }
      return text;
    };
    const result = syncCache(paths, '1.0.0', broken, () => {});
    assert.equal(result.synced, true, result.reason);
    assert.match(result.retiredUsage.error, new RegExp('missing release ownership setting ' + lookup));
    assert.equal(result.warnings.at(-1), result.retiredUsage.error);
    assert.equal(fs.readFileSync(path.join(installed, 'engine/logic/lib/current.js'), 'utf8'), 'current');
  });
}
