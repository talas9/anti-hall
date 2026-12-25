'use strict';
// A heredoc body that is only text (a state file, a python program's variables) is not judged as commands; a body something runs still is.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const host = require('../../tests/hooks/support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
const subs = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
const ahHost = new Proxy({}, { get: (_t, k) => (k === 'shellSubstitutions' ? subs : () => null) });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => '/Users/x', metric() {}, unable() {}, log() {},
});

const judged = (cmd) => ctx.laneWaste.commandsRun(cmd, 0).map((c) => c.words.join(' '));
const has = (cmd, want) => judged(cmd).includes(want);
const doc = (opener, body, tail = '', q = "'EOF'") => `${opener} <<${q}\n${body}\nEOF\n${tail}`;

test('text in a heredoc is not a command', () => {
  for (const [cmd, text] of [
    [doc('cat > notes.md', 'make test'), 'make test'],
    [doc('cat >> /tmp/state.md', 'make test', 'git status'), 'make test'],
    [doc('python3 -', 'rg = "/Users/x"'), 'rg = /Users/x'],
    [doc('cd /tmp && python3 -I -', 'rg = "/Users/x"'), 'rg = /Users/x'],
    [doc('cat > f 2>&1', 'make test'), 'make test'],
    [doc('git commit -m "$(cat', 'make test', ')"'), 'make test'],
    [doc('cat > a | cat', 'make test'), 'make test'],
    [doc('cat > notes.md', 'make test', '', 'EOF'), 'make test'],
    [doc('git -C . commit -F -', 'make test'), 'make test'],
    [doc('python3 - .', 'make test'), 'make test'],
    [doc('cat > x.sh', 'make test', 'cat x.sh\ngrep -c a x.sh'), 'make test'],
  ]) assert.ok(!has(cmd, text), cmd + ' -> ' + JSON.stringify(judged(cmd)));
});

test('a heredoc body that runs is still judged', () => {
  const b = 'make test';
  for (const cmd of [
    doc('bash', b), doc('bash -s', b), doc('sh 2>&1', b), doc('timeout 60 bash', b), doc('source /dev/stdin', b), doc('. /dev/stdin', b), doc('ssh host', b),
    doc('cat > x.sh', b, 'bash x.sh'), doc('cat > /tmp/x.sh', b, 'chmod +x /tmp/x.sh && /tmp/x.sh'), doc('cat > x.sh', b, './x.sh'), doc('tee x.sh', b, '. ./x.sh'),
    `cat <<EOF | sh\n${b}\nEOF\n`, `cat <<'EOF'|bash\n${b}\nEOF\n`, `cat <<'EOF' | tee log | sh\n${b}\nEOF\n`, `cat <<'EOF' > >(sh)\n${b}\nEOF\n`,
    `cat <<'EOF' |\n${b}\nEOF\nsh\n`, `(\ncat <<'EOF'\n${b}\nEOF\n) | sh`, `(cat <<'EOF') | sh\n${b}\nEOF\n`, `{ cat <<'EOF'; } | sh\n${b}\nEOF\n`,
    doc('(bash)', b),
    `cat > f <<EOF\n$(${b})\nEOF\n`,
    doc('cat > f', 'text', b),
    doc('bash', doc('cat > f', 'text', b)),
  ]) assert.ok(has(cmd, b), cmd + ' -> ' + JSON.stringify(judged(cmd)));
});

test('a substitution a shell evaluates is left exactly as before', () => {
  for (const cmd of [doc('eval "$(cat', 'make test', ')"'), doc('bash -c "$(cat', 'make test', ')"')]) assert.equal(ctx.roles.heredocJudged(cmd, 0), cmd);
});

test('text inside a script a heredoc runs stays text, and the order of its commands is kept', () => {
  assert.ok(!has(doc('bash', doc('cat > f', 'make test').replace(/EOF/g, 'IN')), 'make test'));
  assert.equal(judged(`cd /a\n${doc('bash', 'ls')}cd /b\n`).filter((w) => /^(cd|ls)/.test(w)).join(), ['cd /a', 'ls', 'cd /b'].join());
});

