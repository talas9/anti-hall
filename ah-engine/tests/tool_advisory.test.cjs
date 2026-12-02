// Focused tests of the shipped helper: state transitions, configured controls, fail-open and metrics.
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const crypto = require('node:crypto');
const section = (t, n) => { const m = '// ==== ' + n + ' ====\n', i = t.indexOf(m); if (i < 0) throw new Error('section marker not found: ' + n); const j = t.indexOf('\n// ==== ', i + m.length); return t.slice(i + m.length, j < 0 ? undefined : j); };
const libFile = f => fs.readFileSync(path.join(__dirname, '../../plugins/anti-hall/engine/logic/lib', f), 'utf8');
const source = section(libFile('73-state.js'), '74-emit-dedupe');
function fixture(sessionOnly = false) {
  let now = 10000, writable = true, enabled = true, unreadable = false;
  const files = new Map(), metrics = [];
  const cfg = {
    'tool_advisory.profiles': { usage: { setting: 'usage.enabled', repeat: 'usage.repeat', session_only: sessionOnly } },
    'tool_advisory.key_prefix': 'tool:', 'emit_dedupe.state_dir': 'store', 'emit_dedupe.file_prefix': 'session',
    'emit_dedupe.reset_key': 'reset', 'emit_dedupe.stats_key': 'stats', 'emit_dedupe.session_safe_max': 64,
    'emit_dedupe.key_ttl_ms': 86400000, 'emit_dedupe.ms_per_second': 1000, 'waste.bytes_per_token': 4,
  };
  const context = vm.createContext({
    ah: { cfg: k => cfg[k], cfgNum: k => cfg[k], clock: { now: () => now },
      settings: { bool: k => k !== 'waste.sw_warn' && (k === 'emit_dedupe.sw_enabled' || enabled),
        num: k => k === 'usage.repeat' ? 2 : 20 },
      metric: (name, labels, by = 1) => metrics.push({ name, labels: Array.from(labels), by }),
      sha1: value => crypto.createHash('sha1').update(value).digest('hex'),
      state: { readText: rel => { if (unreadable) throw new Error("no absolute home directory"); return files.get(rel) ?? null; },
        writeAtomic: (rel, body) => { if (!writable) return false; files.set(rel, body); return true; } } },
    gk: { pruneStale() {} },
  });
  vm.runInContext(source, context);
  vm.runInContext(section(libFile('73-state.js'), '83-waste'), context);
  return { emit: (facts, content = 'notice') => context.dedupe.advisory({ session_id: 's' }, 'usage', facts, content),
    reset: () => context.dedupe.reset('s'), advance: ms => now += ms, disable: () => enabled = false, failWrites: () => writable = false, failReads: () => unreadable = true, metrics };
}
test('a missing section marker throws instead of returning an empty slice', () => {
  assert.throws(() => section('// ==== a ====\nx\n', 'b'), /section marker not found: b/);
  assert.equal(section('// ==== a ====\nx\n', 'a'), 'x\n');
});
test('ten identical tool advisories emit once and count nine saved events with the source', () => {
  const f = fixture();
  for (let i = 0; i < 10; i++) assert.equal(f.emit('A'), i === 0);
  const events = f.metrics.filter(metric => metric.name === 'waste_events_total');
  assert.equal(events.length, 9);
  for (const metric of events) {
    assert.deepEqual(metric.labels, ['category', 'repeated_advisory', 'source', 'usage']);
    assert.equal(metric.by, 1);
  }
});
test('cooldown boundary and A to B to A transitions speak', () => {
  const f = fixture();
  assert.equal(f.emit('A'), true); f.advance(1999); assert.equal(f.emit('A'), false);
  f.advance(1); assert.equal(f.emit('A'), true);
  assert.equal(f.emit('B'), true); assert.equal(f.emit('A'), true);
  assert.equal(f.emit('ok', ''), false); assert.equal(f.emit('A'), true);
});
test('disabled behavior and failed persistence both speak', () => {
  const off = fixture(); off.disable(); assert.equal(off.emit('A'), true); assert.equal(off.emit('A'), true);
  const failed = fixture(); failed.failWrites(); assert.equal(failed.emit('A'), true); assert.equal(failed.emit('A'), true);
});

test('an unavailable state home fails open instead of losing protocol context', () => {
  const f = fixture(); f.failReads();
  assert.equal(f.emit('A'), true); assert.equal(f.emit('A'), true);
});

test('session-only records honor a context reset even in the same millisecond', () => {
  const f = fixture(true);
  assert.equal(f.emit('A'), true);
  assert.equal(f.emit('A'), false);
  f.reset();
  assert.equal(f.emit('A'), true);
  assert.equal(f.emit('A'), false);
  f.advance(1); f.reset();
  assert.equal(f.emit('A'), true);
  assert.equal(f.emit('A'), false);
});
