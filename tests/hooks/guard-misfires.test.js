'use strict';
// T-100: requirement targets (speculation_guard), bounded script runs (command guard), per-child repeat blocks (parent gate).
// The engine logic needs the Rust host, so each function under test is cut out of its shipped source and run in a vm with the real
// defaults (the TOML files) behind a stub of the `ah` host.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const crypto = require('node:crypto');

const ENGINE = path.join(__dirname, '../../plugins/anti-hall/engine');

function toml(file) {
  const out = {};
  const src = fs.readFileSync(path.join(ENGINE, 'defaults', file), 'utf8');
  const re = /^\[([\w.]+)\]\n(?:doc = .*\n)?value = ('''[\s\S]*?'''|'[^'\n]*'|"(?:[^"\\\n]|\\.)*"|\d+)/gm;
  let m;
  while ((m = re.exec(src))) {
    let v = m[2];
    if (v.startsWith("'''")) v = v.slice(3, -3);
    else if (v[0] === "'") v = v.slice(1, -1);
    else if (v[0] === '"') v = JSON.parse(v);
    else v = Number(v);
    out[m[1]] = v;
  }
  return out;
}
// One '''literal''' row, for files whose other rows use TOML escapes toml() does not read.
function literal(file, key) {
  const src = fs.readFileSync(path.join(ENGINE, 'defaults', file), 'utf8');
  const m = new RegExp('^\\[' + key.replace(/\./g, '\\.') + '\\]\\n(?:doc = .*\\n)?value = \x27\x27\x27([\\s\\S]*?)\x27\x27\x27', 'm').exec(src);
  assert.ok(m, key + ' not found');
  return m[1];
}
function fnSource(file, name) {
  const src = fs.readFileSync(path.join(ENGINE, 'logic', file), 'utf8');
  const start = src.indexOf('function ' + name + '(');
  assert.ok(start >= 0, name + ' not found');
  const end = src.indexOf('\n}\n', start);
  return src.slice(start, end + 3);
}

test('speculation_guard: a numeric or empty target after must-be is a requirement, a location is still a guess', () => {
  const re = new RegExp(toml('response_guards.toml')['speculation_guard.obligation_re'], 'i');
  const after = (text) => {
    const m = /must be|should be/i.exec(text);
    return re.test(text.slice(m.index + m[0].length, m.index + m[0].length + 40));
  };
  assert.equal(after('- empty lists, which must be 0'), true);
  assert.equal(after('it must be 0.'), true);
  for (const ok of ['it must be zero', 'it must be empty', 'it must be at least 3', 'it must be at most 3', 'it must be under 5',
    'it must be no more than 2', 'it must be exactly 4', 'it must be verified']) assert.equal(after(ok), true, ok);
  for (const bad of ['the bug must be in the cache', 'it should be a race', 'this must be the config', 'it must be 2 hours', 'it must be 3 times the size', 'must be 2.5 hours', 'must be 0.1% of traffic', 'must be 10, probably']) assert.equal(after(bad), false, bad);
});

test('speculation_guard: an action participle after must-be is a requirement unless a cause or place follows', () => {
  const re = new RegExp(toml('response_guards.toml')['speculation_guard.obligation_re'], 'i');
  const after = (text) => {
    const m = /must be|should be/i.exec(text);
    return re.test(text.slice(m.index + m[0].length, m.index + m[0].length + 40));
  };
  for (const ok of ['kept flights must be included', 'the six sentences that must be blocked', 'it must be fixed before 5.1.2',
    'it must be fixed first.', 'it should be removed.', 'it must be verified']) assert.equal(after(ok), true, ok);
  for (const bad of ['it must be cached', 'it must be a race', 'it must be removed by the cron', 'it must be blocked by the firewall',
    'it must be removed automatically by the cron', 'it must be deleted already', 'it must be rejected because of the token',
    'it must be replaced when it restarts', 'it must be added in the loader', 'it must be merged upstream', 'it must be broken before 5.1.2',
    'it must be keptish']) assert.equal(after(bad), false, bad);
});

test('model_routing: a negation covers verbs joined by or/nor, and nothing else', () => {
  const re = new RegExp(literal('small_guards.toml', 'model_routing.steer_negated_re'), 'gi');
  const left = (s) => s.replace(re, ' ').replace(/\s+/g, ' ').trim();
  assert.equal(left('Never contact or deploy to a real project'), 'to a real project');
  assert.equal(left('do not push, nor deploy to prod'), 'to prod');
  assert.equal(left('deploy to staging'), 'deploy to staging');
  assert.equal(left('do not wait, deploy to staging'), ', deploy to staging');
});

