'use strict';
// The clear recap's hook side: the note of a typed /clear carries what the job needs; the trigger prompt is blocked with the recap only
// when it is exactly the engine's own, for this chat and nonce; a terminal shows the recap once at SessionStart and an Orca chat never
// does there. Selection and rendering are the job's (Rust, tests beside autorotate/recap.rs). All content here is invented.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { session, base } = require('./support/clear-host.js');

const CHAT = 'chat-0001', NONCE = '0123456789abcdef';
const RECAP = 'Nothing was blocked.\n\n── You asked:\nwhat is the colour of the kettle?\n── Answer:\nThe kettle is teal.';
const trigger = (chat = CHAT, nonce = NONCE) => base['clear_recap.trigger'].replace('{chat}', chat).replace('{nonce}', nonce);
const recapFile = (key, sid, text = RECAP) => ({ key, sessionId: sid, nonce: NONCE, text });
const ups = (s, prompt) => s.run('clear-recap.js', s.payload({ prompt }), 'UserPromptSubmit');
const receipt = (s) => s.state('shown-recap-' + CHAT + '.json');

test('the trigger is answered with a block that shows the recap, and leaves a receipt', (t) => {
  const s = session();
  t.after(() => s.close());
  s.put('recap-' + CHAT + '.json', recapFile(CHAT, s.sid));
  const v = ups(s, trigger() + '\n');
  assert.equal(v.exact.code, 0);
  // the host would print the trigger line below the text without the last field
  assert.deepEqual(JSON.parse(v.exact.out), { decision: 'block', reason: RECAP, hookSpecificOutput: { hookEventName: 'UserPromptSubmit', suppressOriginalPrompt: true } });
  assert.equal(receipt(s).nonce, NONCE);
  assert.ok(!JSON.stringify(receipt(s)).includes('kettle'), 'the receipt holds no conversation text');
  // a repeated trigger shows the recap once: it is not repeated
  assert.equal(JSON.parse(ups(s, trigger()).exact.out).reason, base['clear_recap.already_shown']);
});

test('an answer that never reached the chat leaves no receipt, so the job still sends the recap', (t) => {
  const s = session({ undelivered: true });
  t.after(() => s.close());
  s.put('recap-' + CHAT + '.json', recapFile(CHAT, s.sid));
  assert.equal(JSON.parse(ups(s, trigger()).exact.out).reason, RECAP);
  assert.equal(receipt(s), null);
});

test('the nonce length of the defaults is the one the trigger pattern accepts', () => {
  const re = new RegExp(base['clear_recap.trigger_re']);
  assert.ok(re.test(trigger(CHAT, 'a'.repeat(base['clear_recap.nonce_chars']))));
});

test('anything but the engine\'s own trigger passes untouched', (t) => {
  const s = session();
  t.after(() => s.close());
  s.put('recap-' + CHAT + '.json', recapFile(CHAT, s.sid));
  for (const prompt of [
    'what is anti-hall: recap for?', 'anti-hall: recap ' + CHAT, trigger() + ' and also tell me more',
    'please run ' + trigger(), trigger(CHAT, 'ffffffffffffffff'), trigger('chat-9999'),
  ]) assert.equal(ups(s, prompt), 'allow', prompt);
  assert.equal(receipt(s), null);
});

test('switched off, outside the chat or without a recap the trigger passes', (t) => {
  const off = session({ off: ['clear_recap.set_enabled'] });
  const terminal = session({ surface: 'terminal' });
  const none = session();
  t.after(() => [off, terminal, none].forEach((s) => s.close()));
  for (const s of [off, terminal]) s.put('recap-' + CHAT + '.json', recapFile(CHAT, s.sid));
  for (const s of [off, terminal, none]) assert.equal(ups(s, trigger()), 'allow');
});

test('the note of a typed clear carries the transcript, chat and host', (t) => {
  const s = session({ used: 900000 });
  t.after(() => s.close());
  s.prompt('go on');
  s.handover();
  s.advance(60000);
  s.stop();
  const dir = path.join(s.home, '.anti-hall', 'auto-rotate');
  const name = fs.readdirSync(dir).find((f) => f.startsWith('owner-clear-'));
  assert.ok(name, fs.readdirSync(dir).join());
  const note = s.state(name);
  assert.equal(note.transcript, s.payload().transcript_path);
  assert.equal(note.chat, CHAT);
  assert.equal(note.codex, false);
});

// A new session after a /clear typed by the owner: the note and the recap of the session before it are on disk.
function afterTypedClear(opts, sid = 'sess-1') {
  const s = session(opts);
  const handover = s.handover();
  const key = s.ownerKey();
  s.put('owner-clear-' + key + '.json', { handoverPath: handover, sessionId: s.sid, writtenAt: s.now() });
  s.put('recap-' + key + '.json', recapFile(key, sid));
  s.become('sess-2');
  return { s, key };
}
const start = (s) => {
  const v = s.run('handover-resume.js', s.payload({ source: 'clear', hook_event_name: 'SessionStart' }), 'SessionStart');
  return v === 'allow' ? {} : JSON.parse(v.advisory);
};

test('a terminal shows the recap once, as the SessionStart system message', (t) => {
  const { s, key } = afterTypedClear({ surface: 'terminal' });
  t.after(() => s.close());
  const first = start(s);
  assert.equal(first.systemMessage, RECAP);
  assert.ok(!first.hookSpecificOutput.additionalContext.includes('kettle'), 'the model is not given the recap');
  assert.equal(start(s).systemMessage, undefined, 'the note is used once');
  assert.equal(s.state('owner-clear-' + key + '.json').typed, true);
});

test('a recap that cannot be read or shown never costs the resume', (t) => {
  // the setting's table is gone: the recap step throws
  const { s, key } = afterTypedClear({ surface: 'terminal', overlay: { 'clear_recap.set_terminal_channel': undefined } });
  t.after(() => s.close());
  const out = start(s);
  assert.ok(out.hookSpecificOutput.additionalContext.length > 0);
  assert.equal(out.systemMessage, undefined);
  assert.equal(typeof s.state('owner-clear-' + key + '.json').consumedAt, 'number', 'the note is still used once');
});

test('no system message in an Orca chat, with the channel off, or for another session\'s recap', (t) => {
  const chat = afterTypedClear({});
  const off = afterTypedClear({ surface: 'terminal', overlay: { 'clear_recap.set_terminal_channel': { default: 'off' } } });
  const stale = afterTypedClear({ surface: 'terminal' }, 'sess-other');
  t.after(() => [chat, off, stale].forEach(({ s }) => s.close()));
  for (const { s } of [chat, off, stale]) {
    const out = start(s);
    assert.ok(out.hookSpecificOutput, 'the resume itself still answers');
    assert.equal(out.systemMessage, undefined);
  }
});
