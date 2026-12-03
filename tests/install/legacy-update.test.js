'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');
const repo = path.resolve(__dirname, '../..');
const script = path.join(repo, 'plugins/anti-hall-node/legacy-sh/ah-update.sh');
const config = path.join(repo, 'plugins/anti-hall-node/legacy-sh/ah-update.toml');

function fixture(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-legacy-update-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const bin = path.join(home, '.anti-hall/ah-engine/bin/ah-engine');
  fs.mkdirSync(path.dirname(bin), { recursive: true });
  const old = '#!/bin/sh\ncase "$1" in version) echo 1.0.0 ;; esac\n';
  fs.writeFileSync(bin, old, { mode: 0o755 });
  const candidate = path.join(home, 'candidate');
  function run(body) {
    fs.writeFileSync(candidate, body, { mode: 0o755 });
    const sha = crypto.createHash('sha256').update(body).digest('hex');
    return spawnSync('sh', [script, '--config', config, '--from', candidate, '--sha256', sha, '--yes', '--no-restart'], {
      env: { ...process.env, HOME: home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
  }
  return { home, bin, old, run };
}

test('legacy binary update restores previous binary on failed doctor', (t) => {
  const f = fixture(t);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; doctor) exit 1 ;; esac\n');
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /doctor failed/);
  assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
});

test('legacy live-kit failure restores bundle, binary and owner defaults', (t) => {
  const f = fixture(t);
  const kit = path.join(f.home, '.anti-hall/ah-engine-live');
  fs.mkdirSync(path.join(kit, 'state'), { recursive: true });
  fs.mkdirSync(path.join(kit, 'bundle/plugin/engine/defaults'), { recursive: true });
  fs.writeFileSync(path.join(kit, 'state/live.json'), '{}');
  fs.writeFileSync(path.join(kit, 'bundle/ah-engine'), f.old, { mode: 0o755 });
  fs.writeFileSync(path.join(kit, 'bundle/plugin/engine/defaults/owner.toml'), 'owner defaults');
  fs.writeFileSync(path.join(kit, 'go-live.sh'), '#!/bin/sh\nkit=$(dirname "$0")\ncp "$kit/bundle/ah-engine" "$HOME/.anti-hall/ah-engine/bin/ah-engine"\n[ "$("$kit/bundle/ah-engine" version)" = 1.0.0 ]\n');
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; esac\n');
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /rolled back/);
  assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
  assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
  assert.equal(fs.readFileSync(path.join(kit, 'bundle/plugin/engine/defaults/owner.toml'), 'utf8'), 'owner defaults');
});


test('legacy live-kit doctor failure restores the previous bundle and binary', (t) => {
  const f = fixture(t);
  const kit = path.join(f.home, '.anti-hall/ah-engine-live');
  fs.mkdirSync(path.join(kit, 'state'), { recursive: true });
  fs.mkdirSync(path.join(kit, 'bundle/plugin/engine/defaults'), { recursive: true });
  fs.writeFileSync(path.join(kit, 'state/live.json'), '{}');
  fs.writeFileSync(path.join(kit, 'bundle/ah-engine'), f.old, { mode: 0o755 });
  fs.writeFileSync(path.join(kit, 'go-live.sh'), '#!/bin/sh\nkit=$(dirname "$0")\ncp "$kit/bundle/ah-engine" "$HOME/.anti-hall/ah-engine/bin/ah-engine"\n');
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; doctor) case "$AH_ENGINE_PLUGIN_ROOT" in *.new-*) exit 0 ;; *) exit 1 ;; esac ;; esac\n');
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /rolled back/);
  assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
  assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
});

