'use strict';
// Runs logic/claim-evidence-guard.js on a real transcript file in a temporary home: the real TOML and the real shared lib objects, with
// Node stand-ins of the engine's host calls the guard uses (evidence_walk.rs, hostlib.rs tail_lines_matching, mask.rs).
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const host = require('./engine-host.js');

const base = host.defaults();
const blank = (s) => s.replace(/[^\n]/g, ' ');

function maskQuoted(cfg, t) {
  const rx = (k, f) => new RegExp(cfg['speculation_guard.' + k], f || '');
  const quote = rx('quote_line_re'), fence = rx('fence_line_re'), lines = t.split('\n');
  const mark = lines.map((l) => { const m = fence.exec(l); return m ? m[1][0] : null; });
  const member = [];
  let open = null;
  mark.forEach((f, i) => { member[i] = open !== null || f !== null; if (open === null) open = f; else if (f === open) open = null; });
  if (lines.every((l, i) => !l.trim() || member[i] || quote.test(l))) return t;
  let from = null;
  mark.forEach((f, i) => {
    if (from === null) { if (f) from = [i, f]; } else if (f === from[1]) { for (let k = from[0]; k <= i; k++) lines[k] = blank(lines[k]); from = null; }
  });
  for (let i = 0; i < lines.length; i++) {
    if (!quote.test(lines[i])) continue;
    let best = null;
    for (const s of cfg['speculation_guard.quote_separators']) { const m = new RegExp(s.src, s.ci ? 'i' : '').exec(lines[i]); if (m && (!best || m.index < best[0])) best = [m.index, m.index + m[0].length]; }
    lines[i] = best ? blank(lines[i].slice(0, best[1])) + lines[i].slice(best[1]) : blank(lines[i]);
  }
  const q = cfg['speculation_guard.quote_char'];
  let out = lines.map((l) => { const n = l.split(q).length - 1; return n === 0 || n % 2 ? l : l.replace(rx('straight_re', 'g'), blank); }).join('\n');
  for (const k of ['backtick_re', 'curly_double_re', 'curly_single_re']) out = out.replace(rx(k, 'g'), blank);
  return out;
}

const read = (p) => { try { return fs.readFileSync(p, 'utf8'); } catch { return null; } };
function windowLines(p, bytes) {
  const all = read(p);
  if (all === null) return null;
  const b = Buffer.from(all);
  return b.length <= bytes ? all.split(/\r?\n/) : b.subarray(b.length - bytes).toString().split(/\r?\n/).slice(1);
}

// clWalk: the tool count restarts at a user row with no tool result; the last reply is the merged text of the last message.
function evidenceWalk(p, bytes) {
  const lines = windowLines(p, bytes);
  if (lines === null) return null;
  let tools = 0, last = null;
  for (const l of lines) {
    let e;
    try { e = JSON.parse(l); } catch { continue; }
    if (!e || typeof e !== 'object') continue;
    const role = e.type || (e.message && e.message.role), c = e.message ? e.message.content : e.content, blocks = Array.isArray(c) ? c : [];
    if (role === 'user') { if (!blocks.some((b) => b && b.type === 'tool_result')) tools = 0; } else if (role === 'assistant') {
      tools += blocks.filter((b) => b && b.type === 'tool_use').length;
      const t = typeof c === 'string' ? c : blocks.filter((b) => b && b.type === 'text').map((b) => b.text).join(' ');
      if (!t.trim()) continue;
      const id = (e.message && e.message.id) || null;
      if (last && id !== null && last.id === id) { last.text += '\n' + t; last.tools = tools; } else last = { id, text: t, tools };
    }
  }
  return { walked: true, truncated: false, lastText: last ? last.text : '', toolsThisTurn: last ? last.tools : tools, toolsAtEnd: tools };
}

const LIBS = [['lib/00-core.js', ['text', 'coordinator']], ['lib/60-guards.js', ['jx', 'rp', 'blockCap']], ['lib/73-state.js', ['hookProc']]];

