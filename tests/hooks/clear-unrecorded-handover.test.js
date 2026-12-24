'use strict';
// A clear asked for right after a handover was written, before its done signal, takes that handover; work after it still makes it stale.
const assert = require('node:assert/strict');
const test = require('node:test');
const { session } = require('./support/clear-host.js');

function run(opts, fn) {
  const s = session(opts);
  try { fn(s); } finally { s.close(); }
}
// the steps a real session took between the handover and the request: the index row, the progress note and an engine status call
const bookkeeping = (s) => s.tool(`cd ${s.proj}; echo '- row' >> .anti-hall/handovers/INDEX.md; printf '\\n## 05:50\\n- x\\n' >> .anti-hall/progress/2026-12-23/${s.sid}.md; `
  + 'wc -l .anti-hall/handovers/2026-12-23/*/*.md; ~/.anti-hall/ah-engine/bin/ah-engine status --json | python3 -c "\nimport sys,json\nprint(json.load(sys.stdin))"');
const written = (s, name, body) => { s.advance(5000); const f = s.handover(name, body); s.work('.anti-hall/handovers/x/state.md'); s.advance(5000); return f; };

test('a complete handover nothing but bookkeeping followed is reused without a done record', () => run({}, (s) => {
  const file = written(s);
  bookkeeping(s);
  const c = s.cli(['clear', '--role', 'primary']);
  assert.match(c.out, /complete and current/, c.out);
  assert.ok(c.out.includes(file), c.out);
  s.advance(1000);
  s.stop();
  assert.equal(s.request().handover, file);
}));

test('the typed words take it too', () => run({}, (s) => {
  written(s);
  assert.match(s.prompt('clear session'), /handover is current/);
}));

test('real work after the handover, or an unfinished one, still asks for a new handover', () => {
  run({}, (s) => {
    written(s);
    s.work();
    assert.doesNotMatch(s.cli(['clear']).out, /complete and current/);
    s.stop();
    assert.equal(s.request(), null);
  });
  run({}, (s) => {
    written(s);
    s.tool(`cd ${s.proj}; echo x > src.js`);
    assert.doesNotMatch(s.cli(['clear']).out, /complete and current/);
  });
  run({}, (s) => {
    written(s);
    written(s, 'HANDOVER-2.md', '# Handover\n');
    assert.doesNotMatch(s.cli(['clear']).out, /complete and current/);
  });
});

test('a handover older than the read window is not taken on its own word', () => run({ overlay: { 'ctxbudget.tail_bytes': 2000 } }, (s) => {
  // the stand-in reads whole files, so the window is cut here
  written(s);
  s.advance(5000);
  const fs = require('node:fs');
  const tp = s.payload().transcript_path;
  s.tool('ls');
  fs.writeFileSync(tp, fs.readFileSync(tp, 'utf8').trim().split('\n').slice(-1)[0] + '\n');
  assert.doesNotMatch(s.cli(['clear']).out, /complete and current/);
}));

test('a Codex shell leaves it to the Stop check, which takes the unrecorded handover', () => run({ env: { CODEX_THREAD_ID: 'sess-1' }, codexVerb: true }, (s) => {
  const file = written(s);
  bookkeeping(s);
  assert.match(s.cli(['clear']).out, /The clear is noted/);
  assert.equal(s.stop().nag, '');
  assert.equal(s.request().handover, file);
}));
