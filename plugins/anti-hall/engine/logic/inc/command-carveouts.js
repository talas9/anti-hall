// The read-only carve-outs of command.js (verification, scratch scripts, bounded sinks, Google Cloud reads): part of the `command`
// shared module, not a check of its own. The engine appends it to the module's source (script.module_parts), so its declarations
// share command.js's scope exactly as if they were still in that file. Split out of command.js to keep each file under the Claude
// plugin directory size limit.
// ---------------------------------------------------------------------------
// "Narrow allow" read-only verification carve-out (owner-approved 2026-09-26,
// "Narrow allow"). Lets the COORDINATOR run a short, BOUNDED, single-target
// verification command inline (e.g. re-running one test file to verify a
// subagent's "done" claim — rule L) instead of delegating it, even though
// isHeavyCommand() would otherwise flag it. This is checked ONLY as a final
// override AFTER a command is already classified heavy (main() calls it
// right before building the block reason) — it never widens what counts as
// heavy, and it never touches subagent context (subagents already pass
// through everything). Gated by guards.allowReadOnlyVerify (default true).
//
// Reuses splitSegmentsDetailed/effectiveVerb/neutralizeQuotedContents/
// blankPatternArgument/T.heavyVerbs/T.heavyPatterns — no new parser (a
// recurring bug class here is a second/third hand-rolled segment splitter).
//
// ALL of these must hold, or the command stays blocked:
//   1. every segment is either the qualifying single-target check, a
//      PIPE-fed bounded-output sink (tail/head/grep -c/grep -m N/wc), or
//      trivially safe (cd/pwd/true) — a segment that is none of these
//      (including a second, different heavy command) disqualifies the WHOLE
//      line. This is what keeps `pytest -q x.py; npm test`,
//      `node --test $(ls tests)`, `ksh -c "..."`, and a `--check` hidden
//      inside an otherwise-heavy invocation (`npm run build --check`, still
//      classified heavy because npm IS a HEAVY_VERB) blocked.
//   2. the bounded sink must be reached via an actual `|` (checked against
//      splitSegmentsDetailed's own delimiter for the PRECEDING segment) —
//      `<check> ; tail` (sequential, not piped) does not count as bounded
//      output and disqualifies the line.
//   3. no write redirect (`>`, `>>`, `tee`) to a path outside the session
//      scratchpad or a tmp root, on ANY segment.
// ---------------------------------------------------------------------------

const VERIFY_CHECK_FLAG_RE = /(^|\s)--(?:check|dry-run|list)(?:=\S+)?(?=\s|$)/;
const CHECK_FLAG_INLINE_CODE_FLAG_RE = /(^|\s)(?:-[A-Za-z]*[ce]|--eval|--command)(?=[\s=]|$)/;
const VERIFY_CHECK_FLAG_RE_G = new RegExp(VERIFY_CHECK_FLAG_RE.source, 'g');

