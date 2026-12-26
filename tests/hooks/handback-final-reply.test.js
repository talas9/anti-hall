'use strict';
// T-1210: a subagent whose final reply is its report (burn.final_reply_types) is never ordered to save a file or commit at the hard stop.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const clear = require('./support/clear-host.js');

// The order a subagent of `agentType` gets at its context point.
function order(agentType) {
  const s = clear.session();
  try {
    const tp = s.payload().transcript_path, file = path.join(path.dirname(tp), s.sid, 'subagents', 'agent-a1.jsonl');
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify({ type: 'assistant', isSidechain: true, agentId: 'a1', message: { id: 'm1', role: 'assistant', model: 'claude-opus-4-7', usage: { input_tokens: 390000, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }, content: [{ type: 'text', text: 'ok' }] } }) + '\n');
    return String(s.pretool('Bash', { command: 'ls' }, { agent_id: 'a1', agent_type: agentType }));
  } finally { s.close(); }
}

test('a report-only type is told its final reply is the report', () => {
  for (const type of ['AH-reviewer', 'anti-hall:AH-Verifier']) {
    const said = order(type);
    assert.match(said, /your final reply is your report/, said);
    assert.doesNotMatch(said, /git -C|Save unsaved work|Commit with/, said);
  }
});

test('every other subagent keeps the save-and-commit order', () => {
  for (const type of ['general-purpose', undefined]) assert.match(order(type), /Save unsaved work with Write to .*agent-a1\.md/, String(type));
});
