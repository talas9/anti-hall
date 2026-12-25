'use strict';
// The handover order at the context point is shown whole in every form, Claude and Codex, with a 160 character handover path: what the
// agent must end with is never cut off, and the order never exceeds the message limit.
const assert = require('node:assert/strict');
const test = require('node:test');
const { config, guards, load } = require('./common/guard_logic.cjs');

const HOME = '/Users/somebody';
const FILE = ('/Users/somebody/Projects/' + 'a-long-workspace-name/'.repeat(8)).slice(0, 100) + '/.anti-hall/handovers/2030-01-01/';
const PATH = FILE + 's'.repeat(160 - FILE.length - '/HANDOVER-2.md'.length) + '/HANDOVER-2.md';
const LIMIT = config('guardkit.limits').order;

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
  const payload = { session_id: '01234567-89ab-cdef-0123-456789abcdef', ...(codex ? { turn_id: 't1' } : {}) };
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
        assert.ok(action.length <= LIMIT, `${action.length} units: ${action}`);
        // every rule of the order
        const skill = codex ? /anti-hall-handover \(\/skills\)/ : /\/anti-hall:handover/;
        for (const rule of [skill, /agent, wait or mail reading/, /YOURSELF/, / exactly \(Write\/Edit/, /no subagent or Bash heredoc/, /own repository or workspace only/,
          /every open task, agent and watcher \(id, job, how to check or restart\)/, /the exact next action/]) assert.match(action, rule);
      }
    });
  }
}
