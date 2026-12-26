'use strict';
// T-1191: what a read-only role (reviewer, investigator, auditor, critic, verifier) may do through Bash and the edit tools: temp and scratch
// files in no git checkout pass, however the command is spelled; a repository, the home config, links, `..`, commits and pushes stay fenced.
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { root, config, guards } = require('./common/guard_logic.cjs');

let r, home, repo, wd;
before(() => {
  r = fs.mkdtempSync('/tmp/ah-ro-role-');
  home = '/ah-test-home'; repo = path.join(r, 'repo');
  for (const d of ['home/.claude', 'home/orca/chat-scratch/0123456789abcdef0123', 'repo/.git', 'repo/src', 'plain/sub', 'tmpd']) fs.mkdirSync(path.join(r, d), { recursive: true });
  fs.writeFileSync(path.join(r, 'plain/log'), 'l');
  fs.symlinkSync(path.join(repo, 'src'), path.join(r, 'plain/intorepo'));
  fs.symlinkSync(path.join(r, 'gone/x'), path.join(r, 'plain/dangling'));
  wd = guards({ env: { HOME: home, TMPDIR: `${r}/tmpd/` }, mount: { [home]: path.join(r, 'home') } }).wd;
});
after(() => fs.rmSync(r, { recursive: true, force: true }));

const each = (list, blocked) => { for (const c of list) assert.equal(wd.roleBlocked(c, repo), blocked, `${blocked ? 'stopped' : 'passes'}: ${c}`); };

test('a `>` that is text writes nothing', () => each([
  `logs read 'severity>=ERROR AND timestamp>="2026-01-01"' --limit 5`,
  `sqlite3 -readonly x.db "select count(*) from t where a > 3"`,
  `jq '.[] | select(.n > 3)' package.json`,
  `node -e 'const f = (a) => a > 1; console.log(f(2))'`,
  "node - <<'E'\nconst n = [1, 2].filter(x => x > 1);\nconsole.log(`${n} > 0`, '$(x)');\nE",
  "python3 - <<'E'\n# `quoted` $(text)\nprint(1 > 0)\nE",
  "cat <<E\na > b $(git rev-parse HEAD)\nE",
], false));

test('a temp or scratch file passes, however its path is spelled', () => each([
  `git show HEAD:src/a > ${r}/plain/a`,
  `for f in a b; do git show HEAD:$f; done > ${r}/plain/all; read x < ${r}/plain/log`,
  `H=$(git rev-parse HEAD); git show $H:src/a > ${r}/plain/a`,
  `cat > ${r}/plain/q.py <<'E'\nprint("$(x)", \`y\`)\nE\npython3 ${r}/plain/q.py > ${r}/plain/out 2>&1`,
  `cat > ${r}/plain/n.txt <<E\nat $(date +%T)\nE`,
  `node t.js > ${r}/plain/x.$$`,
  `node t.js > ${r}/plain/x-$(date +%s).log`,
  'D=$(mktemp -d); node t.js > "$D/x.log"; rm -f $D/x.log',
  `cd src && D=$(mktemp -d ${r}/plain/x.XXXXXX) && node t.js > $D/x.log; rm -rf $D`,
  `(L=${r}/plain/l; node t.js > $L)`,
  `B=${r}/plain; C=$B/sub; echo x > \${C}/f`,
  `cd ${r}/plain; echo x > f; node t.js > sub/g`,
  `mkdir -p ${r}/plain/new && cd ${r}/plain/new && echo x > f`,
  `mkdir -p ${r}/plain/sub; echo x > ${r}/plain/sub/f`,
  `S="${home}/orca/chat-scratch/0123456789abcdef0123"; echo x > "$S/report.md"`,
  'echo x > $TMPDIR/f',
], false));

test('a repository and the home config stay fenced', () => each([
  'echo x > src/a', `echo x > ${repo}/src/a`, `sed -i '' s/a/b/ src/a`, `cp ${r}/plain/log src/a`, 'npm test | tee out.txt',
  `echo x > ${home}/.claude/settings.json`, 'echo x >> ~/.zshrc',
  `cat > src/a <<'E'\n$(x)\nE`,
  `bash <<'E'\necho x > src/a\nE`,
  `X=$(cp ${r}/plain/log src/a)`, `echo "$(echo x > src/a)"`, `cat <<E\n$(echo x > src/a)\nE`, 'echo `echo x > src/a`',
  `git show HEAD:a > ${r}/plain/a; echo x > src/a`,
  `B=${repo}; echo x > $B/src/a`,
  `cd ${r}/plain; cd ${repo}; echo x > f`, `(cd ${r}/plain); echo x > f`, `false && cd ${r}/plain; echo x > f`, `cd ${r}/plain | cat; echo x > f`,
  `cd ${r}/plain || true; echo x > f`, `cd ${r}/none; echo x > f`, `if a; then cd ${r}/plain; fi; echo x > f`,
], true));

