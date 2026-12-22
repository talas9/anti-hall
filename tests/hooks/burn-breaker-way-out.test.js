'use strict';
// T-1170 (2): the ways out of the runaway-work breaker. The check's own source runs with the real burn.toml; the shell splitter is a
// quote-aware stand-in of the engine's (the Rust test burn_breaker_way_out_t1170 runs the real one).
const { test } = require('node:test');
const assert = require('node:assert/strict');
const host = require('./support/engine-host.js');

const cfg = host.defaults();

function words(s) {
  const out = [];
  for (const m of s.matchAll(/(?:'[^']*'|"[^"]*"|[^\s'"])+/g)) out.push(m[0].replace(/'([^']*)'|"([^"]*)"/g, (_, a, b) => a ?? b));
  return out;
}
function split(s) {
  const segs = [], delims = [];
  let cur = '';
  for (const m of s.matchAll(/'[^']*'|"[^"]*"|&&|\|\||[;|&\n]|[\s\S]/g)) {
    if (/^(?:&&|\|\||[;|&\n])$/.test(m[0])) { segs.push(cur.trim()); delims.push(m[0]); cur = ''; } else cur += m[0];
  }
  segs.push(cur.trim());
  delims.push('end');
  return [segs, delims];
}
const ctx = host.load(['burn-breaker.js'], {
  ah: { cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; }, re: host.re },
  ahHost: { shellTokenize: words, shellSplit: split, shellSubstitutions: (s) => s.replace(/'[^']*'/g, '').match(/\$\(|`/g) || [] },
});
const passes = (c) => ctx.bbAllowedBash(c) !== null || ctx.bbRestore(c) || ctx.bbExempt(ctx.bbMessages(c)) !== null;

test('a commit with harmless flags joined to -m, and with a literal path tail, passes', () => {
  for (const c of ["git commit -qm 'x'", "git commit -am 'x'", "git commit -aqm 'x y'", "git commit -sm 'x'", "git commit -vm 'x'",
    "git -C /w/r commit -qm 'fix: a' -m 'body $5'", "git commit -m 'x' -- src/a.rs docs/b.md", "git commit -qm 'x' -- src/a.rs",
    'git commit -F notes/m.txt -- a.rs', "cd /w && git add a.rs && git commit -qm 'x' -- a.rs"]) assert.ok(passes(c), c);
});

test('hook skipping in a cluster, expansions, chains and work stay refused', () => {
  for (const c of ["git commit -nm 'x'", "git commit -anm 'x'", "git commit -qnm 'x'", "git commit -em 'x'", "git -c core.hooksPath=/t commit -qm 'x'",
    "git commit -m 'x' -- $(x)", "git commit -m 'x' -- $P", "git commit -m 'x' -- `x`", "git commit -m 'x' -- a.rs; rm -rf y",
    "git commit -m 'x' -- a.rs && python3 x.py", "git commit -m 'x' -- *.rs", "git commit -m 'x' -- 'a b'", "git commit -qm 'x'; rm a",
    'sleep 60', 'python3 x.py', "sed -i s/a/b/ f"]) assert.ok(!passes(c), c);
});

test('taking a temporary PIN off a named emulator is a restore, and only that', () => {
  assert.equal(ctx.bbExempt('adb -s emulator-5554 shell locksettings clear --old 1234'), 'restore');
  for (const c of ['adb shell locksettings clear --old 1234', 'adb -s e1 shell locksettings set-pin 1234', "adb -s e1 shell locksettings clear --old '1234; reboot'",
    'adb -s e1 shell locksettings clear --old $PIN', 'adb -s e1 shell locksettings clear --old 1234; adb -s e1 shell reboot', 'adb -s e1 shell reboot',
    'adb -s e1 shell locksettings clear --old 1234 reboot']) assert.ok(!passes(c), c);
});

test('the tools the way out needs stay callable, work does not', () => {
  for (const t of ['SendMessage', 'Read', 'TaskStop', 'ToolSearch']) assert.ok(cfg['burn.allowed_tools'].includes(t), t);
  for (const t of ['Edit', 'Write', 'Agent', 'Monitor', 'Skill']) assert.ok(!cfg['burn.allowed_tools'].includes(t), t);
});

test('the short way out fits, so the agent reads it whole instead of a pointer to saved instructions', () => {
  const brief = cfg['guardkit.brief_instead']['burn-breaker'];
  assert.ok([...brief].length <= 115, String([...brief].length));
  const files = {};
  const lib = host.libObject('lib/00-core.js', 'text');
  const vm = require('node:vm').createContext({
    ah: { cfg: (k) => { assert.ok(k in cfg, k); return cfg[k]; }, re: host.re, text: { sha1: host.sha1 }, clock: { now: () => 0 }, state: { writeAtomic: (f, t) => { files[f] = t; return true; } } },
  });
  require('node:vm').runInContext(lib, vm);
  vm.text.saveDetails = () => '~/.anti-hall/details/x.txt';
  const out = vm.text.detailsMessage('block', 'burn-breaker', { what: 'w', why: 'y', instead: cfg['burn.msg_instead'] }, 's1');
  assert.ok(out.includes(brief.replaceAll('`', '')), out);
  assert.doesNotMatch(out, /follow the saved instructions/);
});
