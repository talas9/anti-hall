'use strict';
// Leads only orchestrate, workers have their own context point (T-1256). The real check and the shipped defaults; only the host's own
// answers (harness, checkout lookup) are stand-ins. Every case runs with the entry point `orca`, the one older tests left out.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { guards, load, config } = require('./common/guard_logic.cjs');

const LEAD = 'aaaaaaaa-0000-4000-8000-00000000000a', OTHER = 'bbbbbbbb-0000-4000-8000-00000000000b';
const base = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'lead-work-')));
test.after(() => fs.rmSync(base, { recursive: true, force: true }));
const home = path.join(base, 'home'), repo = path.join(base, 'repo'), nested = path.join(repo, '.anti-hall/wt/app'), notes = path.join(repo, '.anti-hall/progress');
for (const d of [home, path.join(repo, '.git'), path.join(repo, 'src'), path.join(nested, '.git'), path.join(nested, 'lib'), notes, path.join(base, 'tool-results'), path.join(base, 'loose'), path.join(repo, '.agents/skills/x')]) fs.mkdirSync(d, { recursive: true });
const big = 'line of text\n'.repeat(3000);
for (const f of ['repo/src/a.js', 'repo/.anti-hall/wt/app/lib/b.dart', 'repo/.anti-hall/progress/job.md', 'repo/CLAUDE.md', 'repo/deploy.sh', 'repo/.agents/skills/x/SKILL.md', 'tool-results/x.txt', 'loose/out.log']) fs.writeFileSync(path.join(base, f), big);
fs.writeFileSync(path.join(repo, 'src/tiny.yaml'), 'a: 1\n');
fs.writeFileSync(path.join(base, 'loose/note.md'), 'short\n');

const meta = config('auto_rotate.codex_chat'), rollout = path.join(base, 'rollout.jsonl');
fs.writeFileSync(rollout, `${JSON.stringify({ type: 'session_meta', payload: { id: 'codex-thread', source: meta.source, originator: meta.originator } })}\n`);

// One Orca chat. `proof`: how it is known to lead ('' = not at all); `handle`: its terminal handle.
function chat({ id = LEAD, proof = 'start', handle = '', state = {}, settings = {}, entry = 'orca', codex = false, realSpawn = false, check = 'coordinator-work-guard.js' } = {}) {
  const env = { HOME: home, ...(!codex && { CLAUDE_CODE_ENTRYPOINT: entry }), ORCA_STRUCTURED_SESSION: '1', ORCA_AGENT_SESSION_ID: id, ...(handle && { ORCA_TERMINAL_HANDLE: handle }) };
  const c = load(guards({ state, env }), 'lib/73-state.js'), { ah } = c;
  const set = k => settings[k] ?? config(k).default;
  Object.assign(ah.settings, { enum: set, num: set, numStrict: set, bool: set, str: set });
  c.metrics = []; c.log = [];
  ah.metric = (n, l) => c.metrics.push([n, ...l]);
  c.locked = false;
  ah.state.lock = () => (c.locked ? null : 1);
  ah.state.unlock = () => {};
  ah.state.appendFile = (r, t) => c.log.push(JSON.parse(t));
  ah.harness = { name: () => 'orca', envIdentity: k => (k === config('auto_rotate.identity_field') ? id : handle || null) };
  ah.fs.lstat = p => { try { const s = fs.statSync(p); return { kind: s.isDirectory() ? 'dir' : 'file', size: s.size }; } catch { return null; } };
  ah.fs.readdir = () => null;
  ah.fs.sha256File = () => null;
  ah.fs.readText = p => { try { return fs.readFileSync(p, 'utf8'); } catch { return null; } };
  ah.repo = { context: d => { for (let x = d; x !== '/'; x = path.dirname(x)) if (fs.existsSync(path.join(x, '.git'))) return { toplevel: x }; return { toplevel: '' }; } };
  c.ahHost.shellSubstitutions = s => c.extractSubstitutionsJs(s);
  ah.fnv = () => '11111111';
  c.ho.repoRoot = () => repo;
  if (!realSpawn) c.sd.applies = () => null;
  c.ahHost.shellSplit = s => { const r = c.splitSegmentsDetailedJs(s); return [r.segments, r.delims]; };
  c.ahHost.log = () => {};
  ah.fs.blocked = () => false;
  c.ahHost.shellTokenize = s => c.tokenizeQuotedJs(s);
  for (const f of check === 'git.js' ? [check] : ['inc/shell-writes.js', 'inc/command-carveouts.js', 'command.js', check].filter((f, i, all) => all.indexOf(f) === i)) load(c, f);
  if (proof) c.leadRole.mark(id, 'lead', proof);
  const own = codex ? { session_id: 'codex-thread', transcript_path: rollout, turn_id: 'turn', model: 'gpt' } : { session_id: 's', transcript_path: '/chat.jsonl' };
  c.payload = (tool, input, extra) => ({ cwd: repo, hook_event_name: 'PreToolUse', tool_name: tool, tool_input: input, ...own, ...extra });
  c.call = (tool, input, extra) => c.decide(c.payload(tool, input, extra), {}, 'PreToolUse');
  c.sh = (command, extra) => c.call('Bash', { command }, extra);
  c.prompt = text => c.decide({ ...own, cwd: repo, hook_event_name: 'UserPromptSubmit', prompt: text }, {}, 'UserPromptSubmit');
  return c;
}
const reason = v => JSON.parse(v.exact.out).reason;
const stopped = (v, doing) => { assert.ok(v.exact, `expected a stop, got ${JSON.stringify(v)}`); assert.equal(v.exact.code, 2); if (doing) assert.match(reason(v), new RegExp(`does not ${doing}`)); };
const brief = (to, from = LEAD) => `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.\nYour coordinator's Orca session ID is: orca_session_id:${from}\nYour task ID is: task_1\nYour Orca session ID is: orca_session_id:${to}\n`;

