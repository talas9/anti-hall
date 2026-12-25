'use strict';
// T-1191: a helper's wait inside one foreground call is one turn. It passes when it surely ends; a background, detached, endless or too long
// wait and a background build stay stopped.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { config, guards, load } = require('./common/guard_logic.cjs');

const context = load(guards(), 'queued-wait-guard.js');
const MIN = 60000;
function judge(command, input = {}, who = { agent_id: 'a1', agent_type: 'anti-hall:AH-deployer' }) {
  const r = context.decide({ tool_name: 'Bash', hook_event_name: 'PreToolUse', ...who, tool_input: { command, ...input } });
  return r === 'allow' ? '' : r.exact.err;
}
const passes = (command, input) => assert.equal(judge(command, input), '', command);
const stopped = (command, input) => assert.match(judge(command, input), /waiting check/, `${command} ${JSON.stringify(input ?? {})}`);

test('a foreground sleep of up to one wait part passes', () => {
  const max = config('cache_wait.split_s');
  for (const c of ['sleep 60', `sleep ${max}`, 'sleep 200; tail -5 /tmp/deploy.log', 'date; sleep 1m 30; date']) passes(c);
  for (const c of [`sleep ${max + 1}`, 'sleep 600', 'sleep $N', 'sleep infinity']) stopped(c);
});

test("a poll loop passes when the call's own timeout ends it", () => {
  const loops = ['for i in $(seq 1 22); do grep -q "^EXIT" /tmp/d.log && break; sleep 10; done; tail -3 /tmp/d.log', 'until [ -f /tmp/done ]; do sleep 20; done', 'while true; do sleep $N; done'];
  for (const c of loops) { passes(c, { timeout: 4 * MIN }); passes(c, { timeout: 10 * MIN }); stopped(c); stopped(c, { timeout: 11 * MIN }); stopped(c, { timeout: 0 }); stopped(c, { timeout: '240000' }); }
});

test('background and detached waits stay stopped, whatever timeout the call has', () => {
  for (const c of ['sleep 60', 'until [ -f /tmp/done ]; do sleep 20; done']) stopped(c, { run_in_background: true, timeout: 4 * MIN });
  for (const c of ['sleep 200 &', '( sleep 200 ) &', '{ sleep 200; } & echo', '( while true; do sleep 60; done ) &', 'nohup sleep 200', "bash -c 'sleep 200 &'", 'while true; do sleep 60; done & wait']) stopped(c, { timeout: 4 * MIN });
});

test('a background build stays stopped', () => {
  for (const c of ['cargo test', 'flutter test test/a_test.dart > /tmp/a.log 2>&1']) stopped(c, { run_in_background: true, timeout: 60 * MIN });
});

test('a wait written into a file or a message is no wait; one fed to a shell is', () => {
  passes("cat > /tmp/w.py <<'E'\ntext = '''\nwhile true; do sleep 60; done\n'''\nE\necho ok");
  passes("cat > /tmp/w.sh <<'E'\nx=\"it's\nuntil [ -f f ]; do sleep 60; done\nE");
  stopped("bash <<'E'\nuntil [ -f f ]; do sleep 60; done\nE");
});

test('the advice is a wait this check allows', () => {
  const said = judge('sleep 600'), form = /instead: (timeout .*?) or SendMessage/.exec(said);
  assert.ok(form, said);
  passes(form[1]);
  assert.match(said, /SendMessage lead/);
});

test('the main session is not judged', () => assert.equal(judge('sleep 600', {}, {}), ''));
