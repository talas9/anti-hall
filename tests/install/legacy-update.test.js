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
  const old = '#!/bin/sh\ncase "$1" in version) echo 1.0.0 ;; update) printf "%s\\n" "$*" >> "$HOME/native.calls"; printf "%s\\n" "$AH_ENGINE_PLUGIN_ROOT" >> "$HOME/native.roots"; printf "%s\\n" "$AH_DEPLOY_PRIMARY_ROOT" >> "$HOME/native.primary"; case " $* " in *" --from-local "*) [ ! -f "$HOME/fail-native" ] ;; esac ;; esac\n';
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
  fs.writeFileSync(path.join(kit, 'bundle/plugin/engine/defaults/routine.toml'), '[routine.env_primary_root]\nvalue = "AH_DEPLOY_PRIMARY_ROOT"\n');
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
  fs.writeFileSync(path.join(kit, 'bundle/plugin/engine/defaults/routine.toml'), '[routine.env_primary_root]\nvalue = "AH_DEPLOY_PRIMARY_ROOT"\n');
  fs.writeFileSync(path.join(kit, 'bundle/ah-engine'), f.old, { mode: 0o755 });
  fs.writeFileSync(path.join(kit, 'go-live.sh'), '#!/bin/sh\nkit=$(dirname "$0")\ncp "$kit/bundle/ah-engine" "$HOME/.anti-hall/ah-engine/bin/ah-engine"\n');
  return kit;
}

test('legacy forward live update invokes the native tree transaction', (t) => {
  const f = fixture(t);
  liveKit(f);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; update) printf "%s\\n" "$*" >> "$HOME/native.calls" ;; doctor) [ "$2" = --install-check ] ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.equal(fs.existsSync(path.join(f.home, 'native.calls')), true, result.stdout + result.stderr);
  const calls = fs.readFileSync(path.join(f.home, 'native.calls'), 'utf8');
  assert.match(calls, /update --from-local .* --tree .* --yes/);
});

test('legacy live rollback permits a downgrade in its native tree transaction', (t) => {
  const f = fixture(t);
  const kit = liveKit(f);
  const previous = path.join(kit, 'bundle.pre-update-1');
  fs.mkdirSync(previous);
  const archive = spawnSync('git', ['archive', 'v0.308.0', 'plugins/anti-hall'], { cwd: repo, maxBuffer: 64 * 1024 * 1024 });
  assert.equal(archive.status, 0, archive.stderr.toString());
  const extract = spawnSync('tar', ['-x', '--strip-components=1', '-C', previous], { input: archive.stdout });
  assert.equal(extract.status, 0, extract.stderr.toString());
  fs.renameSync(path.join(previous, 'anti-hall'), path.join(previous, 'plugin'));
  assert.equal(fs.existsSync(path.join(previous, 'plugin/engine/install-check.toml')), false);
  fs.writeFileSync(path.join(previous, 'ah-engine'), '#!/bin/sh\ncase "$1" in version) echo 0.3.41 ;; update) printf "%s\\n" "$*" >> "$HOME/native.calls"; case " $* " in *" --force "*) exit 0 ;; *) exit 1 ;; esac ;; doctor) printf "%s\\n" "$*" >> "$HOME/doctor.calls"; exit 1 ;; *) exit 1 ;; esac\n', { mode: 0o755 });
  const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
    env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(fs.readFileSync(path.join(f.home, 'native.calls'), 'utf8'), /--yes --force/);
  assert.equal(fs.existsSync(path.join(f.home, 'doctor.calls')), false);
  assert.match(result.stdout, /1 doctor call skipped/);
  assert.match(fs.readFileSync(path.join(f.home, '.anti-hall/ah-engine/update.log'), 'utf8'), /1 doctor call skipped/);
  assert.equal(fs.readFileSync(f.bin, 'utf8'), fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'));
  assert.match(fs.readFileSync(path.join(kit, 'bundle/plugin/.claude-plugin/plugin.json'), 'utf8'), /0\.308\.0/);
});


test('legacy plain update gates on the scoped install check', (t) => {
  const f = fixture(t);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; doctor) printf "%s\\n" "$*" > "$HOME/doctor.call"; [ "$2" = --install-check ] ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.equal(fs.readFileSync(path.join(f.home, 'doctor.call'), 'utf8').trim(), 'doctor --install-check');
});

