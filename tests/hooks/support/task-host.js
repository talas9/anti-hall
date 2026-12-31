'use strict';
// Runs the real tasklist-hygiene check (real TOML defaults, real shared libs) on real files in a scratch HOME, with Node stand-ins of
// the engine's host calls. A "create" or "update" goes through PreToolUse, then the native task file is written as the harness would,
// then PostToolUse.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const host = require('./engine-host.js');
const { tempDir } = require('./temp-dir.js');

const base = host.defaults();
const FIRST = '11111111-2222-3333-4444-555555555555';

const kind = (p) => { try { const s = fs.statSync(p); return s.isDirectory() ? 'dir' : 'file'; } catch { return null; } };
const read = (p, max) => { try { if (max !== undefined && fs.statSync(p).size > max) return null; return fs.readFileSync(p, 'utf8'); } catch { return null; } };
const real = (p) => { try { return fs.realpathSync(p); } catch { return null; } };
const write = (p, t) => { const tmp = p + '.' + process.pid + '.tmp'; fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(tmp, t); fs.renameSync(tmp, p); return true; };
const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

// repo_root: the nearest folder holding `.git` (a file in a linked worktree), else the folder itself.
function repoRoot(cwd) {
  const at = real(cwd);
  if (at === null) return cwd;
  for (let d = at; d !== path.dirname(d); d = path.dirname(d)) if (kind(path.join(d, '.git')) !== null) return d;
  return cwd;
}

