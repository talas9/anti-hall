'use strict';
// The context hard stop must let through the command that asks for the clear: `handovers done`, in every spelling of the engine
// binary, alone. Nothing chained with it, no other verb.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { session, base } = require('./support/clear-host.js');

// A session past its hard stop: a stored reading at `used` tokens, the order already given.
function stopped(opts, fn) {
  const s = session({ used: 960000, ...opts });
  try {
    const dir = path.join(s.home, '.anti-hall', 'context-pct');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, s.sid + '.json'), JSON.stringify({ pct: 96, usedTokens: opts.used || 960000, maxTokens: 1000000, ts: s.now() }));
    s.pretool('Bash', { command: 'make' });
    assert.notEqual(s.pretool('Bash', { command: 'make' }), 'allow', 'the hard stop is on');
    fn(s);
  } finally { s.close(); }
}
const bins = (s) => {
  const full = s.home + '/.anti-hall/ah-engine/bin/ah-engine';
  return [full, "'" + full + "'", '"' + full + '"', '~/.anti-hall/ah-engine/bin/ah-engine', '$HOME/.anti-hall/ah-engine/bin/ah-engine', 'ah-engine'];
};
const ask = (s, command) => s.pretool('Bash', { command });

test('past the hard stop the done command passes in every spelling of the binary', () => {
  for (const child of [false, true]) {
    stopped({ child }, (s) => {
      const file = s.handover();
      for (const bin of bins(s)) {
        assert.equal(ask(s, bin + ' handovers done ' + file + ' --role primary'), 'allow', bin);
        assert.equal(ask(s, bin + ' handovers done ' + file), 'allow', bin);
      }
    });
  }
});

test('chained, redirected, substituted or another verb is still refused', () => stopped({}, (s) => {
  const done = 'ah-engine handovers done ' + s.handover();
  for (const command of [done + ' && make', done + '; make', done + ' | cat', done + ' > x', done + ' $(make)', 'make && ' + done,
    'ah-engine handovers','ah-engine handovers donex', '/tmp/other/ah-engine handovers done x']) {
    assert.notEqual(ask(s, command), 'allow', command);
  }
}));

test('with the done signal off the command is refused', () => stopped({ off: ['auto_rotate.set_done'] }, (s) => {
  const file = s.handover();
  for (const bin of bins(s)) assert.notEqual(ask(s, bin + ' handovers done ' + file), 'allow', bin);
}));

test('a child past the hard stop may give its done command in every spelling, alone', () => stopped({ child: true }, (s) => {
  for (const bin of bins(s)) assert.equal(ask(s, bin + " mesh done 'finished'"), 'allow', bin);
  const done = "ah-engine mesh done 'finished'";
  for (const command of [done + ' && make', done + '; make', done + ' | cat', done + ' > x', done + ' $(make)', 'make && ' + done,
    'ah-engine mesh donex', 'ah-engine mesh spawn x', '/tmp/other/ah-engine mesh done x']) {
    assert.notEqual(ask(s, command), 'allow', command);
  }
}));

test('a Codex session still needs its own handover, in every spelling', () => stopped({ surface: 'terminal' }, (s) => {
  const own = s.handover();
  const codex = (command) => s.pretool('Bash', { command }, { turn_id: 't1', model: 'gpt-5-codex' });
  for (const bin of ['ah-engine', '~/.anti-hall/ah-engine/bin/ah-engine']) {
    assert.notEqual(codex(bin + ' handovers done /tmp/not-mine.md --role primary'), 'allow', bin);
    assert.equal(codex(bin + ' handovers done ' + own + ' --role primary'), 'allow', bin);
  }
}));

// ---- T-1217: asking for the clear itself ----
const VERB = 'handovers ' + base['auto_rotate.clear_verb'];

test('a session past its hard stop may ask for its own clear, in every spelling, alone', () => {
  // 450K: past the hard stop; 960K: past the latest rotation point too
  for (const used of [450000, 960000]) {
    for (const off of [[], ['auto_rotate.set_done']]) {
      stopped({ used, off }, (s) => {
        for (const bin of bins(s)) assert.equal(ask(s, bin + ' ' + VERB), 'allow', used + ' ' + bin);
        const clear = 'ah-engine ' + VERB;
        for (const command of [clear + ' && make', clear + '; make', clear + ' | cat', clear + ' > x', clear + ' $(make)', 'make && ' + clear,
          clear + ' --cancel', clear + 'x', '/tmp/other/' + clear]) {
          assert.notEqual(ask(s, command), 'allow', command);
        }
      });
    }
  }
});

test('a Codex session past its hard stop may ask for its clear too', () => stopped({ surface: 'terminal' }, (s) => {
  const codex = (command) => s.pretool('Bash', { command }, { turn_id: 't1', model: 'gpt-5-codex' });
  for (const bin of bins(s)) assert.equal(codex(bin + ' ' + VERB), 'allow', bin);
  assert.notEqual(codex('ah-engine ' + VERB + ' --cancel'), 'allow');
}));

test('a subagent at its point may not ask for the clear of its parent', () => stopped({}, (s) => {
  const file = path.join(s.home, '.anti-hall', 'auto-handover', 'a1b2c3' + base['ctxbudget.agent_state_ext']);
  fs.writeFileSync(file, JSON.stringify({ at: s.now(), used: 500000, point: 400000, order: true, good: s.now() }));
  const sub = (command) => s.pretool('Bash', { command }, { agent_id: 'a1b2c3', agent_type: 'general-purpose' });
  assert.equal(sub('git status'), 'allow');
  assert.notEqual(sub('ah-engine ' + VERB), 'allow');
}));

test('a clear asked for past the hard stop holds for the asked wait of 2 minutes', () => stopped({ used: 450000 }, (s) => {
  const agent = { id: 'ag1', type: 'subagent', description: 'build it' };
  s.advance(5000);
  s.cli(['done', s.handover(), '--role', 'primary']);
  assert.equal(s.cli([base['auto_rotate.clear_verb']]).code, 0);
  s.stop({ background_tasks: [agent] });
  s.stop({ background_tasks: [agent] });
  assert.equal(s.request().notBefore, s.request().askedAt + base['auto_rotate.agent_wait_asked_ms']);
}));

test('the outer exec form of Codex takes the same request, alone', () => stopped({ surface: 'terminal' }, (s) => {
  const outer = (command, extra = '') => s.pretool('exec', { input: 'text(await tools.exec_command({cmd:' + JSON.stringify(command) + extra + '}))' }, { turn_id: 't1', model: 'gpt-5-codex' });
  for (const bin of bins(s)) assert.equal(outer(bin + ' ' + VERB), 'allow', bin);
  assert.equal(outer('ah-engine handovers done ' + s.handover() + ' --role primary'), 'allow');
  const clear = 'ah-engine ' + VERB;
  for (const command of [clear + ' --cancel', clear + ' && make', clear + '; make', clear + ' | cat', clear + ' $(make)', clear + 'x', 'make']) {
    assert.notEqual(outer(command), 'allow', command);
  }
  const two = 'await tools.exec_command({cmd:' + JSON.stringify(clear) + '}); await tools.exec_command({cmd:"make"})';
  assert.notEqual(s.pretool('exec', { input: two }, { turn_id: 't1', model: 'gpt-5-codex' }), 'allow');
}));
