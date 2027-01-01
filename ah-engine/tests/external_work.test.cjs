'use strict';
// Real check entries and shipped defaults. Stand-ins supply only host observations.
// No worker, CLI, project, daemon or installed settings needed.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { root, guards, load, config } = require('./common/guard_logic.cjs');

const start = 'orca orchestration worker-start --environment local --worktree current --agent codex --spec-file /job.md --json';
const chat = 'chat-12345678';
const response = (dispatchId, extra) => JSON.stringify({ ok: true, result: {
  dispatchId, taskId: 'task-1', runId: 'run-1', terminal: 'worker-1', stage: 'ready', ...extra,
} });
function fixture(file, options = {}) {
  const state = options.state || {}, env = { HOME: '/home', PATH: '/bin', ORCA_AGENT_SESSION_ID: options.chat ?? chat, ORCA_STRUCTURED_SESSION: '1', ...options.env };
  const c = load(guards({ state, env }), 'lib/73-state.js');
  const { ah } = c;
  ah.settings.enum = k => options[k] ?? config(k).default;
  ah.settings.str = ah.settings.enum;
  ah.settings.bool = k => !['orch_state.setting', 'tab_close.sw_main'].includes(k) && config(k).default;
  ah.cfg = k => options[k] ?? config(k);
  ah.cfgNum = ah.cfg;
  if (options.now) ah.clock.now = () => options.now;
  ah.state.op = (_, op, rel, dest) => {
    if (op !== 'rename' || options.noMove || !state[rel]) return false;
    state[dest] = state[rel];
    delete state[rel];
    return true;
  };
  ah.harness = {
    cached: () => ({ role: options.role ?? 'primary', cold: options.cold }),
    name: () => options.host ?? 'orca', role: options.resolve || (() => options.role ?? 'primary'),
    envIdentity: key => key === 'session_id' ? options.chat ?? chat : env.ORCA_TERMINAL_HANDLE ?? null,
    run: () => options.query?.(),
  };
  ah.cmWorkerRole = () => JSON.stringify(options.worker || null);
  ah.fnv = s => s === '/repo' ? '11111111' : '22222222';
  ah.fs.realpath = s => s;
  ah.fs.lstat = s => {
    if (s === '/bin/orca' && !options.noCli) return { kind: 'file', mode: 0o755 };
    if (state[s.slice(6)]) return { kind: 'file' };
    return Object.keys(state).some(k => ('/home/' + k).startsWith(s + '/')) ? { kind: 'dir' } : null;
  };
  ah.fs.readText = () => options.badRollout ? '{}' : JSON.stringify({ type: 'session_meta',
    payload: { id: options.sid || 'native', source: 'vscode', originator: 'orca_desktop' } });
  ah.fs.readdir = dir => Object.keys(state).filter(k => '/home/' + path.dirname(k) === dir).map(k => path.basename(k));
  ah.fs.listDir = ah.fs.readdir;
  if (options.overCap) ah.fs.readdir = () => null;
  ah.path.join = path.join;
  c.ho.repoRoot = () => options.project ?? '/repo';
  c.ahHost.ownerTurn = () => JSON.stringify(options.owner || null);
  c.ahHost.shellSplit = s => [s.split(/[;|&\n]/), []];
  c.ahHost.shellTokenize = s => s.trim().split(/\s+/);
  c.ahHost.shellSubstitutions = s => /\$\(|`/.test(s) ? ['sub'] : [];
  if (options.full) ah.state.writeAtomic = () => { throw Error('disk full'); };
  if (file === 'tab-open-record') for (const inc of config('script.includes')[file]) load(c, inc + '.js');
  load(c, file + '.js');
  return c;
}
function payload(tool, input = {}, sid = 'native', codex = /spawn_agent$/.test(tool)) {
  return { session_id: sid, cwd: '/repo/src', hook_event_name: 'PreToolUse', tool_name: tool, tool_input: input,
    transcript_path: codex ? '/logs/rollout-test.jsonl' : '/logs/chat.jsonl', ...(codex && { turn_id: 'turn', model: 'gpt' }) };
}
const pre = (tool, input, options, fields) => fixture('orch-on-spawn', options).decide({ ...payload(tool, input), ...fields });
const advice = v => JSON.parse(v.advisory).hookSpecificOutput.additionalContext;
const reason = v => JSON.parse(v.exact.out).reason;
function post(state, out, command = start, options = {}, fields = {}) {
  const c = fixture('tab-open-record', { ...options, state });
  return c.decide({ ...payload('Bash', { command }), hook_event_name: 'PostToolUse', tool_response: out, ...fields });
}
function resume(state, options = {}) {
  const host = options.codex ? 'codex' : 'claude';
  const rows = config('dispatch.hooks_' + host + '_SessionStart');
  assert.equal(rows.at(-1).check, 'orch-on-spawn');
  const c = fixture(rows.at(-1).check, { ...options, state, sid: 'new' });
  options.setup?.(c);
  const v = c.decide({ ...payload('', {}, 'new', options.codex), hook_event_name: 'SessionStart', source: 'startup' });
  return v === 'allow' ? '' : advice(v);
}

for (const tool of ['Agent', 'Task', 'Workflow', 'spawn_agent', 'collaborationspawn_agent', 'collaboration.spawn_agent']) {
  test(tool + ' redirects even with the reminder disabled', () => {
    const codex = tool.endsWith('spawn_agent');
    const v = pre(tool, { prompt: 'implement', run_in_background: true });
    assert.equal(v.exact?.code, 2);
    const msg = reason(v);
    assert.ok(msg.includes(start.replace('codex', codex ? 'codex' : 'claude').replace('/job.md', '/absolute/path/job.md')));
    assert.match(msg, /--worktree new-child --base-branch HEAD --agent (claude|codex) --spec-file \/absolute\/path\/job.md --json/);
    assert.match(msg, /Brief.*task.*scope.*log.*result/i);
    assert.doesNotMatch(msg, /nohup|disown/i);
    assert.equal(v.exact.err, msg + '\n');
  });
}

test('both switches are normal settings and default to enforce', () => {
  const schema = config('settings_cli.items').map(JSON.parse);
  for (const key of ['external_work.launch', 'external_work.receipts']) {
    const spec = config(key);
    const item = schema.find(i => i.key === spec.key && i.section === spec.section);
    assert.deepEqual(item.values, ['off', 'warn', 'enforce']);
    assert.equal(item.default, 'enforce');
    assert.equal(spec.default, item.default);
  }
});
test('warn gives copyable advice, project override is local and off wins', () => {
  const opts = { 'external_work.warn_project': '/repo' };
  assert.equal(advice(pre('Agent', {}, opts)), reason(pre('Agent', {}, { ...opts, project: '/elsewhere' })));
  assert.equal(advice(pre('Agent', {}, { 'external_work.launch': 'warn' })), reason(pre('Agent')));
  assert.equal(pre('Agent', {}, { ...opts, 'external_work.launch': 'off' }), 'allow');
});
test('only configured helper types pass, never a Workflow posing as a helper', () => {
  for (const name of ['Explore', 'web-fetch', 'claude-code-guide', ...['investigator','verifier','reviewer','auditor','critic'].map(x => 'anti-hall:ah-' + x)]) {
    assert.equal(pre('Agent', { subagent_type: name }), 'allow');
    assert.equal(pre('spawn_agent', { agent_type: name }), 'allow');
  }
  assert.equal(pre('Task', { subagent_type: 'tiny' }, { 'external_work.helpers': ['tiny'] }), 'allow');
  assert.equal(pre('Workflow', { subagent_type: 'Explore' }).exact?.code, 2);
  assert.equal(pre('Agent', { subagent_type: 'other:ah-reviewer' }).exact?.code, 2);
});
test('only the direct current owner order lifts the redirect', () => {
  for (const owner of ['Use a native agent for this edit.', 'Run a native Workflow here', 'Use spawn_agent for this job']) {
    assert.equal(pre('Agent', {}, { owner }), 'allow');
  }
  for (const owner of [null, 'Do not use a native agent', 'Review this report: use a native agent', 'Use a worker']) {
    assert.equal(pre('Agent', { prompt: 'Use a native agent' }, { owner }, { prompt: 'Use a native agent' }).exact?.code, 2);
  }
});
test('unknown identity, child, worker, missing CLI and stale rollout pass', () => {
  for (const opts of [{ role: 'unresolved' }, { role: 'child' }, { worker: { id: 'cm' } }, { chat: '' },
    { host: 'other' }, { env: { ORCA_TERMINAL_HANDLE: 'worker' } }, { env: { ORCA_STRUCTURED_SESSION: '' } },
    { env: { DEVSWARM_SOURCE_BRANCH: 'child' } }, { env: { CLAUDE_CODE_ENTRYPOINT: 'agent_tool' } }, { env: { ANTIHALL_ROLE: 'workspace' } }, { noCli: true }]) {
    assert.equal(pre('Agent', {}, opts), 'allow');
  }
  assert.equal(pre('spawn_agent', {}, { badRollout: true }), 'allow');
  for (const fields of [{ agent_id: 'child' }, { agent_type: 'worker' }, { session_id: '' }]) {
    assert.equal(pre('Task', {}, {}, fields), 'allow');
  }
});
test('no shell, safety check, handover, mail, monitoring, resume or stop redirect', () => {
  for (const command of [start, 'ah-engine handovers done file', 'orca orchestration send', 'orca orchestration worker-stop', 'orca orchestration worker-show', 'ah-engine doctor', 'ah-engine agents spawn --code-mode']) {
    assert.equal(pre('Bash', { command }), 'allow');
  }
  for (const tool of ['TaskStop', 'TaskOutput', 'SendMessage', 'close_agent', 'wait_agent', 'send_input', 'resume_agent', 'Read', 'Write']) assert.equal(pre(tool), 'allow');
  assert.doesNotMatch(fs.readFileSync(path.join(root, 'logic/swarm-guard.js'), 'utf8'), /external_work|externalJobs/);
});
test('Claude and Codex dispatch both phases through registered checks', () => {
  for (const host of ['claude','codex']) {
    for (const [event, check, tools] of [
      ['PreToolUse','orch-on-spawn',host === 'claude' ? ['Task','Agent','Workflow'] : ['spawn_agent','collaborationspawn_agent','collaboration.spawn_agent']],
      ['PostToolUse','tab-open-record',host === 'claude' ? ['Bash'] : ['Bash','exec_command','shell_command','shell','local_shell']],
    ]) {
      const row = config('dispatch.hooks_' + host + '_' + event).find(r => r.check === check);
      for (const t of tools) assert.match(t, new RegExp(row.matcher));
    }
  }
  assert.equal(config('daemon.advisory_cap_ms').PreToolUse['orch-on-spawn'], undefined);
});
test('atomic per dispatch, replay safe, no raw output or spec body', () => {
  const state = {};
  assert.equal(post(state, { stdout: response('ctx_A', { spec: 'private' }), stderr: 'private' }), 'allow');
  post(state, response('ctx_B'));
  post(state, response('ctx_A'));
  assert.equal(Object.keys(state).length, 2);
  const [k, v] = Object.entries(state)[0];
  assert.match(k, /^\.anti-hall\/external-jobs\/[^/]+\/chat-12345678\/ctx_A.json$/);
  assert.doesNotMatch(v, /private/);
  const job = JSON.parse(v);
  assert.deepEqual([job.runId, job.taskId, job.dispatchId, job.sessionId, job.specFile], ['run-1','task-1','ctx_A','native','/job.md']);
});
test('Codex cmd, tool_output and nested full receipt', () => {
  const state = {};
  const output = JSON.stringify({ ok: true, result: { dispatch: { id: 'ctx_C', taskId: 'task-1', runId: 'run-1' } } });
  post(state, undefined, start, {}, { ...payload('exec_command', { cmd: start }, 'native', true), hook_event_name: 'PostToolUse', tool_output: { output, exit_code: 0 } });
  assert.match(Object.keys(state).join(), /ctx_C.json/);
});
test('invalid receipts, failed commands, extra shell segments and unsafe IDs are ignored', () => {
  const state = {};
  for (const out of ['bad', '{"ok":false}', response('../outside'), response('ctx_X', { stage: 'failed' }),
    { stdout: response('ctx_X'), exit_code: 1 }]) post(state, out);
  for (const cmd of [start + '; echo fake', start + ' $(echo fake)', 'echo ' + start, start.replace(' --json',''), start + ' < /fixture', 'orca orchestration worker-show --json']) post(state, response('ctx_X'), cmd);
  for (const opts of [{ worker: {} }, { full: true }, { 'external_work.receipts': 'off' }]) assert.equal(post(state, response('ctx_X'), start, opts), 'allow');
  assert.deepEqual(state, {});
  // a lane lead keeps no receipt either: its start only proves that it leads (T-1256)
  assert.equal(post(state, response('ctx_X'), start, { role: 'child' }), 'allow');
  assert.deepEqual(Object.keys(state), [`${config('lead_role.dir')}/${chat}.json`]);
});
test('receipt warn records and reports without touching tool output', () => {
  const state = {};
  assert.match(advice(post(state, response('ctx_A'), start, { 'external_work.receipts': 'warn' })), /ctx_A/);
  assert.equal(Object.keys(state).length, 1);
});
const now = Date.parse('2030-01-10T00:00:00Z'), hour = 3600000;
const check = 'orca orchestration worker-list --environment local --json';
test('SessionStart advisory matches the invisible_channel golden after a worker start', () => {
  // This case needs the warm lead identity supplied by the hook fixture.
  const golden = JSON.parse(fs.readFileSync(path.join(__dirname, 'golden/orch-on-spawn.ndjson'), 'utf8'));
  const state = {};
  post(state, response('ctx_A'), start, { now });
  const c = fixture('orch-on-spawn', { state, now });
  const result = c.decide({ ...payload('', {}, 'new'), hook_event_name: golden.event, source: 'startup' });
  assert.equal(result.advisory, golden.expect.text);
});
test('both hosts read recent receipts newest first, no status queries or delivery state', () => {
  const state = {}, calls = [];
  for (const age of [49, 48, 4, 1]) post(state, response('ctx_' + age), start, { now: now - age * hour });
  const before = { ...state };
  for (const codex of [false, true]) {
    const msg = resume(state, { now, codex, query: () => calls.push('query') });
    assert.deepEqual(calls, []);
    assert.match(msg, /ctx_1 .*task-1.*\/job.md.*2030-01-09T23:00:00/);
    assert.deepEqual(msg.match(/ctx_\d+/g), ['ctx_1','ctx_4','ctx_48']);
    assert.equal(msg.split(check).length, 2);
    assert.doesNotMatch(msg, /worker-stop|worker-show|unknown|nohup|disown/);
    assert.equal(resume(state, { now, codex }), msg);
  }
  assert.deepEqual(state, before);
  for (const opts of [{ chat: 'chat-other' }, { role: 'child' }, { cold: true }, { worker: {} },
    { project: '/other' }, { 'external_work.receipts': 'off' }]) assert.equal(resume(state, { now, ...opts }), '');
});

test('time window and row count are configurable and overflow has one manual command', () => {
  const state = {};
  for (let i = 0; i < 12; i++) post(state, response('ctx_' + i), start, { now: now - i * hour });
  const msg = resume(state, { now });
  assert.equal(msg.match(/ctx_\d+/g).length, 10);
  assert.ok(msg.endsWith('2 more\n' + config('external_work.manual')));
  const shorter = resume(state, { now, 'external_work.max_rows': 2, 'external_work.recent_ms': 3 * hour });
  assert.deepEqual(shorter.match(/ctx_\d+/g), ['ctx_0','ctx_1']);
  assert.match(shorter, /2 more/);
  assert.equal(shorter.split(check).length, 2);
});

test('absent receipt folder skips all identity and worker lookups', () => {
  for (const codex of [false, true]) {
    const calls = [];
    assert.equal(resume({}, { codex, setup(c) {
      for (const key of ['cached','role','name','envIdentity']) c.ah.harness[key] = () => calls.push(key);
      c.ah.cmWorkerRole = c.ah.fs.readText = c.ah.fs.readdir = () => calls.push('read');
    }}), '');
    assert.deepEqual(calls, []);
  }
});

test('unreadable receipt directory gives just the manual check on read and write', () => {
  const state = {};
  post(state, response('ctx_A'));
  const manual = config('external_work.manual');
  assert.ok(manual.includes(check) && !manual.includes('\n'));
  const setup = c => { c.ah.fs.listDir = c.ah.fs.readdir = () => null; };
  assert.equal(resume(state, { setup }), manual);
  const c = fixture('tab-open-record', { state });
  setup(c);
  const v = c.decide({ ...payload('Bash', { command: start }), hook_event_name: 'PostToolUse', tool_response: response('ctx_B') });
  assert.equal(advice(v), manual);
  assert.equal(Object.keys(state).length, 2);
});

test('archive only on successful receipt writes, by age and batch, never overwrite or discard', () => {
  const state = {};
  for (const id of ['a','b','c']) post(state, response(id), start, { now: now - 8 * 24 * hour });
  post(state, response('edge'), start, { now: now - 7 * 24 * hour });
  const before = { ...state };
  assert.equal(resume(state, { now }), '');
  post(state, response('x'), start, { now, full: true });
  assert.deepEqual(state, before);
  post(state, response('x'), start, { now, noMove: true });
  const opts = { now, 'external_work.archive_batch': 1 };
  post(state, response('y'), start, opts);
  const moved = () => Object.keys(state).filter(k => k.includes('/finished/'));
  assert.equal(moved().length, 1);
  const key = moved()[0], orig = key.replace('/finished/', '/');
  assert.equal(state[key], before[orig]);
  assert.equal(state[orig], undefined);
  post(state, response(JSON.parse(state[key]).dispatchId), start, opts);
  assert.equal(state[orig], undefined);
  post(state, response('z'), start, { now });
  assert.equal(moved().length, 3);
  assert.ok(Object.keys(state).some(k => k.endsWith('/edge.json') && !k.includes('/finished/')));
  assert.equal(Object.keys(state).length, 7);
});

test('writes can drain a folder over the resume listing cap without overwriting archived receipts', () => {
  const state = {};
  for (const id of ['a','b']) post(state, response(id), start, { now: now - hour });
  const [a,b] = Object.keys(state);
  const archive = k => k.replace(/(\w+\.json)$/, 'finished/$1');
  state[archive(a)] = 'existing';
  const before = { ...state };
  assert.equal(resume(state, { overCap: true }), config('external_work.manual'));
  post(state, response('c'), start, { now, overCap: true, 'external_work.archive_ms': hour - 1 });
  assert.equal(state[archive(a)], 'existing');
  assert.equal(state[a], before[a]);
  assert.equal(state[archive(b)], before[b]);
  assert.equal(state[b], undefined);
});

test('failed checks leave tool output intact', () => {
  const state = {};
  const big = { stdout: 'a'.repeat(9000), stderr: 'error' };
  for (const cmd of ['cat HANDOVER.md','orca orchestration check','echo owner','ls',start]) {
    const before = JSON.stringify(big);
    assert.equal(post(state, big, cmd), 'allow');
    assert.equal(JSON.stringify(big), before);
  }
});
test('done leaves stale handover content and mtime untouched, receipts never enter the done record', () => {
  for (const diskFull of [false, true]) {
    const state = {};
    post(state, response('ctx_A'));
    const c = fixture('handover-hygiene', { state });
    const file = '/repo/.anti-hall/handovers/2030-01-01/native/HANDOVER.md';
    let body = '# Handover\n## Next action\nCheck progress.';
    const original = body;
    c.hhSession = () => ({ sid: 'native', vars: [], chat, order: null });
    c.hhDoneTranscript = () => '/logs/chat.jsonl';
    c.hhClearFollows = () => ({ follows: false });
    c.cb.complete = () => true;
    c.cb.doneRole = () => 'primary';
    c.ho.sessionProjectRoot = () => '/repo';
    c.ah.fs.isFile = p => p === file;
    c.ah.fs.mtimeMs = () => body.length;
    c.ah.fs.readText = () => body;
    c.ah.state.op = (dir, op, rel, text) => {
      if (diskFull) throw Error('disk full');
      assert.equal(path.join(dir, rel), file);
      assert.equal(op, 'append');
      body += text;
      return true;
    };
    for (let i = 0; i < 2; ++i) {
      const r = c.opDone({ args: ['done', file, '--role', 'primary'], cwd: '/repo', json: true });
      assert.equal(r.exact.code, 0);
      const rec = JSON.parse(state[c.cb.doneRel('native')]);
      assert.equal(rec.mtimeMs, body.length);
      assert.equal(rec.running, undefined);
      assert.equal(rec.runningIds, undefined);
      assert.equal(body, original);
      assert.equal(rec.externalJobs, undefined);
    }
    assert.ok(Object.keys(state).some(k => k.endsWith('/ctx_A.json')));
  }
});

test('standalone receipts only, no stop hook or automatic restart', () => {
  const state = {};
  post(state, response('ctx_A'), start + ' --environment remote');
  post(state, response('ctx_B'), start.replace('worker-start', 'worker-stop'));
  post(state, response('ctx_C'), start, {}, { agent_id: 'child' });
  assert.deepEqual(state, {});
  const source = fs.readFileSync(path.join(root, 'logic/auto-rotate.js'), 'utf8');
  assert.doesNotMatch(source, /externalJobs|external_work|worker-stop/);
});

test('a resumed Claude task controls an existing worker, a new task starts one', () => {
  for (const tool of ['Agent','Task']) {
    assert.equal(pre(tool, { resume: 'existing-id', prompt: 'report status' }), 'allow');
    assert.equal(pre(tool, { resume: '' }).exact?.code, 2);
  }
  assert.equal(pre('Task', {}, { owner: 'Use the native Task tool for the implementation.' }), 'allow');
});

test('explicit native intent only, including provider and please, never a generic task or an unavailable prompt', () => {
  for (const owner of ['Run task T-1225', 'Use an agent', 'Run a Codex agent', 'Use a native agent?', 'Use Task for this']) {
    assert.equal(pre('Agent', {}, { owner }).exact?.code, 2, owner);
  }
  for (const owner of ['Please use a native Codex agent', 'Please launch a Claude in-chat agent', 'Start two chat-owned Claude agents']) {
    assert.equal(pre('Agent', {}, { owner }), 'allow', owner);
  }
  const c = fixture('orch-on-spawn');
  c.ahHost.ownerTurn = () => { throw Error('unavailable'); };
  assert.equal(c.decide(payload('Agent')).exact?.code, 2);
});

test('possessives, reports and negated intent never lift the redirect', () => {
  for (const owner of ["Use a native agent's report. Do not launch anything.", "Use a native agent’s work",
    "Use native agents' reports", "Use a native agent but don't launch it", 'Start a native agent. Actually, do not.',
    'Please use a native Codex agent to review, but never launch it.', 'Use a native agent report']) {
    assert.equal(pre('Agent', {}, { owner }).exact?.code, 2, owner);
  }
});

test('host consent is checked on each start and is never stored', () => {
  for (const tool of ['Agent','spawn_agent']) {
    const state = {};
    assert.equal(pre(tool, {}, { state, owner: 'Please use a native Codex agent' }), 'allow');
    assert.equal(pre(tool, {}, { state }).exact?.code, 2);
    assert.deepEqual(state, {});
  }
});

test('neither port dispatches external work on prompt or stop', () => {
  for (const host of ['claude','codex']) for (const event of ['UserPromptSubmit','Stop']) {
    assert.ok(!config('dispatch.hooks_' + host + '_' + event).some(r => r.check === 'orch-on-spawn'));
  }
});

test('global and project warn both retain the pending full orchestration reminder and claim', () => {
  for (const opts of [{ 'external_work.launch': 'warn' }, { 'external_work.warn_project': '/repo' }]) {
    const c = fixture('orch-on-spawn', opts);
    c.ah.settings.bool = () => true;
    c.spawn.stateHome = () => ({ ok: '/home' });
    c.spawn.readMarker = () => ({ decision: config('orch_state.decisions')[0], epochId: 'epoch' });
    c.ah.commit = () => {};
    c.ah.pid = () => 1;
    const claims = [];
    c.ah.state.op = (_, op) => { claims.push(op); return true; };
    c.vfoFull = () => 'pending rules';
    c.vf.codexPayload = () => false;
    c.roles.detect = () => 'main';
    c.dedupe.advisory = () => true;
    const msg = advice(c.decide(payload('Agent')));
    assert.match(msg, /pending rules/);
    assert.match(msg, /orca orchestration worker-start/);
    assert.deepEqual(claims, ['touch','create']);
  }
});

test('unconfirmed and nonlocal dispatches cannot become successful receipts', () => {
  const state = {};
  for (const extra of [{ state: 'failed' }, { status: 'outcome_unknown' }, { stage: 'outcome_unknown' }]) {
    post(state, response('ctx_F', extra));
  }
  post(state, { stdout: response('ctx_G'), exitCode: 2 });
  post(state, response('ctx_H'), start, { env: { ORCA_TERMINAL_HANDLE: 'worker' } });
  assert.deepEqual(state, {});
});

test('handover instructions exclude Orca dispatches from native stop orders', () => {
  for (const key of ['ctxbudget.ah_stop_own', 'ctxbudget.ah_stop_own_now', 'ctxbudget.ah_stop_own_all']) {
    assert.match(config(key), /chat-owned/);
  }
  assert.match(config('ctxbudget.codex_chat').stop, /chat-owned/);
  for (const host of ['claude','codex']) {
    const where = host === 'codex' ? 'codex/skills/anti-hall-' : 'skills/';
    for (const skill of ['handover','orchestration']) {
      const doc = fs.readFileSync(path.join(root, '..', where + skill, 'SKILL.md'), 'utf8');
      assert.match(doc, /worker-(?:start|show)/);
      assert.match(doc, /(?:can die|can kill)[^.]*nohup/);
    }
  }
});

test('a named file does not void the native order, and the resume list is pinned', () => {
  const re = new RegExp(config('external_work.owner_order'), 'i');
  assert.match('Use a native agent to review src/lib.rs', re);
  assert.doesNotMatch("Use a native agent's report. Do not launch anything.", re);
  assert.doesNotMatch('Use a native agent to review it. Then stop.', re);
  assert.ok(config('dispatch.context_priority')['orch-on-spawn'] >= config('dispatch.context_pin_priority'));
});
