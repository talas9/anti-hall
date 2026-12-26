'use strict';
// T-1210: limitConserve.suggestCodex changes only the wording of the limit-conservation directive.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const host = require('./support/engine-host.js');

const cfg = host.defaults();

// The directive's action for a Claude or Codex payload with the switch `on`.
function advice(on, codex = false) {
  let instead;
  const ctx = host.load(['limit-conserve-inject.js'], {
    ah: { cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; }, cfgNum: (k) => cfg[k], settings: { bool: (k) => (k === 'ctxbudget.set_limit_suggest_codex' ? on : true), skipped: () => false } },
    cb: { codexPayload: () => codex },
    text: { render: (t) => t, message: (_k, _g, p) => { instead = p.instead; return 'x'; }, advisoryJson: (_e, t) => t },
  });
  const src = host.read('limit-conserve-inject.js');
  const from = src.indexOf('  // limitConserve.suggestCodex off'), to = src.indexOf('\n', src.indexOf('instead: cb.codexPayload(p)'));
  const body = src.slice(from, to).replace(/,$/, '') + ' }); return built;';
  require('node:vm').runInContext('function say(p, active, resets) {\n' + body + '\n}', ctx);
  ctx.say({}, { reason: 'weekly', resetsAt: null }, ' R.');
  return instead;
}

test('on (the default) the advice is as before', () => {
  assert.equal(cfg['ctxbudget.set_limit_suggest_codex'].default, true);
  assert.equal(advice(true), cfg['ctxbudget.lc_instead'] + ' R. ' + cfg['ctxbudget.lc_downshift']);
});

test('off, no Claude text names Codex, and the rest stays', () => {
  assert.doesNotMatch(advice(false), /codex|omx/i);
  assert.match(advice(false), /cheaper Claude helpers\. R\. Main-model downshift.*Sonnet \(1M context\).*NEVER downshift/);
  assert.doesNotMatch(cfg['inject_gate.limit_keepalive_no_codex'], /codex/i);
  assert.match(cfg['inject_gate.limit_keepalive'], /to Codex or cheaper Claude models/);
});

test('the Codex host directive is the same either way', () => {
  assert.equal(advice(false, true), advice(true, true));
});