function leadsWithRefusedCheckVerb(segment) {
  const tokens = segment.trim().split(RX28).filter(Boolean);
  let idx = 0;
  while (idx < tokens.length && RX29.test(tokens[idx])) idx++;
  for (; idx < tokens.length; idx++) {
    const word = basename(tokens[idx]).toLowerCase().replace(/^['"]+|['"]+$/g, '');
    if (T.checkFlagRefused.has(word) || RX54.test(word)) return true;
    if (!T.wrappers.has(word) && !RX55.test(word) && !RX56.test(word)) break;
  }
  const verb = effectiveVerb(segment);
  return !!verb && (T.checkFlagRefused.has(verb) || RX54.test(verb));
}

function isGenericCheckFlagCommand(segment) {
  const verb = effectiveVerb(segment);
  if (verb && T.heavyVerbs.has(verb)) return false;
  if (leadsWithRefusedCheckVerb(segment)) return false;
  if (CHECK_FLAG_INLINE_CODE_FLAG_RE.test(neutralizeQuotedContents(segment))) return false;
  // With the check flag(s) removed, the segment must not be heavy under the
  // FULL classifier (wrapper/-c/eval/substitution unwrapping included) — the
  // flag may only ever narrow a non-heavy command, never launder a heavy one.
  if (isHeavyCommand(segment.replace(VERIFY_CHECK_FLAG_RE_G, ' '))) return false;
  let forPatterns = neutralizeQuotedContents(segment);
  forPatterns = blankPatternArgument(forPatterns, verb);
  for (const re of T.heavyPatterns) {
    if (re.test(forPatterns)) return false;
  }
  const neutralized = neutralizeQuotedContents(segment);
  return VERIFY_CHECK_FLAG_RE.test(' ' + neutralized + ' ');
}

const SCRIPT_CHECK_REFUSED_FLAG_RE =
  /(^|\s)(?:-[A-Za-z]*[cemprI]|--eval|--command|--print|--require|--import|--loader|--experimental-loader|--interactive)(?=[\s=]|$)/;

// isInsideAntiHallPlugin(realPath) -> true when realPath lies under THIS
// plugin's root (hooks/..) or under any ancestor directory whose
// .claude-plugin/plugin.json names "anti-hall" (a second install, a cache
// copy, a dev checkout). Every anti-hall copy ships that manifest, the Codex
// install included (it runs these same hooks from the same plugin dir).
// Fail-closed: an error reading a manifest that exists counts as anti-hall.
function isInsideAntiHallPlugin(realPath) {
  let ownRoot;
  try { ownRoot = fs.realpathSync(path.resolve(__dirname, '..')); } catch (_) { ownRoot = path.resolve(__dirname, '..'); }
  const relOwn = path.relative(ownRoot, realPath);
  if (relOwn && !relOwn.startsWith('..') && !path.isAbsolute(relOwn)) return true;
  let dir = path.dirname(realPath);
  for (let i = 0; i < T.pluginWalkLevels; i++) {
    const manifest = path.join(dir, T.pluginManifestRel);
    if (fs.existsSync(manifest)) {
      try {
        if (String(JSON.parse(fs.readFileSync(manifest, 'utf8')).name) === T.pluginName) return true;
      } catch (_) { return true; }
    }
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return false;
}

function isInterpreterScriptCheck(segment, ctx) {
  if (settingsGet('guards', 'allowReadOnlyVerifyScripts') === false) return false;
  const trimmed = segment.trim();
  const tokens = trimmed.split(RX28).filter(Boolean);
  if (tokens.length < 3) return false;
  if (ctx && ctx.cwdUnknown) return false; // a preceding `cd` we could not resolve: relative script path is unknowable
  const payload0 = ctx && ctx.payload;
  const base0 = (payload0 && typeof payload0.cwd === 'string' && payload0.cwd) || process.cwd();
  if (!T.scriptInterp.test(basename(tokens[0]).toLowerCase())) return false;
  // A path-qualified interpreter (`../venv/bin/python`, `.venv/bin/python3`) is
  // the same shape as the bare name: plain path chars only, and it must be an
  // existing regular file (a nonexistent path is not a checkable interpreter).
  if (tokens[0] !== basename(tokens[0])) {
    if (RX57.test(tokens[0])) return false;
    try { if (!fs.statSync(path.resolve(base0, tokens[0])).isFile()) return false; } catch (_) { return false; }
  }
  const script = tokens[1];
  if (script === '-' || script.startsWith('-')) return false;
  if (RX57.test(script)) return false;
  // Anywhere in the segment: no expansion, no stdin/heredoc, no inline code.
  if (RX58.test(segment)) return false;
  const neutralized = neutralizeQuotedContents(segment);
  if (RX31.test(neutralized)) return false;
  if (SCRIPT_CHECK_REFUSED_FLAG_RE.test(neutralized)) return false;
  if (!VERIFY_CHECK_FLAG_RE.test(' ' + neutralized + ' ')) return false;
  const base = base0;
  let realScript;
  try {
    // Joined WITHOUT lexical normalization, then realpath'd: the kernel resolves
    // `L/../x` through the symlink L, so path.resolve's textual `..` collapse
    // would point at a different file than the one that actually runs.
    const joined = path.isAbsolute(script) ? script : base.replace(RX8, '') + '/' + script;
    realScript = fs.realpathSync.native(joined); // .native: libc realpath keeps `L/..` physical (JS realpathSync pre-normalizes `..`)
    if (!fs.statSync(realScript).isFile()) return false;
  } catch (_) { return false; }
  // Never a way to flip a safety switch or trust an allowlist from the main
  // thread: `--confirmed` anywhere refuses, and so does any anti-hall script
  // (this plugin's own root, or any other anti-hall install/checkout found by
  // walking up from the script's realpath).
  if (tokens.some((t) => t === '--confirmed' || t.startsWith('--confirmed='))) return false;
  if (isInsideAntiHallPlugin(realScript)) return false;
  const rest = trimmed.slice(trimmed.indexOf(script, tokens[0].length) + script.length);
  if (isHeavyCommand(('true ' + rest).replace(VERIFY_CHECK_FLAG_RE_G, ' '))) return false;
  return true;
}

function isSyntaxOnlyCompileCheck(segment) {
  const verb = effectiveVerb(segment);
  if (!verb || !T.verifySyntaxCompilers.has(verb)) return false;
  return RX59.test(segment);
}

// `python3 -m pytest -q <single file or file::test>` — the exact documented
// shape only: no globs, no directory target, no extra args past the one
// target token.
function isSinglePytestFileCheck(segment) {
  const tokens = segment.trim().split(RX28).filter(Boolean);
  if (tokens.length < 4 || !cmdRe(ah.cfg('command.pytest_interpreter_re')).test(basename(tokens[0])) || tokens[1] !== '-m' || tokens[2] !== 'pytest') return false;
  const valueFlags = ah.cfg('command.pytest_value_flags'), flagRe = cmdRe(ah.cfg('command.pytest_flag_re'));
  let target = null;
  for (let i = 3; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.startsWith('-')) {
      if (valueFlags.includes(t)) { if (i + 1 >= tokens.length || tokens[i + 1].startsWith('-')) return false; i++; continue; }
      if (!flagRe.test(t)) return false;
      continue;
    }
    if (target !== null) return false; // one target only
    target = t;
  }
  if (target === null) return false;
  if (RX61.test(target)) return false;
  if (target.endsWith('/')) return false;
  return true;
}

// `node --test <one or two explicit test files>` — no globs, no dirs, no
// extra flags; each target must look like an explicit JS/TS test file.
function isBoundedNodeTestCheck(segment) {
  const tokens = segment.trim().split(RX28).filter(Boolean);
  if (tokens.length < 3 || tokens.length > 4) return false;
  if (basename(tokens[0]).toLowerCase() !== 'node') return false;
  if (tokens[1] !== '--test') return false;
  const files = tokens.slice(2);
  for (const f of files) {
    if (f.startsWith('-')) return false;
    if (RX61.test(f)) return false;
    if (f.endsWith('/')) return false;
    if (!RX62.test(f)) return false;
  }
  return true;
}

// `[npx] vitest run <1-2 explicit test files>` / `[npx] jest <1-2 explicit
// test files>` — the JS-runner twin of isBoundedNodeTestCheck: no flags, no
// globs, no directories, each target an explicit `*.test|spec.<js|ts…>` file.
// Full suites, watch mode, `--coverage` and any other flag stay heavy.
function isBoundedJsTestRunnerCheck(segment, ctx) {
  const tokens = segment.trim().split(RX28).filter(Boolean);
  let i = 0;
  if (tokens[i] === 'npx') i++;
  if (tokens[i] === 'vitest') { i++; if (tokens[i] !== 'run') return false; i++; }
  else if (tokens[i] === 'jest') i++;
  else return false;
  const files = tokens.slice(i);
  if (files.length < 1 || files.length > 2) return false;
  if (ctx && ctx.cwdUnknown) return false; // a preceding cd we could not resolve
  const payload = ctx && ctx.payload;
  const base = (payload && typeof payload.cwd === 'string' && payload.cwd) || process.cwd();
  // Each operand must be an EXISTING regular file whose basename is
  // `<stem>.test|spec.<ext>` - a bare `.test.ts` is a runner FILTER PATTERN
  // (matches many files), not a file.
  return files.every((f) => {
    if (f.startsWith('-') || RX63.test(f)) return false;
    if (!RX64.test(basename(f))) return false;
    try { return fs.statSync(path.resolve(base, f)).isFile(); } catch (_) { return false; }
  });
}

function isCtestNameCheck(segment) {
  return RX65.test(segment.trim());
}

// isScratchpadOrTmpPath(p, ctx) -> true when p (relative paths resolve
// against the payload cwd) lands strictly inside THIS session's own
// scratchpad (lib/scratchpad.js ownScratchpadDirs — computed from the
// payload's cwd + session_id + the process uid, never a name match) or a
// tmp root (tmpRoots: os.tmpdir(), /tmp, /private/tmp — the same set
// edit-guard uses; a hook child may not inherit TMPDIR). Both sides are realpath'd (nearest existing ancestor) BEFORE
// the containment test, so `…/scratchpad/../../etc/x` and a symlinked
// component pointing outside are both rejected — the old raw
// `/scratchpad/` substring test accepted any path merely containing it.
function isScratchpadOrTmpPath(p, ctx) {
  if (typeof p !== 'string' || !p) return false;
  const unquoted = p.replace(/^['"]|['"]$/g, '');
  if (!unquoted || RX66.test(unquoted)) return false; // expansion/glob: unknowable target
  if (ctx && ctx.cwdUnknown && !path.isAbsolute(unquoted)) return false; // unresolved preceding `cd`
  const payload = ctx && ctx.payload;
  const base = (payload && typeof payload.cwd === 'string' && payload.cwd) || process.cwd();
  let abs;
  try { abs = path.resolve(base, unquoted); } catch (_) { return false; }
  const sp = require('./lib/scratchpad.js');
  // ctx.ownOnly: THIS session's scratchpad only, not the generic tmp roots.
  const roots = sp.ownScratchpadDirs(payload).concat(ctx && ctx.ownOnly ? [] : sp.tmpRoots());
  for (const root of roots) {
    if (sp.isInsideDir(abs, root)) return true;
  }
  return false;
}

// `git clone --depth 1 <https-url> <dest>` with dest inside this session's
// scratchpad or a tmp root — the only clone shape that qualifies. The
// local-path clone form is gone: a local "source" can be any path on disk
// (or an `ext::`/transport-ish token git interprets), so it never qualifies.
function isSafeScratchpadGitClone(segment, ctx) {
  const m = segment.trim().match(RX67);
  if (!m) return false;
  return isScratchpadOrTmpPath(m[2], ctx);
}

function isQualifyingSingleTargetCheck(segment, ctx) {
  if (isSyntaxOnlyCompileCheck(segment)) return true;
  if (isSinglePytestFileCheck(segment)) return true;
  if (isBoundedNodeTestCheck(segment)) return true;
  if (isBoundedJsTestRunnerCheck(segment, ctx)) return true;
  if (isCtestNameCheck(segment)) return true;
  if (isSafeScratchpadGitClone(segment, ctx)) return true;
  if (isGenericCheckFlagCommand(segment)) return true;
  if (isInterpreterScriptCheck(segment, ctx)) return true;
  return false;
}

// isLooseSinkShape(segment) -> true iff the stage NAMES a sink-like command
// (tail/head/wc, or grep with -c / -m N somewhere). Shape only: it says nothing
// about operands or flags, so it never decides an allow by itself.
function isLooseSinkShape(segment) {
  const verb = effectiveVerb(segment);
  if (!verb) return false;
  if (verb === 'tail' || verb === 'head' || verb === 'wc') return true;
  if (verb === 'grep') {
    return RX68.test(segment) || RX69.test(segment);
  }
  return false;
}

// isBoundedSinkSegment(segment) -> true iff the stage is a sink-shaped command
// that ALSO satisfies the closed grammar (isClosedSinkStage): stdin-only, no
// file operand, no unknown flag. `head /etc/passwd` / `tail -n +1 --pid=1` are
// NOT sinks. `2>&1` only merges stderr into the pipe, so it is judged without it.
function isBoundedSinkSegment(segment) {
  if (!isLooseSinkShape(segment)) return false;
  // A leading `command ` (bypass an alias, e.g. a grep wrapper) is the one wrapper kept.
  return isClosedSinkStage(segment.replace(/(^|\s)2>&1(?=\s|$)/g, ' ').trim().replace(RX70, ''));
}

// isScratchFileSinkSegment(segment, ctx) -> true iff the stage is a closed sink
// whose only file operands are scratchpad/tmp paths (isScratchpadOrTmpPath). Used
// ONLY by the background scratch-script chain, whose documented remedy shape is
// `script > out; wc -l out; grep -c PAT out`: the sink reads the script's own
// output file, never an arbitrary path.
function isScratchFileSinkSegment(segment, ctx) {
  if (!isLooseSinkShape(segment)) return false;
  if (hasUnquotedRedirectChar(segment) || hasShellExpansionAnywhere(segment)) return false;
  const t = tokenizeQuoted(segment.trim().replace(RX70, ''));
  let end = t.length;
  // grep: exactly one trailing file operand (the token before it is the
  // pattern, never a path); wc/head/tail: any number of trailing operands.
  const maxStrip = t[0] === 'grep' ? 1 : t.length;
  for (let n = 0; n < maxStrip && end > 1 && !t[end - 1].startsWith('-') && isScratchpadOrTmpPath(t[end - 1], ctx); n++) end--;
  return closedSinkTokens(t.slice(0, end));
}

// Read-only FILTER stages that may sit between a qualifying check and its
// bounded sink (`vitest run f 2>&1 | grep -E "Tests|FAIL" | head -5`): the
// pipeline is bounded by its LAST stage, and these only transform stdin to
// stdout. Anything that can write a file or run a program (tee, xargs, sh,
// `sed -i`/`w`/`e`, `sort -o`, awk with system()/getline/redirects/pipes)
// is NOT a filter and keeps the pipeline blocked.
function isReadOnlyFilterSegment(segment) {
  const verb = effectiveVerb(segment);
  if (!verb) return false;
  const raw = segment.trim();
  // ANY unquoted output redirect (`>`, `>>`, `>|`, `&>`, `n>`, `>&n`) makes the
  // stage a writer, whatever the target (even a tmp/scratchpad path). Only the
  // stderr->pipe merge `2>&1` is harmless.
  if (RX71.test(neutralizeQuotedContents(raw).replace(/(^|\s)2>&1(?=\s|$)/g, ' '))) return false;
  const tokens = tokenizeQuoted(raw);
  const args = tokens.slice(1);
  if (verb === 'grep') return true;
  if (verb === 'cut' || verb === 'tr') return true;
  if (verb === 'sort') return !args.some((t) => RX72.test(t));
  if (verb === 'uniq') return args.every((t) => t.startsWith('-')); // a positional is an OUTPUT file
  if (verb === 'sed') {
    if (!args.includes('-n')) return false;
    const rest = args.filter((t) => t !== '-n');
    return rest.length === 1 && RX73.test(rest[0]);
  }
  if (verb === 'awk') {
    if (args.some((t) => RX74.test(t))) return false;
    return !RX75.test(raw);
  }
  return false;
}

// A segment that is NOT heavy by itself and does not open a subshell, a loop
// or a substitution (those stay on their existing paths) may ride in a chain
// of otherwise-allowed segments.
function isPlainLightSegment(segment, command) {
  const seg = segment.trim();
  if (RX76.test(seg)) return false;
  if (RX77.test(neutralizeQuotedContents(seg))) return false;
  if (RX78.test(seg) || RX79.test(seg)) return false;
  if (RX80.test(seg)) return false;
  // Full classifier (shell -c / eval / wrapper / substitution unwrapping), so a
  // shell-wrapped heavy command cannot ride a chain; light inner stays light.
  try { return !isHeavyCommand(seg); } catch (_) { return false; }
}

function isTriviallySafeSegment(segment) {
  const verb = effectiveVerb(segment);
  return !!verb && T.verifyTrivial.has(verb);
}

// Any write redirect (`>`, `>>`) or `tee` target that resolves outside the
// scratchpad/tmp disqualifies the whole command, `&>file`/`&>>file` included.
// `2>&1`/`>&2` fd-dup targets (no real path) are ignored.
function hasDisallowedWriteRedirect(segment, ctx) {
  const re = /(^|[^<>&])(&?>>?)\s*(\S+)/g;
  let m;
  while ((m = re.exec(segment))) {
    const target = m[3];
    if (RX81.test(target)) continue;
    if (!isScratchpadOrTmpPath(target, ctx)) return true;
  }
  const verb = effectiveVerb(segment);
  if (verb === 'tee') {
    const tokens = segment.trim().split(RX28).filter(Boolean);
    for (let i = 1; i < tokens.length; i++) {
      const t = tokens[i];
      if (t.startsWith('-')) continue;
      return !isScratchpadOrTmpPath(t, ctx);
    }
  }
  return false;
}

// isBoundedVerificationCommand(command) -> bool. See the header block above
// for the full rule. No command-substitution/`bash -c`/`eval` unwrapping is
// performed here on purpose — this exception is scoped to a literal, visible
// command line only; anything obfuscated through those never qualifies.
function isBoundedVerificationCommand(command, ctx) {
  if (typeof command !== 'string' || !command.trim()) return false;
  // An unquoted `#` starts a shell comment, which can hide the sink the
  // splitter thinks it saw (`x --check #| tail -5` runs unbounded). Refuse it.
  if (RX82.test(neutralizeQuotedContents(command))) return false;
  const { segments, delims } = splitSegmentsDetailed(command);
  if (!segments.length) return false;

  // Every PIPELINE (segments joined by `|`) that runs a qualifying check must
  // END in a bounded sink — `x --check && x --check | tail` leaves the first
  // check unbounded. A pipeline may only end at `;`, `&&`, `||`, a newline or
  // the end of the line; `&` (background) or any other delimiter disqualifies.
  const PIPELINE_ENDS = new Set([';', '&&', '||', '\n', 'end']);
  let sawQualifying = false;
  let pipelineHasCheck = false;
  for (let idx = 0; idx < segments.length; idx++) {
    const seg = segments[idx].trim();
    if (!seg) continue;
    // A `cd <path>` segment moves where every LATER relative path (script,
    // interpreter, clone dest) resolves — track it so `cd <repo> && <check>
    // | tail` is judged against the directory it actually runs in. A cd we
    // cannot resolve statically marks the cwd unknown (relative paths refuse).
    if (effectiveVerb(seg) === 'cd') {
      const cdTok = tokenizeQuoted(seg);
      const cdBase = (ctx.payload && typeof ctx.payload.cwd === 'string' && ctx.payload.cwd) || process.cwd();
      // Honoured ONLY as an unconditional step: every earlier delimiter and this
      // one are `&&`, so the cd ran (and succeeded) before anything after it. A cd
      // after `||`, in a pipe (subshell), or joined by `;` (may have failed, or be
      // a subshell) leaves the cwd unknown. The target is realpath'd: the shell's
      // physical cwd is what relative script paths resolve against.
      let cdCwd = null;
      if (cdTok.length === 2 && cdTok[0] === 'cd' && !RX83.test(cdTok[1]) &&
          delims[idx] === '&&' && delims.slice(0, idx).every((x) => x === '&&')) {
        try { cdCwd = fs.realpathSync(path.resolve(cdBase, cdTok[1])); } catch (_) { cdCwd = null; }
      }
      if (cdCwd) {
        ctx = Object.assign({}, ctx, { payload: Object.assign({}, ctx.payload, { cwd: cdCwd }) });
      } else {
        ctx = Object.assign({}, ctx, { cwdUnknown: true });
      }
    }
    if (hasDisallowedWriteRedirect(seg, ctx)) return false;
    let kind;
    // `2>&1` only merges stderr INTO the pipe (still bounded by the sink), so
    // the check shape is judged without it. Any other `>&` fd-dup (`>&2`,
    // `1>&2`) routes output AROUND the sink, so that segment never qualifies.
    const checkSeg = seg.replace(/(^|\s)2>&1(?=\s|$)/g, ' ').trim();
    if (!RX84.test(neutralizeQuotedContents(checkSeg)) && isQualifyingSingleTargetCheck(checkSeg, ctx)) {
      kind = 'check';
      sawQualifying = true;
      pipelineHasCheck = true;
    } else if (isLooseSinkShape(seg)) {
      // A sink-shaped stage that breaks the closed grammar (file operand,
      // unknown flag) bounds nothing and is never a light segment either.
      if (!isBoundedSinkSegment(seg)) return false;
      const precedingDelim = idx > 0 ? delims[idx - 1] : null;
      if (precedingDelim !== '|') return false; // sequential (;/&&), not piped: not bounded
      kind = 'sink';
    } else if (isTriviallySafeSegment(seg)) {
      kind = 'trivial';
    } else if (idx > 0 && delims[idx - 1] === '|' && isReadOnlyFilterSegment(seg)) {
      // A read-only filter fed by a pipe: bounded only if the pipeline still
      // ends in a sink (enforced below: an unbounded tail stage returns false).
      kind = 'filter';
    } else if (!(idx > 0 && delims[idx - 1] === '|') && isPlainLightSegment(seg, command)) {
      // A non-heavy segment that starts its own pipeline/step (e.g. `git
      // check-ignore ...`, `echo X`) rides along: the chain is allowed iff
      // EVERY segment is individually allowed.
      kind = 'light';
    } else {
      return false;
    }
    const d = delims[idx];
    if (d === '|') continue;
    if (!PIPELINE_ENDS.has(d)) return false;
    if (pipelineHasCheck && kind !== 'sink') return false; // this pipeline's output is unbounded
    pipelineHasCheck = false;
  }
  return sawQualifying;
}

// cmdOutputBounded(command) -> true iff every pipeline that runs something other than a plain light command ends in a bounded sink
// (head, tail, wc, grep -c) or writes its stdout to a file. Used by the delegate stand-down: while spawning is stopped a heavy command
// may run inline only when its output cannot flood the context. An unquoted `#` or a background `&` is never judged bounded.
function cmdOutputBounded(command) {
  if (typeof command !== 'string' || !command.trim()) return false;
  if (RX82.test(neutralizeQuotedContents(command))) return false;
  const { segments, delims } = splitSegmentsDetailed(command);
  if (!segments.length) return false;
  const redirect = new RegExp(ah.cfg('standdown.redirect_re'));
  const ends = [';', '&&', '||', '\n', 'end'];
  let heavy = false;
  let bounded = false;
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i].trim();
    if (seg) {
      if (redirect.test(neutralizeQuotedContents(seg)) || isBoundedSinkSegment(seg)) bounded = true;
      else if (!(i > 0 && delims[i - 1] === '|') && !isPlainLightSegment(seg, command)) heavy = true;
      else if (i > 0 && delims[i - 1] === '|') heavy = true;
    }
    const d = delims[i];
    if (d === '|') continue;
    if (ends.indexOf(d) < 0) return false;
    if (heavy && !bounded) return false;
    heavy = false;
    bounded = false;
  }
  return true;
}

// ---------------------------------------------------------------------------
// Per-project command allowlist (owner-approved 2026-09-26). Lets a PROJECT
// declare its own sanctioned exact commands (e.g. its deploy script) that run
// inline in the MAIN THREAD ONLY, even though they classify heavy above — a
// project's own rule may require its deploy to never be delegated to a
// subagent (a subagent once reshaped one). The project opts in itself, by
// committing `<repo-toplevel>/.anti-hall/command-allow.json` — anti-hall
// ships with nothing allowed anywhere (default empty list == no behavior
// change for a repo that never created this file). Gated by
// guards.projectCommandAllow (default true); NEVER applied outside
// isCoordinator(payload) — see the call site in main().
//
// Reuses splitSegmentsDetailed — no new parser (a recurring bug class here is
// a second/third hand-rolled segment splitter).
// ---------------------------------------------------------------------------

// loadProjectCommandAllowPatterns(cwd) -> the VALID patterns of this repo's
// allowlist, and only when the user TRUSTED that exact file content
// (lib/command-allow.js: ~/.anti-hall/trusted-command-allow.json maps the
// repo realpath to the sha256 of the file bytes; any edit -> untrusted until
// `node scripts/settings.js trust-command-allow --confirmed` re-trusts it).
// A pattern is valid per validatePattern: literal `^` + a literal command
// word, closing `$`, no unbounded wildcard such as `.*`/`.+`, no top-level
// `|` — `^.*$` is NOT an anchored rule, it allows everything. Symlinked,
// missing, malformed or untrusted config -> [] (no behavior change);
// doctor.js reports each case.
function loadProjectCommandAllowPatterns(cwd) {
  const lib = require('./lib/command-allow.js');
  return lib.loadTrustedPatterns(cwd, io.homeOf(guardEnv));
}


// isSingleUnbrokenSegment(command) -> the command splits into exactly ONE
// logical segment via splitSegmentsDetailed, terminated by 'end' (i.e. no
// ';'/'&&'/'||'/'|'/'&'/newline/heredoc/subshell-or-group/command-substitution
// boundary was found outside quotes anywhere in the line) — this is what
// rules out chaining, pipes, subshells, backticks and `$( )` in one check,
// reusing the guard's own canonical splitter rather than a second parser.
function isSingleUnbrokenSegment(command) {
  const { segments, delims } = splitSegmentsDetailed(command);
  if (segments.length !== 1) return false;
  return delims[0] === 'end';
}

// matchedProjectCommandAllowPattern(command, cwd) -> the matching pattern
// string, or null. ALL of these must hold:
//   1. the config resolves at least one valid, TRUSTED pattern for this repo;
//   2. the WHOLE command is exactly one segment (no chaining/pipes/subshells/
//      command substitution — see isSingleUnbrokenSegment);
//   3. no unquoted redirect character anywhere in the command;
//   4. no `$`, backtick, backslash or `<(`/`>(` anywhere, quoted or not
//      (hasShellExpansionAnywhere) — the shell would rewrite the text the
//      pattern matched;
//   5. the WHOLE (trimmed) command line matches one whole pattern exactly.
function matchedProjectCommandAllowPattern(command, cwd) {
  return cmdMemo('allow:' + cwd + '\0' + command, function () { return matchedProjectCommandAllowPatternRaw(command, cwd); });
}
function matchedProjectCommandAllowPatternRaw(command, cwd) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const patterns = loadProjectCommandAllowPatterns(cwd);
  if (!patterns.length) return null;
  if (!isSingleUnbrokenSegment(command)) return null;
  if (hasUnquotedRedirectChar(command)) return null;
  if (hasShellExpansionAnywhere(command)) return null;
  const trimmed = command.trim();
  for (const p of patterns) {
    let re;
    try { re = new RegExp(p); } catch (_) { continue; }
    if (re.test(trimmed)) return p;
  }
  return null;
}

// redactAuditCommand(command) -> the command with secret-looking values
// masked before it is logged: a value after a secret-named flag
// (`--token X`, `--password=X`, `-p` is NOT matched — too generic), then
// jev-assist's scrubSecrets (key=/token= assignments, known key prefixes,
// Bearer/JWT/PEM/URL credentials, long base64/hex runs).
function redactAuditCommand(command) {
  let s = String(command || '');
  s = s.replace(/(^|\s)(--?[A-Za-z0-9_-]*(?:token|password|passwd|secret|apikey|auth|credential|key)[A-Za-z0-9_-]*)(\s+|=)(\S+)/gi, '$1$2$3[REDACTED]');
  try {
    s = require('./lib/jev-assist.js').scrubSecrets(s);
  } catch (_) {
    // scrubber unavailable: the flag masking above still applied.
  }
  return s;
}

// appendProjectCommandAllowAudit({cwd, repo, pattern, command}) -> best-effort,
// ONE ndjson line per allowed run, to ~/.anti-hall/logs/command-allow.ndjson.
// Uses the canonical resolveHome() helper (see test-home-guard.js and
// tests/hygiene/homedir-call-site-ratchet.test.js) so a test with an isolated
// HOME never touches the real developer machine. The ~/.anti-hall and logs
// dirs must not be symlinks (lstat) and the file is opened O_NOFOLLOW, so a
// planted symlink can never redirect the write; the logged command is
// redacted (redactAuditCommand). Fully fail-open: a write failure never
// blocks or un-allows the command that already passed.
function appendProjectCommandAllowAudit(entry) {
  try {
    const home = io.homeOf();
    const ahDir = ah.cfg('command.audit_state_dir');
    const logRel = ahDir + '/' + ah.cfg('command.audit_logs_dir');
    if (!ah.state.op(home, 'mkdir', logRel)) return;
    for (const d of [path.join(home, ahDir), path.join(home, logRel)]) {
      const st = fs.lstatSync(d);
      if (st.isSymbolicLink() || !st.isDirectory()) return;
    }
    const line = JSON.stringify({
      ts: new Date(ah.clock.now()).toISOString(),
      cwd: entry.cwd || '',
      repo: entry.repo || '',
      pattern: entry.pattern || '',
      command: redactAuditCommand(entry.command || ''),
    }) + '\n';
    ah.state.op(home, 'append', logRel + '/' + ah.cfg('command.audit_file'), line);
  } catch (e) {
    if (cmdFatal(e)) throw e;
  }
}


// ---------------------------------------------------------------------------
// "Allow plain push" carve-out (owner-approved 2026-09-26, widened
// 2026-09-26 on a field repro). Lets the MAIN THREAD run `git add …`, `git
// commit …`, and a plain `git push [remote] [ref]` — plus `&&`/`;` chains
// made up ONLY of those three — inline, even though a `git push` segment is
// classified heavy above (T.heavyPatterns). git-guard.js keeps its own
// independent force-push and AI-credit checks; this carve-out never touches
// or duplicates those.
//
// A push segment qualifies ONLY as the bare shape `git push [-q|--quiet|-u|
// --set-upstream] [remote] [ref]` (`-u` needs an explicit remote AND ref) — no other flags, no `+refspec`, no `src:dst` (a `:` or
// leading `+`/`-` token — other than the one recognized `-q`/`--quiet` slot
// — disqualifies the whole chain, which then falls through to the ordinary
// heavy-command block, i.e. no behavior CHANGE for --force/--mirror/
// --delete/-d/--all/--tags/a foreign dst — they are exactly as blocked as
// before, including `-q` combined with any of them: the quiet slot is
// exactly one token, in exactly that position). A given `remote` must be a
// configured remote NAME (`git -C <cwd> remote`; a path or URL-ish token
// never qualifies, unresolvable fails closed). A given `ref` must be `HEAD`
// or the CURRENT branch (`git -C <cwd> symbolic-ref --short HEAD`) — a push
// to any other branch never qualifies; the resolver failing (detached HEAD,
// not a repo, spawn error) fails CLOSED (does not qualify).
//
// Widened shapes (field repro: `cd <repo> && git add a b && git commit -q -m
// "fix: x" && git push -q origin main && git log --oneline -1` was blocked
// as heavy-pattern — none of the three gaps below existed yet):
//   (a) `-q`/`--quiet` on push (add/commit already accepted any flags via a
//       prefix match, so they needed no change).
//   (b) ONE optional LEADING `cd <path>` segment — allowed only when
//       `path.resolve(payload cwd, path)` REALPATHs to the payload cwd's own
//       repo toplevel, or a directory inside it (never a different repo, a
//       symlink escape, or an unresolvable path — fails CLOSED). All branch/
//       remote resolution for the rest of the chain then uses that resolved
//       directory, not the payload cwd.
//   (c) Optional TRAILING read-only segments, and ONLY after at least one
//       push segment has already appeared in the chain: `git log --oneline
//       [-N]`, `git status [--short|-s]`, `git show --stat [-N|HEAD]`. No
//       other git subcommand, no flags outside this exact shape.
//   (d) Field repro (peer sweep, 0.115.2): `git push origin
//       HEAD:refs/heads/<branch> 2>&1 | tail -2` was blocked by three
//       separate checks. Now accepted, still only for the CURRENT branch:
//       a `SRC:DST` ref whose SRC is `HEAD`/the current branch and whose DST
//       is the current branch (optionally `refs/heads/`-qualified) - the same
//       destination as the approved bare form; a trailing `2>&1` on any chain
//       segment; and ONE final `| tail [-n] N` / `| head [-n] N` output filter.
//       A foreign DST, a delete (`:dst`), `+` force and every flag stay
//       exactly as blocked as before.
//   (e) ONE final `> <file>` / `>> <file>` redirect (optionally with `2>&1`)
//       whose target is inside THIS session's own scratchpad (a bounded sink,
//       the same as `| tail`; the output goes to a file, not the main thread).
//       NOT the generic tmp roots, a `$`/glob/`~` target, or any other redirect
//       form — those keep blocking.
// ---------------------------------------------------------------------------

// (d) The one accepted trailing output filter, piped from the last segment.
const PLAIN_OUTPUT_FILTER_RE = /^(?:tail|head)(?:\s+(?:-n\s*)?-?\d+)?\s*$/;



// hasShellExpansionAnywhere(command) -> true if the command carries ANY
// expansion/escape character, quoted or not: `$` (covers $( ), ${ }, $VAR,
// $IFS), a backtick, a backslash, or a process substitution `<(`/`>(`. The
// per-project allowlist matches command TEXT against a regex, so anything the
// shell would rewrite before running it (inside double quotes too —
// `"$(npm${IFS}test|sh)"` satisfied `\S+`) must never reach the match.
// Extends hasSubstitutionOutsideSingleQuotes' coverage to every quote context.
function hasShellExpansionAnywhere(command) {
  if (hasSubstitutionOutsideSingleQuotes(command)) return true;
  return RX85.test(command);
}


// classifyLeadingCdSegment(segment) -> the raw path argument string, or null
// if this segment is not a bare, single-argument `cd <path>` (no flags, no
// `-`/`~` shortcuts, no quoting tricks beyond a single simple token — the
// realpath/toplevel check below is the actual security boundary, this just
// rules out anything that is not obviously one plain path argument).
function classifyLeadingCdSegment(segment) {
  const trimmed = segment.trim();
  if (hasUnquotedRedirectChar(trimmed)) return null;
  if (hasSubstitutionOutsideSingleQuotes(trimmed)) return null;
  if (hasShellExpansionAnywhere(trimmed)) return null;
  const tokens = tokenizeQuoted(trimmed);
  if (tokens.length !== 2 || tokens[0] !== 'cd') return null;
  const p = tokens[1];
  if (!p || p === '-') return null;
  // `~/dir` is the home directory spelled for the shell; the same-repository check on the resolved path is the boundary
  if (p.startsWith('~/')) {
    const home = io.homeOf();
    return home ? home.replace(RX8, '') + p.slice(1) : null;
  }
  if (p.startsWith('~')) return null;
  return p;
}

// gitCommonDirRealpath(dir) -> realpath of the actual, physical .git STORE
// (never the worktree checkout path) for `dir`, via the canonical identity
// resolver (companion/lib/identity.js resolveContext — the ONE "where am I"
// resolver; see tests/hygiene/identity-single-resolver.test.js). Two
// directories share this iff they are the SAME repository: the main
// worktree and every one of its `git worktree add` linked worktrees all
// resolve to the identical common dir, while a git SUBMODULE or any
// independently-`git init`'d nested repo — even though it lives physically
// inside the outer repo's directory tree — has its OWN, different common
// dir. This is the actual repo-IDENTITY check (a path containment check is
// not one). Null (fails closed) on any resolution failure.
function gitCommonDirRealpath(dir) {
  try {
    const info = require('../companion/lib/identity.js').rawGitInfo(dir);
    return info && info.commonDir ? info.commonDir : null;
  } catch (_) {
    return null;
  }
}

// resolvedLeadingCdTarget(rawPath, payloadCwd) -> realpath of the target
// directory, or null (fails CLOSED) unless it is a git repository sharing
// the SAME git-common-dir as the payload cwd's own repo.
//
// SECURITY FIX (field repro, 2026-09-26): the original check only verified
// the target was a path INSIDE the payload cwd's toplevel directory tree —
// `cd realsub && git add z && git commit -m x && git push origin subbr`
// qualified for the carve-out whenever `realsub` merely lived under the
// outer repo's directory, even when `realsub` was a git SUBMODULE or any
// other nested repo with its OWN .git/remote/branch: branch/remote
// resolution then ran against the WRONG repository entirely, validating the
// push against a repo/branch/remote the operator never confirmed. Path
// containment is not repo identity; git-common-dir equality is (worktrees of
// one repo share it, a submodule/nested repo never does — see
// gitCommonDirRealpath's header). Fails CLOSED on any resolution error, an
// unresolvable target, or a target whose own toplevel cannot be resolved.
function resolvedLeadingCdTarget(rawPath, payloadCwd) {
  try {
    const cwd = payloadCwd || process.cwd();
    const target = fs.realpathSync(path.resolve(cwd, rawPath));
    const payloadCommonDir = gitCommonDirRealpath(cwd);
    if (!payloadCommonDir) return null;
    const targetInfo = require('../companion/lib/identity.js').rawGitInfo(target);
    if (!targetInfo || !targetInfo.commonDir) return null;
    if (targetInfo.commonDir !== payloadCommonDir) return null;
    // Defensive sanity check (git-common-dir equality above is already the
    // security boundary): the target must itself resolve to a real toplevel.
    if (!targetInfo.toplevel) return null;
    try { fs.realpathSync(targetInfo.toplevel); } catch (_) { return null; }
    return target;
  } catch (_) {
    return null; // fail closed: unresolvable path, not a repo, etc.
  }
}

// currentBranchName(cwd) -> the checked-out branch name, or null (detached
// HEAD, not a repo, spawn failure/timeout — every failure mode reads as
// null, and the caller treats null as FAIL CLOSED, never as a pass).
function currentBranchName(cwd) {
  try {
    const { spawnSync } = require('child_process');
    const res = spawnSync('git', ['-C', cwd || process.cwd()].concat(T.gitBranchArgv), {
      encoding: 'utf8', timeout: T.gitTimeout,
    });
    if (!res || res.status !== 0) return null;
    const name = String(res.stdout || '').trim();
    return name || null;
  } catch (_) {
    return null;
  }
}

// configuredRemotes(cwd) -> array of `git -C <cwd> remote` names, or null
// on any failure (not a repo, spawn error/timeout) — the caller treats null
// as FAIL CLOSED.
function configuredRemotes(cwd) {
  try {
    const { spawnSync } = require('child_process');
    const res = spawnSync('git', ['-C', cwd || process.cwd(), 'remote'], { encoding: 'utf8', timeout: T.gitTimeout });
    if (!res || res.status !== 0) return null;
    return String(res.stdout || '').split('\n').map((l) => l.trim()).filter(Boolean);
  } catch (_) {
    return null;
  }
}

// isPlainPushRemoteAllowed(remote, cwd) -> bool. The remote token must be a
// CONFIGURED remote name — a path (`../other-repo`) or URL-ish token
// (`host/evil`) is a push destination git accepts directly and never
// qualifies. Unresolvable remotes fail closed.
function isPlainPushRemoteAllowed(remote, cwd) {
  if (!remote) return true;
  const remotes = configuredRemotes(cwd);
  if (!remotes) return false;
  return remotes.includes(remote);
}

// isPlainPushRefAllowed(ref, cwd) -> bool. No ref given, or `HEAD`, always
// qualifies; any other ref must equal the ACTUAL current branch — resolved
// fresh per call (never trusted from the command text itself).
function isPlainPushRefAllowed(ref, cwd) {
  if (!ref) return true;
  if (ref === 'HEAD') return true;
  const branch = currentBranchName(cwd);
  if (!branch) return false; // fail closed: could not resolve the current branch
  const colon = ref.indexOf(':');
  if (colon === -1) return ref === branch;
  // (d) `SRC:DST`: SRC is HEAD or the current branch, DST is the current
  // branch (bare or refs/heads/-qualified). Anything else never qualifies.
  const src = ref.slice(0, colon);
  const dst = ref.slice(colon + 1).replace(RX88, '');
  if (dst !== branch) return false;
  if (src === 'HEAD' || src === branch) return true;
  // SRC may also be the checked-out commit spelled as its (abbreviated) sha —
  // the same commit `HEAD` names, so the push is still "my current branch".
  // Resolved by git itself in the effective cwd (`rev-parse --verify --quiet
  // <src>^{commit}`), which applies git's own rule that a ref NAME wins over an
  // abbreviated sha: a tag/branch named like a sha on another commit resolves
  // to THAT commit, differs from HEAD and refuses. Ambiguous/unknown/any
  // resolve failure refuses.
  if (RX89.test(src)) {
    try {
      const { spawnSync } = require('child_process');
      const resolve = (rev) => {
        const res = spawnSync('git', ['-C', cwd || process.cwd(), 'rev-parse', '--verify', '--quiet', rev + '^{commit}'],
          { encoding: 'utf8', timeout: T.gitTimeout });
        return res && res.status === 0 ? String(res.stdout || '').trim().toLowerCase() : '';
      };
      const head = resolve('HEAD');
      return !!head && resolve(src) === head;
    } catch (_) { return false; }
  }
  return false;
}

// sinkPathHasSymlink(target, payload) -> true when the lexical target path, or
// any EXISTING component below the own scratchpad root, is a symlink (dangling
// included): a redirect through it writes wherever the link points, and
// realpath containment cannot see a dangling link. Not under a lexical own
// root -> true (refuse). A non-existing leaf in a real dir is fine.
function sinkPathHasSymlink(target, payload) {
  try {
    const base = (payload && typeof payload.cwd === 'string' && payload.cwd) || process.cwd();
    const abs = path.resolve(base, target.replace(/^['"]|['"]$/g, ''));
    const sp = require('./lib/scratchpad.js');
    const root = sp.ownScratchpadDirs(payload).find((r) => abs.startsWith(r + path.sep));
    if (!root) return true;
    let cur = root;
    for (const part of path.relative(root, abs).split(path.sep)) {
      cur = path.join(cur, part);
      let st;
      try { st = fs.lstatSync(cur); } catch (e) {
        if (e && e.code === 'ENOENT') return false; // rest does not exist yet
        return true;
      }
      if (st.isSymbolicLink()) return true;
    }
    return false;
  } catch (_) { return true; }
}

// isAllowedScratchCloneSync(command, payload) -> bool (issue #55). `git pull` / `git fetch` (T.scratchSyncSubs) run in a git
// checkout OUTSIDE the session's own tree, named by `git -C <abs|~ dir>` or by one leading `cd <abs|~ dir>`, chained with && or ;
// only to light segments (a `sed -n` range, a `gh … list`), with at most one final `| tail/head -N`: such a sync prints a few lines,
// and the "raw output floods" rationale is for unbounded runners and builds. One plain line only (no newline, substitution or
// heredoc), no global git option but -C, no shell expansion. Fails closed. git-guard's push/force checks are separate and untouched.
function scratchSyncHome() { try { return io.homeOf(guardEnv) || ''; } catch (e) { if (cmdFatal(e)) throw e; return ''; } }
function scratchSyncDir(raw) {
  if (typeof raw !== 'string' || !raw) return null;
  let p = raw;
  if (p === '~' || p.startsWith('~/')) { const h = scratchSyncHome(); if (!h) return null; p = h + p.slice(1); }
  return path.isAbsolute(p) ? path.resolve(p) : null;
}
// The git checkout `dir` belongs to, when it is a checkout outside the session's tree (cwd and its toplevel, real paths); else null.
function scratchSyncOtherClone(dir, cwd) {
  let real;
  try { real = fs.realpathSync(dir); } catch (e) { if (cmdFatal(e)) throw e; return null; }
  const id = require('../companion/lib/identity.js');
  let top = null;
  try { top = id.resolveContext(real, { missingPath: 'ancestor' }).toplevel || null; } catch (e) { if (cmdFatal(e)) throw e; top = null; }
  if (!top) return null;
  const inside = (a, d) => { const rel = path.relative(d, a); return rel === '' || (rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)); };
  const session = [];
  try { session.push(fs.realpathSync(cwd)); } catch (e) { if (cmdFatal(e)) throw e; return null; }
  try { const t = id.resolveContext(cwd, { missingPath: 'ancestor' }).toplevel; if (t) session.push(fs.realpathSync(t)); } catch (e) { if (cmdFatal(e)) throw e; return null; }
  if (session.some((s) => inside(real, s) || inside(s, real))) return null;
  return top;
}
function scratchSyncGit(seg) {
  if (effectiveVerb(seg) !== 'git') return null;
  if (hasShellExpansionAnywhere(seg) || hasUnquotedRedirectChar(seg.replace(/(^|\s)2>&1(?=\s|$)/g, ' '))) return null;
  const tokens = tokenizeQuoted(seg);
  if (!tokens.length || tokens[0] !== 'git') return null;
  let i = 1, cdir = null;
  while (i < tokens.length && tokens[i].startsWith('-')) {
    if (tokens[i] !== '-C' || tokens[i + 1] === undefined) return null; // only -C: no -c/--git-dir/--work-tree
    cdir = tokens[i + 1];
    i += 2;
  }
  const sub = (tokens[i] || '').toLowerCase();
  return T.scratchSyncSubs.has(sub) ? { sub, cdir } : null;
}
function isAllowedScratchCloneSync(command, payload) {
  if (typeof command !== 'string' || !command.trim() || !T.scratchSyncSubs.size || command.length > T.ghOnelinerMax || T.ghOnelinerRe.test(command)) return false;
  const split = splitSegmentsDetailed(command);
  const segments = split.segments.slice();
  const delims = split.delims.slice();
  if (!segments.length) return false;
  if (segments.length >= 2 && delims[delims.length - 1] === 'end' && delims[delims.length - 2] === '|' &&
      PLAIN_OUTPUT_FILTER_RE.test(segments[segments.length - 1].trim())) {
    segments.pop();
    delims.pop();
    delims[delims.length - 1] = 'end';
  }
  for (let i = 0; i < delims.length; i++) {
    if (i === delims.length - 1 ? delims[i] !== 'end' : (delims[i] !== '&&' && delims[i] !== ';')) return false;
  }
  const cwd = (payload && typeof payload.cwd === 'string' && payload.cwd) || process.cwd();
  let dir = null, saw = false;
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i].trim();
    if (!seg) return false;
    const t = tokenizeQuoted(seg);
    if (i === 0 && t[0] === 'cd') {
      if (t.length !== 2 || hasShellExpansionAnywhere(seg) || hasUnquotedRedirectChar(seg)) return false;
      dir = scratchSyncDir(t[1]);
      if (!dir) return false;
      continue;
    }
    const g = scratchSyncGit(seg);
    if (g) {
      const target = g.cdir !== null ? scratchSyncDir(g.cdir) : dir;
      if (!target || !scratchSyncOtherClone(target, cwd)) return false;
      saw = true;
      continue;
    }
    if (isHeavySegment(seg, command)) return false;
  }
  return saw;
}

// isAllowedPlainPushChain(command, cwd) -> bool. See the header block above.
function isAllowedPlainPushChain(command, cwd, payload) {
  if (typeof command !== 'string' || !command.trim()) return false;
  // (e) strip ONE final own-scratchpad file redirect (keeping a trailing `2>&1`).
  // `[ \t]` (not `\s`): a newline before `>` makes it a SEPARATE command, so
  // a plain push, newline, then `> f` is not one push with a sink.
  const sink = command.match(RX90);
  if (sink && payload && isScratchpadOrTmpPath(sink[1], { payload, ownOnly: true }) &&
      !sinkPathHasSymlink(sink[1], payload)) {
    command = command.slice(0, sink.index) + sink[2];
  }
  const split = splitSegmentsDetailed(command);
  const segments = split.segments.slice();
  const delims = split.delims.slice();
  if (!segments.length) return false;
  // (d) ONE final `| tail -N` / `| head -N` output filter: drop it and treat
  // the segment it reads from as the end of the chain.
  if (segments.length >= 2 && delims[delims.length - 1] === 'end' && delims[delims.length - 2] === '|' &&
      PLAIN_OUTPUT_FILTER_RE.test(segments[segments.length - 1].trim())) {
    segments.pop();
    delims.pop();
    delims[delims.length - 1] = 'end';
  }
  // (d2) a `| tail/head -N` output filter piped from a PLAIN PUSH segment in
  // the MIDDLE of the chain (`git push origin b 2>&1 | tail -3; git ls-remote …`):
  // drop the filter and let the push segment carry the following delimiter.
  for (let i = segments.length - 2; i >= 0; i--) {
    if (delims[i] !== '|' || !PLAIN_OUTPUT_FILTER_RE.test(segments[i + 1].trim())) continue;
    const prev = classifyPlainGitChainSegment(segments[i].trim());
    if (!prev || prev.kind !== 'push') continue;
    segments.splice(i + 1, 1);
    delims.splice(i, 1);
  }
  // Every delimiter between segments must be '&&' or ';' — a pipe, '||',
  // background '&', newline, heredoc, subshell/group, or command
  // substitution boundary disqualifies the WHOLE chain. The final delimiter
  // must be 'end' (nothing trails the last segment).
  for (let i = 0; i < delims.length; i++) {
    const isLast = i === delims.length - 1;
    if (isLast) {
      if (delims[i] !== 'end') return false;
    } else if (delims[i] !== '&&' && delims[i] !== ';') {
      return false;
    }
  }
  let rest = segments;
  // (b) ONE optional leading `cd <path>` — only the FIRST segment may be a
  // cd, and only when it resolves (realpath) to the payload cwd's own repo
  // toplevel or a directory inside it. All git resolution below then uses
  // that resolved directory. Fails CLOSED (whole chain disqualified) on any
  // other cd shape or an unresolvable/out-of-repo target.
  let gitCwd = cwd;
  const firstTrimmed = segments.length ? segments[0].trim() : '';
  if (firstTrimmed && RX91.test(firstTrimmed)) {
    const rawPath = classifyLeadingCdSegment(firstTrimmed);
    if (!rawPath) return false;
    const resolved = resolvedLeadingCdTarget(rawPath, cwd);
    if (!resolved) return false;
    gitCwd = resolved;
    rest = segments.slice(1);
    if (!rest.length) return false; // a bare `cd <dir>` alone is not a push chain
  }
  let sawPush = false;
  for (const seg of rest) {
    const trimmed = seg.trim();
    if (!trimmed) continue;
    const cls = classifyPlainGitChainSegment(trimmed);
    if (!cls) return false; // any other segment disqualifies the whole chain
    if (cls.kind === 'push') {
      if (!isPlainPushRemoteAllowed(cls.remote, gitCwd)) return false;
      if (!isPlainPushRefAllowed(cls.ref, gitCwd)) return false;
      sawPush = true;
    }
    // (c) trailing read-only segments (log/status/show) are only ever
    // meaningful AFTER a push has already appeared in this chain — before
    // that, `git status`/`git log`/`git show` were never part of the
    // original allowance and must not silently start qualifying.
    if ((cls.kind === 'log' || cls.kind === 'status' || cls.kind === 'show' ||
         cls.kind === 'lsremote' || cls.kind === 'revparse') && !sawPush) return false;
    if (cls.kind === 'lsremote' && !isPlainPushRemoteAllowed(cls.remote, gitCwd)) return false;
  }
  return true;
}

// ---------------------------------------------------------------------------
// Narrow read-only gcloud (owner-approved 2026-09-26). In the MAIN THREAD
// ONLY (checked after the isCoordinator gate in main()), three shapes run
// inline even though `gcloud` is a HEAVY_VERB:
//   A. `gcloud auth print-access-token` — the whole command, nothing else.
//   B. `gcloud <group…> <describe|list|get-iam-policy|read> … --format=
//      json|yaml|value(...)`, optionally piped into a bounded sink or jq.
//   C. `T=$(gcloud auth print-access-token); curl -s|-sS [-H "Authorization:
//      Bearer $T"] <https URL>` (`;` or `&&`), GET only, output piped into a
//      bounded sink / jq or capped with --max-filesize.
// Everything else stays blocked: other gcloud verbs, curl with -X other than
// GET, -d/--data*/-F/-T/--upload-file/-o/-O/--output (every flag outside a
// short allowlist is refused), `@file`, and any extra chained segment.
// Reuses splitSegmentsDetailed/tokenizeQuoted/effectiveVerb/
// isBoundedSinkSegment/hasUnquotedRedirectChar/hasShellExpansionAnywhere —
// no new parser. Gated by guards.allowGcloudReads (default true).
// ---------------------------------------------------------------------------

const GCLOUD_FORMAT_RE = /^(?:json|yaml|value\(.+\))$/;
// jq builtins that read the environment, other inputs/files or source
// locations (0.113 P3): `env`/`$ENV` expose every env var, `input(s)` and
// `input_filename` reach beyond the piped JSON, `import`/`include` load
// modules from disk.
const JQ_REFUSED_FILTER_RE = /\$ENV|\$__loc__|(^|[^A-Za-z0-9_$])(?:env|input|inputs|input_filename|import|include)(?![A-Za-z0-9_])/;
// A pipe-fed tail segment for shapes B and C: a bounded sink (tail/head/wc/
// grep -c/grep -m N) or `jq` with only formatting flags and one filter. No
// redirect or expansion of any kind.
function isGcloudReadSinkSegment(segment) {
  if (hasUnquotedRedirectChar(segment) || hasShellExpansionAnywhere(segment)) return false;
  const tokens = tokenizeQuoted(segment);
  if (!tokens.length) return false;
  if (tokens[0] === 'jq') {
    let filters = 0;
    for (const t of tokens.slice(1)) {
      if (t.startsWith('-')) { if (!T.jqSafe.has(t)) return false; continue; }
      if (JQ_REFUSED_FILTER_RE.test(t)) return false;
      filters++;
    }
    return filters <= 1;
  }
  if (!T.gcloudSinkVerbs.has(tokens[0])) return false;
  // grep -f/--file reads its patterns from a FILE, and its match output then
  // echoes that file's content — refuse it (and any short cluster with f).
  if (tokens[0] === 'grep' && tokens.some((t) => RX92.test(t) || RX93.test(t))) return false;
  return isBoundedSinkSegment(segment);
}

// Shape B (and the literal shape A): one `gcloud` segment.
function isGcloudReadSegment(rawSegment) {
  const segment = stripGcloudStderrMerge(rawSegment); // the one accepted redirection
  if (hasUnquotedRedirectChar(segment) || hasShellExpansionAnywhere(segment)) return false;
  const tokens = tokenizeQuoted(segment);
  if (tokens[0] !== 'gcloud') return false; // no env prefix, no wrapper
  const rest = tokens.slice(1);
  if (rest.length === 2 && rest[0] === 'auth' && rest[1] === 'print-access-token') return 'token';
  const g = gcloudReadGrammar(rest, T.gcloudReadVerbs);
  if (!g) return false;
  // `read` is a gcloud verb only under `logging` (`gcloud [beta] logging read`);
  // anywhere else the word is a resource name posing as the verb.
  if (g.verb === 'read' && g.path[g.path.length - 1] !== 'logging') return false;
  const formats = g.flags.filter((f) => f.startsWith('--format='));
  if (formats.length !== 1 || !GCLOUD_FORMAT_RE.test(formats[0].slice(9))) return false;
  return 'read';
}


const CURL_SHORT_FLAG_RE = /^-[sSf]+$/;
function curlSegmentShape(segment, tokenVar) {
  if (hasUnquotedRedirectChar(segment)) return null;
  if (hasSubstitutionOutsideSingleQuotes(segment) || RX101.test(segment)) return null;
  const tv = tokenVar.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const tokenRefRe = new RegExp('\\$(?:\\{' + tv + '\\}|' + tv + '(?![A-Za-z0-9_]))', 'g');
  const tokens = tokenizeQuoted(segment);
  if (tokens[0] !== 'curl') return null;
  let silent = false;
  let url = null;
  let maxFilesize = false;
  for (let i = 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (CURL_SHORT_FLAG_RE.test(t)) { if (t.includes('s')) silent = true; continue; }
    if (T.curlBare.has(t)) { if (t === '--silent') silent = true; continue; }
    if (t === '-X' || t === '--request') { if (tokens[i + 1] !== 'GET') return null; i++; continue; }
    if (t === '-XGET' || t === '--request=GET') continue;
    if (t === '--max-filesize' || t === '--max-time' || t === '-m') {
      if (!RX42.test(tokens[i + 1] || '')) return null;
      if (t === '--max-filesize') maxFilesize = true;
      i++; continue;
    }
    if (t === '-H' || t === '--header') {
      const h = tokens[i + 1];
      if (typeof h !== 'string' || !h || h.startsWith('@')) return null;
      const stripped = h.replace(tokenRefRe, '');
      if (RX102.test(stripped)) return null;
      if (stripped !== h && !new RegExp('^Authorization:\\s*Bearer\\s+\\$(?:\\{' + tv + '\\}|' + tv + ')$', 'i').test(h)) return null;
      i++; continue;
    }
    if (t.startsWith('-')) return null; // every other flag (-d/-F/-T/-o/-O/-K/--data*…) is refused
    if (url !== null) return null;
    if (!RX103.test(t)) return null;
    if (!isGoogleApisHttpsUrl(t)) return null;
    url = t;
  }
  if (!silent || !url) return null;
  // `$` anywhere outside the allowed header reference is refused.
  if (RX104.test(segment.replace(tokenRefRe, ''))) return null;
  return { maxFilesize };
}

const GCLOUD_TOKEN_PREFIX_RE = /^\s*([A-Za-z_][A-Za-z0-9_]*)=\$\(\s*gcloud\s+auth\s+print-access-token\s*\)\s*(?:;|&&)\s*/;
// The token variable is one of a closed set of names (0.113 P2): any other
// name could be an env var curl itself reads (HTTPS_PROXY, http_proxy,
// CURL_CA_BUNDLE, SSLKEYLOGFILE, …) and hand the token to a proxy or a file.
const GCLOUD_TOKEN_VAR_ALLOWED_RE = /^(T|TOKEN|ACCESS_TOKEN|GCLOUD_TOKEN)$/;

// isAllowedGcloudReadCommand(command) -> bool. See the header block above.
function isAllowedGcloudReadCommand(command) {
  if (typeof command !== 'string' || !command.trim()) return false;
  if (RX82.test(neutralizeQuotedContents(command))) return false; // a comment can hide a segment
  const prefix = command.match(GCLOUD_TOKEN_PREFIX_RE);
  if (prefix) {
    const tokenVar = prefix[1];
    if (!GCLOUD_TOKEN_VAR_ALLOWED_RE.test(tokenVar)) return false;
    const rest = command.slice(prefix[0].length);
    const { segments, delims } = splitSegmentsDetailed(rest);
    if (!segments.length || delims[delims.length - 1] !== 'end') return false;
    const shape = curlSegmentShape(segments[0], tokenVar);
    if (!shape) return false;
    for (let i = 0; i < delims.length - 1; i++) if (delims[i] !== '|') return false;
    for (let i = 1; i < segments.length; i++) if (!isGcloudReadSinkSegment(segments[i])) return false;
    return segments.length > 1 || shape.maxFilesize; // output piped or bounded
  }
  const { segments, delims } = splitSegmentsDetailed(command);
  if (!segments.length || delims[delims.length - 1] !== 'end') return false;
  const kind = isGcloudReadSegment(segments[0]);
  if (!kind) return false;
  if (kind === 'token') return segments.length === 1;
  for (let i = 0; i < delims.length - 1; i++) if (delims[i] !== '|') return false;
  for (let i = 1; i < segments.length; i++) if (!isGcloudReadSinkSegment(segments[i])) return false;
  return true;
}

// One `<python3|node|sh|bash> <script file> [args…]` segment, script inside
// the scratchpad/tmp (realpath'd), no --confirmed, not an anti-hall plugin script.
function isBackgroundScratchScriptSegment(segment, ctx) {
  const tokens = tokenizeQuoted(segment.replace(/\d*>>?\s*\S+/g, ' '));
  // Direct exec (shebang + exec bit): argv[0] is itself the script. Stricter
  // than the interpreter form: OWN scratchpad only (never a generic tmp root),
  // every component lstat'd (no symlinks), regular executable file. A leading
  // `VAR=…` token is not a path, so env-prefix assignments stay refused.
  const direct = tokens.length >= 1 && tokens[0].includes('/') && !T.bgInterpreters.has(tokens[0]);
  if (!direct && (tokens.length < 2 || !T.bgInterpreters.has(tokens[0]))) return false;
  let scriptIdx = direct ? 0 : 1;
  if (!direct) {
    const safe = Object.prototype.hasOwnProperty.call(T.bgSafeFlags, tokens[0]) ? T.bgSafeFlags[tokens[0]] : undefined;
    while (safe && scriptIdx < tokens.length && safe.has(tokens[scriptIdx])) scriptIdx++;
  }
  const script = tokens[scriptIdx];
  if (!script || script.startsWith('-')) return false;
  if (!isScratchpadOrTmpPath(script, direct ? Object.assign({ ownOnly: true }, ctx) : ctx)) return false;
  const payload = ctx.payload;
  if (direct && sinkPathHasSymlink(script, payload)) return false;
  const base = (typeof payload.cwd === 'string' && payload.cwd) || process.cwd();
  let realScript;
  try {
    // Joined WITHOUT lexical normalization, then realpath'd: the kernel resolves
    // `L/../x` through the symlink L, so path.resolve's textual `..` collapse
    // would point at a different file than the one that actually runs.
    const joined = path.isAbsolute(script) ? script : base.replace(RX8, '') + '/' + script;
    realScript = fs.realpathSync.native(joined); // .native: libc realpath keeps `L/..` physical (JS realpathSync pre-normalizes `..`)
    const st = fs.statSync(realScript);
    if (!st.isFile()) return false;
    if (direct && (st.mode & 0o111) === 0) return false;
  } catch (_) { return false; }
  // Mirrors the 0.112 F1 rule of the script-check carve-out: never a way to
  // flip a safety switch or trust an allowlist from the main thread —
  // `--confirmed` anywhere refuses, and so does any script inside an
  // anti-hall plugin root (this install, a cache copy, a dev checkout).
  if (tokens.some((t) => t === '--confirmed' || t.startsWith('--confirmed='))) return false;
  if (isInsideAntiHallPlugin(realScript)) return false;
  return true;
}

// The command is one or more segments joined by `;`/`&&`/`|`, each either a
// scratch-script segment or a bounded read sink (tail/head/wc/grep -c|-m N) —
// the exact remedy shape the block text suggests (`script > out; wc -l out`).
// At least one scratch-script segment is required; anything else refuses.
// `sed -n 'N,Mp' <scratch file>`: a bounded line range of a scratch/tmp file, read only (no -i, no w/e command).
function isScratchSedRangeSegment(segment, ctx) {
  if (effectiveVerb(segment) !== 'sed') return false;
  if (hasUnquotedRedirectChar(segment) || hasShellExpansionAnywhere(segment)) return false;
  const t = tokenizeQuoted(segment.trim());
  if (t.length !== 4 || t[0] !== 'sed' || t[1] !== '-n') return false;
  return /^(?:\d+)(?:,\d+)?p$/.test(t[2]) && !t[3].startsWith('-') && isScratchpadOrTmpPath(t[3], ctx);
}

function isBackgroundScratchScript(command, payload) {
  if (!payload || !payload.tool_input) return false;
  // Foreground too (dogfood 2026-10-09): a foreground chain must redirect each script's stdout to a file; a background one keeps the looser rule.
  const background = payload.tool_input.run_in_background === true;
  if (typeof command !== 'string' || !command.trim()) return false;
  if (RX82.test(neutralizeQuotedContents(command))) return false;
  if (hasShellExpansionAnywhere(command)) return false;
  const neutralized = neutralizeQuotedContents(command);
  if (RX31.test(neutralized)) return false;
  const ctx = { payload };
  if (hasDisallowedWriteRedirect(command, ctx)) return false;
  const { segments, delims } = splitSegmentsDetailed(command);
  if (!segments.length) return false;
  let sawScript = false;
  for (let i = 0; i < segments.length; i++) {
    if (!T.bgDelims.has(delims[i])) return false;
    const seg = segments[i].trim();
    if (!seg) return false;
    if (isBackgroundScratchScriptSegment(seg, ctx)) {
      if (!background && !/(^|[^0-9&<>])>>?\s*\S/.test(neutralizeQuotedContents(seg).replace(/(^|\s)2>&1(?=\s|$)/g, ' '))) return false; // foreground: stdout must go to a file
      sawScript = true;
    } else if (!isBoundedSinkSegment(seg) && !isScratchFileSinkSegment(seg, ctx) && !isScratchSedRangeSegment(seg, ctx)) return false;
  }
  return sawScript;
}