for (const failure of ['native', 'go-live', 'doctor', 'bin-symlink']) {
  test(`legacy rollback compensates ${failure} failure and keeps the previous entry`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    if (failure === 'native') fs.writeFileSync(path.join(f.home, 'fail-native'), 'fail');
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
    fs.writeFileSync(path.join(previous, 'plugin/engine/install-check.toml'), '[install.doctor_args]\nvalue = ["doctor", "--install-check"]\n');
    const ownerBinary = path.join(f.home, 'owner-engine');
    if (failure === 'bin-symlink') {
      fs.renameSync(f.bin, ownerBinary);
      fs.symlinkSync(ownerBinary, f.bin);
    }
    const candidate = '#!/bin/sh\ncase "$1" in version) echo 0.9.0 ;; update) ' + (failure === 'native' ? 'exit 1' : 'exit 0') + ' ;; doctor) ' + (['doctor', 'bin-symlink'].includes(failure) ? 'exit 1' : 'exit 0') + ' ;; esac\n';
    fs.writeFileSync(path.join(previous, 'ah-engine'), candidate, { mode: 0o755 });
    if (failure === 'go-live') {
      fs.appendFileSync(path.join(kit, 'go-live.sh'), '[ "$("$kit/bundle/ah-engine" version)" = 1.0.0 ]\n');
    }
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /current bundle and binary restored/);
    assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
    assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
    assert.equal(fs.readFileSync(path.join(previous, 'ah-engine'), 'utf8'), candidate);
    const calls = fs.readFileSync(path.join(f.home, 'native.calls'), 'utf8').trim().split('\n');
    assert.match(calls[0], /--deploy-dir .*bundle\.pre-rollback-.*\.deploy --yes --force/);
    if (failure !== 'native') {
      assert.equal(calls.length, 2);
      const journal = calls[0].match(/--deploy-dir (\S+)/)[1];
      assert.ok(calls[1].endsWith('--deploy-dir ' + journal), calls[1]);
      const roots = fs.readFileSync(path.join(f.home, 'native.roots'), 'utf8').trim().split('\n');
      assert.equal(roots[0], roots[1]);
      assert.match(roots[0], /bundle\.pre-rollback-.*\/plugin$/);
      assert.deepEqual(fs.readFileSync(path.join(f.home, 'native.primary'), 'utf8').trim().split('\n'), [path.join(kit, 'bundle/plugin'), path.join(kit, 'bundle/plugin')]);
    }
    if (failure === 'bin-symlink') {
      assert.equal(fs.readlinkSync(f.bin), ownerBinary);
      assert.equal(fs.readFileSync(ownerBinary, 'utf8'), f.old);
    }
    assert.equal(fs.readdirSync(kit).some((name) => name.startsWith('bundle.pre-rollback-')), false);
  });
}