test('legacy owner overlay keeps new files and upgrades pristine-identical defaults', (t) => {
  const f = fixture(t);
  const kit = path.join(f.home, 'kit');
  const stage = path.join(f.home, 'stage');
  for (const root of [path.join(kit, 'bundle/plugin'), path.join(stage, 'plugin')]) {
    fs.mkdirSync(path.join(root, 'engine/defaults'), { recursive: true });
  }
  const previous = path.join(kit, 'bundle/plugin');
  const candidate = path.join(stage, 'plugin');
  fs.mkdirSync(path.join(previous, 'engine/defaults.pristine'), { recursive: true });
  fs.writeFileSync(path.join(previous, 'engine/defaults/released.toml'), 'old release');
  fs.writeFileSync(path.join(previous, 'engine/defaults.pristine/index.sha256'), crypto.createHash('sha256').update('old release').digest('hex') + '  released.toml\n');
  fs.writeFileSync(path.join(previous, 'engine/defaults/edited.toml'), 'owner edit');
  fs.writeFileSync(path.join(candidate, 'engine/defaults/released.toml'), 'new release');
  fs.writeFileSync(path.join(candidate, 'engine/defaults/edited.toml'), 'release edit');
  fs.writeFileSync(path.join(candidate, 'engine/defaults/new.toml'), 'new file');
  const source = fs.readFileSync(script, 'utf8');
  const start = source.indexOf('  preserve_owner_entry() {');
  const end = source.indexOf('  for owner_path in $owner_paths;', start);
  assert.ok(start > 0 && end > start);
  const command = 'sha256_of() { shasum -a 256 "$1" | cut -d" " -f1; }\n' + source.slice(start, end) + '\npreserve_owner_entry "$defaults_path"';
  const result = spawnSync('sh', ['-c', command], {
    env: { ...process.env, HOME: f.home, kit, stage, defaults_path: 'engine/defaults', defaults_manifest: 'engine/defaults.pristine/index.sha256' }, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(fs.readFileSync(path.join(candidate, 'engine/defaults/released.toml'), 'utf8'), 'new release');
  assert.equal(fs.readFileSync(path.join(candidate, 'engine/defaults/edited.toml'), 'utf8'), 'owner edit');
  assert.equal(fs.readFileSync(path.join(candidate, 'engine/defaults/new.toml'), 'utf8'), 'new file');
});


function liveKit(f) {
  const kit = path.join(f.home, '.anti-hall/ah-engine-live');
  fs.mkdirSync(path.join(kit, 'state'), { recursive: true });
  fs.mkdirSync(path.join(kit, 'bundle/plugin/engine/defaults'), { recursive: true });
  fs.writeFileSync(path.join(kit, 'state/live.json'), '{}');
  fs.writeFileSync(path.join(kit, 'bundle/ah-engine'), f.old, { mode: 0o755 });
  fs.writeFileSync(path.join(kit, 'go-live.sh'), '#!/bin/sh\nkit=$(dirname "$0")\ncp "$kit/bundle/ah-engine" "$HOME/.anti-hall/ah-engine/bin/ah-engine"\n');
  return kit;
}

test('legacy forward live update invokes the native tree transaction', (t) => {
  const f = fixture(t);
  liveKit(f);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; update) printf "%s\\n" "$*" >> "$HOME/native.calls" ;; doctor) [ "$2" = --install-check ] ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const calls = fs.readFileSync(path.join(f.home, 'native.calls'), 'utf8');
  assert.match(calls, /update --from-local .* --tree .* --yes/);
});

test('legacy live rollback permits a downgrade in its native tree transaction', (t) => {
  const f = fixture(t);
  const kit = liveKit(f);
  const previous = path.join(kit, 'bundle.pre-update-1');
  fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
  fs.writeFileSync(path.join(previous, 'plugin/engine/defaults/routine.toml'), '[routine.doctor_args]\nvalue = ["doctor", "--check"]\n');
  assert.equal(fs.existsSync(path.join(previous, 'plugin/engine/install-check.toml')), false);
  fs.writeFileSync(path.join(previous, 'ah-engine'), '#!/bin/sh\ncase "$1" in version) echo 0.9.0 ;; update) printf "%s\\n" "$*" >> "$HOME/native.calls"; case " $* " in *" --force "*) "$0" doctor --check ;; *) exit 1 ;; esac ;; doctor) printf "%s\\n" "$*" >> "$HOME/doctor.calls"; [ "$2" = --check ] ;; *) exit 1 ;; esac\n', { mode: 0o755 });
  const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
    env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(fs.readFileSync(path.join(f.home, 'native.calls'), 'utf8'), /--yes --force/);
  assert.deepEqual(fs.readFileSync(path.join(f.home, 'doctor.calls'), 'utf8').trim().split('\n'), ['doctor --check', 'doctor --check']);
});


test('legacy plain update gates on the scoped install check', (t) => {
  const f = fixture(t);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; doctor) printf "%s\\n" "$*" > "$HOME/doctor.call"; [ "$2" = --install-check ] ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.equal(fs.readFileSync(path.join(f.home, 'doctor.call'), 'utf8').trim(), 'doctor --install-check');
});
