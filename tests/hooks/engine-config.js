'use strict';
// Test helper: the shipped engine defaults as one {key: value} map, so a test reads the real config and not a copy of it.
const fs = require('node:fs');
const path = require('node:path');
const { parseTomlValue } = require('../../plugins/anti-hall-node/hooks/lib/dispatch-demand.js');

const ENGINE = path.join(__dirname, '../../plugins/anti-hall/engine');

function engineConfig() {
  const out = {};
  const dir = path.join(ENGINE, 'defaults');
  for (const file of fs.readdirSync(dir).filter((f) => f.endsWith('.toml'))) {
    const src = fs.readFileSync(path.join(dir, file), 'utf8');
    for (const section of src.split(/^(?=\[)/m)) {
      const head = /^\[([\w.-]+)\]/.exec(section), at = /^value[ \t]*=[ \t]*/m.exec(section);
      if (!head || !at) continue;
      const rest = section.slice(at.index + at[0].length), block = /^'''\n?([\s\S]*?)'''/.exec(rest);
      out[head[1]] = block ? block[1] : parseTomlValue(rest);
    }
  }
  return out;
}

module.exports = { ENGINE, engineConfig };
