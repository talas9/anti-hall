'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, textContext, load } = require('./common/plugin_logic.cjs');

test('only a whole command word starts the full parse of a command', () => {
  const context = textContext({ cfg: config, cfgNum: config, home: () => null });
  load(context, 'procwatch-advisory.js');
  const names = config('disk_watch.folder_commands');
  for (const c of ['npm start', 'ls target/debug', 'cargo build --target-dir target', 'pbcopy < x', 'rm start.tar', 'scp a b', 'echo remove']) assert.equal(context.pwNames(c, names), false, c);
  for (const c of ['cp a b', '/bin/cp a b', "sh -c 'mv a b'", 'x=$(tar -cf - a)', 'cd a&&rsync b c', 'find . -exec cp {} b \\;', 'ls;ditto a b']) assert.equal(context.pwNames(c, names), true, c);
});
