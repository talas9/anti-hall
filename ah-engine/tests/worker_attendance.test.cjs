'use strict';
// A task owned by an Orca worker (`ctx_...`) this chat started is attended until that worker's final report: read from the chat's transcript in
// the shapes the hosts write, with no Orca call. The Stop's stalled check, the idle-tasks check and the no-stop hold all ask it.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { root, guards, load, config } = require('./common/guard_logic.cjs');
const { re } = require('../../tests/hooks/support/engine-host.js');

const HOUR = 3600e3, NOW = Date.parse('2027-01-01T06:00:00Z'), ID = 'ctx_0a1b2c3d4e5f', OLD = 'ctx_1a2b3c4d5e6f';
const ts = (h) => new Date(NOW - h * HOUR).toISOString();
let n = 0;
const bash = (command, out, h = 1, error = false) => {
  const id = 'tu' + ++n;
  return [{ type: 'assistant', timestamp: ts(h), message: { role: 'assistant', content: [{ type: 'tool_use', id, name: 'Bash', input: { command } }] } },
    { type: 'user', timestamp: ts(h), message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: out, ...(error && { is_error: true }) }] } }];
};
const codex = (cmd, out, h = 1) => {
  const call_id = 'c' + ++n;
  return [{ type: 'response_item', timestamp: ts(h), payload: { type: 'function_call', name: 'exec_command', call_id, arguments: JSON.stringify({ cmd }) } },
    { type: 'response_item', timestamp: ts(h), payload: { type: 'function_call_output', call_id, output: JSON.stringify({ output: out, metadata: { exit_code: 0 } }) } }];
};
const answer = (id, extra = {}) => JSON.stringify({ ok: true, result: { dispatchId: id, taskId: 'task_1', state: 'ready', agent: 'claude', ...extra } });
const text = (kind, id) => `──── From: structworker_0a1b2c3d-1111-4222-8333-444455556666 ${kind} ────\nSubject: x\nDone.\n[Payload: {"taskId":"task_1","dispatchId":"${id}","outcome":"succeeded"}]\n────────────────`;
const mail = (kind, id) => ({ type: 'user', timestamp: ts(0.5), message: { role: 'user', content: [{ type: 'text', text: text(kind, id) }] } });
const queued = (kind, id) => ({ type: 'attachment', attachment: { type: 'queued_command', prompt: [{ type: 'text', text: text(kind, id) }] } });
const codexMail = (kind, id) => ({ type: 'response_item', payload: { type: 'message', role: 'user', content: [{ type: 'input_text', text: text(kind, id) }] } });
const LIST = 'orca orchestration worker-list --json', list = (...workers) => JSON.stringify({ ok: true, result: { workers, scope: { source: 'bound' } } });
const START = 'orca orchestration worker-start --environment local --agent claude --spec-file /w/job.md --json';
const SEND = `orca orchestration send --environment local --to dispatch:${OLD} --type handoff --subject "x" --body "Please do /w/job.md" --json`;

// one Stop: `files` {session id: rows}, `marks` {session id: the session its handover came from}
function host(files, marks = {}) {
  const c = guards({ env: { HOME: '/home' } }), calls = [];
  load(c, 'lib/73-state.js');
  const raw = (p) => files[path.basename(p, '.jsonl')];
  Object.assign(c.ah.fs, {
    tailLines: (p, bytes, _, needles) => { calls.push(p); const r = raw(p); return r === undefined ? null : r.flat().map((x) => JSON.stringify(x)).filter((l) => needles.some((x) => l.includes(x))); },
  });
  c.ah.re = re;
  c.ah.clock.now = () => NOW;
  c.jx.read = (p) => { const m = /handover-resume-state-(.+)\.json$/.exec(p); return m && marks[m[1]] ? { text: JSON.stringify({ handoverFile: `/repo/.anti-hall/handovers/2027-01-01/${marks[m[1]]}/HANDOVER.md`, ts: 1 }) } : {}; };
  c.calls = calls;
  return c;
}
const attended = (rows, owner = ID) => host({ s1: rows }).tk.workerAttended(owner, '/logs/s1.jsonl', 's1');