// each guard's real decide() over the same lib files, as a subagent in a home the test names
function guard(file) {
  const g = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
  const off = (k) => get(k).default !== false;
  Object.assign(g.ah, {
    cfg: get, cfgNum: (k) => Number(get(k)), cfgGen: () => 1, re: host.re, home: () => '/Users/x', metric() {}, unable() {}, log() {}, advisory() {},
    env: { get: () => null },
    settings: { bool: off, skipped: () => false, enum: (k) => get(k).default, str: (k) => get(k).default, num: (k) => get(k).default, numStrict: (k) => get(k).default },
    state: { writeAtomic: () => true, readText: () => null },
  });
  g.spawn.osHome = () => '/Users/x';
  require('node:vm').runInContext(host.read(file).replace("'use strict';", ''), g);
  return g;
}
const call = (command) => ({ hook_event_name: 'PreToolUse', tool_name: 'Bash', agent_id: 'a1', session_id: 's', cwd: '/Users/x/p', tool_input: { command } });

test('wide search: text in a python heredoc passes, a search a shell heredoc runs is stopped', () => {
  const g = guard('wide-search-guard.js'), ok = (c) => g.decide(call(c), {}) === 'allow';
  assert.ok(ok(doc('python3 -', 'rg = "/Users/x"')));
  assert.ok(!ok(doc('bash', 'rg x /Users/x')));
  assert.ok(!ok(doc('cat > f', 'text', 'rg x /Users/x')));
});

test('lane test run: text in a written file passes, a run is stopped', () => {
  const g = guard('lane-test-guard.js'), ok = (c) => g.decide(call(c), {}) === 'allow';
  assert.ok(ok(doc('cat > f', 'make test')));
  for (const c of [`cat <<EOF | sh\nmake test\nEOF\n`, `cat > f <<EOF\n$(make test)\nEOF\n`, doc('cat > f', 'text', 'make test'), doc('cat > x.sh', 'make test', 'sh x.sh')]) assert.ok(!ok(c), c);
});

test('long wait: text in a written file passes, a sleep that runs is stopped', () => {
  const g = guard('cache-ttl-wait-guard.js'), waits = (c) => g.cwBash({ command: c }, 240) !== null;
  assert.ok(!waits(doc('cat > f', 'sleep 900')));
  assert.ok(waits(doc('bash', 'sleep 900')));
  assert.ok(waits(doc('cat > f', 'text', 'sleep 900')));
});

const runs = (cmd) => assert.ok(has(cmd, 'make test'), cmd + ' -> ' + JSON.stringify(judged(cmd)));
const text = (cmd) => assert.ok(!has(cmd, 'make test'), cmd + ' -> ' + JSON.stringify(judged(cmd)));

test('a written file runs only as the program or the script operand of what follows', () => {
  const note = (tail, file = 'notes.md') => doc(`cat > ${file}`, 'make test', tail);
  for (const tail of [
    'bash $X', 'bash s.sh $ARG', 'bash y.sh > $LOG', 'bash y.sh 2> notes.md', 'zsh -lc "cd $D && ls"', 'source $NVM', 'bash lint.sh docs/notes.md',
    'bash -o pipefail lint.sh notes.md', 'ssh h cat notes.md', 'ssh -p 22 h cat notes.md', 'for f in a b; do bash "$f"; done',
  ]) text(note(tail));
  for (const cmd of [
    doc('cat > /tmp/d/x.sh', 'make test', 'F=/tmp/d/x.sh; bash $F'), doc('cat > /tmp/d/x.sh', 'make test', 'F=/tmp/d/x.sh; $F'),
    doc('cat > /tmp/d/x.sh', 'make test', 'cd /tmp/d && bash x.sh'), doc('cat > /tmp/d/x.sh', 'make test', 'bash -c "bash /tmp/d/x.sh"'),
    `F=/tmp/d/x.sh\n${doc('cat > "$F"', 'make test', 'bash "${F}"')}`, `F=$(mktemp)\n${doc('cat > "$F"', 'make test', 'bash "$F"')}`,
    doc('cat > x.sh', 'make test', 'bash -eux -o pipefail x.sh'), doc('cat > x.sh', 'make test', 'bash < x.sh'), doc('cat > x.sh', 'make test', 'ssh h < x.sh'),
    doc('cat > x.sh', 'make test', 'eval "bash x.sh"'), doc('cat > x.sh', 'make test', 'sudo -u a timeout 5 bash x.sh'),
    doc('cat > x.sh', 'make test', 'ls | xargs bash x.sh'), doc('cat > x.sh', 'make test', 'for f in x.sh; do bash $f; done'),
    `cat > x.sh <<'EOF' && bash x.sh\nmake test\nEOF\n`,
  ]) runs(cmd);
});

