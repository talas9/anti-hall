'use strict';
// Loads plugin logic scripts into a vm with stubbed host functions, reading the shipped defaults.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '../../../plugins/anti-hall/engine');
const lines = fs.readdirSync(path.join(root, 'defaults')).filter(n => n.endsWith('.toml'))
  .flatMap(n => fs.readFileSync(path.join(root, 'defaults', n), 'utf8').split('\n'));

function config(key) {
  const at = lines.indexOf(`[${key}]`);
  if (at < 0) throw new Error(`missing TOML table ${key}`);
  let i = at + 1;
  while (!lines[i].startsWith('value = ')) i++;
  const v = lines[i].slice(8);
  if (v.startsWith("'")) return v.slice(1, -1);
  return JSON.parse(v.startsWith('{') ? v.replace(/([{,]\s*)"?([A-Za-z0-9_-]+)"?\s*=/g, '$1"$2":') : v);
}

function corePart(from, to) {
  const src = fs.readFileSync(path.join(root, 'logic/lib/00-core.js'), 'utf8');
  return src.slice(src.indexOf(from), src.indexOf(to));
}

function textContext(ah, extra = {}) {
  const context = vm.createContext({ ah, ...extra });
  vm.runInContext(corePart('var text = {', '// ==== 20-spawn'), context);
  return context;
}

function load(context, ...files) {
  for (const f of files) vm.runInContext(fs.readFileSync(path.join(root, 'logic', f), 'utf8'), context);
  return context;
}

module.exports = { root, config, corePart, textContext, load };