function boundedFixture(cfg) {
  const T = { controlPrefix: new RegExp(cfg['command.control_keyword_prefix']), timeoutPrefix: new RegExp(cfg['command.timeout_prefix']) };
  const split = (cmd) => {
    const segments = cmd.split('|').map((s) => s.trim()), delims = segments.map((_, i) => (i < segments.length - 1 ? '|' : 'end'));
    return { segments, delims };
  };
  const ctx = vm.createContext({
    ah: { cfg: (k) => cfg[k] }, T, splitSegmentsDetailed: split,
    cmdRe: (s, f) => { f = f || ''; if (s.slice(0, 4) === '(?i)') { s = s.slice(4); f += 'i'; } return new RegExp(s, f); },
  });
  vm.runInContext(fnSource('command.js', 'isBoundedScriptRun'), ctx);
  return ctx.isBoundedScriptRun;
}

test('command guard: a script whose only output sink is tail/head is light, an unbounded run stays heavy', () => {
  const bounded = boundedFixture(toml('command.toml'));
  for (const yes of ['timeout 120 python3 x.py | tail -30', 'python3 x.py | tail -30', 'python3 x.py --n 3 2>&1 | head -5',
    'node scripts/a.mjs | tail', 'FOO=1 python3 /tmp/x.py | tail -n 20']) assert.equal(bounded(yes), true, yes);
  for (const no of ['python3 x.py', 'python3 x.py | cat', 'python3 x.py | tail -30 | sh', 'python3 x.py > out.txt | tail -3',
    'python3 $(evil).py | tail -3', 'python3 x.py | tee f', 'python3 -c "print(1)" | tail -3']) assert.equal(bounded(no), false, no);
});

test('parent gate: flagged children block once per child signature, so A, B, A blocks A once', () => {
  const cfg = Object.assign({}, toml('workspace_role.toml'), toml('workspace_parent.toml'), {
    'devswarm_parent.flag_record_fresh_ms': 1e9, 'devswarm_parent.flag_list_max': 5,
  });
  const files = new Map(), fx = { err: '', extra: [] };
  const NOW = 1000;
  const ctx = vm.createContext({
    ah: { cfg: (k) => cfg[k], cfgNum: (k) => cfg[k], sha1: (s) => crypto.createHash('sha1').update(s).digest('hex'),
      settings: { bool: () => true }, metric() {} },
    jx: { isObj: (o) => o !== null && typeof o === 'object' && !Array.isArray(o) },
    text: { render: (t, v) => t.replace(/\{(\w+)\}/g, (_, k) => v[k] ?? '') },
    pgSafeId: () => true, piFinite: (n) => Number.isFinite(n), pgDir: () => 'D',
    pgJson: (p) => (files.has(p) ? JSON.parse(files.get(p)) : null),
  });
  vm.runInContext(fnSource('devswarm-parent-gate.js', 'pgFlaggedSegment'), ctx);
  const flags = (...ids) => files.set('D/' + cfg['devswarm_parent.dir_flags'] + '/key.json',
    JSON.stringify({ at: NOW, ws: ids.map((id) => ({ id, reasons: ['burn ' + Math.floor(Math.random() * 90 + 10) + ' min'] })) }));
  const run = () => {
    fx.err = ''; fx.extra = [];
    const r = ctx.pgFlaggedSegment('H', 'key', NOW, 'sess', fx);
    for (const e of fx.extra) files.set('H/' + e.rel, e.body);
    return r !== null;
  };
  flags('A'); assert.equal(run(), true, 'A first time blocks');
  flags('B'); assert.equal(run(), true, 'B first time blocks');
  flags('C'); assert.equal(run(), true, 'C first time blocks');
  flags('A'); assert.equal(run(), false, 'A again is a notice');
  assert.match(fx.err, /\S/);
  flags('A', 'B'); assert.equal(run(), false, 'a set of seen children is a notice');
  flags('A', 'D'); assert.equal(run(), true, 'a new child blocks');
  // a full record (N=8, A..H) then {A, I}: I is new and blocks; the trim drops stale ones, never the currently flagged A
  for (const id of ['E', 'F', 'G', 'H']) { flags(id); run(); }
  flags('A', 'I'); assert.equal(run(), true, 'a new child I blocks');
  flags('A'); assert.equal(run(), false, 'A was flagged in the last block, so it is not re-blocked next turn');
});