for (const move of ['current', 'previous', 'restore']) {
  test(`legacy rollback reports ${move} bundle move failure accurately`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    fs.writeFileSync(path.join(f.home, 'fail-native'), 'fail');
    fs.appendFileSync(path.join(kit, 'go-live.sh'), 'printf called >> "$HOME/go-live.calls"\n');
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
    const candidate = '#!/bin/sh\ncase "$1" in version) echo 0.9.0 ;; update) exit 1 ;; esac\n';
    fs.writeFileSync(path.join(previous, 'ah-engine'), candidate, { mode: 0o755 });
    const commands = path.join(f.home, 'commands');
    fs.mkdirSync(commands);
    const realMv = spawnSync('sh', ['-c', 'command -v mv'], { encoding: 'utf8' }).stdout.trim();
    fs.writeFileSync(path.join(commands, 'mv'), `#!/bin/sh
case "$AH_TEST_MOVE" in
  current) case "$2" in "$AH_TEST_KIT"/bundle.pre-rollback-*) exit 1 ;; esac ;;
  previous) [ "$1" != "$AH_TEST_KIT/bundle.pre-update-1" ] || exit 1 ;;
  restore) [ "$2" != "$AH_TEST_KIT/bundle.pre-update-1" ] || exit 1 ;;
esac
exec "${realMv}" "$@"
`, { mode: 0o755 });
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1', PATH: commands + path.delimiter + process.env.PATH, AH_TEST_MOVE: move, AH_TEST_KIT: kit }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.equal(fs.existsSync(path.join(f.home, 'go-live.calls')), false);
    assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
    if (move === 'restore') {
      assert.match(result.stdout, /state: restore incomplete/);
      assert.doesNotMatch(result.stdout, /state: rolled back/);
      assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), candidate);
      const saved = fs.readdirSync(kit).find((name) => name.startsWith('bundle.pre-rollback-'));
      assert.equal(fs.readFileSync(path.join(kit, saved, 'ah-engine'), 'utf8'), f.old);
    } else {
      assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
      assert.equal(fs.readFileSync(path.join(previous, 'ah-engine'), 'utf8'), candidate);
      assert.match(result.stdout, move === 'current' ? /state: nothing changed/ : /state: rolled back/);
    }
  });
}

test('legacy rollback resolves a malformed target contract before moving bundles', (t) => {
  const f = fixture(t);
  const kit = liveKit(f);
  const previous = path.join(kit, 'bundle.pre-update-1');
  fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
  fs.writeFileSync(path.join(previous, 'plugin/engine/install-check.toml'), '[unrelated]\nvalue = []\n');
  const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
    env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
  });
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /state: nothing changed/);
  assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
  assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
  assert.equal(fs.readFileSync(path.join(previous, 'ah-engine'), 'utf8'), f.old);
  assert.equal(fs.readdirSync(kit).some((name) => name.startsWith('bundle.pre-rollback-')), false);
});

for (const entry of ['absent', 'dangling-link']) {
  test(`legacy rollback failure preserves a previously ${entry} bin entry`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    fs.renameSync(f.bin, path.join(f.home, 'saved-engine'));
    const missing = path.join(f.home, 'missing-engine');
    if (entry === 'dangling-link') fs.symlinkSync(missing, f.bin);
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
    fs.writeFileSync(path.join(previous, 'plugin/engine/install-check.toml'), '[install.doctor_args]\nvalue = ["doctor", "--install-check"]\n');
    const candidate = '#!/bin/sh\ncase "$1" in version) echo 0.9.0 ;; doctor) exit 1 ;; esac\n';
    fs.writeFileSync(path.join(previous, 'ah-engine'), candidate, { mode: 0o755 });
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
    assert.equal(fs.readFileSync(path.join(previous, 'ah-engine'), 'utf8'), candidate);
    assert.equal(fs.existsSync(missing), false);
    if (entry === 'dangling-link') assert.equal(fs.readlinkSync(f.bin), missing);
    else {
      assert.equal(fs.existsSync(f.bin), false);
      const retained = fs.readdirSync(kit).find((name) => name.startsWith('ah-engine.failed-rollback-'));
      assert.equal(fs.readFileSync(path.join(kit, retained), 'utf8'), f.old);
    }
  });
}

