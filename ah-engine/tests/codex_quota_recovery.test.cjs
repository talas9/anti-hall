'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { tempDir } = require('../../tests/hooks/support/temp-dir.js');

const root = path.join(__dirname, '../../plugins/anti-hall/engine');
const defaults = fs.readdirSync(path.join(root, 'defaults')).filter(name => name.endsWith('.toml'))
  .map(name => fs.readFileSync(path.join(root, 'defaults', name), 'utf8')).join('\n');
function config(key) {
  const block = defaults.split(`[${key}]`)[1]?.split('\n[')[0];
  assert.ok(block, `missing TOML setting ${key}`);
  const value = /^value = (.+)$/m.exec(block)[1];
  return value.startsWith("'") ? value.slice(1, -1) : JSON.parse(value);
}
function fixture() {
  const home = tempDir('ah-codex-recovery-');
  let now = Date.now();
  const state = path.join(home, config('codex_handover.availability_file'));
  fs.mkdirSync(path.dirname(state), { recursive: true });
  fs.writeFileSync(state, JSON.stringify({ quota: { available: false, until: now + 3600000, recordedAt: now - 10000 } }));
  const parse = text => { try { return { v: JSON.parse(text) }; } catch { return { invalid: true }; } };
  const context = vm.createContext({
    ah: { cfg: config, cfgNum: config, clock: { now: () => now },
      settings: { bool: () => true }, unable: label => assert.fail(label),
      state: { writeAtomic: (_, body) => { fs.writeFileSync(state, body); return true; } },
      date: { parse: text => ({ ms: Date.parse(text) }) },
      fs: { readEnd: file => fs.readFileSync(file, 'utf8'), newestFile: (dir, prefix, suffix, depth, excluded) => {
        if (!fs.existsSync(dir)) return null;
        return fs.readdirSync(dir).map(name => path.join(dir, name)).filter(file => !excluded.includes(file))
          .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs)[0] || null;
      } },
    },
    spawn: { stateHome: () => ({ ok: home }) },
    jx: { isObj: v => v !== null && typeof v === 'object' && !Array.isArray(v), parse,
      read: file => ({ text: fs.readFileSync(file, 'utf8') }), sliceUnits: (s, n) => s.slice(0, n) },
    text: { message: () => 'quota warning', render: s => s, advisoryJson: (_, s) => s },
  });
  for (const file of ['codex-availability.js', 'codex-quota-detect.js']) vm.runInContext(fs.readFileSync(path.join(root, 'logic', file), 'utf8'), context);
  return { context, home, quota: () => JSON.parse(fs.readFileSync(state, 'utf8')).quota,
    advance: () => { now += 1000; },
    result: response => context.decide({ tool_name: 'Agent', tool_input: { subagent_type: 'codex:codex-rescue' }, tool_response: response }),
    rollout: (name, patch = {}, offset = 0) => {
      const file = path.join(home, config('codex_handover.recovery_sessions_dir'), `rollout-${name}.jsonl`);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, JSON.stringify({ timestamp: new Date(now - 1000).toISOString(), payload: {
        rate_limits: { limit_id: config('codex_handover.recovery_limit_id'), primary: { used_percent: 20 }, ...patch },
      } }));
      fs.utimesSync(file, new Date(now + offset), new Date(now + offset));
      return file;
    },
  };
}
test('completed wrappers and failures preserve outage, companion success recovers it', () => {
  const f = fixture();
  for (const output of ['Review finished.', 'Authentication failed', 'Network connection failed', 'codex: command not found']) {
    f.result({ status: 'completed', output });
    assert.equal(f.quota().available, false);
  }
  f.result({ status: 0, rawOutput: 'Review finished.' });
  assert.equal(f.quota().available, false);
  f.result({ status: 0, threadId: 'thread', error: 'Network connection failed' });
  assert.equal(f.quota().available, false);
  f.result({ status: 0, threadId: 'thread', rawOutput: 'Review finished.' });
  assert.equal(f.quota().available, true);
});
test('review text mentioning error does not block recovery', () => {
  const f = fixture();
  f.result({ status: 0, threadId: 'thread', rawOutput: 'Found an error handling bug in the diff.', reasoningSummary: 'network error path reviewed', touchedFiles: ['src/error.rs'] });
  assert.equal(f.quota().available, true);
});
test('blocking rate-limit flags and another bucket prevent recovery', () => {
  for (const patch of [{ rate_limit_reached_type: 'primary' }, { spend_control_reached: true }, { limit_id: 'other' }]) {
    const f = fixture(); f.rollout('flags', patch);
    f.context.cxRolloutRecovery(f.home, {});
    assert.equal(f.quota().available, false);
  }
});
test('newest reading in the active rollout wins over older headroom', () => {
  const f = fixture(); f.rollout('headroom', {}, -3000);
  const active = f.rollout('active', { primary: { used_percent: 100 } });
  f.context.cxRolloutRecovery(f.home, { transcript_path: active });
  assert.equal(f.quota().available, false);
});
test('newest empty rollout falls back to headroom', () => {
  const f = fixture(); f.rollout('headroom', {}, -3000);
  const active = f.rollout('active', {}); fs.writeFileSync(active, '{}\n');
  f.context.cxRolloutRecovery(f.home, { transcript_path: active });
  assert.equal(f.quota().available, true);
});
test('rollout fallback respects the TOML candidate bound', () => {
  const f = fixture(); f.rollout('headroom', {}, -10000);
  for (let i = 0; i < config('codex_handover.recovery_rollout_count'); i++) {
    fs.writeFileSync(f.rollout(`empty-${i}`, {}, i), '{}\n');
  }
  f.context.cxRolloutRecovery(f.home, {});
  assert.equal(f.quota().available, false);
});
test('a fresh foreground quota hit after recovery warns again', () => {
  const f = fixture();
  f.result({ status: 0, threadId: 'thread', rawOutput: 'Review finished.' });
  assert.equal(f.quota().available, true);
  f.advance();
  assert.ok(f.result("You've hit your usage limit. Try again later.").advisory);
  assert.equal(f.quota().available, false);
});

test('companion JSON stdout recovers through Agent text boundaries', () => {
  const json = JSON.stringify({ status: 0, threadId: 'thread', rawOutput: 'Review finished.' });
  for (const result of [json, { status: 0, threadId: 'thread', is_error: false, rawOutput: 'Review finished.' }, { status: 'completed', is_error: false, output: json }, { status: 'completed', content: [{ type: 'text', text: json }] }]) {
    const f = fixture(); f.result(result);
    assert.equal(f.quota().available, true);
  }
});
test('prose and quoted companion snippets do not establish success', () => {
  const json = JSON.stringify({ status: 0, threadId: 'thread', rawOutput: 'Review finished.' });
  for (const output of [`Example ${json}`, JSON.stringify(json), `\`\`\`json\n${json}\n\`\`\``]) {
    const f = fixture(); f.result({ status: 'completed', content: [{ type: 'text', text: output }] });
    assert.equal(f.quota().available, false);
  }
});