test('a heredoc given to a loop or group is judged from its own opener on', () => {
  const b = 'make test';
  for (const cmd of [
    `bash setup.sh\nwhile read x; do\n  echo $x\ndone <<EOF\n${b}\nEOF\n`,
    `bash setup.sh; while read x; do echo $x; done <<EOF\n${b}\nEOF\n`,
    `bash setup.sh\nfor x in a; do\n  echo "; done" # ; done\ndone <<EOF\n${b}\nEOF\n`,
    `git log --grep bash\nwhile read x; do echo $(date) $x; done <<EOF\n${b}\nEOF\n`,
    `bash setup.sh\nif true; then cat; fi <<EOF\n${b}\nEOF\n`,
    `bash setup.sh\n{ cat; } <<EOF\n${b}\nEOF\n`,
    `bash setup.sh\n(\n  cat\n) <<EOF\n${b}\nEOF\n`,
  ]) text(cmd);
  for (const cmd of [
    `while read x; do\n  bash -c "$x"\ndone <<EOF\n${b}\nEOF\n`,
    `while read x; do\n  if true; then sh -c "$x"; fi\ndone <<EOF\n${b}\nEOF\n`,
    `(\n  bash\n) <<EOF\n${b}\nEOF\n`,
    `{\n  sh\n} 2>&1 <<EOF\n${b}\nEOF\n`,
  ]) runs(cmd);
});

test('one running heredoc keeps every body of its opener line', () => {
  runs('bash <<A; cat <<B\nmake test\nA\nnotes\nB\n');
  runs('cat <<A; bash <<B\nnotes\nA\nmake test\nB\n');
  text('cat <<A; cat <<B\nmake test\nA\nnotes\nB\n');
  text("cat > x.sh <<A; cat <<B\nbash y.sh\nA\nmake test\nB\n");
});

test('a body put into a variable that a shell is given runs', () => {
  const sub = (tail) => `S=$(cat <<'EOF'\nmake test\nEOF\n)\n${tail}\n`;
  const read = (tail) => `read -r -d '' S <<'EOF'\nmake test\nEOF\n${tail}\n`;
  for (const make of [sub, read]) {
    for (const tail of ['eval "$S"', 'bash -c "$S"', 'echo "${S}" | sh', 'bash <<< "$S"', 'ssh h "$S"']) runs(make(tail));
    for (const tail of ['git commit -m "$S"\nbash test.sh', 'eval "$SS"', 'echo "$S"']) text(make(tail));
  }
  text(`MSG=$(cat <<EOF\nmake test\nEOF\n)\ngit commit -m "$MSG"; bash test.sh\n`);
});

test('a loop or group inside an open substitution keeps the command around it', () => {
  for (const cmd of [
    "eval $({ cat; } <<'EOF'\nmake test\nEOF\n)", "bash <(while read l; do echo $l; done <<'EOF'\nmake test\nEOF\n)",
    "bash <(\nwhile read l; do echo $l; done <<'EOF'\nmake test\nEOF\n)",
  ]) assert.equal(ctx.roles.heredocJudged(cmd, 0), cmd, cmd);
});

test('a shell name that is only an argument runs nothing', () => {
  const note = (tail, file = 'x.sh') => doc(`cat > ${file}`, 'make test', tail);
  text(note('shellcheck -s bash x.sh'));
  text(note('grep -n bash notes.md', 'notes.md'));
  for (const tail of ['find . -name x.sh -exec bash x.sh ;', 'xargs -n 1 bash x.sh', 'ssh h bash x.sh']) runs(note(tail));
  const sub = (tail) => `S=$(cat <<'EOF'\nmake test\nEOF\n)\n${tail}\n`;
  for (const tail of ['echo "$S" | grep bash', 'bash notify.sh "$S"']) text(sub(tail));
  for (const tail of ['echo "$S" | tee log | sudo bash', '$S', 'bash<<<"$S"', 'source /dev/stdin <<< "$S"']) runs(sub(tail));
});

test('a later heredoc is read as text or as a script, as it is judged itself', () => {
  const two = (opener) => `${doc('cat > x.sh', 'make test')}${opener} <<'B'\nbash x.sh\nB\n`;
  text(two('cat > README'));
  runs(two('bash'));
  const later = (opener) => `S=$(cat <<'EOF'\nmake test\nEOF\n)\n${opener} <<'B'\neval "$S"\nB\n`;
  text(later('cat > README'));
  runs(later('bash'));
  const laterQuoted = (opener) => `S="$(cat <<'EOF'\nmake test\nEOF\n)"\n${opener} <<'B'\neval "$S"\nB\n`;
  text(laterQuoted('cat > README'));
  runs(laterQuoted('bash'));
  assert.equal(ctx.roles.heredocSplit(two('cat > README')).runs.length, 0);
  assert.equal(ctx.roles.heredocSplit(two('bash')).runs.length, 2);
});

