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
    'ah-engine handovers clear', 'ah-engine handovers', 'ah-engine handovers donex', '/tmp/other/ah-engine handovers done x']) {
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
