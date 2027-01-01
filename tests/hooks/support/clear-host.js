'use strict';
// Runs the handover checks (auto-handover, its Stop side, auto-rotate, `handovers done|clear|recheck`) on the whole real lib files and the
// real TOML, in a temporary home and project, with Node stand-ins of the engine's host calls. One `session` is one temporary machine.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const host = require('./engine-host.js');
const { tempDir } = require('./temp-dir.js');

const base = host.defaults();
const LIBS = ['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'];
const scripts = new Map();
const script = (f) => { if (!scripts.has(f)) scripts.set(f, new vm.Script(host.read(f), { filename: f })); return scripts.get(f); };
const read = (p) => { try { return fs.readFileSync(p, 'utf8'); } catch { return null; } };
const stat = (p, l) => { try { return l ? fs.lstatSync(p) : fs.statSync(p); } catch { return null; } };

// opts: sid, window (tokens of the model), used (tokens of the newest reply, null: no usage yet), env, off (switch keys), surface
// ('chat' | 'terminal'), child (a child workspace), worker (a recorded worker's id), overlay (config keys).
function session(opts = {}) {
  const root = fs.realpathSync(tempDir('ah-clear-'));
  const home = path.join(root, 'home'), proj = path.join(root, 'proj'), sid0 = opts.sid || 'sess-1';
  let sid = sid0;
  let tp = path.join(home, '.claude', 'projects', 'p', sid + '.jsonl');
  // opts.codexVerb: the verb's lookup finds no transcript of this session (a Codex shell)
  const tpVerb = tp;
  for (const d of [path.dirname(tp), proj, path.join(proj, '.git')]) fs.mkdirSync(d, { recursive: true });
  let now = Date.now();
  const reads = []; // transcript tails read, by path
  const cfg = { ...base, ...opts.overlay }, metrics = [];
  const chat = (opts.surface || 'chat') === 'chat';
  const env = {
    HOME: home, CLAUDE_CODE_SESSION_ID: sid,
    ...(chat ? { [cfg['auto_rotate.structured_env'].name]: cfg['auto_rotate.structured_env'].on } : {}),
    ...opts.env,
  };
  const off = new Set(opts.off || []);
  const stamp = () => new Date(now).toISOString();
  const row = (o) => fs.appendFileSync(tp, JSON.stringify({ timestamp: stamp(), ...o }) + '\n');
  const usage = (used) => row({ type: 'assistant', message: { id: 'u' + now, role: 'assistant', model: 'claude-opus-4-7[1m]', usage: { input_tokens: used, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }, content: [{ type: 'text', text: 'ok' }] } });
  row({ type: 'user', message: { role: 'user', content: 'hello' } });
  if (opts.used !== null) usage(opts.used === undefined ? 100000 : opts.used);

  const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
  const at = (rel) => path.join(home, rel);
  const writeAtomic = (rel, t) => { fs.mkdirSync(path.dirname(at(rel)), { recursive: true }); fs.writeFileSync(at(rel), t); return true; };
  const lines = (p, bytes, crlf, needles) => {
    const t = read(p);
    if (t === null) return null;
    const l = t.split(/\r?\n/);
    return needles ? l.filter((x) => needles.some((n) => x.includes(n))) : l;
  };
  const setting = (k) => get(k);
  const ah = {
    cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => env.HOME, sha1: host.sha1,
    log() {}, advisory() {}, unable() {}, commit() {}, useHome() {},
    metric: (n, l) => metrics.push([n, ...(l || [])].join(' ')),
    env: { get: (k) => (k in env ? env[k] : null), passwdHome: () => env.HOME, all: () => ({ ...env }) },
    path: { isAbsolute: path.isAbsolute, resolveAbs: (p) => path.resolve(p), resolve: (a, b) => path.resolve(a, b), join: (...a) => path.join(...a), dirname: path.dirname, basename: path.basename },
    settings: {
      bool: (k) => (off.has(k) ? false : setting(k).default !== false), num: (k) => setting(k).default, enum: (k) => setting(k).default, str: (k) => setting(k).default,
      numStrict: (k) => setting(k).default, numOverridden: () => null, skipped: () => false,
    },
    harness: { name: () => get('auto_rotate.harness'), envIdentity: () => (chat ? 'chat-0001' : null) },
    clock: { now: () => now, local: (ms) => { const d = new Date(ms); return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate(), hour: d.getUTCHours(), minute: d.getUTCMinutes() }; } },
    date: { parse: (t) => ({ ms: Date.parse(t) }) },
    state: {
      readText: (r) => read(at(r)), writeAtomic, prune() {}, sweep() {}, lock: () => true, unlock() {}, mkdir: () => true,
      appendFile: (r, t) => { fs.mkdirSync(path.dirname(at(r)), { recursive: true }); fs.appendFileSync(at(r), t); return true; },
      // a write under the project (`handovers index`) names its root; a state write is relative to the home
      op: (h, o, rel, t) => { if (o === 'after_reply' && opts.undelivered) return true; const f = path.resolve(h === home || !h ? home : h, rel); fs.mkdirSync(path.dirname(f), { recursive: true }); if (t !== undefined) fs.writeFileSync(f, t); return true; },
    },
    fs: {
      size: (p) => { const s = stat(p); return s ? s.size : null; }, readText: (p) => read(p),
      mtimeMs: (p) => { const s = stat(p); return s ? Math.floor(s.mtimeMs) : null; },
      lstat: (p) => { const s = stat(p, true); return s ? { kind: s.isFile() ? 'file' : s.isDirectory() ? 'dir' : 'link', mtimeMs: Math.floor(s.mtimeMs), size: s.size } : null; },
      kind: (p) => { const s = stat(p); return s ? (s.isDirectory() ? 'dir' : 'file') : null; },
      isDir: (p) => !!stat(p) && stat(p).isDirectory(), blocked: () => null, listDir: (p) => { try { return fs.readdirSync(p); } catch { return null; } },
      isFile: (p) => !!stat(p) && stat(p).isFile(), realpath: (p) => { try { return fs.realpathSync(p); } catch { return null; } },
      readdir: (p) => { try { return fs.readdirSync(p); } catch { return null; } }, tailLines: (p, ...rest) => { reads.push(p); return lines(p, ...rest); },
      readEnd: (p, n) => { const t = read(p); return t === null ? null : t.slice(-n); },
    },
    transcript: { agents: () => ({ rows: opts.agents || [], unsure: false, truncated: false }), tasks: () => ({ tasks: [] }), toolUseScan: () => null, evidenceWalk: () => null,
      tailEntries: (p, bytes) => { const t = read(p); return t === null ? null : { lines: t.slice(-bytes).split('\n').map((l) => [0, l]) }; },
    },
    repo: { context: () => ({ unsure: false, toplevel: proj, root: proj }) },
    jev: { ask() {}, keyNotice: () => ({}), reviewDue: () => [] },
  };
  const spawnStub = () => ({ childServed: () => !!opts.child, harnessServed: () => ({ child: !!opts.child }), osHome: () => env.HOME });

  function call(file, payload, event) {
    const ctx = host_();
    script(file).runInContext(ctx);
    return ctx.decide(payload, {}, event);
  }
  function host_() {
    // the libs build `ah` over the host's primitives; the stand-ins then replace its members
    const ahHost = new Proxy({}, { get: (_t, k) => (k === 'transcriptTasks' ? () => '{"tasks":[]}' : () => null) });
    const ctx = vm.createContext({ ahHost, console });
    for (const f of LIBS) script(f).runInContext(ctx);
    Object.assign(ctx.ah, ah);
    Object.assign(ctx.spawn, spawnStub());
    ctx.cb.childWorkspace = () => !!opts.child;
    // opts.worker: the id of an engine-recorded worker terminal this session is
    if (opts.worker) ctx.cb.ownWorker = () => opts.worker;
    ctx.dedupe = { advisory: () => true };
    return ctx;
  }

  const s = {
    root, home, proj, cfg, env, metrics, reads,
    get sid() { return sid; },
    // a new session in the same home, project and chat (what a clear leaves behind)
    become(next) { sid = next; env.CLAUDE_CODE_SESSION_ID = next; tp = path.join(path.dirname(tp), next + '.jsonl'); row({ type: 'user', message: { role: 'user', content: 'hello' } }); usage(1000); },
    put(name, obj) { writeAtomic(path.join('.anti-hall', 'auto-rotate', name), JSON.stringify(obj)); },
    pretool(tool, input, extra) { const v = call('fresh-pretool.js', s.payload({ tool_name: tool, tool_input: input, ...extra }), 'PreToolUse'); return v === 'allow' ? v : JSON.stringify(v); },
    now: () => now,
    // the context reading the libs give for a transcript path
    reading: (p) => host_().cb.getContextPct(p, sid, null),
    // any check file, answered as the engine would call it
    run: (file, payload, event) => call(file, payload, event),
    ownerKey: () => host_().cb.ownerKey(proj, s.payload()),
    // time passes for the engine and for the files written afterwards
    advance(ms) { now += ms; },
    // a transcript row of real work: a write of a project file
    work(file = 'src.js') { row({ type: 'assistant', message: { id: 'w' + now, role: 'assistant', content: [{ type: 'tool_use', id: 't' + now, name: 'Write', input: { file_path: path.join(proj, file) } }] } }); },
    tool(command) { row({ type: 'assistant', message: { id: 'b' + now, role: 'assistant', content: [{ type: 'tool_use', id: 't' + now, name: 'Bash', input: { command } }] } }); },
    usage,
    payload: (extra) => ({ session_id: sid, cwd: proj, transcript_path: tp, ...extra }),
    // ---- the checks ----
    prompt(text) { const v = call('auto-handover.js', s.payload({ prompt: text })); const o = v && v.exact ? v.exact.out : ''; return o.trim() ? JSON.parse(o).hookSpecificOutput.additionalContext : ''; },
    stop(extra) {
      const reason = (v) => (v && v.exact && v.exact.out.trim() ? JSON.parse(v.exact.out).reason : '');
      const p = s.payload({ stop_hook_active: false, background_tasks: [], ...extra });
      return { nag: reason(call('auto-handover-pause-nag.js', p)), rotate: reason(call('auto-rotate.js', p)) };
    },
    cli(args, payload) { if (opts.codexVerb && args[0] === 'clear') fs.renameSync(tpVerb, tpVerb + '.hidden'); try { const v = call('handover-hygiene.js', { cwd: proj, args, json: false, ...payload }, cfg['handovers.cli_event']); return { code: v.exact.code, out: v.exact.out + v.exact.err }; } finally { if (opts.codexVerb && args[0] === 'clear') fs.renameSync(tpVerb + '.hidden', tpVerb); } },
    // ---- files ----
    handover(name = 'HANDOVER.md', body = '# Handover\n\n## Next action\n\nGo on with the work.\n' + 'x'.repeat(400) + '\n') {
      const f = path.join(proj, '.anti-hall', 'handovers', new Date(now).toISOString().slice(0, 10), sid, name);
      fs.mkdirSync(path.dirname(f), { recursive: true });
      fs.writeFileSync(f, body);
      fs.utimesSync(f, new Date(now), new Date(now));
      return f;
    },
    state: (name) => { const t = read(path.join(home, '.anti-hall', 'auto-rotate', name)); return t === null ? null : JSON.parse(t); },
    request: () => s.state('request-chat-0001.json'),
    latch: () => { const t = read(path.join(home, '.anti-hall', 'auto-handover', sid + '.json')); return t === null ? {} : JSON.parse(t); },
    // any check's raw answer, for the checks without a helper above
    call,
    close() { fs.rmSync(root, { recursive: true, force: true }); },
  };
  return s;
}

module.exports = { session, base };
