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
