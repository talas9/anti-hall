'use strict';
// T-1170 lane reports: guard outcomes that were wrong or unclear, each on the shipped logic and the shipped config.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const ah = { cfg: (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; }, cfgNum: (k) => Number(ah.cfg(k)), re: host.re };

// One `var <name> = {...};` object of the core library, loaded into `ctx`.
const lib = (ctx, ...names) => { for (const n of names) vm.runInContext(host.libObject('lib/00-core.js', n), ctx); };

test('merge gate: a fast-forward to a pushed remote branch is a sync, not an auto-merge', () => {
  const ctx = host.load(['merge-gate.js'], { ah });
  lib(ctx, 'laneWaste');
  for (const ok of ['git merge --ff-only origin/main', 'git merge origin/main --ff-only', 'git merge --ff-only upstream/develop 2>&1 | tail -3',
    'cd sub && git merge --ff-only origin/main > /tmp/m.log']) assert.equal(ctx.isAutoMerge(ok), false, ok);
  for (const judged of ['git merge --ff-only main', 'git merge --no-ff origin/main', 'git merge --ff origin/main', 'gh pr merge 5',
    'git merge --ff-only origin/main && gh pr merge 5', 'git merge --ff-only origin/main main', 'git merge --ff-only --no-ff origin/main',
    'git merge --ff-only -m x origin/main']) assert.equal(ctx.isAutoMerge(judged), true, judged);
});

// The role gate (lib/00-core.js roles) and its check, with a harness that does or does not lock owner verbs against agents.
function roleGate(harness) {
  const full = { ...ah, settings: { bool: (k) => ah.cfg(k).default !== false, skipped: () => false }, env: { get: () => null }, metric() {}, advisory() {}, cfgGen: () => 1 };
  const ctx = host.load(['lib/00-core.js', 'engine-role-guard.js'], { ahHost: { shellSubstitutions: () => [] } });
  ctx.ah = full; // the core library declares its own `ah` over the engine host: this one stands in for both
  ctx.spawn = { harness: () => harness, selfId: () => '' };
  ctx.roles.forceMintBatch = () => false;
  ctx.realDetect = ctx.roles.detect;
  ctx.roles.detect = (p) => p.role;
  ctx.run = (command, role) => {
    const v = ctx.decide({ role, tool_input: { command } });
    return v === 'allow' ? null : JSON.parse(v.exact.out).reason;
  };
  return ctx;
}

// spelled in two parts so that reading this file in a shell is not taken for a call
const ENGINE_BIN = 'ah-' + 'engine';

test('a refused account-usage names the command that reads the usage', () => {
  const read = ENGINE_BIN + ' codex-limit-status';
  for (const [role, harness] of [['main', { ownerAgentLock: true }], ['subagent', null], ['workspace', null]]) {
    const gate = roleGate(harness), reason = gate.run(ENGINE_BIN + ' account-usage run', role);
    assert.ok(reason, role + ' is still refused');
    const first = reason.split('\n')[0];
    assert.ok(first.includes(read) && first.length <= 115, reason);
    assert.equal(gate.roles.refusal(role, 'codex-limit-status', []), null, role + ' may read');
  }
  assert.ok(!roleGate(null).run(ENGINE_BIN + ' web start', 'subagent').includes(read), 'another verb is not told');
});

test('an agent may ask for a clear of its own session; a subagent, which shares its parent\'s session, may not', () => {
  const gate = roleGate(null), call = ENGINE_BIN + ' handovers clear';
  for (const role of ['main', 'codex', 'workspace']) assert.equal(gate.run(call, role), null, role);
  for (const c of [call, call + ' --cancel']) assert.match(gate.run(c, 'subagent') || '', /shares its parent/, c);
  assert.equal(gate.run(ENGINE_BIN + ' handovers check', 'subagent'), null);
  assert.equal(gate.run(ENGINE_BIN + ' handovers search clear', 'subagent'), null);
});

test('a force-stop is refused to a subagent and left to the main session; a plain stop is as before', () => {
  const full = '/Users/x/.anti-hall/ah-engine/bin/' + ENGINE_BIN, id = 'sess-1';
  for (const harness of [null, { ownerAgentLock: true }]) {
    const gate = roleGate(harness);
    for (const bin of [ENGINE_BIN, full]) {
      for (const rest of ['agents stop ' + id + ' --force --reason "stuck"', 'agents stop --force ' + id + ' --reason stuck',
        'agents --force stop ' + id, 'agents --json stop ' + id + ' --force', 'agents stop ' + id + ' --force=true']) {
        const c = bin + ' ' + rest;
        assert.match(gate.run(c, 'subagent') || '', /report the stuck session to your lead/, c);
        assert.equal(gate.run(c, 'main'), null, 'main: ' + c);
      }
    }
  }
  // the role read from the payload itself, not the stub: a subagent's payload is a subagent for both hosts
  const real = roleGate(null);
  real.roles.detect = real.realDetect;
  const force = ENGINE_BIN + ' agents stop ' + id + ' --force';
  const decide = (payload) => real.decide({ ...payload, tool_input: { command: force } });
  assert.equal(real.realDetect({ agent_id: 'a1' }, 'codex'), 'subagent');
  assert.notEqual(decide({ agent_id: 'a1' }), 'allow');
  assert.equal(decide({}), 'allow');
  const gate = roleGate(null);
  for (const rest of ['agents stop ' + id,'agents stop ' + id + ' --reason "no --force here"', 'agents send ' + id + ' --stop-request', 'agents status']) {
    assert.equal(gate.run(ENGINE_BIN + ' ' + rest, 'subagent'), null, rest);
  }
});