for (const contract of ['directory', 'dangling-link']) {
  test(`legacy rollback rejects a ${contract} verification contract before moving bundles`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.cpSync(path.join(kit, 'bundle'), previous, { recursive: true });
    const check = path.join(previous, 'plugin/engine/install-check.toml');
    if (contract === 'directory') fs.mkdirSync(check);
    else fs.symlinkSync('missing', check);
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /state: nothing changed/);
    assert.equal(fs.readFileSync(f.bin, 'utf8'), f.old);
    assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
    assert.equal(fs.readFileSync(path.join(previous, 'ah-engine'), 'utf8'), f.old);
    assert.equal(fs.readdirSync(kit).some((name) => name.startsWith('bundle.pre-rollback-')), false);
  });
}

for (const operator of ['pre-contract', 'broken']) {
  test(`legacy live rollback uses go-live when current operator is ${operator}`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    if (operator === 'pre-contract') {
      fs.writeFileSync(path.join(kit, 'bundle/plugin/engine/defaults/routine.toml'), '');
    } else {
      fs.writeFileSync(path.join(kit, 'bundle/ah-engine'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
    }
    const current = fs.readFileSync(path.join(kit, 'bundle/ah-engine'));
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.mkdirSync(path.join(previous, 'plugin'), { recursive: true });
    const restored = '#!/bin/sh\n[ "$1" = version ] && echo 0.9.0\nexit 0\n';
    fs.writeFileSync(path.join(previous, 'ah-engine'), restored, { mode: 0o755 });
    const owner = path.join(f.home, 'owner-engine');
    fs.renameSync(f.bin, owner);
    fs.symlinkSync(owner, f.bin);
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(result.stdout, /event=rollback_native_skipped count=1/);
    assert.match(result.stdout, /owner binary symlink replaced by a regular file/);
    assert.equal(fs.lstatSync(f.bin).isSymbolicLink(), false);
    assert.equal(fs.readFileSync(owner, 'utf8'), f.old);
    assert.equal(fs.readFileSync(f.bin, 'utf8'), restored);
    assert.equal(fs.existsSync(path.join(f.home, 'native.calls')), false);
    const aside = fs.readdirSync(kit).find(name => name.startsWith('bundle.pre-rollback-'));
    assert.deepEqual(fs.readFileSync(path.join(kit, aside, 'ah-engine')), current);
    assert.match(fs.readFileSync(path.join(f.home, '.anti-hall/ah-engine/update.log'), 'utf8'), /event=rollback_native_skipped count=1/);
  });
}

test('legacy plain update reports replacement of an owner binary symlink', (t) => {
  const f = fixture(t);
  const owner = path.join(f.home, 'owner-engine');
  fs.renameSync(f.bin, owner);
  fs.symlinkSync(owner, f.bin);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; doctor) exit 0 ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /owner binary symlink replaced by a regular file/);
  assert.equal(fs.lstatSync(f.bin).isSymbolicLink(), false);
  assert.equal(fs.readFileSync(owner, 'utf8'), f.old);
});

for (const listed of [false, true]) {
  test(`legacy rollback ${listed ? 'rejects' : 'accepts'} absent doctor contract ${listed ? 'listed' : 'unlisted'} in inventory`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    // Exercise the compatibility path with a departing operator lacking the new contract.
    fs.writeFileSync(path.join(kit, 'bundle/plugin/engine/defaults/routine.toml'), '');
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.mkdirSync(path.join(previous, 'plugin/engine'), { recursive: true });
    fs.writeFileSync(path.join(previous, 'plugin/engine/release-inventory.json'), JSON.stringify(listed ? ['engine/install-check.toml'] : ['engine/other.toml']));
    fs.writeFileSync(path.join(previous, 'ah-engine'), '#!/bin/sh\n[ "$1" = version ] && echo 0.9.0\nexit 0\n', { mode: 0o755 });
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, listed ? 1 : 0, result.stdout + result.stderr);
    if (listed) {
      assert.match(result.stdout, /missing its inventoried verification contract/);
      assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
      assert.equal(fs.existsSync(previous), true);
      assert.equal(fs.readdirSync(kit).some(name => name.startsWith('bundle.pre-rollback-')), false);
    } else {
      assert.match(result.stdout, /1 doctor call skipped/);
    }
  });
}