test('a worker this chat started and that has not reported is attended', () => {
  for (const rows of [
    bash(START, answer(ID)), bash(SEND, answer(ID, { delivery: 'reopened', followUpOf: OLD })),
    ...['timeout 60 ', 'X=1 ', 'X="a b" nice -n 5 timeout -k 5 60s ', 'cd /repo && env A=1 '].map((pre) => bash(pre + START, answer(ID))),
    bash(START.replace('orca', '/Applications/Orca.app/Contents/Resources/bin/orca'), answer(ID)),
    bash('cd /repo; ' + SEND + " | tee /tmp/s.json; echo '- sent' >> notes.md", answer(ID, { followUpOf: OLD })),
    bash(`cd /repo; P=$PWD; for j in a b; do set -- $j; ${START} | head -c 330; echo; done`, answer(OLD).slice(0, 90) + '\n' + answer(ID).slice(0, 90) + '\n'),
    bash(`cat > /w/job.md <<'E'\nDo it.\nE\n${SEND} 2>&1 | grep -oE '"(ok|dispatchId|state)":[^,}]*' | tr '\\n' ' '`, `1b9d7ec refs/heads/dev\n"ok":true "dispatchId":"${ID}" "state":"ready" \n${OLD} ready live working`),
    codex(START, answer(ID)), codex('cd /repo\n' + SEND, answer(ID, { followUpOf: OLD })),
    [...bash(START, answer(ID)), mail('(question)', ID), mail('(worker_done)', OLD), queued('(status)', ID)],
    [...bash(START, answer(ID)), ...bash(`orca orchestration worker-show --dispatch ${ID} --json`, answer(ID, { state: 'running', stage: 'working' }))],
    [...bash(START, answer(ID)), mail('(escalation)', ID)], // 'Worker stopped without reporting': the dispatch is still open
    [...bash(START, answer(ID)), ...bash(LIST, list({ dispatchId: OLD, state: 'succeeded', liveness: 'exited', terminalState: 'released' }, { dispatchId: ID, state: 'ready', liveness: 'live', terminalState: 'active' }, { dispatchId: 'ctx_2a3b4c5d6e7f', state: 'succeeded' }))],
  ]) assert.equal(attended(rows), true, JSON.stringify(rows).slice(0, 300));
  assert.equal(attended(bash(START, answer(ID)), `AH-worker (${ID})`), true);
});

test('a finished, failed, replaced, old or unknown worker is not attended', () => {
  const started = bash(START, answer(ID));
  for (const [why, rows] of Object.entries({
    report: [...started, mail('(worker_done)', ID)], 'report while busy': [...started, queued('(worker_done)', ID)], 'Codex report': [...codex(START, answer(ID)), codexMail('(worker_done)', ID)],
    stopped: [...started, ...bash(`orca orchestration worker-stop --dispatch ${ID}`, '{"ok":true}')], settled: [...started, ...bash('orca orchestration worker-show --json', answer(ID, { state: 'succeeded', stage: 'settled' }))],
    exited: [...started, ...bash('orca orchestration worker-show --json', answer(ID, { liveness: 'exited' }))], 'exited state': [...started, ...bash('orca orchestration worker-show --json', answer(ID, { state: 'exited' }))],
    ...Object.fromEntries([{ state: 'succeeded' }, { state: 'ready', liveness: 'exited' }, { state: 'ready', terminalState: 'released' }].map((x) => ['listed ' + JSON.stringify(x), [...started, ...bash(LIST, list({ dispatchId: OLD, state: 'ready', liveness: 'live' }, { dispatchId: ID, ...x }))]])),
    'printed after a wrapper': bash('echo timeout 60 ' + START, answer(ID)),
    replaced: [...started, ...bash(SEND.replace(OLD, ID), answer('ctx_999999999999', { followUpOf: ID }))], 'start printed again after the report': [...started, mail('(worker_done)', ID), ...bash(START, answer(ID))],
    'failed start': bash(START, answer(ID, { state: 'failed' })), 'refused start': bash(START, JSON.stringify({ ok: false, error: { dispatchId: ID } })), 'start that errored': bash(START, answer(ID), 1, true),
    old: bash(START, answer(ID), 49), 'another worker': bash(START, answer(OLD)), nothing: [], 'a list printed beside a start': bash(START + ' --help; orca orchestration worker-list --json', JSON.stringify({ ok: true, result: { workers: [{ dispatchId: OLD }, { dispatchId: ID }] } })), 'read in a file': bash('cat /w/notes.md', answer(ID)), 'named in a command': bash(`echo ${START} ${ID}`, answer(ID)),
    'named in a text': [{ type: 'user', timestamp: ts(1), message: { role: 'user', content: 'orca orchestration worker-start gave ' + answer(ID) } }],
  })) assert.equal(attended(rows), false, why);
  for (const owner of ['', 'main', 'AH-worker', 'ctx_', null]) assert.equal(attended(started, owner), false, String(owner));
  assert.equal(host({}).tk.workerAttended(ID, '/logs/s1.jsonl', 's1'), false, 'unreadable transcript');
});