test('a force-stop the shell builds from variables or expansions is refused to a subagent too', () => {
  const gate = roleGate(null), E = ENGINE_BIN, id = 'sess-1';
  const built = ['F=--force; E agents stop X $F --reason y', 'S=stop; E agents $S X --force', 'E agents stop X $FF', 'E agents stop X --{force,reason} y',
    'set -- --force; E agents stop X "$@"', 'for f in --force; do E agents stop X $f; done', 'E agents stop X `echo --force`',
    'F="--force --reason y"; E agents stop X $F', 'S="stop X --force"; E agents $S', 'ID="X --force"; E agents stop $ID', 'E agents stop {X,--force}',
    'E agents stop $@', 'P=$(command -v E); $P agents stop X --force', 'sh -c "S=stop; E agents \\$S X --force"',
    "cat > n.sh <<'EOF'\nx\nEOF\nS=stop; E agents $S X --force", 'C="agents stop X --force"; E $C', 'C="--json agents stop X --force"; E $C',
    'P="E agents"; $P stop X --force', 'Z=$(which E); $Z --json agents stop X --force', 'E {agents,stop} X --force', '"/a b/E" agents stop X --force'];
  const run = (c, role) => gate.run(c.replace(/\bE\b/g, E), role);
  for (const c of built) {
    assert.match(run(c, 'subagent') || '', /report the stuck session to your lead/, c);
    assert.equal(run(c, 'main'), null, 'main: ' + c);
  }
  for (const c of ['E agents status', 'E agents stop ' + id, 'E agents stop $ID', 'E agents stop ${ID} --json', 'ID=sess-2; E agents stop $ID',
    'E agents send ' + id + ' --text "$MSG"', 'M="please stop"; E agents send ' + id + ' --text "$M"', 'E agents stop ' + id + ' --reason "no --force here"',
    "cat > notes.md <<'EOF'\nS=stop; E agents $S X --force\nEOF", 'git commit -m "refuse E agents stop X $F"', '"/a b/E" agents status',
    'D="/a b/E"; "$D" agents status', 'C="agents status"; E $C']) {
    assert.equal(run(c, 'subagent'), null, c);
  }
  // the owner's flag: a call the command line spells the same way is still minted for, a built one has nothing to mint
  gate.roles.forceMintBatch = () => true;
  assert.equal(run('E agents stop X --force --owner-force', 'subagent'), null);
  for (const c of ['F=--force; E agents stop X $F --owner-force', 'E agents stop X $FF --owner-force']) assert.ok(run(c, 'subagent'), c);
});

// `settings set` asks for the owner's confirmation when a locked switch moves in its safetyDirection
test('agents.forceStop is a protected switch: turning it on needs the owner', () => {
  const row = (key) => cfg[key].map((s) => JSON.parse(s)).find((r) => r.section === 'agents' && r.key === 'forceStop');
  const schema = row('migrate.settings_schema');
  assert.deepEqual([schema.default, schema.locked, schema.safetyDirection], [false, true, 'on']);
  const shown = row('settings_cli.items');
  assert.equal(shown.locked, true);
  assert.ok(shown.safetyNote && shown.description.startsWith('SAFETY (confirm to change'), shown.description);
});

test('a hook client call of only a version or help flag feeds no hook event', () => {
  const HOOK = 'ah-' + 'hook', gate = roleGate(null), bin = '~/.anti-hall/bin/' + HOOK;
  for (const ok of [bin + ' --version', HOOK + ' --help', bin + ' --version 2>&1 | head -1', 'ls && ' + HOOK + ' --version', HOOK + ' doctor']) {
    assert.equal(gate.run(ok, 'main'), null, ok);
  }
  for (const bad of [HOOK, HOOK + ' -h', HOOK + ' --version PreToolUse', HOOK + ' PreToolUse', HOOK + ' --version --x', 'echo {} | ' + HOOK + ' --version',
    'echo {} |& ' + HOOK + ' --version', 'echo {} | (' + HOOK + ' --version)', 'echo {} | { ' + HOOK + ' --version; }', HOOK + ' --version < e.json',
    HOOK + ' --version <<< x', HOOK + ' --version <<EOF\n{}\nEOF', 'echo {} | sh -c "' + HOOK + ' --version"']) {
    assert.ok(gate.run(bad, 'main'), 'refused: ' + bad);
  }
});

