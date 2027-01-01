'use strict';
// Loads the shared guard libraries (and, on demand, a check script) into a vm with a small stand-in for the engine host. Settings are read
// from the shipped defaults, files and links from the real disk, the environment from the caller.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '../../../plugins/anti-hall/engine');

// The TOML the defaults use: tables, `key = value` with strings, numbers, booleans, arrays and inline tables.
function parseToml(text, into) {
  let i = 0, table = into;
  const blank = lines => { for (;;) { const m = (lines ? /[ \t\r\n]*(?:#[^\n]*)?/y : /[ \t]*/y); m.lastIndex = i; const l = m.exec(text)[0].length; if (l === 0) return; i += l; } };
  const word = () => { if (text[i] === '"' || text[i] === "'") return value(); const m = /[A-Za-z0-9_-]+/y; m.lastIndex = i; const w = m.exec(text)[0]; i += w.length; return w; };
  const names = () => { const out = []; for (;;) { blank(); out.push(word()); blank(); if (text[i] !== '.') return out; i++; } };
  const put = (t, ks, v) => { const last = ks.pop(); for (const k of ks) t = t[k] ??= {}; t[last] = v; };
  function value() {
    for (const q of ["'''", '"""']) if (text.startsWith(q, i)) {
      const end = text.indexOf(q, i + 3), raw = text.slice(i + 3, end).replace(/^\n/, '');
      i = end + 3;
      return q === "'''" ? raw : JSON.parse('"' + raw.replace(/\n/g, '\\n').replace(/(?<!\\)"/g, '\\"') + '"');
    }
    if (text[i] === "'") { const end = text.indexOf("'", i + 1), raw = text.slice(i + 1, end); i = end + 1; return raw; }
    if (text[i] === '"') { const m = /"(?:[^"\\]|\\.)*"/y; m.lastIndex = i; const raw = m.exec(text)[0]; i += raw.length; return JSON.parse(raw.replace(/\\U([0-9A-Fa-f]{8})/g, (_, h) => String.fromCodePoint(parseInt(h, 16)))); }
    if (text[i] === '[') { const out = []; i++; for (;;) { blank(true); if (text[i] === ']') { i++; return out; } out.push(value()); blank(true); if (text[i] === ',') i++; } }
    if (text[i] === '{') { const out = {}; i++; for (;;) { blank(true); if (text[i] === '}') { i++; return out; } const ks = names(); i++; blank(); put(out, ks, value()); blank(true); if (text[i] === ',') i++; } }
    const m = /[^\s,\]}#]+/y; m.lastIndex = i; const raw = m.exec(text)[0]; i += raw.length;
    return raw === 'true' ? true : raw === 'false' ? false : Number(raw.replace(/_/g, ''));
  }
  for (;;) {
    blank(true);
    if (i >= text.length) return;
    if (text[i] === '[') { i++; const ks = names(); i++; table = into; for (const k of ks) table = table[k] ??= {}; continue; }
    const ks = names(); i++; blank(); put(table, ks, value());
  }
}

const defaults = {};
for (const n of fs.readdirSync(path.join(root, 'defaults')).filter(f => f.endsWith('.toml'))) parseToml(fs.readFileSync(path.join(root, 'defaults', n), 'utf8'), defaults);
function config(key) {
  let v = defaults;
  for (const k of key.split('.')) v = v?.[k];
  if (v === undefined || !('value' in v)) throw new Error(`no default ${key}`);
  return v.value;
}

const kindOf = s => (s.isSymbolicLink() ? 'link' : s.isDirectory() ? 'dir' : 'file');
const stat = (p, how) => { try { return { kind: kindOf(fs[how](p)) }; } catch (e) { return e.code === 'ENOENT' ? null : { kind: 'error' }; } };

// `env`: the request's environment; `state`: an object that stands for the state files, {relative path: text}; `mount`: {path the guard sees:
// real folder behind it}, for a home that is not under a temp folder. Returns the vm context: its
// globals are the libraries' (`wd`, `ah`, ...).
function guards({ env = {}, state = {}, mount = {} } = {}) {
  const swap = (p, from, to) => (p === from || p.startsWith(`${from}/`) ? to + p.slice(from.length) : p);
  const real = p => Object.entries(mount).reduce((q, [seen, dir]) => swap(q, seen, dir), p);
  const seenAs = p => Object.entries(mount).reduce((q, [seen, dir]) => swap(q, fs.realpathSync(dir), seen), p);
  const host = { cfgGen: () => 1, cfg: k => JSON.stringify(config(k)), cfgNum: config };
  const context = vm.createContext({ ahHost: host, process, console, module: {}, require: () => ({}) });
  for (const f of ['00-core.js', '60-guards.js']) vm.runInContext(fs.readFileSync(path.join(root, 'logic/lib', f), 'utf8'), context, { filename: f });
  context.standIn = {
    env: { get: n => env[n] ?? null }, home: () => env.HOME ?? null, unable() {}, metric() {}, cfg: config, cfgNum: config,
    path: { resolveAbs: p => path.posix.resolve('/', p), resolve: (a, b) => path.posix.resolve(a, b), isAbsolute: p => p.startsWith('/') },
    fs: { lstat: p => stat(real(p), 'lstatSync'), isDir: p => stat(real(p), 'statSync')?.kind === 'dir', kind: p => stat(real(p), 'statSync')?.kind ?? null, realpath: p => { try { return seenAs(fs.realpathSync(real(p))); } catch { return null; } } },
    re: {
      // the engine's patterns are Rust's: a leading `(?i)`, `(?m)` or `(?s)` is a flag of the whole pattern
      make: (r, f = '') => { const m = /^\(\?([ims]+)\)/.exec(r); return new RegExp(m ? r.slice(m[0].length) : r, [...new Set(f + (m ? m[1] : ''))].join('')); },
      // of the flags only `i` changes an answer here
      test(r, f, s) { return this.make(r, /i/.test(f) ? 'i' : '').test(s); },
      find(r, _, s) { const m = this.make(r).exec(s); return m && [m.index, m.index + m[0].length]; },
      findAll(r, _, s) { return [...s.matchAll(this.make(r, 'g'))].filter(m => m[0] !== '').map(m => [m.index, m.index + m[0].length]); },
    },
    settings: { bool: k => config(k).default, skipped: () => false }, clock: { now: () => Date.now() },
    state: { readText: r => state[r] ?? null, writeAtomic: (r, t) => { state[r] = t; return true; }, remove: r => delete state[r] },
  };
  vm.runInContext('Object.assign(ah, standIn);', context);
  return context;
}

// Runs a check script of logic/ in `context`.
function load(context, file) {
  vm.runInContext(fs.readFileSync(path.join(root, 'logic', file), 'utf8'), context, { filename: file });
  return context;
}

module.exports = { root, config, guards, load };
