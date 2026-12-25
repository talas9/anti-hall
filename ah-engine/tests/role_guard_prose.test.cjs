'use strict';
// A backticked engine name in the prose of a quoted python heredoc is not a call (roles.prose_heredoc_*), and `status` is open to a
// caller whose role is unresolved.
const assert = require('node:assert/strict');
const test = require('node:test');
const { guards, load } = require('./common/guard_logic.cjs');

const ctx = load(load(guards({ env: { HOME: '/home/u' } }), 'lib/73-state.js'), 'engine-role-guard.js');
// shellSubstitutions is native in the engine; a flat stand-in is enough for these commands
ctx.ahHost.shellSubstitutions = (t) => [...t.matchAll(/\$\(([^()]*)\)|`([^`]*)`/g)].map((m) => m[1] ?? m[2]);
ctx.text.blockJson = (t) => t;
const verdict = (command) => ctx.decide({ agent_id: 'a1', session_id: 's', cwd: '/home/u/p', tool_name: 'Bash', tool_input: { command } }, {});
const allowed = (command) => assert.equal(verdict(command), 'allow', command);
const refused = (command) => assert.notEqual(verdict(command), 'allow', command);

const BODY = "s = 'run (safety key: `ah-engine settings set --confirmed`)'";
const py = (body, opener = "python3 -I - <<'EOF'", after = '') => `${opener}\n${body}\nEOF${after}`;

test('a backticked name in the prose of a quoted python heredoc is allowed', () => {
  allowed(`cd /w; sed -n 260,264p docs/GUIDE.md; ${py(BODY)}\ngrep -n 'PROTOCOL' docs/GUIDE.md | cut -c1-60; git diff --stat`);
  allowed(py("s = 'The doctor relays `ah-engine update` output'", "python3 <<'EOF'"));
  allowed(py(BODY, 'cd /w && python3 - <<"EOF"'));
});

// The body is written to a file, not fed to python: outside the rule, so it stays refused.
test('a body written to a file that python then runs is still refused', () => {
  refused(`W=$(mktemp -d); cat > "$W/edit.py" <<'EOF'\ns = 'skip \`spawn-ceiling\`; \`ah-engine update\` pulls first'\nEOF\npython3 -I "$W/edit.py" && git diff --stat`);
});

test('a python body that can start a program is judged', () => {
  for (const line of [
    "import os\nos.system('`ah-engine update`')",
    "import subprocess\nsubprocess.run('echo `ah-engine update`', shell=True)",
    "from os import system\nsystem('`ah-engine update`')",
    "from os import system as s\ns('`ah-engine update`')",
    "import os as o\nf = o.popen\nf('`ah-engine update`')",
    "import asyncio\nasyncio.create_subprocess_shell('`ah-engine update`')",
    "__import__('o' + 's')\nx = '`ah-engine update`'",
    "getattr(x, 'y')('`ah-engine update`')",
    "eval(z)\nx = '`ah-engine update`'",
    "os.execvp('sh', ['sh', '-c', '`ah-engine update`'])",
    "import pty\nx = '`ah-engine update`'",
    "os.posix_spawn(p, ['`ah-engine update`'], {})",
  ]) refused(py(line));
});

test('only a quoted-delimiter heredoc that is the python program is exempt', () => {
  refused(py(BODY, 'python3 - <<EOF'));
  refused(py(BODY, "bash <<'EOF'"));
  refused(py(BODY, "node <<'EOF'"));
  refused(py(BODY, "ruby <<'EOF'"));
  refused(py(BODY, "perl <<'EOF'"));
  refused(py(BODY, "python3 x.py <<'EOF'"));
  refused(py(BODY, "python3 -c 'import x' <<'EOF'"));
  refused(py('x = 1; ah-engine update'));
  refused("sh -c 'echo `ah-engine update`'");
  refused('node -e "require(\'child_process\').execSync(`ah-engine update`)"');
});

test('what python prints or writes cannot reach a shell on the same line', () => {
  const out = "print('`ah-engine update`')";
  refused(py(out, "python3 - <<'EOF' | bash"));
  refused(py(out, "python3 - <<'EOF' > x.sh", '\nbash x.sh'));
  refused(py(out, "python3 - <<'EOF'", '\nbash x.sh'));
  refused(py(out, "python3 - <<'EOF'", '\n. ./x'));
  for (const next of ['./x', '../x', '/tmp/x.sh', '~/x', '$X', '"/tmp/x.sh"', 'true && /tmp/x.sh', 'node x.js', 'make']) {
    refused(py(out, "python3 - <<'EOF'", `\n${next}`));
  }
  refused(`eval "$(${py(out)}\n)"`);
  refused(`bash <(${py(out)}\n)`);
  refused(`{ true; ${py(out)}\n} | sh`);
  refused(`for i in 1; do true; ${py(out)}\ndone | sh`);
});

test('a call outside the heredoc in the same command is still judged', () => {
  refused(`${py(BODY)}\nah-engine update`);
  refused(`ah-engine settings set x 1; ${py(BODY)}`);
  refused(`${py(BODY)}\necho \`ah-engine update\``);
});

test('status is open to an unresolved role; the changing verbs are not', () => {
  for (const args of [[], ['--json'], ['--memory'], ['--threads'], ['--migration'], ['--memory', '--json']]) {
    assert.equal(ctx.roles.refusal('unresolved', 'status', args), null, args.join(' '));
  }
  for (const [verb, args] of [['update', []], ['settings', []], ['settings', ['set', 'a.b', '1']], ['doctor', []], ['doctor', ['--repair']]]) {
    assert.notEqual(ctx.roles.refusal('unresolved', verb, args), null, verb);
  }
});

test('codex-limit-status is open to an unresolved role only in its bare form', () => {
  assert.equal(ctx.roles.refusal('unresolved', 'codex-limit-status', []), null);
  for (const args of [['--force'], ['--owner-force'], ['--json']]) assert.notEqual(ctx.roles.refusal('unresolved', 'codex-limit-status', args), null, args.join(' '));
  assert.notEqual(ctx.roles.refusal('unresolved', 'codex-activate', []), null);
});