test('model_routing: rebase, resolve and cherry-pick keep a brief away from the verifier and the shipper', () => {
  const src = fs.readFileSync(path.join(ENGINE, 'defaults/small_guards.toml'), 'utf8');
  for (const agent of ['AH-verifier', 'AH-shipper']) {
    const row = src.split('\n').find((l) => l.includes('agent = "anti-hall:' + agent + '"'));
    for (const v of ['rebase', 'resolve', 'cherry pick']) assert.ok(row.slice(row.indexOf('veto =')).includes('"' + v + '"'), agent + ' ' + v);
  }
});

test('swarm_guard: a negation covers write verbs joined by or/nor, and nothing else', () => {
  const place = literal('spawn_guards.toml', 'swarm_guard.re_in_place');
  const negated = new RegExp(literal('spawn_guards.toml', 'swarm_guard.re_negated_in_place').split('{place}').join(place), 'gi');
  const affirmative = (s) => new RegExp(place, 'i').test(s.replace(negated, ' '));
  for (const no of ['do not edit the main checkout', 'do not touch or edit the main checkout', 'never edit or commit in the main checkout',
    "don't modify, nor write to the main checkout"]) assert.equal(affirmative(no), false, no);
  for (const yes of ['edit the main checkout', 'do not wait, edit the main checkout', 'do not touch or wait, edit the main checkout',
    'do not edit the docs or edit in the main checkout', 'do not touch or edit the main checkout; edit the main checkout']) assert.equal(affirmative(yes), true, yes);
});

test('model_routing: the handover advisory needs a write verb that takes the handover as its object', () => {
  const object = new RegExp(literal('small_guards.toml', 'model_routing.handover_object_re'), 'i');
  const file = new RegExp(literal('small_guards.toml', 'model_routing.handover_path_re'), 'i');
  const hit = (s) => object.test(s) || file.test(s);
  for (const yes of ['write the session handover', 'prepare the handover', 'draft a handoff doc', 'create handoff notes', 'prepare a handoff',
    'draft the handover document', 'write the handover and fetch the dump', 'write .anti-hall/handovers/2026-01-01/s/HANDOVER.md',
    'save your notes to /repo/.anti-hall/handovers/x.md']) assert.equal(hit(yes), true, yes);
  for (const no of ['read the handover X.md, then write the store side', "the author's handover", 'write tests from the handover',
    'write code that parses the handover', 'write the HANDOVER.md parser', 'read .anti-hall/handovers/a/HANDOVER.md',
    'write the store side, then read .anti-hall/handovers/a/HANDOVER.md', 'create a fix for the handoff bug']) assert.equal(hit(no), false, no);
});

test('model_routing: a description that starts with a write verb is a write', () => {
  const re = new RegExp(literal('small_guards.toml', 'model_routing.write_lead_re'), 'i');
  for (const yes of ['Update the live config', 'set the flag in the live settings', ' Apply the patch']) assert.equal(re.test(yes), true, yes);
  for (const no of ['Research the settings', 'read-only update check', 'Updates since last week', 'fix-list survey']) assert.equal(re.test(no), false, no);
});

// The shared shell write parser (lib/60-guards.js `wd`), run from the shipped source with the real defaults.
function parser(extra) {
  const src = fs.readFileSync(path.join(ENGINE, 'logic/lib/60-guards.js'), 'utf8');
  const part = (from, to) => { const i = src.indexOf(from); assert.ok(i >= 0, from); return src.slice(i, src.indexOf(to, i)); };
  const ctx = vm.createContext(Object.assign({}, extra));
  vm.runInContext(part('var wd = {', '\n};\n') + '\n};', ctx);
  return ctx.wd;
}

test('shell parser: an unquoted comment names no write, everything else still does', () => {
  const wd = parser({});
  const code = (s) => wd.stripComments(s);
  assert.equal(code('# mask uid: numeric -> keep'), '');
  assert.equal(code('ls # x > keep\necho a > f'), 'ls \necho a > f');
  assert.equal(code("# don't > keep\necho a > f"), '\necho a > f');
  assert.equal(code('a;# x > y'), 'a;');
  assert.equal(code('ls # see `x` > y'), 'ls ');
  for (const same of ['echo a#b > f', 'echo "# x" > f', "echo '# x' > f", 'echo "a\n# b" > f', 'echo \\ #x > f', 'echo a\\\n#x > f',
    "echo $'it\\'s # x' > f", 'echo ${x:- # y} > f', 'echo ${#x} > f', 'echo $# > f', 'echo $(date)#x > f', 'echo "$(echo " # x")" > f',
    'echo `echo # x` > f', "echo 'open # x > f"]) assert.equal(code(same), same, same);
});
