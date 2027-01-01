'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session } = require('./support/clear-host.js');

function shell(s, file, command) {
  return s.run(file, s.payload({ parent_model: 'sonnet', tool_name: 'Bash', tool_input: { command } }), 'PreToolUse');
}

test('worker starts name a model and effort, with one refusal and provider-specific advice', () => {
  const s = session();
  try {
    const call = (cmd) => shell(s, 'model-routing.js', cmd);
    const missing = 'orca orchestration worker-start --agent codex --spec "Read README"';
    const oversized = `${missing} --model gpt-6.3-astra --effort high`;
    assert.match(call(missing).exact?.out || '', /--model gpt-6-luna --effort low/);
    assert.equal(call(missing), 'allow');
    assert.match(call(oversized).exact?.out || '', /oversized/);
    assert.match(call('orca orchestration worker-start --agent claude --model opus --effort high --spec "Push the branch"').exact?.out || '', /oversized/);
    assert.equal(call(`: "lead-work: compare reasoning outputs"; ${oversized}`), 'allow');
    assert.equal(call(`${oversized} --task-title "Lane lead: Documentation"`), 'allow');
    assert.equal(call(oversized.replace('Read README', 'Read README and fix the instructions')), 'allow');
    assert.match(call('ah-engine agents spawn --code-mode --text "Build the plugin" --model sonnet').exact?.out || '', /--model sonnet --effort medium/);
    assert.equal(call('orca worktree create --agent codex'), 'allow');
  } finally { s.close(); }
});

test('Claude worker and mechanic seats refuse flagship models and log explicit reasons', () => {
  const s = session();
  try {
    for (const agent of ['ah-worker', 'ah-mechanic']) {
      const call = (prompt) => s.run('model-routing.js', s.payload({ parent_model: 'sonnet', tool_name: 'Agent', tool_input: {
        subagent_type: `anti-hall:${agent}`, prompt, model: 'opus',
      } }), 'PreToolUse');
      assert.match(JSON.stringify(call('Implement the fix')), /cannot start on opus/);
      assert.equal(call('lead-work: an explicit exception\nImplement the fix'), 'allow');
    }
  } finally { s.close(); }
});

test('Codex weekly stop reads the active account and its newest rollout only', () => {
  const s = session();
  try {
    const codex = path.join(s.home, '.codex');
    const day = path.join(codex, 'sessions', '2026', '01', '01');
    fs.mkdirSync(day, { recursive: true });
    fs.writeFileSync(path.join(codex, 'auth.json'), JSON.stringify({ tokens: { account_id: 'active' } }));
    const rollout = (name, account, pct, age) => {
      const file = path.join(day, `rollout-${name}.jsonl`);
      const time = (s.now() - age) / 1000;
      const rate_limits = { limit_id: 'codex', secondary: { used_percent: pct, window_minutes: 10080, resets_at: time + 3600 } };
      fs.writeFileSync(file, [
        { type: 'session_meta', payload: { creator_account_id: account } },
        { timestamp: new Date(time * 1000).toISOString(), type: 'event_msg', payload: { type: 'token_count', rate_limits } },
      ].map((row) => JSON.stringify(row) + '\n').join(''));
      fs.utimesSync(file, time, time);
    };
    rollout('foreign', 'old', 100, 0);
    rollout('active-old', 'active', 98, 3000);
    rollout('active-new', 'active', 89, 2000);
    const start = 'orca orchestration worker-start --agent codex --model gpt-6-luna --effort low --spec "Read README"';
    assert.equal(shell(s, 'swarm-guard.js', start), 'allow');
    rollout('active-new', 'active', 90, 2000);
    assert.match(shell(s, 'swarm-guard.js', start).exact?.out || '', /Codex weekly usage is at 90%/);
    const native = s.run('swarm-guard.js', s.payload({ tool_name: 'spawn_agent', turn_id: 'turn', tool_input: {} }), 'PreToolUse');
    assert.equal(native.exact?.code, 2);
    assert.equal(shell(s, 'swarm-guard.js', 'git status'), 'allow');
    fs.writeFileSync(path.join(codex, 'auth.json'), JSON.stringify({ tokens: { account_id: 'unseen' } }));
    assert.match(shell(s, 'swarm-guard.js', start).advisory || '', /weekly usage is unavailable/);
    assert.equal(shell(s, 'swarm-guard.js', start), 'allow');
  } finally { s.close(); }
});

const launch = 'orca orchestration worker-start';
const large = '--model gpt-6.3-astra --effort high';