const template = 'You are the SUB-ORCHESTRATOR for this workspace. You own exactly ONE matter,\nend-to-end. You are NOT the Primary.\n\nMATTER: x\nSCOPE: y\nDONE CONTRACT: z\n';

const WORK = [
  ['sed -n 1,200p src/a.js', 'read project files'], ['cd src && cat a.js', 'read project files'], ['F=src/a.js; sed -n 20,90p "$F"', 'read project files'],
  ['grep -rn token src', 'read project files'], ['rg token', 'read project files'], ['cat src/*.js | head -80', 'read project files'],
  [`tail -c 6000 ${base}/tool-results/x.txt`, 'read project files'], ['cat .anti-hall/wt/app/lib/b.dart', 'read project files'],
  ['git diff HEAD~3 -- src', 'read a diff'], ['git -C .anti-hall/wt/app show HEAD:lib/b.dart | sed -n 1,90p', 'read a diff'], ['gh pr diff 12', 'read a diff'], ['gh run view 9 --log-failed', 'read a diff'],
  ['gcloud logging read severity=ERROR --limit 50', 'query production'], ["python3 - <<'E'\nfrom google.cloud import firestore\nprint(1)\nE", 'query production'],
  ['firebase deploy --only functions', 'deploy'], ['timeout 300 npm test', 'run a build'], ['python3 -m pytest -q', 'run a build'], ['node --test', 'run a build'], ['bash deploy.sh', 'run a script'],
  ["python3 - <<'E'\np='src/a.js'\ns=open(p).read()\nE", 'run a script'], ['git commit -qm x', 'commit'], ['git push origin main | tail -1', 'commit'],
  ["sed -i '' s/a/b/ src/a.js", 'edit'], ['echo x > src/new.js', 'edit'], ["bash -c 'cat src/a.js'", 'read project files'], ['bash <<E\ncat src/a.js\nE', 'read project files'],
];
const FREE = [
  'date; uptime; git status --short; git log --oneline -5; git diff --stat HEAD~1', 'gh pr view 12 --json state; gh pr checks 12; gh pr merge 12 --squash', 'git fetch -q origin; git merge --ff-only origin/main',
  'git diff HEAD~1 | wc -l', 'git diff HEAD~1 -- src > /tmp/x.patch', 'git show HEAD:src/a.js | grep -m1 version', 'git grep -ln token -- src', 'head -3 src/a.js', 'grep -c token src/a.js', 'cat src/tiny.yaml',
  'cat .anti-hall/progress/job.md; cat CLAUDE.md', 'ps -ax | grep "a.js"', 'node --check src/a.js',
  'orca orchestration send --to x --subject s --body "please run npm test and read src/a.js; then git push"', "orca orchestration reply --id m --body 'cat src/a.js | grep x > y'",
  'orca orchestration worker-start --environment local --worktree current --agent claude --spec-file /j.md --json', 'bin/ws-spawn.sh --matter "x"',
  "cat >> .anti-hall/progress/job.md <<'E'\nread src/a.js, then `git diff` > src/b.js\nnpm test\nE", 'cat .agents/skills/x/SKILL.md', 'cat "$UNKNOWN/a.js"', 'rm -rf src/old', 'echo "unclosed',
  "cd .anti-hall/progress; cat > steps.sh <<'E'\n#!/bin/bash\nfirebase deploy --only x\nE\nbash -n steps.sh",
  "python3 - <<'E'\np='.anti-hall/progress/job.md'\nopen(p).read()\nE",
];