// ---- the same shapes inside `"$( ... )"`: the `)"` after the heredoc closes the substitution and its string, it opens nothing ----
const quotedSub = (tail, open = 'S="$(cat') => `${open} <<'EOF'\nmake test\nEOF\n)"\n${tail}\n`;

test('a body put into a quoted substitution runs only when a shell is given it', () => {
  for (const tail of [
    'eval "$S"', 'bash -c "$S"', 'echo "${S}" | sh', 'bash <<< "$S"', 'ssh h "$S"', 'echo "running now"; bash -c "$S"',
    'echo "$S" | tee log | sudo bash', '$S', 'bash<<<"$S"', 'source /dev/stdin <<< "$S"',
  ]) runs(quotedSub(tail));
  for (const tail of [
    'git commit -m "$S"\nbash test.sh', 'eval "$SS"', 'echo "$S"', 'echo "$S" | grep bash', 'bash notify.sh "$S"', 'git commit -m "$S"',
    'gh pr create --title x --body "$S"', 'echo "running now"; git commit -m "$S"',
  ]) text(quotedSub(tail));
  text(`MSG="$(cat <<EOF\nmake test\nEOF\n)"\ngit commit -m "$MSG"; bash test.sh\n`);
  text(`MSG="$(cat <<'EOF'\nFix the lock\nmake test\nEOF\n)"\ngit commit -m "$MSG"`);
  text(`BODY="$(cat <<'EOF'\nFix\nmake test\nEOF\n)"; gh pr create --title x --body "$BODY"`);
});

test('a quoted substitution keeps the code around the heredoc', () => {
  runs(`X="$(cat > x.sh <<'EOF'\nmake test\nEOF\nbash x.sh)"\n`);
  runs(`X=$(tee x.sh <<'EOF'\nmake test\nEOF\n)\nbash x.sh\n`);
  text(`X="$(cat > x.sh <<'EOF'\nmake test\nEOF\nbash y.sh)"\n`);
  runs(`X="$(tee x.sh <<'EOF'\nmake test\nEOF\n)"\nbash x.sh\n`);
  runs(`X="$(tee x.sh <<'EOF'\nmake test\nEOF\n)"\necho "hi"; bash x.sh\n`);
  text(`X="$(tee x.sh <<'EOF'\nmake test\nEOF\n)"\necho "hi"; bash y.sh\n`);
  runs(`X="$(echo "$(tee x.sh <<'EOF'\nmake test\nEOF\n)")"\necho "hi"; bash x.sh\n`);
  runs(`X="$(echo "$(tee x.sh <<'EOF'\nmake test\nEOF\n)"; bash x.sh)"\n`);
});

test('two heredocs in quoted substitutions', () => {
  const two = (tail) => `A="$(cat <<'EOF'\nmake test\nEOF\n)"\nB="$(cat <<'EOF'\nnotes\nEOF\n)"\n${tail}\n`;
  runs(two('echo "now"; bash -c "$A"'));
  text(two('git commit -m "$A" -m "$B"'));
  const inside = (tail) => `S="$(cat <<'A'\nmake test\nA\ncat <<'B'\nnotes "x\nB\n)"\n${tail}\n`;
  runs(inside('echo "now"; bash -c "$S"'));
  text(inside('git commit -m "$S"'));
});

test('a commit or PR message in a quoted substitution passes the real guards', () => {
  const msg = (line, use = 'git commit -m "$MSG"') => `MSG="$(cat <<'EOF'\nFix the lock\n${line}\nEOF\n)"\n${use}`;
  const lane = guard('lane-test-guard.js'), laneOk = (c) => lane.decide(call(c), {}) === 'allow';
  assert.ok(laneOk(msg('make test')));
  assert.ok(laneOk(msg('make test', 'gh pr create --title x --body "$MSG"')));
  assert.ok(!laneOk(msg('make test', 'echo "running now"; bash -c "$MSG"')));
  const wide = guard('wide-search-guard.js'), wideOk = (c) => wide.decide(call(c), {}) === 'allow';
  assert.ok(wideOk(msg('rg x /Users/x')));
  assert.ok(!wideOk(msg('rg x /Users/x', 'echo "now"; bash -c "$MSG"')));
  const cw = guard('cache-ttl-wait-guard.js'), waits = (c) => cw.cwBash({ command: c }, 240) !== null;
  assert.ok(!waits(msg('sleep 900')));
  assert.ok(waits(msg('sleep 900', 'echo "now"; bash -c "$MSG"')));
  assert.equal(ctx.roles.engineCalls(msg('ah-engine stop')).length, 0);
  assert.equal(ctx.roles.engineCalls(msg('ah-engine stop', 'echo "now"; bash -c "$MSG"')).map((c) => c.verb).filter(Boolean).join(), 'stop');
});