for (const host of ['Claude', 'Codex']) {
  const probes = {
    'lane title after a name': ['--agent codex --name ui --task-title "Lane lead: UI" --spec X', 'allow'],
    'lane brief': ['--agent codex --spec "You are the lane lead for UI"', 'allow'],
    'lane file brief': ['--agent codex --spec-file lead.md', 'allow'],
    'task follow-up': ['--task task_1 --agent codex', 'allow'],
    'retry follow-up': ['--retry-of ctx_1 --agent claude --spec X', 'allow'],
    'mixed sentence': [`--agent codex ${large} --spec "Read the code. Implement a fix."`, 'allow'],
    'mixed lines': [`--agent codex ${large} --task-title "Read code" --spec "Read the code.\nReview the change."`, 'allow'],
    'ambiguous small cue': [`--agent codex ${large} --spec "Inspect the tree"`, 'allow'],
    'configured executable': ['--agent codex --spec X', 2, '"$ORCA_CLI_COMMAND"'],
    'config-only provider': ['--agent zcode --spec X', 'allow'],
  };
  for (const [name, [args, expected, executable]] of Object.entries(probes)) {
    test(`${host} worker sizing handles ${name}`, () => {
      const s = session({ env: { ORCA_CLI_COMMAND: '/opt/bin/orca' } });
      try {
        fs.writeFileSync(path.join(s.proj, 'lead.md'), 'Primary for docs\nRead the README.');
        const cmd = executable ? launch.replace('orca', executable) : launch;
        const result = s.run('model-routing.js', s.payload({
          turn_id: host === 'Codex' ? 'turn' : undefined,
          tool_name: 'Bash', tool_input: { command: `${cmd} ${args}` },
        }), 'PreToolUse');
        assert.equal(result.exact?.code ?? result, expected);
      } finally { s.close(); }
    });
  }
}

test('oversized identical retry passes once within ten minutes and is logged', () => {
  const s = session();
  try {
    const cmd = `${launch} --agent codex ${large} --spec "Read README"`;
    const call = (command) => shell(s, 'model-routing.js', command);
    assert.equal(call(cmd).exact?.code, 2);
    assert.equal(call(cmd.replace('README', 'CHANGELOG')).exact?.code, 2);
    s.advance(599_999);
    assert.equal(call(cmd), 'allow');
    const log = path.join(s.home, s.cfg['script.write_root'], s.cfg['coordinator_work.trips_file']);
    assert.match(fs.readFileSync(log, 'utf8'), /worker-start/);
    assert.equal(call(cmd).exact?.code, 2);
    const missing = `${launch} --agent codex --spec "Read README"`;
    assert.equal(call(missing).exact?.code, 2);
    s.advance(600_001);
    assert.equal(call(missing).exact?.code, 2);
  } finally { s.close(); }
});

function usageRollout(s, { age = 0, limit = 'codex', event = 'token_count', fiveHour = 0, weekly = 99 } = {}) {
  const base = path.join(s.home, '.codex');
  const dir = path.join(base, 'sessions', '2026', '01', '01');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(base, 'auth.json'), JSON.stringify({ tokens: { account_id: 'active' } }));
  const file = path.join(dir, 'rollout-active.jsonl');
  const reset = Math.floor(s.now() / 1000) + 3600;
  fs.writeFileSync(file, [
    { type: 'session_meta', payload: {
      creator_account_id: 'active', id: s.sid, source: 'vscode', originator: 'orca_desktop',
    } },
    { timestamp: new Date(s.now() - age).toISOString(), type: 'event_msg', payload: { type: event, rate_limits: {
      limit_id: limit || undefined,
      primary: { used_percent: fiveHour, window_minutes: 300, resets_at: reset },
      secondary: { used_percent: weekly, window_minutes: 10080, resets_at: reset },
    } } },
  ].map((row) => JSON.stringify(row)).join('\n') + '\n');
  return file;
}

test('the native lead five-hour stop retains the dev freshness window', () => {
  const s = session();
  try {
    const transcript_path = usageRollout(s, { age: 16 * 60_000, weekly: 0, fiveHour: 96 });
    const result = s.run('swarm-guard.js', s.payload({ transcript_path, turn_id: 'turn', tool_name: 'spawn_agent', tool_input: {} }), 'PreToolUse');
    assert.match(result.exact?.out || '', /96%/);
  } finally { s.close(); }
});

for (const [name, options] of [
  ['missing limit id', { limit: '' }],
  ['foreign limit id', { limit: 'other' }],
  ['future timestamp', { age: -300_000 }],
  ['wrong event', { event: 'other' }],
]) {
  test(`weekly usage ignores ${name} and warns only once`, () => {
    const s = session();
    try {
      usageRollout(s, options);
      const cmd = `${launch} --agent codex ${large} --spec X`;
      assert.match(shell(s, 'swarm-guard.js', cmd).advisory || '', /weekly usage is unavailable/);
      assert.equal(shell(s, 'swarm-guard.js', cmd), 'allow');
    } finally { s.close(); }
  });
}

test('configured Orca executable and sizing exemptions cannot bypass the weekly stop', () => {
  const s = session({ env: { ORCA_CLI_COMMAND: '/opt/bin/orca' } });
  try {
    usageRollout(s);
    const cmd = '"$ORCA_CLI_COMMAND" orchestration worker-start --agent codex --task task_1';
    for (let attempt = 0; attempt < 2; attempt++) {
      assert.match(shell(s, 'swarm-guard.js', cmd).exact?.out || '', /Codex weekly usage is at 99%/);
    }
  } finally { s.close(); }
});