test('Orca worker-start keeps the lead check active without native agent tools on both hosts', () => {
  for (const codex of [true, false]) {
    const c = chat({ codex, realSpawn: true, settings: { 'spawn_ceiling.setting': false } });
    c.ah.request = { host: codex ? 'codex' : 'claude' };
    c.sd.spawnStop = () => null;
    const p = c.payload('Bash', { command: 'cat src/a.js' });
    assert.equal(c.sd.can_spawn(p, { sessionOnly: true }).allowed, true);
    p.available_tools = [];
    assert.equal(c.sd.can_spawn(p, { sessionOnly: true }).allowed, true);
    const msg = reason(c.sh('cat src/a.js', { available_tools: [] }));
    assert.match(msg, codex ? /orca orchestration worker-start .*--agent codex/ : /Explore.*haiku/);
    assert.doesNotMatch(msg, /AH-reader/);
    c.sd.spawnStop = () => ({ kind: 'usage' });
    assert.equal(c.sd.can_spawn(p).stop.kind, 'usage');
    assert.equal(c.sh('cat src/a.js'), 'allow');
    c.ah.harness.name = () => 'plain';
    assert.equal(c.sd.can_spawn(p).stop.kind, 'host');
    if (codex) {
      delete p.available_tools;
      assert.equal(c.sd.can_spawn(p).stop.kind, 'host');
    }
  }
  const off = chat({ codex: true, realSpawn: true, settings: { 'standdown.spawn_setting': 'off' } });
  assert.equal(off.sd.can_spawn(off.payload('Bash', {})).stop.kind, 'host');
});

