'use strict';
// The snapshot line of a resume that does not inject a handover: beside another session's handover ("reference only") it orders nothing;
// beside this session's own handover that work has overtaken, a newer snapshot is still ordered read.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const { after } = test;
const { guards, load } = require('./common/guard_logic.cjs');

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'resume-snap-'));
after(() => fs.rmSync(root, { recursive: true, force: true }));

// The resume text of session `sid` in a project holding a handover of `writer` and, `age` ms after it, a snapshot of `sid`.
// `late`: how long after the resume that `seen` records the handover was last written.
function resume(sid, writer, age, seen, late = 0) {
  const proj = fs.mkdtempSync(path.join(root, 'p-'));
  const put = (session, name, ms) => {
    const file = path.join(proj, '.anti-hall', 'handovers', '2030-01-01', session, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, '# Handover\n\n## Next action\n\nGo on.\n');
    fs.utimesSync(file, new Date(ms), new Date(ms));
    return file;
  };
  const then = Date.now() - 3600000;
  const handover = put(writer, 'HANDOVER.md', then), snapshot = put(sid, 'PRECOMPACT-1.md', then + age);
  const state = seen === undefined ? {} : { [`.anti-hall/handover-resume-state-${sid}.json`]: JSON.stringify({ handoverFile: seen === true ? handover : seen, ts: then - late }) };
  const ctx = guards({ env: { HOME: root }, state });
  const at = (p) => { try { return fs.statSync(p); } catch { return null; } };
  Object.assign(ctx.ah, { log() {}, exec: () => null, harness: { name: () => 'none' } });
  Object.assign(ctx.ah.path, { join: (...a) => path.join(...a) });
  Object.assign(ctx.ah.fs, {
    readdir: (p) => { try { return fs.readdirSync(p); } catch { return null; } },
    isFile: (p) => !!at(p) && at(p).isFile(), mtimeMs: (p) => (at(p) ? Math.floor(at(p).mtimeMs) : null), readText: () => null,
  });
  load(load(ctx, 'lib/73-state.js'), 'handover-resume.js');
  ctx.ho.repoRoot = () => proj;
  const out = ctx.decide({ session_id: sid, cwd: proj, source: 'compact' });
  const text = JSON.parse(out.advisory).hookSpecificOutput.additionalContext;
  assert.ok(text.includes(handover) && text.includes('reference only') && text.includes(snapshot), text);
  return seen === undefined ? text.slice(text.indexOf('Pre-compaction snapshot')) : text;
}
const ordered = /read this snapshot|catch up|open it only if the handover/;

test("another session's handover: the snapshot line agrees with reference only, newer or older", () => {
  for (const age of [60000, -60000]) {
    const line = resume('sess-me', 'sess-other', age);
    assert.match(line, /^Pre-compaction snapshot of this session: /);
    assert.match(line, /Reference only: it matters only if this session continues the work it describes\.$/);
    assert.doesNotMatch(line, ordered);
  }
});

test("this session's own overtaken handover: a newer snapshot is still ordered read", () => {
  assert.match(resume('sess-me', 'sess-me', 60000), /newer than the handover.*read this snapshot right after the handover/);
});

test('a handover this session already resumed from is named as such, not as another session, and is not fresh', () => {
  const text = resume('sess-me', 'sess-other', -60000, true);
  assert.match(text, /this session started from it; work has gone on since, reference only\./);
  assert.doesNotMatch(text, /stale\/other session|## Next action/);
  assert.match(resume('sess-me', 'sess-other', -60000, '/elsewhere/HANDOVER.md'), /stale\/other session, reference only/);
  assert.match(resume('sess-me', 'sess-other', -60000, true, 1000), /stale\/other session, reference only/, 'rewritten since this session read it');
});