for (const [name, inventory] of [
  ['malformed', '{"files": []}'],
  ['truncated', '["engine/other.toml"'],
  ['escaped-contract', '["engine\\/install-check.toml"]'],
  ['trailing-comma', '["engine/other.toml",]'],
  ['trailing-data', '[] false'],
  ['wrong-type', '[42]'],
  ['form-feed-whitespace', '[\f]'],
  ['vertical-tab-whitespace', '[\v]'],
  ['read-error', '[]'],
]) {
  test(`legacy rollback refuses ${name} inventory before moving bundles`, (t) => {
    const f = fixture(t);
    const kit = liveKit(f);
    const previous = path.join(kit, 'bundle.pre-update-1');
    fs.mkdirSync(path.join(previous, 'plugin/engine'), { recursive: true });
    fs.writeFileSync(path.join(previous, 'plugin/engine/release-inventory.json'), inventory);
    fs.writeFileSync(path.join(previous, 'ah-engine'), '#!/bin/sh\n[ "$1" = version ] && echo 0.9.0\nexit 0\n', { mode: 0o755 });
    const env = { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' };
    if (name === 'read-error') {
      const realAwk = spawnSync('sh', ['-c', 'command -v awk'], { encoding: 'utf8' }).stdout.trim();
      const commands = path.join(f.home, 'commands');
      fs.mkdirSync(commands);
      fs.writeFileSync(path.join(commands, 'awk'), '#!/bin/sh\nfor arg do case "$arg" in */release-inventory.json) exit 2 ;; esac; done\nexec "' + realAwk + '" "$@"\n', { mode: 0o755 });
      env.PATH = commands + path.delimiter + process.env.PATH;
    }
    const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
      env, encoding: 'utf8', timeout: 30000,
    });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /invalid release inventory/);
    assert.equal(fs.readFileSync(path.join(kit, 'bundle/ah-engine'), 'utf8'), f.old);
    assert.equal(fs.existsSync(previous), true);
    assert.equal(fs.readdirSync(kit).some(name => name.startsWith('bundle.pre-rollback-')), false);
  });
}

test('legacy plain rollback logs owner binary symlink replacement', (t) => {
  const f = fixture(t);
  const owner = path.join(f.home, 'owner-engine');
  fs.renameSync(f.bin, owner);
  fs.symlinkSync(owner, f.bin);
  fs.writeFileSync(f.bin + '.prev', '#!/bin/sh\n[ "$1" = version ] && echo 0.9.0\nexit 0\n', { mode: 0o755 });
  const result = spawnSync('sh', [script, '--config', config, '--rollback', '--yes', '--no-restart'], {
    env: { ...process.env, HOME: f.home, AH_WRAPPER_TEST: '1' }, encoding: 'utf8', timeout: 30000,
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /owner binary symlink replaced by a regular file/);
  assert.equal(fs.lstatSync(f.bin).isSymbolicLink(), false);
  assert.equal(fs.readFileSync(owner, 'utf8'), f.old);
});


test('legacy live update logs owner symlink conversion by its native installer', (t) => {
  const f = fixture(t);
  liveKit(f);
  const owner = path.join(f.home, 'owner-engine');
  fs.renameSync(f.bin, owner);
  fs.symlinkSync(owner, f.bin);
  const result = f.run('#!/bin/sh\ncase "$1" in version) echo 2.0.0 ;; update) bin="$HOME/.anti-hall/ah-engine/bin/ah-engine"; cp "$0" "$bin.new" && mv -f "$bin.new" "$bin" ;; doctor) exit 0 ;; esac\n');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /owner binary symlink replaced by a regular file/);
  assert.equal(fs.lstatSync(f.bin).isSymbolicLink(), false);
  assert.equal(fs.readFileSync(owner, 'utf8'), f.old);
});