test('a proven lead is stopped at hands-on work, with the way out in the message', () => {
  const c = chat();
  for (const [cmd, doing] of WORK) { const v = c.sh(cmd); try { stopped(v, doing); } catch (e) { e.message = `${cmd}: ${e.message}`; throw e; } }
  assert.match(reason(c.sh('cat src/a.js')), /Explore.*haiku[\s\S]*lead-work: <reason>/);
  assert.match(reason(c.sh('npm test')), /worker-start/);
});
test('a proven lead keeps status reads, mail, agent starts and its own notes', () => {
  const c = chat();
  for (const cmd of FREE) assert.equal(c.sh(cmd), 'allow', cmd);
});
test('the file tools are judged by what they open', () => {
  const c = chat();
  stopped(c.call('Read', { file_path: `${repo}/src/a.js` }), 'read project files');
  stopped(c.call('Read', { file_path: `${base}/tool-results/x.txt` }));
  stopped(c.call('Read', { file_path: `${base}/loose/out.log` }));
  stopped(c.call('Grep', { pattern: 'x', path: 'src' }));
  stopped(c.call('Edit', { file_path: `${repo}/src/a.js` }), 'edit');
  stopped(c.call('Write', { file_path: `${nested}/lib/new_test.dart` }), 'edit');
  for (const [t, i] of [['Read', { file_path: `${notes}/job.md` }], ['Read', { file_path: `${base}/loose/note.md` }], ['Read', { file_path: `${repo}/src/a.js`, limit: 3 }], ['Write', { file_path: `${notes}/new.md` }], ['Grep', { pattern: 'x', path: notes }], ['Agent', { prompt: 'read src/a.js' }]]) assert.equal(c.call(t, i), 'allow', JSON.stringify(i));
});
test('workers, subagents and chats without proof are never stopped', () => {
  const rows = { worker: chat({ id: OTHER, proof: 'start', handle: 'structworker_1' }), plain: chat({ id: OTHER, proof: '' }), terminal: chat({ id: OTHER, handle: 'term_1' }) };
  for (const [name, c] of Object.entries(rows)) for (const [cmd] of WORK) assert.equal(c.sh(cmd), 'allow', `${name}: ${cmd}`);
  const sub = chat();
  for (const [cmd] of WORK) assert.equal(sub.sh(cmd, { agent_id: 'a', agent_type: 'general-purpose' }), 'allow', cmd);
});
test('a dispatch brief proves both sides and a worker stays a worker', () => {
  const state = {}, w = chat({ id: OTHER, proof: '', state });
  w.prompt(brief(OTHER));
  assert.equal(w.sh('cat src/a.js'), 'allow');
  stopped(chat({ proof: '', state }).sh('cat src/a.js')); // the coordinator the brief names
  w.leadRole.mark(OTHER, 'lead', 'start'); // it starts a helper of its own
  assert.equal(w.sh('cat src/a.js'), 'allow');
});
test('a brief that is only quoted or meant for another chat proves nothing', () => {
  for (const text of [`Please look at this:\n${brief(LEAD)}`, brief(OTHER, 'cccccccc-0000-4000-8000-00000000000c'), 'You are a lane lead? I thought you only worked on the UI.',
    'You are the sub-orchestrator, right?', 'You are the SUB-ORCHESTRATOR for this workspace. You own exactly ONE matter, end-to-end. Is that so?', `He wrote: ${template}`]) {
    const c = chat({ proof: '' });
    c.prompt(text);
    assert.equal(c.sh('cat src/a.js'), 'allow', text.slice(0, 40));
  }
  const lane = chat({ proof: '' });
  lane.prompt(template);
  stopped(lane.sh('cat src/a.js'));
});
test('a reason covers one step and is logged', () => {
  const c = chat();
  assert.equal(c.sh(': "lead-work: two agents failed at this read"; cat src/a.js'), 'allow');
  stopped(c.sh('cat src/a.js'));
  assert.equal(c.sh(': "lead-work: the owner ordered this from me"'), 'allow');
  stopped(c.sh('cat src/a.js')); // a shell step carries its reason itself
  assert.equal(c.call('Read', { file_path: `${repo}/src/a.js` }), 'allow');
  stopped(c.call('Read', { file_path: `${repo}/src/a.js` }));
  assert.deepEqual(c.log.filter(l => l.event === 'lead-pass').map(l => l.reason), ['two agents failed at this read', 'the owner ordered this from me']);
  stopped(c.sh(': "lead-work: x"; cat src/a.js')); // no reason
  stopped(c.sh('echo "lead-work: because I want to"; cat src/a.js'));
});
test('the switch: warn lets the call through, off says nothing, stopped spawning stands down', () => {
  assert.match(JSON.parse(chat({ settings: { 'lead_work.mode': 'warn' } }).sh('cat src/a.js').advisory).hookSpecificOutput.additionalContext, /lead work/);
  assert.equal(chat({ settings: { 'lead_work.mode': 'off' } }).sh('cat src/a.js'), 'allow');
  const c = chat();
  c.sd.applies = () => ({});
  assert.equal(c.sh('cat src/a.js'), 'allow');
});
test('a proof of leading ends after its time', () => {
  const state = { [`.anti-hall/lead-role/${LEAD}.json`]: JSON.stringify({ lead: { via: 'start', at: Date.now() - config('lead_role.ttl_ms') - 1 } }) };
  assert.equal(chat({ proof: '', state }).sh('cat src/a.js'), 'allow');
});
test('the doctor rows for this guard hold, entry point orca included', () => {
  const state = {}, rows = config('doctor.selftests').filter(r => r.check === 'coordinator-work-guard');
  assert.ok(rows.length >= 6 && rows.every(r => r.env.includes('CLAUDE_CODE_ENTRYPOINT=orca')));
  for (const r of rows) {
    const env = Object.fromEntries(r.env.map(e => e.split('='))), c = chat({ id: env.ORCA_AGENT_SESSION_ID, handle: env.ORCA_TERMINAL_HANDLE, proof: '', state });
    const v = c.decide({ cwd: repo, hook_event_name: r.event, ...JSON.parse(r.payload) }, {}, r.event);
    assert.equal(v.exact ? 'block' : 'allow', r.want, r.ok);
  }
});
test('a worker has its own context point, a lead keeps the common one', () => {
  const settings = { 'ctxbudget.set_ah_max_tokens': 800000, 'ctxbudget.set_ah_ws_max_tokens': 800000, 'ctxbudget.set_ah_pct': 93 };
  const point = (o, child) => { const c = chat({ settings, ...o }); if (o.job) c.prompt(brief(OTHER)); c.cb.compactPoint = () => null; c.cb.codexPayload = () => false; return c.cb.fit(c.cb.resolveEffective(child), { max: 1000000, windowKnown: true }, {}).pointTokens; };
  const job = { id: OTHER, proof: '', handle: 'structworker_1', job: true };
  assert.equal(point(job, true), 400000);
  assert.equal(point(job, false), 400000);
  assert.equal(point({ ...job, handle: '' }, false), 400000);
  assert.equal(point({ ...job, job: false }, false), 800000); // a handle without a dispatch in hand is a doubt: the larger point
  assert.equal(point({}, false), 800000);
  assert.equal(point({}, true), 800000);
  assert.equal(point({ ...job, settings: { ...settings, 'ctxbudget.set_ah_worker_max_tokens': 0 } }, false), 800000);
});
test('a cleared worker is told it has one job, in every folder, and a lane lead that it leads', () => {
  const role = (o, child) => { const c = chat(o); if (o.job) c.prompt(brief(OTHER)); c.cb.pinChild(child); return c.cb.doneRole(); };
  for (const child of [true, false]) {
    assert.equal(role({ id: OTHER, proof: '', handle: 'structworker_1' }, child), 'teammate');
    assert.equal(role({ id: OTHER, proof: '', job: true }, child), 'teammate');
  }
  assert.equal(role({}, true), 'sub-orchestrator');
  assert.equal(role({}, false), 'primary');
  assert.doesNotMatch(config('auto_rotate.resume_prompts')['sub-orchestrator'], /report to your parent/);
});
test('a worker is told once about a long read, and never stopped', () => {
  const c = chat({ id: OTHER, proof: '', handle: 'structworker_1' }), said = new Set();
  c.prompt(brief(OTHER));
  c.ah.commit = () => {};
  c.adv.gate = (kind, sid, t) => !said.has(kind + sid + t) && !!said.add(kind + sid + t);
  const read = input => c.call('Read', { file_path: `${repo}/src/a.js`, ...input });
  assert.equal(read({ offset: 10, limit: 40 }), 'allow');
  assert.match(JSON.parse(read().advisory).hookSpecificOutput.additionalContext, /Explore.*haiku.*orca orchestration worker-start/);
  assert.equal(read(), 'allow');
  assert.equal(chat({ proof: '' }).call('Read', { file_path: `${repo}/src/a.js` }), 'allow');
});
// Model routing for one start; `log` takes what it writes to the trips log.
function route(type, model, description = 'List callers', { log = [], inherited = 'opus', prompt = 'Find where x is called in src and quote the lines.', settings = {} } = {}) {
  const c = load(guards({ env: { HOME: home } }), 'lib/73-state.js'), { ah } = c;
  ah.settings.enum = ah.settings.bool = k => settings[k] ?? config(k).default;
  ah.metric = () => {};
  load(c, 'model-routing.js');
  c.mrSpawnBan = () => false; c.mrHandover = () => null; c.mrInheritedTier = () => inherited;
  ah.state.appendFile = (r, t) => log.push(JSON.parse(t));
  c.mrRouted = v => v;
  c.ahHost.sha1 = s => s.length.toString(16);
  ah.state.prune = () => {};
  const v = c.decide({ session_id: 's', tool_name: 'Agent', tool_input: { subagent_type: type, description, prompt, ...(model && { model }) } });
  return v.exact?.code === 2 ? JSON.parse(v.exact.out).reason : 'allow';
}
test('a seat is held to its model by its type alone', () => {
  for (const [t, m] of [['anti-hall:AH-reader', 'opus'], ['anti-hall:AH-reader', 'sonnet'], ['anti-hall:AH-verifier', 'sonnet'], ['Explore', 'sonnet'], ['Explore', 'opus'], ['Explore', undefined]]) assert.match(route(t, m), /only reads/, `${t} ${m}`);
  for (const [t, m] of [['anti-hall:AH-reviewer', 'sonnet'], ['anti-hall:AH-critic', 'haiku'], ['anti-hall:AH-auditor', 'sonnet'], ['anti-hall:AH-investigator', 'haiku'], ['AH-reviewer', 'sonnet']]) assert.match(route(t, m), /does not run on/, `${t} ${m}`);
  for (const [t, m] of [['anti-hall:AH-reader', undefined], ['anti-hall:AH-reader', 'haiku'], ['Explore', 'haiku'], ['anti-hall:AH-verifier', undefined], ['anti-hall:AH-reviewer', undefined], ['anti-hall:AH-auditor', 'fable'], ['anti-hall:AH-investigator', undefined], ['anti-hall:AH-investigator', 'sonnet']]) assert.equal(route(t, m), 'allow', `${t} ${m}`);
  assert.equal(route('Explore', undefined, 'List callers', { inherited: 'haiku' }), 'allow');
  // no title and no brief changes what a seat may run on
  for (const d of ['Code review of PR 7', 'Find the root cause of the crash']) { assert.equal(route('Explore', 'haiku', d), 'allow'); assert.equal(route('anti-hall:AH-reader', undefined, d), 'allow'); assert.equal(route('anti-hall:AH-investigator', 'sonnet', d), 'allow'); }
});
test('no title stops another agent type', () => {
  for (const k of ['advisor.sw_review', 'advisor.sw_thinking']) assert.equal(config(k).default, false);
  for (const d of ['Review PR 12', 'Backend code review', 'Repair T-2 review findings', 'Code review repairs', 'Find the root cause of the crash']) for (const t of ['general-purpose', 'anti-hall:AH-worker', 'some-dev']) assert.equal(route(t, 'sonnet', d), 'allow', `${t} ${d}`);
});
test('a reason line at the top of the prompt lets one start pass and is logged, other words about models do not', () => {
  const log = [], line = 'lead-work: the owner chose Sonnet for this\nReview it.';
  for (const prompt of ['Do not use Sonnet for this review.', 'Use Sonnet for implementation and Opus for reviews.', 'Review it.\nlead-work: the owner chose Sonnet for this', 'lead-work: x\nReview it.']) assert.notEqual(route('anti-hall:AH-reviewer', 'sonnet', 'PR 12', { prompt, log }), 'allow', prompt);
  assert.deepEqual(log, []);
  for (const [t, m, d] of [['anti-hall:AH-reviewer', 'sonnet', 'PR 12'], ['anti-hall:AH-verifier', 'sonnet', 'Run the suite']]) assert.equal(route(t, m, d, { prompt: line, log }), 'allow', t);
  assert.deepEqual(log.map(l => [l.event, l.kind, l.target]), [['lead-pass', 'floor', 'anti-hall:AH-reviewer sonnet'], ['lead-pass', 'seat', 'anti-hall:AH-verifier sonnet']]);
});

