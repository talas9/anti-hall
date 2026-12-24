'use strict';
// T-1170, T-1190: text.message shows an "instead" text whole and takes the room from the description, down to guardkit.limits.what_min. An
// order no longer than the description's own bound leaves the description whole in the line (guardkit.limits.line). No shipped instead
// text may be over that bound unless it is one of the known ones in instead-allowlist.json.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const { ENGINE, engineConfig } = require('./engine-config.js');

const cfg = engineConfig();
const core = fs.readFileSync(path.join(ENGINE, 'logic/lib/00-core.js'), 'utf8');
const limit = cfg['guardkit.limits'].what;
const start = core.indexOf('var text = {');
const ctx = vm.createContext({});
vm.runInContext(core.slice(start, core.indexOf('\n};\n', start) + 4), ctx);

// The instead texts: config rows named so, plus every row a logic script names on an `instead:` line.
function insteadKeys() {
  const keys = new Set(Object.keys(cfg).filter((k) => /instead/i.test(k.slice(k.indexOf('.') + 1))));
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).forEach((e) => {
    const file = path.join(dir, e.name);
    if (e.isDirectory()) return walk(file);
    for (const line of fs.readFileSync(file, 'utf8').split('\n')) {
      const at = line.indexOf('instead:');
      if (at < 0) continue;
      // only the instead expression: stop at the next property of the same object
      const expr = line.slice(at).split(/,\s*(?:extra|details|detailsKey|why|what|allowed|override)\s*:/)[0];
      for (const m of expr.matchAll(/'([a-z0-9_]+\.[a-z0-9_.]+)'/g)) if (m[1] in cfg) keys.add(m[1]);
    }
  });
  walk(path.join(ENGINE, 'logic'));
  return [...keys];
}

const tooLong = insteadKeys().filter((k) => typeof cfg[k] === 'string' && ctx.text.plain(cfg[k]).length > limit).sort();
const known = require('./instead-allowlist.json');

test('no new instead text is over the text.message limit', () => {
  assert.deepEqual(tooLong.filter((k) => !known.includes(k)), []);
});

test('the allowlist holds only texts that are still over the limit', () => {
  assert.deepEqual(known.filter((k) => !tooLong.includes(k)), []);
});

test('the waste order is short enough to be shown', () => {
  assert.ok(ctx.text.plain(cfg['waste.msg_instead']).length <= limit);
  assert.match(cfg['waste.msg_instead'], /delete a cron only when nothing runs/);
});