test('after a clear the start is found in the transcript the handover came from, and the report in either', () => {
  const start = bash(START, answer(ID), 3), ask = (files, marks) => host(files, marks).tk.workerAttended(ID, '/logs/s3.jsonl', 's3');
  assert.equal(ask({ s1: start, s2: [], s3: [] }, { s3: 's2', s2: 's1' }), true);
  for (const at of ['s1', 's2', 's3']) { const f = { s1: [...start], s2: [], s3: [] }; f[at].push(mail('(worker_done)', ID)); assert.equal(ask(f, { s3: 's2', s2: 's1' }), false, at); }
  assert.equal(ask({ s1: start, s2: [], s3: [] }, {}), false, 'no handover');
  const far = { s0: start, s1: [], s2: [], s3: [] }, c = host(far, { s3: 's2', s2: 's1', s1: 's0' });
  assert.equal(c.tk.workerAttended(ID, '/logs/s3.jsonl', 's3'), false);
  assert.equal(c.calls.length, config('task_guard.worker_sessions_max'));
});

test('the Stop checks count such an owner: every task in progress needs its own', () => {
  const src = (f) => fs.readFileSync(path.join(root, 'logic', f), 'utf8').replace("'use strict';", '');
  const stop = (owners, rows, agents = null) => {
    const c = host({ s1: rows });
    c.dord.ownRows = () => agents;
    vm.runInContext(src('tasklist-guard.js'), c);
    return c.tlOwnerAlive({ p: {}, transcript: '/logs/s1.jsonl', rawSid: 's1', scan: { inProgress: owners.map((owner, i) => ({ id: String(i), owner })) } });
  };
  const two = [...bash(START, answer(ID)), ...bash(SEND, answer('ctx_2a3b4c5d6e7f', { followUpOf: 'ctx_aaaaaaaaaaaa' }))];
  assert.equal(stop([ID, 'ctx_2a3b4c5d6e7f'], two), true);
  assert.equal(stop([ID, 'helper'], two, [{ id: 'a1', name: 'helper', state: 'running' }]), true);
  for (const owners of [[ID, OLD], [ID, ''], [ID, 'helper']]) assert.equal(stop(owners, two), false, owners.join());
  assert.equal(stop([ID, 'ctx_2a3b4c5d6e7f'], [...two, mail('(worker_done)', ID)]), false);

  const left = (rows) => {
    const u = host({ s1: rows });
    u.ah.transcript = { trackedAgents: () => [], agents: () => null };
    Object.assign(u.tk, { childAttended: () => false, openBlocked: () => false, ownerHeld: () => false, blockedOnLive: () => false });
    Object.assign(u.holdClock, { open() {}, close() {}, waitReason: () => '' });
    return u.nostop.uncovered({ session_id: 's1', transcript_path: '/logs/s1.jsonl' }, [ID, OLD].map((owner, i) => ({ id: String(i), owner, status: 'in_progress' }))).map((t) => t.owner);
  };
  assert.deepEqual([...left(two)], [OLD]);
  assert.deepEqual([...left([...two, mail('(worker_done)', ID)])], [ID, OLD]);
});

test('the open-task check, through its own entry, is quiet for such an owner and speaks for any other', () => {
  const stop = (owner, rows) => {
    const c = host({ s1: rows }), set = (k) => config(k).default;
    Object.assign(c.ah, { cfgLive: config, sha1: String, commit() {}, platform: () => 'macos', homeGuard: () => ({ status: 'ok', home: '/home' }), transcript: { trackedAgents: () => [], agents: () => ({ rows: [] }) } });
    Object.assign(c.ah.fs, { listDir: () => [], size: () => null });
    Object.assign(c.ah.settings, { num: set, enum: set });
    Object.assign(c.ah.state, { op: () => true, prune() {} });
    Object.assign(c.tk, { hostMode: () => 'note', childAttended: () => false, tasks: () => [{ id: '1', content: 'T-1 [P1] a', status: 'in_progress', owner, blocks: [], blockedBy: [] }] });
    c.cb.clearing = () => false;
    load(c, 'task-guard.js');
    return c.decide({ session_id: 's1', transcript_path: '/logs/s1.jsonl' });
  };
  const started = bash(START, answer(ID));
  assert.equal(stop(ID, started), 'allow');
  for (const [owner, rows] of [[OLD, started], [ID, [...started, mail('(worker_done)', ID)]], [ID, []]]) assert.match(stop(owner, rows).exact.out, /systemMessage/);
});