// ---- the cases of the review, each on both hosts where it applies
const hosts = [['claude', false], ['codex', true]];
// What the three delegation checks say together: 'stop' when one of them refuses.
function chain(o, tool, input) {
  const answers = ['coordinator-work-guard.js', 'command.js', 'edit-guard.js'].map(file => {
    if (tool !== 'Bash' && file === 'command.js') return 'allow';
    if (tool === 'Bash' && file === 'edit-guard.js') return 'allow';
    const c = chat({ ...o, check: file, settings: { 'transcript_protect.sw': false } }); // a safety check with its own tests
    return c.decide(c.payload(tool, input), {}, 'PreToolUse');
  });
  return answers.some(v => v && (v.exact?.code === 2 || v.block || v.exact?.out?.includes('"deny"'))) ? 'stop' : 'allow';
}
test('the delegation checks agree on both hosts: one role decision', () => {
  const patch = { command: '*** Begin Patch\n*** Update File: src/a.js\n@@\n-line of text\n+x\n*** End Patch' };
  for (const [name, codex] of hosts) {
    const edit = () => (codex ? ['apply_patch', patch] : ['Edit', { file_path: `${repo}/src/a.js`, old_string: 'a', new_string: 'b' }]);
    assert.equal(chain({ codex }, 'Bash', { command: 'gh pr merge 12 --merge' }), 'allow', `${name}: merge`);
    assert.equal(chain({ codex }, 'Bash', { command: ': "lead-work: no workers available"; npm test' }), 'allow', `${name}: reason`);
    assert.equal(chain({ codex }, 'Bash', { command: 'npm test' }), 'stop', `${name}: lead`);
    assert.equal(chain({ codex }, ...edit()), 'stop', `${name}: edit`);
    for (const who of [{ id: OTHER, proof: '', handle: 'structworker_1' }, { id: OTHER, proof: '' }]) {
      assert.equal(chain({ codex, ...who }, 'Bash', { command: 'npm test' }), 'allow', `${name}: ${JSON.stringify(who)}`);
      assert.equal(chain({ codex, ...who }, ...edit()), 'allow', `${name}: edit ${JSON.stringify(who)}`);
    }
    const state = {};
    chat({ codex, state }).sh(': "lead-work: the owner ordered this from me"');
    assert.equal(chain({ codex, state }, ...edit()), 'allow', `${name}: a saved reason covers the edit in every check`);
  }
});
test('the force push block stays on for an Orca chat', () => {
  const c = chat({ codex: true, check: 'git.js' });
  const v = c.decide(c.payload('Bash', { command: 'git push --force origin main' }), {}, 'PreToolUse');
  assert.notEqual(v, 'allow');
});
test('the subagent entry point neither leads nor records a lead', () => {
  const sub = chat({ entry: 'agent_tool' });
  assert.equal(sub.sh('git diff'), 'allow');
  const state = {}, c = chat({ entry: 'agent_tool', proof: '', state });
  c.prompt(template);
  assert.deepEqual(state, {});
});
test('instructions inside mail, notes and comments are not run', () => {
  const py = 'python3 <<PY\nprint(open("src/a.js").read())\nPY\n';
  for (const [name, codex] of hosts) {
    const c = chat({ codex });
    for (const cmd of [`orca orchestration send --to x --type question --subject s --body 'Please run\n${py}thanks'`, `cat > .anti-hall/progress/n.md <<'E'\n${py}E`,
      `orca orchestration send --to x --subject s --body "$(cat <<'E'\n${py}E\n)"`, `cat >> .anti-hall/progress/n.md <<'E'\nbash <<X\nnpm test\nX\nE`]) assert.equal(c.sh(cmd), 'allow', `${name}: ${cmd}`);
    stopped(c.sh(py), 'run a script');
    stopped(c.sh(`cat <<'E' | python3 -\nopen("src/a.js")\nE`), 'run a script');
  }
});
test('one reason covers one step, and the log names tool, target and reason', () => {
  for (const [name, codex] of hosts) {
    const c = chat({ codex }), A = ': "lead-work: two agents failed at this"', B = ': "lead-work: the owner ordered the commit"';
    stopped(c.sh(`${A}; git diff && git commit -m hi`));
    assert.match(reason(c.sh(`${A}; git diff && git commit -m hi`)), /2 steps and 1 reasons/, name);
    assert.equal(c.sh(`${A}; git diff && ${B}; git commit -m hi`), 'allow');
    assert.equal(c.sh(`${A}; git diff | grep x`), 'allow'); // one pipeline is one step
    stopped(c.sh(`git diff && ${A}`)); // a reason after the work
    stopped(c.sh(`${A}; ${B}; git diff && git commit -m hi`)); // both stand in front of the first step
    stopped(c.sh(`${A}; echo x > src/a.js; echo x > src/a.js`)); // the same write twice is two steps
    const passed = c.log.filter(l => l.event === 'lead-pass');
    assert.deepEqual(passed.map(l => [l.kind, l.tool, l.claimed]), [['diff', 'Bash', true], ['git_write', 'Bash', true], ['diff', 'Bash', true]]);
    assert.ok(passed.every(l => l.target.startsWith('git ') && l.reason));
  }
});
test('a saved reason that cannot be claimed passes and is logged as such', () => {
  const A = ': "lead-work: two agents failed at this"', c = chat();
  c.sh(A); c.locked = true;
  const read = x => x.call('Read', { file_path: `${repo}/src/a.js` });
  assert.equal(read(c), 'allow');
  assert.equal(c.log.at(-1).claimed, false);
  c.locked = false;
  assert.equal(read(c), 'allow'); // one more, accepted
  stopped(read(c));
  const d = chat(); // the file cannot be removed: it is emptied instead
  d.ah.state.remove = () => false;
  d.sh(A);
  assert.equal(read(d), 'allow');
  stopped(read(d));
});
test('secrets are masked in the message and the log', () => {
  const c = chat();
  c.sh(': "lead-work: two agents failed at this"; gcloud logging read x --token=abcdefgh12345678');
  assert.doesNotMatch(JSON.stringify(c.log), /abcdefgh12345678/);
});
test('git flags free only what they really silence', () => {
  const c = chat();
  for (const cmd of ['git push --quiet origin dev', 'git commit -s -m ship', 'git commit -q -m x', 'git diff --exit-code', 'git diff --stat -p', 'git show -s -p HEAD', 'git log -p -3', 'git grep token -- src', 'git diff -- --stat']) stopped(c.sh(cmd));
  for (const cmd of ["git commit -m '--dry-run'", 'git show -q HEAD:src/a.js', 'git diff | sed -n -e 1p -e 1,200p']) stopped(c.sh(cmd));
  assert.equal(c.sh('git diff --output=/tmp/x.patch'), 'allow');
  for (const cmd of ['git push --dry-run origin dev', 'git commit --dry-run', 'git diff --quiet', 'git diff --stat', 'git show -s HEAD', 'git log --oneline -3', 'git grep -l token', 'git merge --abort', 'git rebase --abort']) assert.equal(c.sh(cmd), 'allow', cmd);
});
test('default builds and tests count, a version question does not', () => {
  const c = chat();
  for (const cmd of ['make', 'pytest', 'xcodebuild', 'tsc', 'cd src && make']) stopped(c.sh(cmd), 'run a build');
  for (const cmd of ['make --version', 'pytest --version', 'xcodebuild -version', 'flutter --version']) assert.equal(c.sh(cmd), 'allow', cmd);
});
test('code that writes a new project file is an edit', () => {
  const c = chat();
  for (const cmd of [`python3 -c "open('src/new.py','w').write('x')"`, "python3 - <<'E'\nopen('src/new.py', 'w').write('x')\nE", "python3 - <<'E'\nfrom pathlib import Path\nPath('src/new.py').write_text('x')\nE", `node -e "fs.writeFileSync('src/new.js', 'x')"`, `node -e "fs.writeFileSync('src/new.js','content')"`]) stopped(c.sh(cmd), 'edit');
  for (const cmd of [`python3 -c "open('.anti-hall/progress/new.md','w').write('x')"`, `python3 -c "open('no/such/new.py','w')"`, `python3 -c "open('/tmp/new.py','w')"`]) assert.equal(c.sh(cmd), 'allow', cmd);
});
test('a production tool is always stopped for a lead, and the reason line is the way through', () => {
  for (const [name, codex] of hosts) {
    const c = chat({ codex }), w = chat({ codex, id: OTHER, proof: '', handle: 'structworker_1' });
    for (const cmd of ['gcloud --project=prod logging read auth --limit 50', 'kubectl --context=prod get secret config -o yaml', 'psql --dbname=prod --command="SELECT count(*) FROM orders"', 'psql', "echo 'select 1' | psql", 'gcloud run services list', 'gcloud auth list',
      "gcloud logging read 'status' | wc -l", 'redis-cli get foo > /tmp/data', 'bq ls', 'firebase projects:list', 'curl -s https://x-abc.a.run.app/health', 'curl https://firestore.googleapis.com/v1/x -o /tmp/x']) {
      stopped(c.sh(cmd), 'query production');
      assert.equal(c.sh(`: "lead-work: two agents failed at this"; ${cmd}`), 'allow', `${name}: ${cmd}`);
      assert.equal(w.sh(cmd), 'allow', `${name} worker: ${cmd}`);
    }
    for (const cmd of ['curl -s http://localhost:8080/health', 'curl -sI https://example.com', 'which gcloud', 'grep -c gcloud .anti-hall/progress/job.md']) assert.equal(c.sh(cmd), 'allow', `${name}: ${cmd}`);
  }
});
test('production work inside a script file or behind a variable is seen', () => {
  const file = (name, text) => fs.writeFileSync(path.join(notes, name), text);
  file('index-create.sh', '#!/bin/bash\n# creates one index\nset -e\nlist() { gcloud firestore indexes composite list; }\nif [ "$1" != "--apply" ]; then echo dry; exit 0; fi\ngcloud firestore indexes composite create --collection-group=x\n');
  file('rule.py', 'import urllib.request\nurl = "https://api.cloudflare.com/client/v4/zones/z/rulesets"\nurllib.request.urlopen(url)\n');
  file('call.py', 'import subprocess\nsubprocess.run(["gcloud", "run", "services", "list"])\n');
  file('tidy.sh', '#!/bin/bash\n# gcloud is not used here\necho "run gcloud yourself"\ndate > .anti-hall/progress/stamp\n');
  for (const [name, codex] of hosts) {
    const c = chat({ codex });
    for (const cmd of [`bash ${notes}/index-create.sh --apply`, 'bash .anti-hall/progress/index-create.sh', 'ACCOUNT=a@example.com bash .anti-hall/progress/index-create.sh --apply', '.anti-hall/progress/index-create.sh', 'python3 .anti-hall/progress/rule.py', 'python3 .anti-hall/progress/call.py',
      'T=$(gcloud auth print-access-token)', 'U="https://firestore.googleapis.com/v1/projects/p"\ncurl -s -X POST "$U/databases/d/collectionGroups/x/indexes" -d @/tmp/i.json', 'curl -X PUT https://api.cloudflare.com/client/v4/zones/z/rulesets/r --data @/tmp/r.json', 'cf rulesets update r', 'firebase deploy --only firestore:indexes', 'wrangler deploy']) {
      const v = c.sh(cmd); assert.ok(v.exact, `not stopped: ${cmd}`); assert.match(reason(v), /query production|deploy/, `${name}: ${cmd}`);
      assert.equal(chat({ codex, id: OTHER, proof: '', handle: 'structworker_1' }).sh(cmd), 'allow', cmd);
    }
    for (const cmd of ['bash .anti-hall/progress/tidy.sh', 'bash -n .anti-hall/progress/index-create.sh', 'cat .anti-hall/progress/index-create.sh', 'python3 .anti-hall/progress/none.py']) assert.equal(c.sh(cmd), 'allow', `${name}: ${cmd}`);
  }
});
test('output that is cut frees a diff or a read, never a query', () => {
  const c = chat();
  for (const cmd of ['gcloud logging read x > /tmp/prod.log', 'gcloud logging read x | wc -l', 'bq query "select 1" | head -1', 'git diff | sed 1p', 'sed 1p src/a.js']) stopped(c.sh(cmd));
  for (const cmd of [ 'git diff | sed -n 1p', 'sed -n 2,4p src/a.js', 'git diff > /tmp/x.patch']) assert.equal(c.sh(cmd), 'allow', cmd);
});
test('a worker stays a worker until it is made a lead, and a doubt keeps the common limits', () => {
  for (const [name, codex] of hosts) {
    const state = {}, c = chat({ id: OTHER, proof: '', state, codex });
    c.prompt(brief(OTHER));
    assert.equal(c.leadRole.worker(), true, name);
    c.leadRole.mark(OTHER, 'lead', 'start');
    assert.equal(c.sh('git diff'), 'allow'); // both proofs stand: no stop
    const later = JSON.parse(state[`.anti-hall/lead-role/${OTHER}.json`]);
    later.lead.at = later.worker.at + 1;
    state[`.anti-hall/lead-role/${OTHER}.json`] = JSON.stringify(later);
    assert.equal(c.leadRole.worker(), false); // and the larger context point
    const post = load(chat({ id: OTHER, proof: '', state, codex }), 'tab-open-record.js');
    for (const cmd of ['true || orca orchestration send --type worker_done --subject x', 'orca orchestration send --type worker_done --help', "git status; orca orchestration send --from x --type worker_done --subject 'done' --outcome succeeded"]) post.decide({ ...post.payload('Bash', { command: cmd }), hook_event_name: 'PostToolUse', tool_response: { stdout: '' } });
    assert.equal(c.sh('git diff'), 'allow'); // no command text ends the dispatch
    c.prompt(template);
    stopped(c.sh('git diff')); // a lead's assignment does
  }
});
test('a command that goes on over several lines is read as one', () => {
  const c = chat();
  assert.equal(c.sh("N=.anti-hall/progress/job.md\nsed -i '' -e 's/a/b/' \\\n -e 's/c/d/' \\\n \"$N\""), 'allow');
  stopped(c.sh("sed -i '' -e 's/a/b/' \\\n src/a.js"), 'edit');
});