// A scratch HOME with a session: `dir(name)` a folder, `repo(name)` a repository, `worktree(repo, name)` a linked worktree of it.
function scratch(t, opts = {}) {
  // opts.top joins the scratch HOME another process made; only its maker removes it
  const SID = opts.sid || FIRST;
  const top = opts.top || fs.realpathSync(tempDir('ah-tasks-'));
  // t.after does not run when the test process is killed: a test that makes many scratch HOMEs calls s.remove() after each one
  const remove = () => { if (!opts.top) fs.rmSync(top, { recursive: true, force: true }); };
  if (!opts.top) t.after(remove);
  const home = path.join(top, 'home'), native = path.join(home, '.claude/tasks/session-' + SID.slice(0, 8));
  fs.mkdirSync(native, { recursive: true });
  const cfg = { ...base, ...(opts.cfg || {}) };
  const env = {}, metrics = [];
  let nextId = opts.firstId || 1;
  const ah = {
    cfg: (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; },
    cfgNum: (k) => ah.cfg(k),
    cfgGen: () => 1,
    re: host.re,
    home: () => home,
    clock: { now: () => Date.now(), local: (ms) => { const d = new Date(ms === undefined ? Date.now() : ms); return { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: d.getHours(), minute: d.getMinutes(), second: d.getSeconds() }; } },
    metric: (n, l) => metrics.push([n, ...l]),
    unable() {}, log() {}, commit() {}, advisory() {},
    sha1: (s) => crypto.createHash('sha1').update(s).digest('hex'),
    env: { get: (k) => (k in env ? env[k] : null) },
    harness: { name: () => 'claude', envIdentity: () => null },
    settings: {
      bool: (k) => ah.cfg(k).default, num: (k) => ah.cfg(k).default, enum: (k) => ah.cfg(k).default,
      str: (k) => ah.cfg(k).default, skipped: () => false,
    },
    project: { repoRoot, root: repoRoot },
    path: {
      resolve: (a, b) => path.resolve(a, b), join: (a, b) => path.join(a, b), relative: (a, b) => path.relative(a, b),
      isAbsolute: (a) => path.isAbsolute(a), resolveAbs: (a) => path.resolve(a), basename: (a) => path.basename(a),
    },
    fs: {
      kind, size: (p) => { try { return fs.statSync(p).size; } catch { return null; } }, readText: read,
      readdir: (p) => { try { return fs.readdirSync(p).sort(); } catch { return null; } },
      isDir: (p) => kind(p) === 'dir', isFile: (p) => kind(p) === 'file', realpath: real,
      realpathEx: (p) => (real(p) === null ? { error: 'NotFound' } : { path: real(p) }),
      mtimeMs: (p) => { try { return fs.statSync(p).mtimeMs; } catch { return null; } },
    },
    state: {
      readText: (rel) => read(path.join(home, rel)),
      writeAtomic: (rel, t) => write(path.join(home, rel), t),
      remove: (rel) => { fs.rmSync(path.join(home, rel), { force: true }); return true; },
      op: (root, op, rel, t) => (op === 'write' && (root === home || kind(path.join(root, '.git')) !== null) ? write(path.join(root, rel), t) : false),
      // opts.lock makes the lock real across processes (an exclusive file), after `opts.lock.before` ran
      flock: (rel) => {
        if (!opts.lock) return 1;
        opts.lock.before();
        const file = path.join(home, rel);
        fs.mkdirSync(path.dirname(file), { recursive: true });
        for (;;) { try { fs.closeSync(fs.openSync(file, 'wx')); return file; } catch { pause(2); } }
      },
      lock: () => 1,
      unlock: (h) => { if (opts.lock) fs.rmSync(h, { force: true }); },
    },
    transcript: { tasks: () => ({ tasks: [], unreadable: true }), agents: () => null, trackedAgents: () => opts.agents || [] },
  };
  const ahHost = {
    tasksStoreSession: (h, s) => s,
    uid: () => 0,
    // the native projector: moves the planned records between the list and the archive beside the store, and claims the list for the store.
    // A list another store claimed is refused, unless that store is in a linked worktree of the same repository (its claim is taken over).
    tasksProjectNative: (h, s, store, plan) => {
      const root = path.resolve(path.dirname(store), '../../..'), removed = [], restored = [], unavailable = [], todo = JSON.parse(plan);
      const owner = path.join(native, base['task_window.native_owner_file']), had = read(owner), oldRoot = had && path.resolve(path.dirname(had), '../../..');
      if (kind(path.join(root, '.git')) === null) return JSON.stringify({ ok: false, error: 'project_root' });
      if (had !== null && had !== real(store) && !(read(path.join(oldRoot, '.git')) || '').startsWith('gitdir: ' + real(root) + '/.git/worktrees/')) return JSON.stringify({ ok: false, foreign_store: true });
      fs.writeFileSync(owner, real(store));
      const kept = (id) => path.join(root, base['task_window.native_archive_dir'].join('/'), SID, id);
      const mark = (id) => path.join(kept(id), base['task_window.native_archive_state_file']);
      for (const r of todo.remove) {
        write(path.join(kept(r.id), 'record.json'), read(path.join(native, r.id + '.json')));
        write(mark(r.id), 'record.json');
        fs.rmSync(path.join(native, r.id + '.json'));
        removed.push(r.id);
      }
      for (const r of todo.restore || []) {
        const file = path.join(native, r.id + '.json'), rec = read(mark(r.id)) ? JSON.parse(read(path.join(kept(r.id), 'record.json'))) : null;
        if (kind(file) === null && (rec === null || rec.subject !== r.subject)) { unavailable.push(r.id); continue; }
        if (kind(file) === null) write(file, JSON.stringify(rec));
        if (rec !== null) write(mark(r.id), '');
        restored.push({ n: r.n, id: r.id });
      }
      return JSON.stringify({ ok: true, removed, restored, unavailable });
    },
  };
  const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost });
  ctx.ah = ah;
  require('node:vm').runInContext(host.read('tasklist-hygiene.js'), ctx, { filename: 'tasklist-hygiene.js' });

  const transcript = path.join(top, 't.jsonl');
  fs.appendFileSync(transcript, '');
  const s = {
    top, home, native, ctx, metrics, env, SID, remove,
    dir(name) { const d = path.join(top, name); fs.mkdirSync(d, { recursive: true }); return d; },
    repo(name) { const d = s.dir(name); fs.mkdirSync(path.join(d, '.git'), { recursive: true }); return d; },
    worktree(repo, name) {
      const gitDir = path.join(repo, '.git/worktrees', name), wt = s.dir(name);
      fs.mkdirSync(gitDir, { recursive: true });
      fs.writeFileSync(path.join(wt, '.git'), 'gitdir: ' + gitDir + '\n');
      fs.writeFileSync(path.join(gitDir, 'commondir'), '../..\n');
      fs.writeFileSync(path.join(gitDir, 'gitdir'), path.join(wt, '.git') + '\n');
      return wt;
    },
    storePath(root, sid = SID) { return path.join(root, '.anti-hall/tasks/store', sid + '.json'); },
    store(root, sid = SID) { const t = read(s.storePath(root, sid)); return t === null ? null : JSON.parse(t); },
    seed(root, rows, more = {}, sid = SID) {
      const tasks = rows.map((r) => ({ p: 2, state: 'window', id: '', owner: '', blockedOn: '', at: 1, ...r }));
      write(s.storePath(root, sid), JSON.stringify({ format: 1, session: sid, from: '', resumed: false, tasks, ...more }));
    },
    natives() { return fs.readdirSync(native).filter((f) => f.endsWith('.json')).map((f) => JSON.parse(read(path.join(native, f)))); },
    addNative(rec) { write(path.join(native, rec.id + '.json'), JSON.stringify({ description: 'd', status: 'pending', owner: '', blocks: [], blockedBy: [], ...rec })); },
    run(cwd, event, tool, input, response) {
      const p = { hook_event_name: event, tool_name: tool, session_id: SID, cwd, transcript_path: transcript, tool_input: input };
      if (response) p.tool_response = response;
      const out = ctx.decide(p, {}, event);
      return out === 'allow' ? '' : JSON.stringify(out);
    },
    // A whole TaskCreate from `cwd`: {out, id} (`id` null when refused).
    create(cwd, subject, extra = {}) {
      const input = { subject, description: 'd', ...extra };
      const pre = s.run(cwd, 'PreToolUse', 'TaskCreate', input);
      if (s.refused(pre)) return { out: pre, id: null };
      const id = String(nextId++);
      s.addNative({ id, subject });
      const post = s.run(cwd, 'PostToolUse', 'TaskCreate', input, { task: { id, subject } });
      return { out: pre + post, id };
    },
    update(cwd, input) {
      const pre = s.run(cwd, 'PreToolUse', 'TaskUpdate', input);
      const file = path.join(native, input.taskId + '.json');
      if (s.refused(pre) || kind(file) === null) return pre; // a task that left the list: "Task not found", no PostToolUse
      const rec = JSON.parse(read(file));
      for (const k of ['status', 'owner', 'subject']) if (input[k] !== undefined) rec[k] = input[k];
      if (input.status === 'deleted') fs.rmSync(file); else write(file, JSON.stringify(rec));
      return pre + s.run(cwd, 'PostToolUse', 'TaskUpdate', input);
    },
    // A create that must pass, answered with the task id `id`.
    make(cwd, subject, id) { nextId = Number(id); const made = s.create(cwd, subject); if (made.id === null) throw new Error('refused: ' + made.out); return made; },
    // The native record of task `id` waits in the archive beside the store of `root`; with `rec`, the record itself is there too.
    keep(root, id, rec) { if (rec) write(path.join(root, base['task_window.native_archive_dir'].join('/'), SID, id, 'record.json'), JSON.stringify({ id, description: 'd', status: 'pending', owner: '', blocks: [], blockedBy: [], ...rec })); write(path.join(root, base['task_window.native_archive_dir'].join('/'), SID, id, base['task_window.native_archive_state_file']), 'record.json'); },
    // The session after a clear: a new session id with an empty list of its own, resumed from this one's handover in `root`.
    clear(root) {
      const sid = String(Number(SID[0]) + 1).repeat(8) + SID.slice(8), dir = path.join(root, '.anti-hall/handovers', SID);
      fs.mkdirSync(dir, { recursive: true });
      write(path.join(home, base['codex_handover.state_dir'], base['codex_handover.resume_state_prefix'] + sid + '.json'), JSON.stringify({ handoverFile: path.join(dir, 'h.md') }));
      return scratch(t, { ...opts, top, sid });
    },
    refused(out) { return /"(block|decision)"|⛔|"deny"/.test(out); },
  };
  return s;
}

module.exports = { scratch, pause, SID: FIRST };