test('links, `..` and paths the guard cannot read stay fenced', () => each([
  `echo x > ${r}/plain/intorepo/a`, `echo x > ${r}/plain/dangling`, `echo x > ${r}/plain/../repo/src/a`, `cd ${r}/plain; echo x > ../repo/src/a`,
  `ln -s ${repo} ${r}/plain/l && echo x > ${r}/plain/l/f`, `git clone /x ${r}/plain/c && echo x > ${r}/plain/c/f`,
  `echo x > ${r}/plain/$(cat ${r}/plain/log)`, `echo x > ${r}/plain/$NOPE`, `X=${r}/plain; X=${repo}; echo x > $X/f`,
  `for X in ${r}/plain ${repo}; do echo x > $X/f; done`, `read TMPDIR < f; echo x > $TMPDIR/f`, `X=${r}/plain; eval "$Y"; echo x > $X/f`,
  `rm -rf ${r}/plain`, `X=$(false; echo x > ${r}/plain/a`,
], true));

test('commit and push are stopped everywhere, a dry run is not', () => {
  each(['git commit -m x', `git -C ${repo} commit -am x`, `cd ${r}/plain && git -c a.b=c commit -m x`, 'git push', 'nice -n 10 git push origin HEAD:main',
    `bash -c 'git push'`, 'if true; then git push; fi', 'X=$(git push 2>&1)', "bash <<'E'\ngit push\nE"], true);
  each(['git push --dry-run', 'git log --grep commit', "git log --format='%h' | grep push", "echo 'git push'", 'git show HEAD -- commit push', "cat <<'E'\ngit push\nE"], false);
});

test('the edit tools follow the same targets, for a file path and for the paths of a Codex patch', () => {
  assert.equal(wd.scratchEdit([`${r}/plain/report.md`], repo), true);
  assert.equal(wd.scratchEdit([`${home}/orca/chat-scratch/0123456789abcdef0123/report.md`], repo), true);
  for (const p of [`${repo}/src/a`, 'src/a', `${home}/.claude/settings.json`, `${r}/plain/intorepo/a`, `${r}/plain/../repo/src/a`]) assert.equal(wd.scratchEdit([p], repo), false, p);
  assert.equal(wd.scratchEdit([`${r}/plain/report.md`, `${repo}/src/a`], repo), false, 'one target in the repository fences the whole patch');
});

// Stated, not wished: the guard reads shell words. What a program does is not visible to it.
test('the limit of the guard: what a script or a program does is not read', () => each([
  `cat > ${r}/plain/w.sh <<'E'\necho x > ${'/some/repo'}/a\nE\nsh ${r}/plain/w.sh`,
  `python3 -c "open('src/a', 'w')"`,
], false));

test('the block names what was stopped, and the advice states the path rule', () => {
  const ctx = guards({ env: { HOME: home, TMPDIR: `${r}/tmpd/` }, mount: { [home]: path.join(r, 'home') } });
  const src = fs.readFileSync(path.join(root, 'logic/command.js'), 'utf8'), at = src.indexOf('function roleBlockReason(');
  require('node:vm').runInContext(src.slice(at, src.indexOf('\n}\n', at) + 3), ctx);
  const why = config('edit_guard.msg_read_only_reasons');
  for (const [cmd, reason] of [
    ['git commit -m x', why.git], [`echo x > ${r}/plain/a; git push`, why.git], ['echo x > src/a', why.target], [`echo x > ${r}/plain/$NOPE`, why.target],
    ['cat ../x > src/a', why.target], ['cat ../x > src/a 2>/dev/null', why.target], [`cat ../x > ${r}/plain/a 2>/dev/null`, why.hidden],
    [`cat ../x > ${r}/plain/a`, why.hidden], [`ln -s ${repo} ${r}/plain/l && echo x > ${r}/plain/l/f`, why.hidden],
  ]) {
    assert.equal(ctx.wd.roleBlocked(cmd, repo), true, cmd);
    assert.equal(ctx.roleBlockReason(cmd, repo), reason, cmd);
  }
  assert.match(config('edit_guard.msg_read_only_instead'), /literal path with no `\.\.`/);
});
