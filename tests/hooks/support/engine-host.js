'use strict';
// A small Node stand-in of the engine's script host for the logic files: the real defaults (TOML), the real lib files and a check's own
// source run in a vm. Regular expressions are Rust syntax in the defaults; the few forms JavaScript lacks are translated.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const crypto = require('node:crypto');

const ENGINE = path.join(__dirname, '../../../plugins/anti-hall/engine');

// The TOML subset the defaults use: [table] headers, strings of all four kinds, numbers, booleans, arrays and inline tables.
function parseToml(src) {
  let i = 0, table = {};
  const out = {};
  const ws = () => { for (;;) { const m = /^(?:[ \t\r\n]+|#[^\n]*)/.exec(src.slice(i, i + 4096)); if (!m) return; i += m[0].length; } };
  const fail = (why) => { throw new Error('toml: ' + why + ' at ' + JSON.stringify(src.slice(i, i + 60))); };
  const key = () => {
    if (src[i] === '"' || src[i] === "'") return value();
    const m = /^[\w.-]+/.exec(src.slice(i, i + 200));
    if (!m) fail('key');
    i += m[0].length;
    return m[0];
  };
  const basic = (t) => t.replace(/\\(?:u([0-9a-fA-F]{4})|U([0-9a-fA-F]{8})|\r?\n\s*|([\s\S]))/g, (_, u, U, c) =>
    (u || U ? String.fromCodePoint(parseInt(u || U, 16)) : c === undefined ? '' : ({ n: '\n', t: '\t', r: '\r', b: '\b', f: '\f', e: '\x1b' })[c] ?? c));
  const value = () => {
    const c = src[i];
    if (src.startsWith("'''", i) || src.startsWith('"""', i)) {
      const q = src.substr(i, 3);
      let end = src.indexOf(q, i + 3);
      while (q === '"""' && src[end - 1] === '\\') end = src.indexOf(q, end + 1);
      while (src[end + 3] === q[0]) end++;
      const t = src.slice(i + 3, end).replace(/^\r?\n/, '');
      i = end + 3;
      return c === "'" ? t : basic(t);
    }
    if (c === "'") { const end = src.indexOf("'", i + 1), t = src.slice(i + 1, end); i = end + 1; return t; }
    if (c === '"') { let j = i + 1; while (src[j] !== '"') j += src[j] === '\\' ? 2 : 1; const t = basic(src.slice(i + 1, j)); i = j + 1; return t; }
    if (c === '[') { const a = []; i++; for (;;) { ws(); if (src[i] === ']') { i++; return a; } a.push(value()); ws(); if (src[i] === ',') i++; } }
    if (c === '{') { const o = {}; i++; for (;;) { ws(); if (src[i] === '}') { i++; return o; } const k = key(); ws(); if (src[i++] !== '=') fail('='); ws(); o[k] = value(); ws(); if (src[i] === ',') i++; } }
    const m = /^(?:true|false|[+-]?[\d_]+(?:\.[\d_]+)?(?:e[+-]?\d+)?)/.exec(src.slice(i, i + 60));
    if (!m) fail('value');
    i += m[0].length;
    return m[0] === 'true' ? true : m[0] === 'false' ? false : Number(m[0].replace(/_/g, ''));
  };
  for (;;) {
    ws();
    if (i >= src.length) return out;
    if (src[i] === '[') {
      const end = src.indexOf(']', i);
      table = out[src.slice(i, end).replace(/[[\]\s"]/g, '')] = {};
      i = end + 1;
      while (src[i] === ']') i++;
      continue;
    }
    const k = key();
    ws();
    if (src[i++] !== '=') fail('=');
    ws();
    table[k] = value();
  }
}

// Every `value` of the named defaults files (all of them by default) as {key: value}.
let all = null;
function defaults() {
  if (all) return { ...all };
  all = {};
  const dir = path.join(ENGINE, 'defaults');
  for (const f of fs.readdirSync(dir).filter((n) => n.endsWith('.toml'))) {
    for (const [k, t] of Object.entries(parseToml(fs.readFileSync(path.join(dir, f), 'utf8')))) if ('value' in t) all[k] = t.value;
  }
  return { ...all };
}

const cache = new Map();
function rust(src, flags) {
  const id = flags + '\0' + src;
  let re = cache.get(id);
  if (re) return re;
  let s = src.replace(/\\A/g, '^').replace(/\\z/g, '$').replace(/\\x\{([0-9a-fA-F]+)\}/g, (_, h) => '\\u' + h.padStart(4, '0')), f = 'g' + (/i/.test(flags) ? 'i' : '') + (/m/.test(flags) ? 'm' : '');
  const lead = /^\(\?([a-z]*)(?:-([a-z]+))?\)/.exec(s);
  if (lead) { s = s.slice(lead[0].length); for (const c of lead[1]) if (!f.includes(c)) f += c; for (const c of lead[2] || '') f = f.replace(c, ''); }
  if (/\\p\{/.test(s)) f += 'u'; // Unicode classes need the flag in JavaScript; Rust always reads them
  re = new RegExp(s, f);
  cache.set(id, re);
  return re;
}
const re = {
  findAll(src, flags, t) { return [...t.matchAll(rust(src, flags || ''))].map((m) => [m.index, m.index + m[0].length]); },
  find(src, flags, t) { return re.findAll(src, flags, t)[0] || null; },
  test(src, flags, t) { return re.find(src, flags, t) !== null; },
};

const read = (f) => fs.readFileSync(path.join(ENGINE, 'logic', f), 'utf8');

// A vm context holding `globals`, then the source of each logic file.
function load(files, globals) {
  const ctx = vm.createContext({ ...globals });
  for (const f of files) vm.runInContext(read(f), ctx, { filename: f });
  return ctx;
}
// One top-level `var <name> = {...};` object of a lib file.
function libObject(file, name) {
  const src = read(file), at = src.indexOf('\nvar ' + name + ' = {');
  if (at < 0) throw new Error(name + ' not found');
  return src.slice(at, src.indexOf('\n};\n', at) + 4);
}

const sha1 = (s) => crypto.createHash('sha1').update(s).digest('hex');

module.exports = { ENGINE, parseToml, defaults, re, rust, load, libObject, read, sha1 };
