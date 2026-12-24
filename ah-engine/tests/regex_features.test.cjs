'use strict';
// A config pattern that needs a Unicode table the `regex` crate was not built with fails only in the release binary: proptest (a
// dev-dependency) turns every regex-syntax feature on in test builds, so no Rust test can see it. Read the two files instead.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const defaults = path.join(root, 'plugins', 'anti-hall', 'engine', 'defaults');
const GENERAL = /^(?:[LMNPSZC][a-z&]?|Letter|Mark|Number|Punctuation|Symbol|Separator|Other)$/;

function regexFeatures() {
  const toml = fs.readFileSync(path.join(root, 'ah-engine', 'Cargo.toml'), 'utf8');
  const line = /^regex = \{[^\n]*features = \[([^\]]*)\]/m.exec(toml);
  assert.ok(line, 'the workspace regex dependency');
  return line[1].split(',').map((f) => f.trim().replace(/"/g, '')).filter(Boolean);
}

function classes() {
  const out = [];
  for (const f of fs.readdirSync(defaults).filter((n) => n.endsWith('.toml'))) {
    fs.readFileSync(path.join(defaults, f), 'utf8').split('\n').forEach((line, i) => {
      if (/^\s*(?:#|doc\s*=)/.test(line)) return;
      for (const m of line.matchAll(/(\\+)[pP](?:\{([^}]*)\}|([LMNPSZC]))/g)) {
        if (m[1].length > 2) continue;
        out.push({ name: m[2] || m[3], at: `${f}:${i + 1}` });
      }
    });
  }
  return out;
}

test('every \\p class in a config pattern has its table in the engine build', () => {
  const have = regexFeatures();
  const found = classes();
  assert.ok(found.length > 0, 'the scan finds the shipped classes');
  for (const { name, at } of found) {
    // any other name is a script, a boolean property or an age: each has its own regex feature
    assert.ok(GENERAL.test(name), `${at}: \\p{${name}} is not a general category; add its regex feature and extend this test`);
    assert.ok(have.includes('unicode-gencat') || have.includes('unicode'), `${at}: \\p{${name}} needs the unicode-gencat feature`);
  }
});
