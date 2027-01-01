'use strict';
// `codex-limit-status`: Codex's own figures come from its rollout files, beside the Claude ones (T-1194).
const assert = require('node:assert/strict');
const test = require('node:test');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const host = require('../../tests/hooks/support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
const NOW = Date.parse('2026-01-10T12:00:00Z');

function status(home, env = {}) {
  const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost: new Proxy({}, { get: () => () => null }), console });
  const stat = (p) => { try { return fs.statSync(p); } catch { return null; } };
  const read = (p) => { try { return fs.readFileSync(p, 'utf8'); } catch { return null; } };
  Object.assign(ctx.ah, {
    cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, clock: { now: () => NOW }, env: { get: (k) => env[k] ?? null },
    date: { parse: (t) => ({ ms: Date.parse(t) }) },
    fs: {
      readText: read,
      listDir: (p) => { try { return fs.readdirSync(p).sort(); } catch { return null; } },
      kind: (p) => { const s = stat(p); return s && (s.isDirectory() ? 'dir' : 'file'); },
      mtimeMs: (p) => stat(p)?.mtimeMs ?? null,
    },
    transcript: { tailEntries: (p) => ({ lines: read(p).split('\n').map((l, i) => [i, l]) }) },
  });
  Object.assign(ctx, { usage: { paths: () => [], orcaPath: () => 'none', parse: () => null, profile: () => null } });
  require('node:vm').runInContext(host.read('rules/codex-scripts.js'), ctx);
  return JSON.parse(ctx.limitStatus({ home, mode: 'auto', modeSource: 'default', threshold: 90, accountCheck: false }).text);
}

const record = (at, used, resetsAt, extra = {}) => JSON.stringify({ timestamp: at, type: 'event_msg', payload: { type: 'token_count', rate_limits: {
  limit_id: 'codex', primary: { used_percent: used, window_minutes: 10080, resets_at: Date.parse(resetsAt) / 1000 }, secondary: null, ...extra } } });

function put(codexHome, rel, lines, mtime, account = 'active') {
  const p = path.join(codexHome, 'sessions', rel);
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(path.join(codexHome, 'auth.json'), '{"tokens":{"account_id":"active"}}');
  const header = JSON.stringify({ type: 'session_meta', payload: { creator_account_id: account } });
  fs.writeFileSync(p, [header, ...lines].join('\n') + '\n');
  fs.utimesSync(p, new Date(mtime), new Date(mtime));
}

const scratch = (t) => { const d = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-codex-limit-')); t.after(() => fs.rmSync(d, { recursive: true, force: true })); return d; };

test('the newest rate_limits record wins, beside unchanged Claude figures', (t) => {
  const home = scratch(t);
  const bare = status(home);
  assert.equal('codex' in bare, false, 'no rollout file: no Codex figures');
  // The newest active rollout is a resumed session in an older day folder.
  const codexHome = path.join(home, '.codex');
  put(codexHome, '2026/01/09/rollout-a.jsonl', [record('2026-01-10T11:00:00Z', 70, '2026-01-12T00:00:00Z'), record('2026-01-10T11:59:00Z', 95, '2026-01-12T00:00:00Z')], '2026-01-10T11:59:00Z');
  put(codexHome, '2026/01/10/rollout-b.jsonl', [record('2026-01-10T11:30:00Z', 80, '2026-01-12T00:00:00Z')], '2026-01-10T11:30:00Z');
  put(codexHome, '2026/01/10/rollout-c.jsonl', [record('2026-01-10T11:59:30Z', 100, '2026-01-12T00:00:00Z')], '2026-01-10T11:59:30Z', 'other');
  const { codex, ...rest } = status(home);
  assert.deepEqual(rest, bare);
  assert.deepEqual([codex.usedPercent, codex.windowMinutes, codex.resetsAt, codex.ageMs, codex.stale], [95, 10080, '2026-01-12T00:00:00.000Z', 60000, false]);
  assert.match(codex.source, /rollout-a\.jsonl$/);
});

test('a passed reset or an old record is stale; another limit is skipped; CODEX_HOME moves the folder', (t) => {
  const home = scratch(t), codexHome = scratch(t);
  put(codexHome, '2026/01/10/rollout-a.jsonl', [record('2026-01-10T11:59:00Z', 90, '2026-01-10T11:59:30Z'), record('2026-01-10T11:59:40Z', 5, '2026-01-12T00:00:00Z', { limit_id: 'other' })], '2026-01-10T11:59:40Z');
  const passed = status(home, { CODEX_HOME: codexHome }).codex;
  assert.deepEqual([passed.usedPercent, passed.stale], [90, true]);
  put(path.join(home, '.codex'), '2026/01/10/rollout-a.jsonl', [record('2026-01-10T01:00:00Z', 95, '2026-01-12T00:00:00Z')], '2026-01-10T01:00:00Z');
  assert.equal(status(home).codex.stale, true);
});