test('claim evidence: a participle coordinated with a planned verb after a sequence word is a plan', () => {
  const claim = require('./support/claim-host.js');
  const held = (reply) => claim.run([claim.user('go'), claim.say(reply)], reply).held;
  for (const plan of ['After that, PR0 gets pushed to main and deployed to `prod`.', 'Then the branch will be merged and released as v2.',
    'Next, PR 4 will get reviewed and published to npm.', 'Afterwards the build gets tagged and deployed to staging.']) assert.equal(held(plan), false, plan);
  for (const stated of ['After that, PR0 was pushed and deployed to prod.', 'PR0 gets pushed to main and deployed to prod.',
    'After that, PR0 got pushed and deployed to prod.', 'After that, PR0 gets pushed and is deployed.', 'After that, PR0 gets pushed and was released to prod.',
    'After that, PR0 gets pushed, and I deployed to prod.', 'After that, PR0 gets pushed and the fix was deployed to prod.',
    'PR0 gets pushed to main and deployed to prod, after that.', 'After that, the report gets long because PR 3 was merged and deployed to prod.']) assert.equal(held(stated), true, stated);
});

test('shared tree: a brief that sends its agent to its own nested worktree is isolated; a mention is not', () => {
  const path = require('node:path').posix;
  const full = { ...ah, home: () => '/home/u', path: { resolveAbs: (p) => path.resolve(p), relative: path.relative, isAbsolute: path.isAbsolute, join: path.join },
    fs: { realpath: () => null }, settings: { bool: (k) => ah.cfg(k).default !== false } };
  const ctx = host.load(['swarm-guard.js'], { ah: full });
  const shares = (prompt, type) => ctx.swgSharesTree({ prompt, subagent_type: type }, { dirs: ['/repo'] });
  for (const own of ['Create your own worktree: git worktree add .wt/g0 -b g0, then fix the parser there.', 'git worktree add -b fix/x .wt/skyfb-g4 origin/dev',
    'Your worktree is .wt/g6a. Fix the tests.', 'Work in .wt/g1 only. Never edit the main checkout.', 'cd /repo/.wt/g2 and fix the lint.',
    'Work inside `./.worktrees/lane-3` and commit there.']) assert.equal(shares(own), false, own);
  for (const shared of ['Fix the bug; the old run left files in .wt/g0.', 'Delete the stale worktree .wt/g0 after merging.', 'Do not work in .wt/g0.',
    'Work in .wt/../src and fix it.', 'Work in .wt and fix it.', 'Work in src/.wt-notes/x and fix it.',
    'Your worktree is .wt/g6a. Then apply the change in the main checkout.']) assert.equal(shares(shared), true, shared);
  for (const type of ['anti-hall:ah-investigator', 'Explore']) assert.equal(shares('Read the code.', type), false, type);
  assert.equal(shares('Read the code.', 'codex:codex-rescue'), true);
});

test('child gate: an owed report shows the full command with the workspace id in a line of 115 or less', () => {
  const run = (id, kinds) => {
    const files = {};
    const full = { ...ah, home: () => '/h', env: { get: () => '/h' }, sha1: host.sha1, state: { writeAtomic: (r, t) => { files[r] = t; return true; } } };
    const ctx = host.load(['lib/00-core.js', 'devswarm-child-role.js', 'devswarm-child-gate.js'], { ahHost: {} });
    ctx.ah = full;
    ctx.spawn = { selfIdServed: () => id };
    ctx.cb = { shWord: (s) => s };
    ctx.stopReblock = { finish: (g, p, r) => r };
    const reason = JSON.parse(ctx.cgFrame('the long instructions', { sid: 's'.repeat(40), err: '', p: {} }, kinds)).reason;
    return { lines: reason.split('\n'), files: Object.values(files).join('') };
  };
  const report = cfg['devswarm_gates.cg_kind_report'], inbox = cfg['devswarm_gates.cg_kind_inbox'];
  for (const id of ['3f2a9c1e-7b4d-4e8a-9f10-2b6c5d4e3a21', 'a'.repeat(64)]) {
    for (const kinds of [[report], [report, inbox]]) {
      const { lines, files } = run(id, kinds);
      const command = new RegExp('(~/\\.anti-hall/ah-engine/bin/ah-engine|ah-engine) mesh heartbeat ' + id + '$', 'm');
      const line = lines.find((l) => command.test(l));
      assert.ok(line && line.length <= 115, lines.join('\n'));
      for (const l of lines) assert.ok(l.length <= 115, l);
      assert.ok(lines[0].includes(cfg['devswarm_gates.cg_duty_report'].replace('{min}', '15')), lines[0]);
      assert.ok(lines.some((l) => l.includes('~/') && l.endsWith('.md')), 'the saved instructions are still named');
      assert.ok(files.includes('the long instructions'));
    }
  }
  const mail = run('a'.repeat(36), [inbox]).lines.join('\n');
  assert.ok(mail.includes(cfg['devswarm_gates.cg_short_instead']) && !mail.includes('heartbeat '), mail);
});