// {stop(lines, reply, opts)}: one Stop of a fresh session. opts: overlay (config keys), off (switch keys), helpers ({agent id: lines}).
function run(lines, reply, opts = {}) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ah-claim-'));
  try {
    const modes = opts.shipped ? {} : { 'claim_evidence.mode': 'block', 'claim_evidence.mode_pushed': 'block', 'claim_evidence.mode_push_failed': 'block' };
    const cfg = { ...base, ...modes, ...opts.overlay }, metrics = [], reads = [], tp = path.join(home, 's1.jsonl');
    const jsonl = (rows) => rows.map((r) => JSON.stringify(r) + '\n').join('');
    fs.writeFileSync(tp, jsonl(lines));
    for (const [id, rows] of Object.entries(opts.helpers || {})) {
      const dir = path.join(home, 's1', 'subagents');
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, 'agent-' + id + '.jsonl'), jsonl(rows));
    }
    const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
    const stat = (p) => { try { return fs.lstatSync(p); } catch { return null; } };
    const write = (rel, t) => { const f = path.join(home, rel); fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, t); return true; };
    const ah = {
      cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => home, sha1: host.sha1, log() {}, advisory() {},
      metric: (n, l) => metrics.push([n, ...(l || [])].join(' ')),
      env: { get: (k) => (k === 'HOME' ? home : null), passwdHome: () => home },
      path: { isAbsolute: path.isAbsolute, resolveAbs: (p) => path.resolve(p) },
      settings: { bool: (k) => ((opts.off || []).includes(k) ? false : get(k).default), skipped: () => false },
      text: { maskQuoted: (t) => maskQuoted(cfg, t) },
      clock: { now: () => Date.now() },
      jev: { enabled: () => !!opts.jev, ask: opts.jev },
      state: { appendFile: write, writeAtomic: write, prune() {}, op: (h, _, rel, t) => write(rel, t) },
      fs: {
        size: (p) => { const s = stat(p); return s ? s.size : null; }, readText: read, lstat: (p) => { const s = stat(p); return s ? { kind: s.isFile() ? 'file' : 'dir' } : null; },
        sha256File: (p) => crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'),
        tailLines: (p, bytes, crlf, needles) => { reads.push([path.basename(p), bytes]); const l = windowLines(p, bytes); return l && l.filter((x) => !needles || needles.some((n) => x.includes(n))); },
      },
      transcript: { evidenceWalk, toolUseScan: () => null },
    };
    const vm = require('node:vm');
    const ctx = vm.createContext({ ah, console });
    vm.runInContext('var jxReMemo = { gen: -1, map: {} };', ctx);
    for (const [f, names] of LIBS) for (const n of names) vm.runInContext(host.libObject(f, n), ctx, { filename: f });
    const file = opts.guard || 'claim-evidence-guard.js';
    vm.runInContext(opts.source || host.read(file), ctx, { filename: file });
    const p = { transcript_path: tp, session_id: 's1', cwd: home, last_assistant_message: reply };
    const v = ctx.decide(p), out = v && v.exact ? JSON.parse(v.exact.out) : null;
    return { held: !!out && out.decision === 'block', reason: out ? out.reason : '', metrics, reads };
  } finally { fs.rmSync(home, { recursive: true, force: true }); }
}

// ---- transcript rows, in the shapes the host writes ----
let seq = 0;
const user = (t) => ({ type: 'user', message: { role: 'user', content: t } });
const say = (t) => ({ type: 'assistant', message: { id: 'm' + ++seq, role: 'assistant', content: [{ type: 'text', text: t }] } });
// One tool call and its result; `extra` goes on the result row (toolUseResult), `error` flags it.
const tool = (name, input, out, { error, extra } = {}) => {
  const id = 'tu' + ++seq;
  return [{ type: 'assistant', message: { id: 'm' + ++seq, role: 'assistant', content: [{ type: 'tool_use', id, name, input }] } },
    { type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: out, ...(error ? { is_error: true } : {}) }] }, ...extra }];
};
const bash = (command, out, o) => tool('Bash', { command }, out, o);
const noticeText = (id, summary, result) => `<task-notification>\n<task-id>${id}</task-id>\n<status>completed</status>\n<summary>Agent "${summary}" finished</summary>\n<result>${result}</result>\n</task-notification>`;
const queued = (prompt, origin) => ({ type: 'attachment', attachment: { type: 'queued_command', prompt, commandMode: 'prompt', origin } });
const notice = (id, summary, result) => ({ ...user(noticeText(id, summary, result)), origin: { kind: 'task-notification', producer: 'session-task' } });
const queuedNotice = (id, summary, result) => queued(noticeText(id, summary, result), { kind: 'task-notification', producer: 'session-task' });
const peer = (name, body) => ({ ...user(`Another Claude session sent a message:\n<agent-message from="a8a5aad93f6343698">\n${body}\n</agent-message>`), origin: { kind: 'peer', from: 'a8a5aad93f6343698', name, body } });
const queuedPeer = (name, body) => queued(`<cross-session-message from="uds:/tmp/x.sock" from-name="${name}" from-mode="bypass">\n${body}\n</cross-session-message>`, { kind: 'peer', from: 'uds:/tmp/x.sock' });

module.exports = { run, base, user, say, tool, bash, notice, queuedNotice, peer, queuedPeer };
