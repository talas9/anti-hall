'use strict';
// The handover order at the context point is shown whole in every form, Claude and Codex, with a 160 character handover path: what the
// agent must end with is never cut off, and the order never exceeds the message limit.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { config, guards, load } = require('./common/guard_logic.cjs');
const { session } = require('../../tests/hooks/support/clear-host.js');

const HOME = '/Users/someone';
const ID = '01234567-89ab-cdef-0123-456789abcdef';
const FILE = ('/Users/someone/Projects/' + 'a-long-workspace-name/'.repeat(8)).slice(0, 100) + '/.anti-hall/handovers/2030-01-01/';
const PATH = FILE + 's'.repeat(160 - FILE.length - '/HANDOVER-2.md'.length) + '/HANDOVER-2.md';
const LIMIT = config('guardkit.limits').order;
// the Codex forms keep this much room for a longer path or line
const SPARE = 30;

// The visible action of the order for one surface: 'child', 'chat' (the engine clears), 'owner' (a terminal), 'orca' (an Orca chat only its
// owner can clear).
function order(surface, codex, via) {
  const ctx = guards({ env: { HOME } });
  Object.assign(ctx.ah, { log() {}, harness: { name: () => 'none' } });
  Object.assign(ctx.ah.settings, { num: (k) => config(k).default, numOverridden: () => null });
  load(ctx, 'lib/73-state.js');
  const s = config('ctxbudget.fresh_surfaces');
  Object.assign(ctx.cb, {
    surface: () => (surface === 'child' ? s.child : surface === 'owner' ? s.other : s.chat),
    canClear: () => surface === 'chat', orcaChat: () => surface === 'chat' || surface === 'orca', finishes: () => surface === 'child',
    ownChat: () => null, doneRole: () => 'primary',
  });
  const payload = { session_id: ID, ...(codex ? { turn_id: 't1' } : {}) };
  const out = ctx.cb.fire({ pct: 90, used: 180000, max: 200000 }, via, payload, { child: surface === 'child', pointTokens: 140000, pointVia: via }, PATH);
  return { out, line: ctx.text.plain(ctx.cb.clearLine(payload, PATH)) };
}

test('the test path is 160 characters', () => assert.equal(PATH.length, 160));

for (const codex of [false, true]) {
  for (const surface of ['owner', 'orca', 'child', 'chat']) {
    test(`${codex ? 'Codex' : 'Claude'}, ${surface}: the order ends whole`, () => {
      for (const via of [config('ctxbudget.ah_via_pct'), config('ctxbudget.ah_via_asked')]) {
        const { out, line } = order(surface, codex, via);
        if (surface === 'chat') {
          assert.match(out, /end your turn\. \(details: ~\/[^)]+\)$/, out);
          continue;
        }
        assert.doesNotMatch(out, /details:/, out);
        assert.ok(out.length - out.indexOf('start no new work') > 0, out);
        if (surface === 'child') {
          assert.ok(out.includes(PATH), out);
          assert.ok(out.endsWith('Do not compact or clear this session and do not start new scope here.'), out);
          continue;
        }
        // (stripping the line's icon leaves a double space)
        assert.ok(out.replace(/ +/g, ' ').endsWith(`(2) end your reply with exactly this line, once: ${line}`), out);
        const action = out.slice(out.indexOf('start no new work'));
        assert.ok(action.length <= LIMIT - (codex ? SPARE : 0), `${action.length} units: ${action}`);
        // every rule of the order
        const skill = codex ? /anti-hall-handover \(\/skills\)/ : /\/anti-hall:handover/;
        for (const rule of [skill, /agent, wait or mail reading/, /YOURSELF/, / exactly \(Write\/Edit/, /no subagent or Bash heredoc/, /own repo or workspace only/,
          /each open task, agent and watcher \(id, job, check\/restart\)/, /exact next action/]) assert.match(action, rule);
      }
    });
  }
}

// ---- the hard stop before the latest rotation point, on a session the engine cannot clear ----
// A session past its hard stop with the order given: what a refused call says. `tokens`: the reading.
function refusal(surface, codex, fn) {
  const sid = '01234567-89ab-cdef-0123-456789abcdef';
  const tokens = codex && surface === 'orca' ? 170000 : 450000;
  const s = session({
    sid, used: tokens, surface: surface === 'orca' ? 'chat' : 'terminal', child: surface === 'child',
    off: surface === 'orca' ? ['auto_rotate.set_enabled'] : [],
  });
  try {
    const dir = path.join(s.home, '.anti-hall', 'context-pct');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, sid + '.json'), JSON.stringify({ pct: tokens / 10000, usedTokens: tokens, maxTokens: 1000000, ts: s.now() }));
    const extra = codex ? { turn_id: 't1', model: 'gpt-5-codex' } : {};
    if (codex && surface === 'orca') {
      const rollout = path.join(s.root, 'rollout-lead.jsonl');
      const rows = [
        { type: 'session_meta', payload: { id: sid, source: 'vscode', originator: 'orca_desktop' } },
        { type: 'event_msg', payload: { type: 'token_count', info: { last_token_usage: { total_tokens: tokens }, model_context_window: 200000 } } },
      ];
      fs.writeFileSync(rollout, rows.map((r) => JSON.stringify(r)).join('\n') + '\n');
      extra.transcript_path = rollout;
    }
    s.pretool('WebSearch', { query: 'x' }, extra); // the order (Claude), so the next call meets the hard stop alone
    const v = s.pretool('WebSearch', { query: 'x' }, extra);
    assert.notEqual(v, 'allow', 'the hard stop is on');
    const reason = JSON.parse(JSON.parse(v).exact.out).reason;
    const details = path.join(s.home, '.anti-hall', 'block-details');
    fn({
      reason, action: reason.slice(reason.indexOf('Do instead: ') + 'Do instead: '.length),
      file: path.join(s.proj, '.anti-hall', 'handovers', new Date(s.now()).toISOString().slice(0, 10), sid, 'HANDOVER.md'),
      saved: fs.readdirSync(details).map((f) => fs.readFileSync(path.join(details, f), 'utf8')).join('\n'),
    });
  } finally { s.close(); }
}

for (const codex of [false, true]) {
  for (const surface of ['owner', 'orca', 'child']) {
    test(`${codex ? 'Codex' : 'Claude'}, ${surface}: the hard stop shows the save path and how to end`, () => refusal(surface, codex, ({ reason, action, file, saved }) => {
      assert.doesNotMatch(reason, /pause all actions/, 'before the latest rotation point');
      assert.match(action, /^start no new work\. /, reason);
      const times = action.split(file).length - 1;
      assert.ok(times >= 1, file + ' in ' + action);
      const units = action.length + times * Math.max(0, 160 - file.length);
      assert.ok(units <= LIMIT, `${units} units: ${action}`);
      assert.match(action, /details\b|\/block-details\//, action);
      if (surface === 'child') {
        assert.match(action, /run the done command .* mesh done --summary "handover: <path>" and stop\.$/, action);
      } else {
        const want = surface === 'orca' ? `send: Continue from the handover at ${file}` : `Handover saved: ${file}. Type /clear now: the work goes on from it.`;
        assert.ok(action.endsWith(want), want + ' ends ' + action);
        assert.match(action, /end your reply with exactly this line: +Handover saved: /);
      }
      // the longer list of what is allowed is in the details file
      assert.match(saved, /allowed now: reading \(Read, Grep, Glob\)/);
    }));
  }
}
