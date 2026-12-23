'use strict';
// The role check reads an engine call in a heredoc that is only written to a file as text; a body something can run stays judged.
const assert = require('node:assert/strict');
const vm = require('node:vm');
const test = require('node:test');
const host = require('./support/engine-host.js');

const cfg = host.defaults();
const get = (k) => { if (!(k in cfg)) throw new Error('no config key ' + k); return cfg[k]; };
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
const subs = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
const ahHost = new Proxy({}, { get: (_t, k) => (k === 'shellSubstitutions' ? subs : () => null) });
const ctx = host.load(['lib/00-core.js', 'lib/60-guards.js', 'lib/73-state.js'], { ahHost, console });
Object.assign(ctx.ah, {
  cfg: get, cfgNum: (k) => Number(get(k)), re: host.re, home: () => '/home/u', metric() {}, unable() {}, log() {},
  env: { get: () => null }, settings: { bool: (k) => get(k).default !== false, skipped: () => false, enum: (k) => get(k).default, str: (k) => get(k).default },
});
ctx.text.blockJson = (t) => t;
vm.runInContext(host.read('engine-role-guard.js'), ctx);
const verdict = (command) => ctx.decide({ agent_id: 'a1', session_id: 's', cwd: '/home/u/p', tool_name: 'Bash', tool_input: { command } }, {});
const doc = (opener, body, tail = '', q = "'EOF'") => `${opener} <<${q}\n${body}\nEOF\n${tail}`;
const CALL = 'ah-engine mesh spawn x'; // an owner-level form: refused for a subagent

test('the text of an engine command written to a file is not a run command', () => {
  assert.notEqual(verdict(CALL), 'allow', 'the plain call is refused for a subagent');
  const script = `def sub(p): pass\nT='tests/x.test.js'\nopen(T,'a').write("""\nconst done = "${CALL}";\nfor (const command of [done + ' && make', done + ' $(make)', 'ah-engine mesh done y']) {}\n""")`;
  for (const command of [
    doc('cat > /home/u/p/tests/x.test.js', `const done = "${CALL}";`),
    doc('cat >> notes.md', CALL, 'git diff --stat\n'),
    `cd /home/u/p; ${doc('cat > /tmp/cg_d.py', script, "python3 -I /tmp/cg_d.py && rm /tmp/cg_d.py; node --test tests/hooks/*.test.js 2>&1 | grep -E '^x (tests|pass)|^y' | head -20; git diff --stat")}`,
  ]) assert.equal(verdict(command), 'allow', command);
});

test('a heredoc something can run stays refused', () => {
  for (const command of [
    doc('bash', CALL), doc('sh', CALL), doc('zsh -s', CALL), `cat <<'EOF' | sh\n${CALL}\nEOF\n`,
    `cat > /tmp/x <<'EOF' | bash\n${CALL}\nEOF\n`, `eval "$(cat <<'EOF'\n${CALL}\nEOF\n)"`, `(\ncat <<'EOF'\n${CALL}\nEOF\n) | sh`,
    doc('cat > /tmp/x.sh', CALL, 'bash /tmp/x.sh'), doc('cat > /tmp/x.sh', CALL, '. /tmp/x.sh'), doc('cat > x.sh', CALL, 'source x.sh'),
    doc('cat > x.sh', CALL, './x.sh'), doc('cat > /tmp/x.sh', CALL, 'chmod +x /tmp/x.sh && /tmp/x.sh'), doc('cat > /tmp/x.sh', CALL, 'f=/tmp/x.sh; $f'),
    doc('cat > /tmp/x.sh', CALL, 'cat /tmp/x.sh | sh'), doc('cat > /tmp/x.sh', CALL, 'xargs -a /tmp/x.sh'), doc('cat > /tmp/x.sh', CALL, 'git bisect run /tmp/x.sh'),
    doc('cat > /tmp/x.py', `import subprocess\nsubprocess.run("${CALL}", shell=True)`, 'python3 /tmp/x.py'),
    doc('cat > /tmp/x.py', `import os\nos.system("${CALL}")`, 'python3 /tmp/x.py'),
    doc('cat > /tmp/x.sh', CALL, 'cat "$(sh /tmp/x.sh)"'), doc('cat > /tmp/x.sh', CALL, 'cat <(sh /tmp/x.sh)'), doc('cat > /tmp/x.sh', CALL, 'ls `. /tmp/x.sh`'),
    doc('cat > /tmp/x', CALL, `python3 -c "import os; os.system(open('/tmp/x').read())"`),
    doc('cat > /tmp/x', `$(${CALL})`, '', 'EOF'),
    doc('cat > /tmp/x', CALL, `${CALL}\n`),
    doc('cat > /tmp/x', CALL, 'a"h"-engine mesh spawn now\n'),
    doc('cat > /dev/stdout', CALL), `cat > >(sh) <<'EOF'\n${CALL}\nEOF\n`,
    // run without a command naming it as a program: an environment value, a git hook, a runner's argument, a bare variable
    doc('cat > /tmp/x.sh', CALL, 'GIT_EDITOR=/tmp/x.sh git commit'), doc('cat > /tmp/x.sh', CALL, 'f=/tmp/x.sh; git log'),
    doc('cat > .git/hooks/pre-commit', CALL, 'git commit -m x'), doc('cat > .git/hooks/pre-commit', CALL), doc('cat > hooks/pre-commit', CALL, 'git commit -m x'),
    doc('cat > /tmp/x.sh', CALL, 'python3 run.py /tmp/x.sh'), doc('cat > /tmp/x.sh', CALL, 'node run.js /tmp/x.sh'), doc('cat > /tmp/x.sh', CALL, 'git -c alias.z=status z /tmp/x.sh'),
  ]) assert.notEqual(verdict(command), 'allow', command);
});