test('a written file and a remote command: fed by `<`, or run by the words after the host', () => {
  const note = (tail, file = 'x.sh') => doc(`cat > ${file}`, 'make test', tail);
  for (const tail of [
    "ssh h 'bash -s' < x.sh", "ssh -p 22 h 'bash -s' < x.sh", 'ssh h bash -s < x.sh', 'ssh h "bash x.sh"', 'ssh h x.sh', 'ssh h "cd /a && bash x.sh"',
    'ssh h bash x.sh > log 2>&1', "ssh h 'cat > remote' < x.sh",
  ]) runs(note(tail));
  for (const tail of ["ssh h 'bash -s' < other.sh", 'ssh h uptime > x.sh', 'ssh h "cat x.sh"', 'ssh -i x.sh h uptime']) text(note(tail));
  for (const tail of ['ssh h "cat /tmp/notes.md"', 'ssh h cat /tmp/notes.md', 'ssh h "grep -c a /tmp/notes.md"']) text(note(tail, '/tmp/notes.md'));
});

test('a written file started by a launcher, or found by a loop over a glob', () => {
  const note = (tail, file = 'x.sh') => doc(`cat > ${file}`, 'make test', tail);
  for (const tail of ['kubectl exec p -- bash x.sh', 'tmux new-session -d bash x.sh', 'watch -n 5 bash x.sh', 'arch -arm64 bash x.sh']) runs(note(tail));
  for (const tail of ['for f in /tmp/d/*.sh; do bash "$f"; done', 'cd /tmp/d && for f in *.sh; do bash $f; done']) runs(note(tail, '/tmp/d/x.sh'));
  runs(note('for f in /tmp/d/?.sh; do . "$f"; done', '/tmp/d/x.sh'));
  runs(note('for f in /tmp/d/*; do bash "$f"; done', '/tmp/d/x.sh'));
  text(note('for f in *; do a+=("n=$f"); done; bash ../sheet.sh "${a[@]}"', '../p/to.md'));
  for (const tail of ['for f in tests/*.sh; do bash "$f"; done', 'for f in /tmp/d/*.py; do bash "$f"; done', 'for f in /tmp/d/*.sh; do cat "$f"; done']) text(note(tail, '/tmp/d/x.sh'));
});

test('what is read once per command is not carried from one written file to the next', () => {
  const two = (a, b) => `cat > ${a} <<'EOF'\n${a.endsWith('.sh') ? 'make test' : 'notes'}\nEOF\ncat > ${b} <<'EOF'\n${b.endsWith('.sh') ? 'make test' : 'notes'}\nEOF\nfor f in /tmp/d/*.sh; do bash "$f"; done\n`;
  for (const cmd of [two('/tmp/d/x.sh', '/tmp/e/y.md'), two('/tmp/e/y.md', '/tmp/d/x.sh')]) {
    runs(cmd);
    assert.ok(!has(cmd, 'notes'), cmd + ' -> ' + JSON.stringify(judged(cmd)));
  }
});

test('a written file handed to a shell by a script, a shell or an interpreter runs; a mere mention stays text', () => {
  const note = (tail, file = 'x.sh') => doc(`cat > ${file}`, 'make test', tail);
  runs(note('bash guard.sh log bash build.sh', 'build.sh'));
  runs(note('./hv.sh log sh work/x.sh', 'work/x.sh'));
  for (const tail of ['python3 wrap.py small bash x.sh', 'timeout 60 bash guard.sh log bash -x x.sh', 'bash guard.sh log source x.sh', '/usr/bin/python3 wrap.py . x.sh']) runs(note(tail));
  text(note('bash lint.sh docs/notes.md', 'docs/notes.md'));
  for (const tail of [
    'bash s.sh $ARG', 'echo bash x.sh', 'git commit -m "bash x.sh"', 'grep bash x.sh', '/usr/bin/grep bash x.sh', '/bin/echo source x.sh',
    'shellcheck -s bash x.sh', 'bash guard.sh log bash other.sh', 'bash guard.sh x.sh', 'python3 wrap.py bash -c x.sh',
  ]) text(note(tail));
});
