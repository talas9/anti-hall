// check = "git" (PreToolUse on Bash): the git guard. Blocks force pushes and remote ref deletion, AI self-credit in commit
// messages and in gh pr/issue/release bodies, session handovers in a commit, writes into the plugin launcher directory, and
// the same behind aliases, shell definitions, wrappers, runners (xargs, find -exec, parallel), eval and `sh -c`. Heredoc
// bodies whose consumer is not a shell are data and are masked before the shell scans. Mirrors hooks/git-guard.js and
// hooks/lib/git-alias-scan.js; every table, pattern, limit and text is in git.toml / limits.toml (git.*), the engine supplies
// only the file system, `git` process, settings and Jev primitives (`ah.*`).
//
// A script failure (an exception, a stack overflow on a pathological command, the time limit) is the engine's fail-open/fail-closed policy, never a hand-back.
// What the Node hook read from its own process (its working directory) is answered by lib/73-state.js (78-hook-proc); a file over one read is
// scanned at its head and tail; a Jev consult gets the time the request has left.
'use strict';

// ---------------------------------------------------------------------------------------------------------------------
// tables: built from the defaults when the defaults generation changes

var GT = null, GTGEN = -1;

function gitEsc(s) { return s.replace(/[.*+?^${}()|[\]\\\/]/g, '\\$&'); }

function gitBuildTables() {
  const c = (k) => ah.cfg('git.' + k);
  const set = (a) => new Set(a);
  const words = (s) => set(s.split(/\s+/).filter(Boolean));
  const t = {};
  t.wrappers = c('wrappers');
  t.shellVerbs = set(c('shell_verbs'));
  t.findExec = set(c('find_exec_flags')); t.parallelSep = set(c('parallel_separators'));
  t.copyVerbs = set(c('copy_verbs')); t.gitBuiltins = set(c('git_builtins')); t.gitOptsWithValue = set(c('git_opts_with_value'));
  t.pushLongOpts = c('push_long_opts'); t.commitCreating = set(c('commit_creating'));
  t.commitLong = c('commit_long'); t.commitLongValue = set(c('commit_long_value'));
  t.commitValueOpts = set(c('add_commit_value_opts')); t.commitClusterValueFlags = c('commit_cluster_value_flags');
  t.backstopCommitSubs = set(c('backstop_commit_subs'));
  t.noopEditors = c('noop_editors');
  t.ghSubs = c('gh_subs'); t.ghActions = c('gh_actions');
  t.ghValueOpts = set(c('gh_value_opts')); t.ghValuePrefixes = c('gh_value_prefixes');
  t.ghFileOpts = set(c('gh_file_opts')); t.ghFilePrefixes = c('gh_file_prefixes');
  t.heredocSafeVerbs = set(c('heredoc_safe_verbs')); t.heredocGitMsgSubs = set(c('heredoc_git_msg_subs'));
  t.hdNotesSubs = set(c('hd_notes_subs')); t.hdGhSubs = set(c('hd_gh_subs')); t.hdGhActions = set(c('hd_gh_actions'));
  t.hdDenyFirst = set(c('hd_deny_first'));
  t.hdSedRange = new RegExp(c('hd_sed_range')); t.hdSedScript = new RegExp(c('hd_sed_script'));
  t.hdSedOperand = new RegExp(c('hd_sed_operand')); t.hdAssign = new RegExp(c('hd_assign'));
  t.hdVarDeny = set(c('hd_var_deny')); t.hdVarDenyPrefix = c('hd_var_deny_prefix');
  t.hdBadDirs = set(c('hd_bad_dirs')); t.gitHookNames = set(c('git_hook_names')); t.hdDataExt = set(c('hd_data_ext'));
  t.hdSinks = set(c('hd_sinks_basic').concat(c('hd_sinks_fd')));
  const read = [c('hd_read_long').join(' '), c('hd_read_val').join(' '), c('hd_read_opt').join(' ')];
  const spec = (o) => {
    let l = o.l || '', L = o.big_l || '', O = o.big_o || '';
    if (o.read) { l = read[0] + ' ' + l; L = read[1] + ' ' + L; O = read[2] + ' ' + O; }
    if (o.l_extra) l = l + ' ' + o.l_extra;
    return { s: o.s || '', v: o.v || '', o: o.o || '', l: words(l), L: words(L), O: words(O), num: !!o.num, strict: !!o.strict };
  };
  t.hdSpecs = new Map(Object.entries(c('hd_specs')).map(([k, v]) => [k, spec(v)]));
  t.hdGhSpec = spec(c('hd_gh_spec'));
  t.launcherDirRe = new RegExp(c('launcher_dir_pattern').replace(/^\(\?i\)/, ''), 'i');
  t.coauthor = new RegExp('^[ \\t]*' + gitEsc(c('self_credit_coauthor_key')) + '[ \\t]*[:=][^\\n]*(' +
    c('credit_coauthor_alts').map(gitEsc).concat([gitEsc(c('credit_gpt').prefix) + '[' + c('credit_gpt').versions + '][^a-z0-9]',
      gitEsc(c('credit_gpt').prefix) + '[' + c('credit_gpt').versions + ']$']).join('|') + ')', 'im');
  t.generated = new RegExp('^[ \\t]*[^A-Za-z0-9 \\t]{0,2}[ \\t]*' + gitEsc(c('self_credit_generated_prefix')) + '\\[?(' +
    c('credit_generated_alts').map(gitEsc).join('|') + ')\\b', 'im');
  t.ghBody = new RegExp(c('gh_body_markers').map(gitEsc).join('|'), 'i');
  // GH #457: a session trailer key (any value) and a session link on a line of its own or behind a trailer key
  t.sessionKey = new RegExp('^[ \\t]*(?:' + c('credit_session_keys').map(gitEsc).join('|') + ')[ \\t]*[:=]', 'im');
  t.sessionUrl = new RegExp('^[ \\t]*(?:[A-Za-z][A-Za-z -]*[ \\t]*[:=][ \\t]*)?(?:https?://)?(?:' + c('credit_url_markers').map(gitEsc).join('|') + ')', 'im');
  // the patterns are matched sticky at index k of the whole text, so one that looks BEFORE k (a lookbehind, \b / \B, a `^` anywhere)
  // would see text it must not. A bad pattern never throws (the git guard is fail-closed, so a throw would block every Bash call):
  // it is dropped and named once per session in an advisory (S.badExpansion), and the rest keep working. The look-back tokens are
  // found left to right with escapes (a literal `\\b` is a backslash and a `b`) and character classes (`[^a]`, `[\b]`) skipped over.
  t.badExpansion = [];
  t.expansionSticky = [];
  const lookBack = /(\\[bB]|\(\?<[=!]|\^)|\\[\s\S]|\[(?:\\[\s\S]|[^\]\\])*\]/g;
  for (const p of c('commit_expansion_patterns')) {
    let re = null;
    lookBack.lastIndex = 0;
    let m = lookBack.exec(p);
    while (m !== null && m[1] === undefined) m = lookBack.exec(p);
    if (m === null) { try { re = new RegExp('(?:' + p + ')', 'y'); } catch (e) { re = null; } }
    if (re === null) t.badExpansion.push(p); else t.expansionSticky.push(re);
  }
  if (t.badExpansion.length) { try { ah.metric('git_expansion_pattern_dropped', []); } catch (e) { /* counting never fails a hook */ } }
  t.expansionAllow = c('commit_expansion_allow').map((p) => new RegExp(p));
  t.pushSkipOpts = set(c('push_skip_opts'));
  t.sameCallSubs = set(c('push_same_call_subs'));
  t.sameCallAlways = set(c('push_same_call_always'));
  t.sameCallNeedMsg = set(c('push_same_call_need_message'));
  t.sameCallOpts = c('push_same_call_opts').map((p) => new RegExp(p));
  t.sameCallNoCommitOpts = c('push_same_call_no_commit_opts').map((p) => new RegExp(p));
  t.sameCallNoEditSubs = set(c('push_same_call_no_edit_subs'));
  t.sameCallNoEditOpt = c('push_same_call_no_edit_opt');
  t.scriptRunVerbs = set(c('script_run_verbs'));
  t.scriptInertLine = new RegExp(c('script_inert_line_re'));
  t.sameCallHeredoc = new RegExp(c('push_same_call_quoted_heredoc'));
  t.sameCallHereString = new RegExp(c('push_same_call_here_string'));
  t.trailerKeys = c('self_credit_trailer_keys');
  t.forwardEnvRe = new RegExp('^(?:GIT_CONFIG_(?:' + c('forward_config_names').concat(c('forward_config_indexed').map((p) => gitEsc(p) + '\\d+')).join('|') + ')|' +
    c('forward_env_names').map(gitEsc).join('|') + ')$');
  t.fileWriteHeredoc = c('re_file_write_heredoc'); t.fileWriteRedirect = c('re_file_write_redirect');
  t.fileWriteTee = c('re_file_write_tee'); t.fileWriteEcho = c('re_file_write_echo');
  t.maxRecursion = c('max_recursion'); t.aliasDepth = c('alias_depth'); t.launcherHops = c('launcher_hops');
  t.inlineDepth = c('inline_depth'); t.heredocLevels = c('heredoc_levels'); t.varHops = c('var_hops');
  t.cdMaxChars = c('cd_max_chars'); t.cdMaxSegments = c('cd_max_segments'); t.maxChain = c('max_chain');
  t.pathArgMaxChars = c('path_arg_max_chars'); t.shown = c('shown_hits'); t.handoverAddsMax = c('handover_adds_max');
  t.commitHashLen = c('commit_hash_len'); t.commitHashShort = c('commit_hash_short');
  return t;
}

function gitTables() {
  const g = ahHost.cfgGen();
  if (GT === null || g !== GTGEN) { GT = gitBuildTables(); GTGEN = g; }
  return GT;
}

// ---------------------------------------------------------------------------------------------------------------------
// per-call state (one decide() = one hook invocation)

var S = null;
var TB = null;

function gitFreshState(raw, cwd, session) {
  return {
    shellReading: false, anotherReading: false,
    raw: raw, procCwd: cwd, session: session, home: '', overflow: false, wrapperUnsure: false, repls: [],
    launcherFsBudget: ah.cfg('git.budget_launcher_fs'), launcherCmdText: '',
    handoverQueryBudget: ah.cfg('git.budget_handover_queries'), handoverSkipped: 0, handoverEvalBudget: ah.cfg('git.budget_handover_evals'),
    handoverQueryCache: new Map(), handoverAdds: [], handoverOn: null,
    keyOf: new Map(), pushChecks: new Map(), pushUnchecked: false, scriptUnchecked: null, scriptBlocked: null, textScan: 0, repoBlocked: null, creditCache: new Map(), jevMemo: new Map(), jevSpentMs: 0,
    quotedLiteralsCache: null, stdinCandidateCache: null, hdOn: null, aliasOn: null, reuseOn: null,
    gitCache: new Map(), lookupCut: false, aliasCache: new Map(), shellDefsCache: new Map(), depthGuard: 0,
  };
}

function gitSettingOn(key) { return ah.settings.bool(key); }

// gm(opts) -> the block text in the shared layout (hooks/lib/block-message.js, guard git-guard).
function gitClean(s) { return String(s).split(/\s+/).filter(Boolean).join(' '); }
function gm(o) {
  return text.message('block', ah.cfg('git.guard_name'), o);
}
// a configured message table ({what, why, instead, override}) rendered with {name} arguments
function gmKey(key, args) {
  const m = ah.cfg('git.' + key), r = (s) => (s === undefined ? '' : text.render(s, args || {}));
  const out = gm({ what: r(m.what), why: r(m.why), instead: r(m.instead), override: r(m.override) });
  if (S) S.keyOf.set(out, key);
  return out;
}
function skipCmd(k) {
  return text.render(ah.cfg('git.skip_command'), { key: k });
}

// ---------------------------------------------------------------------------------------------------------------------
// tokenizer, segments, effective verb

const CMDSUBST_SENTINEL = '\x00CMDSUBST\x00';

// tokenize and splitSegments are pure in their argument and the scan asks for the same segments again and again (aliases, backstops,
// runners, shell definitions): the answers are kept for the call (decide clears them) and token arrays are shared with the wrapper parser.
// Callers that replace tokens must copy the array first.
var TOK_MEMO = new Map(), SEG_MEMO = new Map(), WRAPPER_MEMO = new Map(), ENV_MEMO = new Map(), XARGS_MEMO = new Map();
function tokenize(segment) {
  // The backstop strips leading whitespace that the segment scan keeps. These four characters are ignored by tokenizeUncached.
  segment = segment.replace(/^[ \t\r\n]+/, '');
  let r = TOK_MEMO.get(segment);
  if (r === undefined) { r = tokenizeUncached(segment); TOK_MEMO.set(segment, r); }
  return r;
}
function tokenizeUncached(segment) {
  const tokens = [];
  let cur = [], curHasUnquoted = false, started = false, tokStart = -1, i = 0;
  const n = segment.length;
  const ESC = { n: '\n', t: '\t', r: '\r', a: '\x07', b: '\b', f: '\f', v: '\v', e: '\x1b', '\\': '\\', "'": "'", '"': '"', '0': '\0' };
  function pushToken() {
    if (started) tokens.push({ text: cur.join(''), quotedOnly: !curHasUnquoted, raw: segment.slice(tokStart, i) });
    cur = []; curHasUnquoted = false; started = false; tokStart = -1;
  }
  while (i < n) {
    const c = segment[i];
    if (c === ' ' || c === '\t' || c === '\n' || c === '\r') { pushToken(); i++; continue; }
    if (c === '#' && !started) break; // the rest of the segment is a comment
    if (tokStart < 0) tokStart = i;
    if (c === '$' && segment[i + 1] === "'") { // ANSI-C quoting: backslash escapes are decoded inside it
      started = true;
      i += 2;
      while (i < n && segment[i] !== "'") {
        if (segment[i] === '\\' && i + 1 < n) {
          const nx = segment[i + 1];
          cur.push(Object.prototype.hasOwnProperty.call(ESC, nx) ? ESC[nx] : nx);
          i += 2;
        } else { cur.push(segment[i]); i++; }
      }
      i++;
      continue;
    }
    if (c === "'") {
      started = true; i++;
      while (i < n && segment[i] !== "'") { cur.push(segment[i]); i++; }
      i++;
      continue;
    }
    if (c === '"') {
      started = true; i++;
      while (i < n && segment[i] !== '"') {
        if (segment[i] === '\\' && i + 1 < n) {
          const nx = segment[i + 1];
          // inside double quotes a backslash escapes only $ ` " \ and newline; before anything else it is literal
          if (nx === '$' || nx === '`' || nx === '"' || nx === '\\' || nx === '\n') cur.push(nx); else cur.push('\\' + nx);
          i += 2;
        } else { cur.push(segment[i]); i++; }
      }
      i++;
      continue;
    }
    if (c === '\\' && i + 1 < n) { started = true; curHasUnquoted = true; cur.push(segment[i + 1]); i += 2; continue; }
    started = true; curHasUnquoted = true; cur.push(c); i++;
  }
  pushToken();
  return tokens;
}

// true when the `{`/`}` at the current scan position is the reserved word (see hooks/git-guard.js isBraceGroupWord)
function isBraceGroupWord(blank, empty, endsWs, c, c2) {
  // blank: the segment so far is empty or only whitespace; empty: it is empty; endsWs: its last character is whitespace
  if (c2 !== '' && !/\s/.test(c2)) return c === '}' && blank && /[;&|<>)]/.test(c2);
  return c === '}' ? blank : (empty || endsWs);
}

// Keep the original reading first, including its conservative holds. If shell or env parsing changes a word,
// revisit the command once as a whole. Never combine segments from different readings (cd, variables, staging).
function gitReading(original, parsed) {
  if (S.shellReading) return parsed;
  if (parsed !== original) S.anotherReading = true;
  return original;
}

function splitSegments(cmd) {
  let r = SEG_MEMO.get(cmd);
  if (r === undefined) { r = splitSegmentsUncached(cmd); SEG_MEMO.set(cmd, r); }
  return r.slice();
}
function splitSegmentsUncached(cmd) {
  const segments = [];
  let cp = [], curLen = 0, curBlank = true, lastCh = '', run = 0, bsBefore = 0, i = 0, inSingle = false, inDouble = false;
  const n = cmd.length;
  // GH #591 comment lexing. A `#` is a shell comment only at the start of a word: `lastBreak` is the index just past the last
  // UNESCAPED, UNQUOTED word break (space, tab, newline, `;` `&` `|` `(`) the scan consumed, so an escaped break (`a\ #`, `a\;#`)
  // or a vertical tab / carriage return never counts. `ansi` marks an open `$'...'` (backslash escapes a quote there), `braceDepth`
  // an open `${...}` (a `#` in it is text), `btOpen` an open backtick body (its comment ends at the closing backtick, not the line),
  // `unsure` a construct this scan only approximates (`$(`, a backtick, `${` or `$((` inside double quotes, `$((`): from there on no
  // `#` hides anything. Every doubt keeps the text live.
  let lastBreak = 0, ansi = false, dollarEnd = -1, braceDepth = 0, btOpen = false, unsure = false, arithDepth = 0;
  // `arithDepth`: open parens of an unquoted `((..))` / `$((..))` (bash reads its body as arithmetic text, never as a comment). `unsure`
  // is dropped at an unquoted newline once nothing is open, so one `"${x}"` earlier in a wrapper does not keep every later comment live.
  // `cur` is built as chunks (`cp`), joined once per segment in flush(): appending to one growing string reallocates it for every
  // character, and joining at every read (`{`, `}`, `|`, `&`) brings the cost back. The reads need only a few facts about the text so
  // far, kept up to date by put(): its length, whether it is blank, its last character and the backslash run before that character.
  function put(s) {
    cp.push(s);
    for (let q = 0; q < s.length; q++) {
      const ch = s[q];
      bsBefore = run; run = ch === '\\' ? run + 1 : 0; lastCh = ch;
      if (curBlank && !/\s/.test(ch)) curBlank = false;
    }
    curLen += s.length;
  }
  function flush() { const cur = cp.join(''); if (cur.trim().length) segments.push(cur); cp = []; curLen = 0; curBlank = true; lastCh = ''; run = 0; bsBefore = 0; }
  function flushWithSubst() { put(' ' + CMDSUBST_SENTINEL + ' '); flush(); }
  // the pending heredoc whose body starts after its opener line: the body is text for its consumer, never a command of this chain
  // (a shell reading it is scanned by stdinScriptVerdict, a git message by the heredoc-body scans); same walk as the command check
  let heredoc = null;
  while (i < n) {
    if (heredoc && i >= heredoc.lineEnd) {
      flush();
      i = Math.max(i, heredoc.end);
      lastBreak = i;
      heredoc = null;
      inSingle = false;
      inDouble = false;
      continue;
    }
    const c = cmd[i];
    const c2 = i + 1 < n ? cmd[i + 1] : '';
    if (inSingle) {
      if (ansi && c === '\\' && c2) { put(c + c2); i += 2; continue; }
      put(c);
      if (c === "'") inSingle = false;
      i++;
      continue;
    }
    if (inDouble) {
      if (c === '\\' && c2) { put(c + c2); i += 2; continue; }
      if ((c === '$' && c2 === '(') || c === '`' || (c === '$' && c2 === '{')) unsure = true;
      if ((c === '$' && c2 === '(') || c === '`') { put(' ' + CMDSUBST_SENTINEL + ' '); i += (c === '$') ? 2 : 1; continue; }
      put(c);
      if (c === '"') inDouble = false;
      i++;
      continue;
    }
    if (c === "'") { inSingle = true; ansi = dollarEnd === i; put(c); i++; continue; }
    if (c === '"') { inDouble = true; put(c); i++; continue; }
    // GH #591: a `#` at the start of a word (lastBreak: right after an unescaped unquoted break) comments out the rest of its line, so an
    // operator or quote inside the comment never opens a segment or quote. Any other `#` (`a#b`, `$#`, `a\ #`, `)#`, `>#`) stays text.
    if (c === '#' && i === lastBreak && !unsure && !btOpen && braceDepth === 0 && arithDepth === 0) {
      const nl = cmd.indexOf('\n', i);
      i = nl < 0 ? n : nl;
      continue;
    }
    if (c === ' ' || c === '\t') { put(c); i++; lastBreak = i; continue; }
    // backslash-newline line continuation outside quotes: one logical command (a break before it stays a break after it)
    if (c === '\\' && (c2 === '\n' || (c2 === '\r' && cmd[i + 2] === '\n'))) {
      const wasBreak = lastBreak === i;
      put(' ');
      i += (c2 === '\r') ? 3 : 2;
      if (wasBreak) lastBreak = i;
      continue;
    }
    // a backslash outside quotes makes the NEXT character literal: never an operator boundary
    if (c === '\\' && c2) { put(c + c2); i += 2; continue; }
    // the operator word stays on the current segment and the rest of the opener line is split as usual (`cat <<EOF | git commit -F -`
    // is two segments); a second `<<` on the same line is left as text, so its body is still scanned
    if (c === '<' && c2 === '<' && !heredoc) {
      const parsed = shellScan.parseHeredocAt(cmd, i);
      if (parsed) {
        put(cmd.slice(i, parsed.openerEnd));
        i = parsed.openerEnd;
        if (parsed.lineEnd !== undefined) heredoc = parsed;
        continue;
      }
    }
    if (c === '&' && c2 === '&') { flush(); i += 2; lastBreak = i; continue; }
    if (c === '|' && c2 === '|') { flush(); i += 2; lastBreak = i; continue; }
    if (c === '|') {
      const prev = lastCh;
      const precedingBackslashes = prev === '>' ? bsBefore : 0;
      if (prev === '>' && precedingBackslashes % 2 === 0) { put(c); i++; continue; } // `>|` clobber redirect
      flush(); i++; lastBreak = i; continue;
    }
    if (c === ';') { flush(); i++; lastBreak = i; continue; }
    if (c === '&' && c2 === '>') { put(c); i++; continue; } // `&>` redirect-both
    if (c === '&') {
      const prev = lastCh;
      const precedingBackslashes = prev === '>' || prev === '<' ? bsBefore : 0;
      if ((prev === '>' || prev === '<') && precedingBackslashes % 2 === 0) { put(c); i++; continue; } // `2>&1`, `>&2`
      flush(); i++; lastBreak = i; continue;
    }
    if (c === '\n') { flush(); i++; lastBreak = i; if (arithDepth === 0 && !btOpen && braceDepth === 0) unsure = false; continue; }
    if (c === ')') { if (arithDepth > 0) arithDepth--; flush(); i++; continue; }
    if (c === '}' && braceDepth > 0) { braceDepth--; put(c); i++; continue; }
    if ((c === '{' || c === '}') && isBraceGroupWord(curBlank, curLen === 0, lastCh !== '' && /\s/.test(lastCh), c, c2)) { flush(); i++; continue; }
    if (c === '(') {
      if (arithDepth > 0) arithDepth++;
      else if (c2 === '(') { arithDepth = 2; flush(); i += 2; continue; }
      flush(); i++; lastBreak = i; continue;
    }
    if (c === '$' && c2 === '(') {
      if (arithDepth > 0) arithDepth++;
      else if (cmd[i + 2] === '(') { arithDepth = 2; flushWithSubst(); i += 3; continue; }
      flushWithSubst(); i += 2; continue;
    }
    if (c === '$' && c2 === '$') { put('$$'); i += 2; continue; } // the pid parameter: its 2nd `$` must not arm an ANSI-C `$'`
    if (c === '$' && c2 === '{') { braceDepth++; put('${'); i += 2; continue; }
    if (c === '`') { btOpen = !btOpen; flushWithSubst(); i++; continue; }
    if (c === '$') dollarEnd = i + 1;
    put(c);
    i++;
  }
  flush();
  return segments;
}

function wrapperReadings(tokens) {
  const cached = WRAPPER_MEMO.get(tokens);
  if (cached !== undefined) return cached;
  const parsed = wrapperCommands(tokens.map((t) => t.text), 0, TB.wrappers, null,
    tokens.map((t) => typeof t.raw === 'string' ? t.raw : t.text), true);
  if (parsed.overflow) S.wrapperUnsure = true;
  const verbs = [], envPayloads = [];
  for (const cand of parsed.cands) {
    if (cand.splits.length) {
      const append = wgGrammar().splitAppend.indexOf(cand.chain[cand.chain.length - 1]) >= 0;
      const tail = append ? tokens.slice(cand.idx).map((t) => typeof t.raw === 'string' ? t.raw : t.text).join(' ') : '';
      for (const split of cand.splits) {
        const words = tokenize(split);
        const body = words.length === 1 && words[0].quotedOnly ? words[0].text : split;
        // stopAtSplit ends the env candidate at the split option. An attached value is already
        // dequoted. For a separate word use the shell's argument, even when only part was quoted.
        const opt = cand.opts[cand.opts.length - 1];
        const value = append ? gitReading(body, envBlanks(opt.valIdx === null ? split : tokens[opt.valIdx].text)) : body;
        const payload = value + (tail ? ' ' + tail : '');
        if (append) envPayloads.push(payload);
        verbs.push({ verb: 'sh', args: [{ text: '-c', quotedOnly: false }, { text: payload, quotedOnly: false }] });
      }
    } else if (cand.idx < tokens.length && !tokens[cand.idx].quotedOnly) {
      const verbTok = tokens[cand.idx];
      verbs.push({ verb: shellScan.basename(verbTok.text), args: tokens.slice(cand.idx + 1), verbTok: verbTok });
    }
  }
  const result = { verbs: verbs, envPayload: envPayloads.join('\n') };
  WRAPPER_MEMO.set(tokens, result);
  return result;
}

function effectiveVerbs(tokens) { return wrapperReadings(tokens).verbs; }
function effectiveVerb(tokens) { return effectiveVerbs(tokens)[0] || null; }

// ---------------------------------------------------------------------------------------------------------------------
// git subcommand, force push, ref deletion

function gitSubcommand(args) {
  let i = 0;
  const aliasMap = new Map(), aliasBodyTokens = new Map();
  for (let j = 0; j < args.length; j++) {
    const a = args[j].text;
    let cfgVal = null;
    if (a === '--config-env') cfgVal = j + 1 < args.length ? args[j + 1].text : '';
    else if (a.startsWith('--config-env=')) cfgVal = a.slice('--config-env='.length);
    // an alias whose value comes from an environment variable is a smuggling form: a synthetic force push
    if (cfgVal !== null && /^alias\./i.test(cfgVal)) return { sub: 'push', rest: [{ text: '--force', quotedOnly: false }] };
  }
  for (let j = 0; j + 1 < args.length; j++) {
    if (args[j].text === '-c') {
      const cfg = args[j + 1] ? args[j + 1].text : '';
      const m = /^alias\.([^=]+)=(.*)$/s.exec(cfg);
      if (m) {
        const name = m[1];
        const val = m[2].trim();
        const firstWord = val.startsWith('!') ? '!' : (val.split(/\s+/)[0] || '');
        if (name) {
          aliasMap.set(name, firstWord);
          let parts = val.split(/[\s;&|()"'{}`]+/).slice(1).filter(Boolean);
          if (firstWord === '!') parts = parts.filter((p) => p !== '--');
          aliasBodyTokens.set(name, parts.map((p) => ({ text: p, quotedOnly: false })));
        }
      }
    }
  }
  while (i < args.length) {
    const t = args[i];
    const w = t.text;
    if (TB.gitOptsWithValue.has(w)) { i += 2; continue; }
    if (w.startsWith('-')) { i += 1; continue; }
    const rest = args.slice(i + 1);
    if (aliasMap.has(w)) {
      const expanded = aliasMap.get(w);
      if (expanded === 'push' || expanded === '!') {
        const body = aliasBodyTokens.get(w) || [];
        return { sub: 'push', rest: body.concat(rest) };
      }
      return { sub: expanded || w, rest: rest };
    }
    return { sub: w, rest: rest };
  }
  return { sub: null, rest: [] };
}

// every `--xxx[=value]` before `--` becomes the option(s) it can denote (an ambiguous prefix means every candidate)
function expandPushOptions(rest) {
  const out = [];
  let endOfOptions = false;
  const longs = TB.pushLongOpts;
  for (const t of rest) {
    const w = t.text;
    if (endOfOptions || !w.startsWith('--') || w.startsWith('--no-')) {
      if (w === '--') endOfOptions = true;
      out.push(t);
      continue;
    }
    const eq = w.indexOf('=');
    const name = eq === -1 ? w.slice(2) : w.slice(2, eq);
    const val = eq === -1 ? '' : w.slice(eq);
    if (!name || longs.indexOf(name) !== -1) { out.push(t); continue; }
    const cands = longs.filter((o) => o.startsWith(name));
    if (cands.length === 0) { out.push(t); continue; }
    for (const c of cands) out.push(Object.assign({}, t, { text: '--' + c + val }));
  }
  return out;
}

function isForcePush(rest) {
  rest = expandPushOptions(rest);
  let endOfOptions = false;
  for (const t of rest) {
    const w = t.text;
    if (!endOfOptions && w === '--') { endOfOptions = true; continue; }
    if (endOfOptions) { if (w.startsWith('+') && w.length > 1) return true; continue; }
    if (w === '--force' || w === '--force-with-lease') return true;
    if (w.startsWith('--force-with-lease=')) return true;
    if (w === '--mirror') return true;
    if (/^-[a-zA-Z0-9]+$/.test(w) && w.indexOf('f') !== -1) return true;
    if (w.startsWith('+') && w.length > 1) return true;
  }
  return false;
}

function isDeleteRefPush(rest) {
  rest = expandPushOptions(rest);
  let endOfOptions = false;
  for (const t of rest) {
    const w = t.text;
    if (!endOfOptions && w === '--') { endOfOptions = true; continue; }
    if (!endOfOptions) {
      if (w === '--delete' || w === '--prune') return true;
      if (/^-[a-zA-Z0-9]+$/.test(w) && w.indexOf('d') !== -1) return true;
    }
    if (w.length > 1 && w.startsWith(':')) return true;
  }
  return false;
}

function hasCmdSubstArg(rest) {
  for (const t of rest) if (t.text.indexOf(CMDSUBST_SENTINEL) !== -1) return true;
  return false;
}

// ---------------------------------------------------------------------------------------------------------------------
// self-credit

function creditRegexes(t) { return TB.coauthor.test(t) || TB.generated.test(t) || TB.sessionKey.test(t) || TB.sessionUrl.test(t); }

function normEscapes(s) { return s.replace(/\\n/g, '\n').replace(/\\r/g, '\r').replace(/\\t/g, '\t'); }

function hasSelfCredit(text) {
  if (!text) return false;
  const cached = S.creditCache.get(text);
  if (cached !== undefined) return cached;
  let result = false;
  for (const t of [text, normEscapes(text)]) if (creditRegexes(t)) { result = true; break; }
  S.creditCache.set(text, result);
  return result;
}

// Which COMMAND of the chain carries the whole-command self-credit text, or null (see hooks/git-guard.js creditElsewhereLabel).
function creditElsewhereLabel(ownVerb) {
  try {
    let label = null;
    for (const seg of splitSegments(S.raw)) {
      if (!hasSelfCredit(seg)) continue;
      const ev = effectiveVerb(tokenize(seg));
      if (!ev || (ev.verb !== 'git' && ev.verb !== 'gh')) return null;
      if (ev.verb === ownVerb) return null;
      if (label !== null) continue;
      const words = ev.verb === 'git' ? [gitSubcommand(ev.args).sub]
        : ev.args.map((t) => t.text).filter((w) => !w.startsWith('-')).slice(0, ah.cfg('git.credit_label_gh_words'));
      label = [ev.verb].concat(words.filter((w) => typeof w === 'string' && /^[a-z][a-z-]*$/.test(w))).join(' ');
    }
    return label;
  } catch (e) {
    if (gitFatal(e)) throw e;
    return null;
  }
}

function hasSelfCreditTrailerKeyRemap(args) {
  const keys = new Set(TB.trailerKeys);
  const is = (v) => keys.has(v.trim().toLowerCase());
  for (let j = 0; j < args.length; j++) {
    if (args[j].text !== '-c') continue;
    const cfg = j + 1 < args.length ? args[j + 1].text : '';
    const mEq = /^trailer\.[^=]*\.key=(.*)$/is.exec(cfg);
    if (mEq) { if (is(mEq[1])) return true; continue; }
    if (/^trailer\.[^=]*\.key$/i.test(cfg)) {
      const val = j + 2 < args.length ? args[j + 2].text : '';
      if (is(val)) return true;
    }
  }
  return false;
}

function inlineCommitMessages(rest) {
  const msgs = [];
  for (let i = 0; i < rest.length; i++) {
    const w = rest[i].text;
    if (w === '--message') {
      if (i + 1 < rest.length) { msgs.push(rest[i + 1].text); i++; }
    } else if (w.startsWith('--message=')) {
      msgs.push(w.slice('--message='.length));
    } else if (/^-[A-Za-z]*m$/.test(w)) {
      if (i + 1 < rest.length) { msgs.push(rest[i + 1].text); i++; }
    } else if (/^-[A-Za-z]*m./.test(w)) {
      msgs.push(w.slice(w.indexOf('m', 1) + 1));
    } else if (w === '--trailer') {
      if (i + 1 < rest.length) { msgs.push(rest[i + 1].text); i++; }
    } else if (w.startsWith('--trailer=')) {
      msgs.push(w.slice('--trailer='.length));
    }
  }
  return msgs;
}

// the argument tokens that carry an inline commit message (or trailer), with their source text
function inlineCommitMessageToks(rest) {
  const toks = [];
  for (let i = 0; i < rest.length; i++) {
    const w = rest[i].text;
    if (w === '--message' || w === '--trailer' || /^-[A-Za-z]*m$/.test(w)) {
      if (i + 1 < rest.length) { toks.push(rest[i + 1]); i++; }
    } else if (w.startsWith('--message=') || w.startsWith('--trailer=')) {
      toks.push({ raw: rest[i].raw.slice(rest[i].raw.indexOf('=') + 1) });
    } else if (/^-[A-Za-z]*m./.test(w)) {
      toks.push({ raw: rest[i].raw.replace(/^-[A-Za-z]*?m/, '') });
    }
  }
  return toks;
}

// GH #457: the first shell expansion still live in the source text of an argument ('...' is literal, "..." and bare text expand,
// a backslash protects the next character), or null. An expansion the guard already reads (config) ends the scan of the argument.
// Every expansion in the argument is read (P1 of PR #469): an allowed form is skipped and the scan goes on after it.
function unresolvedExpansion(raw0) {
  // the segment splitter swapped a substitution opener inside double quotes for the sentinel: put an opener back
  const raw = raw0.split(' ' + CMDSUBST_SENTINEL + ' ').join('$(').split(CMDSUBST_SENTINEL).join('$(');
  const r = scanExpansionWord(raw, 0, 0, false);
  // the splitter cut the argument where a heredoc substitution's own lines start: it is read on in the whole command
  return r.cut ? heredocSubstsInCommand() : r.shown;
}

function expansionShown(tail) { return tail.split(/\s/)[0].slice(0, ah.cfg('git.expansion_shown_chars')); }

// true when a commit expansion pattern matches at index `k` of `s` (the text from `k` on starts with an expansion)
function expansionAt(s, k) {
  for (const re of TB.expansionSticky) { re.lastIndex = k; if (re.test(s)) return true; }
  return false;
}

// the allowed form `tail` starts with (the matched text), or null
function expansionAllowMatch(tail) {
  for (const re of TB.expansionAllow) { const m = re.exec(tail); if (m) return m[0]; }
  return null;
}

// One shell word of `s` read from `i` in quote mode `mode` (0 bare, 1 single-quoted, 2 double-quoted): { shown } for the first live
// expansion, { cut } when an allowed heredoc substitution cannot be followed inside `s`, and `end` where the word stops.
// `whole` is true when `s` is the whole command (a heredoc substitution is then followed to its closing parenthesis).
function scanExpansionWord(s, i, mode, whole) {
  let first = null; // in the whole command the word is read to its end, so the caller knows where the next one starts
  const hit = (shown, at) => { if (!whole) return { shown: shown, end: at }; if (first === null) first = shown; return null; };
  for (; i < s.length; i++) {
    const ch = s.charAt(i);
    if (mode === 1) { if (ch === "'") mode = 0; continue; }
    if (mode === 0 && whole && /[ \t\r\n;&|()<>]/.test(ch)) return { shown: first, end: i };
    if (ch === '\\') { i++; continue; }
    if (ch === "'" && mode === 0) { mode = 1; continue; }
    if (ch === '"') { mode = mode === 2 ? 0 : 2; continue; }
    if (!expansionAt(s, i)) continue;
    const tail = s.slice(i);
    const m = expansionAllowMatch(tail);
    if (m === null) {
      if (!whole && /^\$\([ \t]*$/.test(tail)) return { cut: true, end: s.length };
      const r = hit(expansionShown(tail), i);
      if (r) return r;
      continue;
    }
    if (m.indexOf('<<') < 0) { i += m.length - 1; continue; }
    const close = heredocSubstClose(s, i, m);
    if (close.at < 0 && !whole) return { cut: true, end: s.length };
    if (close.shown !== null || close.at < 0) {
      const r = hit(close.shown !== null ? close.shown : expansionShown(tail), i);
      if (r) return r;
    }
    if (close.at < 0) return { shown: first, end: s.length };
    i = close.at;
  }
  return { shown: first, end: s.length };
}

// The allowed heredoc substitution at `at` in `s` (matched text `m`): { at } of its closing parenthesis, -1 when it does not close
// inside `s`, and `shown` (or null) for a live expansion in an unquoted heredoc body (that body expands, so it is part of the message).
function heredocSubstClose(s, at, m) {
  const h = shellScan.parseHeredocAt(s, at + m.lastIndexOf('<<'));
  if (!h || !h.terminated) return { at: -1, shown: null };
  let shown = null;
  if (!h.quoted) {
    const body = h.body;
    for (let k = 0; k < body.length && shown === null; k++) {
      if (body.charAt(k) === '\\') { k++; continue; }
      if (expansionAt(body, k)) shown = expansionShown(body.slice(k));
    }
  }
  let k = h.end;
  while (k < s.length && /[ \t\r\n]/.test(s.charAt(k))) k++;
  return { at: s.charAt(k) === ')' ? k : -1, shown: shown };
}

// the quote mode at `pos` of the whole command (heredoc bodies skipped)
function quoteModeAt(s, pos) {
  let mode = 0;
  for (let i = 0; i < pos; i++) {
    const ch = s.charAt(i);
    if (mode === 1) { if (ch === "'") mode = 0; continue; }
    if (ch === '\\') { i++; continue; }
    if (ch === "'" && mode === 0) { mode = 1; continue; }
    if (ch === '"') { mode = mode === 2 ? 0 : 2; continue; }
    if (ch === '<' && s.charAt(i + 1) === '<') {
      const h = shellScan.parseHeredocAt(s, i);
      if (h && h.terminated && h.end <= pos) { i = h.end - 1; continue; }
    }
  }
  return mode;
}

// Each allowed heredoc substitution of the whole command is followed past its closing parenthesis: the rest of its word and every
// later message argument of the same command are read. The first live expansion, or the substitution itself when it cannot be followed.
function heredocSubstsInCommand() {
  const s = S.raw;
  let found = false;
  for (let at = s.indexOf('$('); at >= 0; at = s.indexOf('$(', at + 1)) {
    const m = expansionAllowMatch(s.slice(at));
    if (m === null || m.indexOf('<<') < 0) continue;
    found = true;
    const r = scanExpansionWord(s, at, quoteModeAt(s, at), true);
    if (r.shown) return r.shown;
    let i = r.end, msgNext = false;
    while (i < s.length) {
      while (i < s.length && /[ \t]/.test(s.charAt(i))) i++;
      if (i >= s.length || /[;&|()<>\r\n]/.test(s.charAt(i))) break;
      const w = scanExpansionWord(s, i, 0, true);
      const word = s.slice(i, Math.max(w.end, i + 1));
      // a word that is a message option's value, or carries one (--message=..., -m...), holds message text
      if (w.shown && (msgNext || /^(?:--message=|--trailer=|-[A-Za-z]*m.)/.test(word))) return w.shown;
      msgNext = word === '--message' || word === '--trailer' || /^-[A-Za-z]*m$/.test(word);
      i = Math.max(w.end, i + 1);
    }
  }
  return found ? null : expansionShown('$(');
}

function fileCommitMessages(rest) {
  const specs = [];
  for (let i = 0; i < rest.length; i++) {
    const w = rest[i].text;
    if (w === '--file') {
      if (i + 1 < rest.length) { specs.push(rest[i + 1].text); i++; }
    } else if (w.startsWith('--file=')) {
      specs.push(w.slice('--file='.length));
    } else if (/^-[A-Za-z]*F$/.test(w)) {
      if (i + 1 < rest.length) { specs.push(rest[i + 1].text); i++; }
    } else if (/^-[A-Za-z]*F./.test(w)) {
      specs.push(w.slice(w.indexOf('F', 1) + 1));
    }
  }
  return specs;
}

// ---- the Jev add-block consult (can only ADD a block; a memo, a cap and a total budget bound it) ----

function consultJev(text) {
  const key = String(text);
  // a Jev integration that is off never waits: the lane answers at once and logs its `off` row, as Node's consult does
  if (S.jevMemo.has(key)) return S.jevMemo.get(key);
  if (S.jevMemo.size >= ah.cfg('git.jev_consult_cap')) return false;
  const budget = ah.cfg('git.jev_budget_ms');
  if (S.jevSpentMs + budget + ah.cfg('git.jev_backstop_ms') > ah.cfg('git.jev_total_budget_ms')) return false;
  // inside a request whose client stops waiting before this consult could finish: the whole verdict goes to Node, whose hook
  // consults Jev with its full budget
  // inside a request whose client stops waiting before the full consult could finish: the consult gets what is left (an 'on'
  // answer that does not arrive adds no block, as a timed-out Node consult adds none); too little left to ask at all is logged
  const left = ah.jev.deadlineLeftMs();
  let wait = budget;
  if (left !== null && left < budget + ah.cfg('git.jev_backstop_ms')) {
    wait = left - ah.cfg('git.jev_backstop_ms');
    if (wait <= 0) { if (ah.jev.mode(ah.cfg('git.jev_id')) === 'on') ah.log('git_jev_no_time', String(left)); return false; }
  }
  let n = ah.cfg('git.jev_state_chars');
  // the window never ends in a lone high surrogate (Node's would; the question's state is one unit shorter, its answer unchanged)
  if (key.length > n && /[\ud800-\udbff]/.test(key.charAt(n - 1)) && /[\udc00-\udfff]/.test(key.charAt(n))) n--;
  const started = Date.now();
  let verdict = false;
  try {
    verdict = ah.jev.ask({
      id: ah.cfg('git.jev_id'),
      question: { type: 'noul', instructions: ah.cfg('git.jev_instructions'), criteria: [['true', ah.cfg('git.jev_true')], ['false', ah.cfg('git.jev_false')]] },
      state: key.slice(0, n), trust: 'add_block', baseline: false, budgetMs: wait,
      sessionId: S.session === null ? undefined : S.session, projectFrom: S.procCwd, sync: true,
    }) === true;
  } catch (e) { verdict = false; }
  S.jevMemo.set(key, verdict);
  S.jevSpentMs += Date.now() - started;
  return verdict;
}

// ---- gh pr/issue/release bodies ----

function readFileText(path) {
  const cap = ah.cfgNum('script.read_max_bytes');
  const size = ah.fs.size(path);
  if (size === null) return null;
  if (size <= cap) return ah.fs.readText(path, cap);
  // a file over one read: its head (cut at the last line end) and its tail (from a whole line) are scanned; the middle is not
  ah.log('git_file_over_read_cap', path);
  const head = ah.fs.readText(path, cap), tail = ah.fs.readTail(path, cap);
  if (head === null) return tail;
  const cut = head.lastIndexOf('\n');
  return (cut > 0 ? head.slice(0, cut) : head) + '\n' + (tail === null ? '' : tail);
}

function ghSelfCreditMessage(args) {
  const words = args.map((a) => a.text);
  const guardedSub = TB.ghSubs.some((w) => words.includes(w));
  const guardedAct = TB.ghActions.some((w) => words.includes(w));
  if (!guardedSub || !guardedAct) return null;
  const vals = [];
  for (let i = 0; i < args.length; i++) {
    const w = args[i].text;
    if (TB.ghValueOpts.has(w)) { if (i + 1 < args.length) { vals.push(args[i + 1].text); i++; } continue; }
    const pre = TB.ghValuePrefixes.find((p) => w.startsWith(p));
    if (pre !== undefined) { vals.push(w.slice(pre.length)); continue; }
    let fileSpec = null;
    if (TB.ghFileOpts.has(w)) { if (i + 1 < args.length) { fileSpec = args[i + 1].text; i++; } }
    else { const fp = TB.ghFilePrefixes.find((p) => w.startsWith(p)); if (fp !== undefined) fileSpec = w.slice(fp.length); }
    if (fileSpec && fileSpec !== '-') {
      const t = readFileText(S.abs(fileSpec));
      if (t !== null) vals.push(t);
    }
  }
  if (hasSelfCredit(S.raw)) vals.push(S.raw);
  for (const v of vals) {
    for (const t of [v, normEscapes(v)]) {
      if (creditRegexes(t) || TB.ghBody.test(t)) {
        const elsewhere = v === S.raw ? creditElsewhereLabel('gh') : null;
        if (elsewhere) return gmKey('msg_gh_credit_elsewhere', { elsewhere: elsewhere });
        return gmKey('msg_gh_credit');
      }
    }
  }
  for (const v of vals) if (v && consultJev(v)) return gmKey('msg_gh_jev');
  return null;
}

// ---- eval / shell -c / env -S payloads ----

function extractEvalPayload(segment) {
  const ev = effectiveVerb(tokenize(segment));
  if (!ev || ev.verb !== 'eval') return '';
  return ev.args.map((t) => t.text).filter((s) => s.length).join(' ');
}

function forwardPositional(script, pos) {
  if (!pos.length || script.indexOf('$') < 0) return script;
  const q = (w) => (/^[A-Za-z0-9_.\/:=@%+,{}-]+$/.test(w) ? w : "'" + w.replace(/'/g, "'\\''") + "'");
  const word = (t, quoted) => (quoted ? q(t.text) : t.text.split(/\s+/).filter(Boolean).map(q).join(' '));
  const val = (ref, quoted) => {
    if (ref === '@' || ref === '*') return pos.slice(1).map((t) => word(t, quoted)).join(' ');
    const n = Number(ref);
    return n < pos.length ? word(pos[n], quoted) : '';
  };
  return script.replace(/"\$(?:\{([0-9]+|[@*])\}|([0-9@*]))"|\$(?:\{([0-9]+|[@*])\}|([0-9@*]))/g,
    (m, a, b, c, e) => (a || b ? val(a || b, true) : val(c || e, false)));
}

function extractShellCPayload(segment) {
  const ev = effectiveVerb(tokenize(segment));
  if (!ev || !TB.shellVerbs.has(ev.verb.toLowerCase())) return '';
  return shellPayloadOf(ev);
}
function shellPayloadOf(ev) {
  const args = ev.args;
  for (let i = 0; i < args.length; i++) {
    const t = args[i].text;
    if (t === '-c' || t === '--command' || /^-[a-z]*c$/.test(t)) {
      if (i + 1 >= args.length) return '';
      return forwardPositional(args[i + 1].text, args.slice(i + 2));
    }
    if (t === '<<<') return i + 1 < args.length ? args[i + 1].text : '';
  }
  return '';
}

// ---------------------------------------------------------------------------------------------------------------------
// runners: xargs, find -exec, parallel

function xargsGitVerdict(ev, d, cmd, heredocBodies, cwd, useJev) {
  let parsed = XARGS_MEMO.get(ev.args);
  if (parsed === undefined) {
    const tokens = [{ text: ev.verb, quotedOnly: false }].concat(ev.args);
    const options = wrapperOptionEnd(tokens.map((t) => t.text), 0,
      tokens.map((t) => typeof t.raw === 'string' ? t.raw : t.text), []);
    parsed = { overflow: options.overflow, commands: options.cands.map((c) => ({ tokens: tokens.slice(c.idx), repls: c.repls })) };
    XARGS_MEMO.set(ev.args, parsed);
  }
  if (parsed.overflow) return gmKey('msg_wrapper_ambiguous');
  for (const cand of parsed.commands) {
    const hit = runnerVerdict(cand.tokens, 'xargs', d, cmd, heredocBodies, cwd, useJev, cand.repls);
    if (hit) return hit;
  }
  return null;
}

function findExecVerdict(ev, d, cmd, heredocBodies, cwd, useJev) {
  const args = ev.args;
  for (let i = 0; i < args.length; i++) {
    if (args[i].quotedOnly || !TB.findExec.has(args[i].text)) continue;
    let j = i + 1;
    while (j < args.length && args[j].text !== ';' && args[j].text !== '\;' &&
      !(args[j].text === '+' && j > i + 1 && args[j - 1].text === '{}')) j++;
    const hit = runnerVerdict(args.slice(i + 1, j), 'find', d, cmd, heredocBodies, cwd, useJev, ['{}']);
    if (hit) return hit;
    i = j;
  }
  return null;
}

function parallelVerdict(ev, d, cmd, heredocBodies, cwd, useJev) {
  const args = ev.args;
  const s = args.findIndex((t) => TB.parallelSep.has(t.text));
  const head = s < 0 ? args : args.slice(0, s);
  const inputs = s < 0 ? [] : args.slice(s).filter((t) => !TB.parallelSep.has(t.text));
  const repls = [/\{[^\s{}]*\}/, '{='];
  for (let k = 0; k < head.length; k++) {
    const w = head[k].text;
    if (w === '-I' && head[k + 1]) repls.push(head[k + 1].text);
    else if (w.length > 2 && w.startsWith('-I')) repls.push(w.slice(2));
    else if (w.startsWith('--replace=') && w.length > 10) repls.push(w.slice(10));
  }
  let certain = false;
  for (let k = 0; k < head.length && !certain; k++) {
    if (head[k].text.startsWith('-')) continue;
    certain = k === 0 || !head[k - 1].text.startsWith('-');
    let hit = runnerVerdict(head.slice(k).concat(inputs), 'parallel', d, cmd, heredocBodies, cwd, useJev, repls);
    for (const seg of hit ? [] : splitSegments(head.slice(k).map((t) => t.text).join(' '))) {
      hit = runnerVerdict(tokenize(seg).concat(inputs), 'parallel', d, cmd, heredocBodies, cwd, useJev, repls);
      if (hit) break;
    }
    if (hit) return hit;
  }
  if (!certain && d < TB.inlineDepth) {
    for (const t of inputs) {
      const hit = scanCommand(t.text, d + 1, cwd);
      if (hit) return hit;
    }
    if (!inputs.length && s < 0) return stdinScriptVerdict(cmd, d, cwd);
  }
  return null;
}

function hasRepl(w, repls) { return repls.some((r) => (typeof r === 'string' ? w.indexOf(r) >= 0 : r.test(w))); }

function placeholderVerdict(ev, repls) {
  if (!repls.length) return null;
  let unknown = hasRepl(ev.verb, repls);
  if (!unknown && ev.verb === 'git') {
    const { sub, rest } = gitSubcommand(ev.args);
    const n = ev.args.length - rest.length;
    const pre = n >= 0 && (!rest.length || rest[0] === ev.args[n]) ? ev.args.slice(0, n) : ev.args;
    unknown = (sub !== null && hasRepl(sub, repls)) || pre.some((t) => hasRepl(t.text, repls));
  }
  if (!unknown || !(isForcePush(ev.args) || isDeleteRefPush(ev.args))) return null;
  return gmKey('msg_runner_placeholder');
}

function forceishAnywhere(cmd) {
  const texts = String(cmd).split(/[\s'"`;|&()<>\\]+/);
  for (const seg of splitSegments(cmd)) for (const t of tokenize(seg)) texts.push(...t.text.split(/\s+/));
  const words = texts.filter(Boolean).map((text) => ({ text: text, quotedOnly: false }));
  return isForcePush(words) || isDeleteRefPush(words);
}

function dropRedirects(args) {
  const out = [];
  for (let i = 0; i < args.length; i++) {
    const w = args[i].text;
    if (args[i].quotedOnly || !/^[0-9]*(?:[<>]|&>)/.test(w)) { out.push(args[i]); continue; }
    if (/^[0-9]*(?:<<?<?|>>?|&>>?|>&|<&|<>|>\|)-?$/.test(w)) i++;
  }
  return out;
}

function stdinScriptVerdict(cmd, d, cwd) {
  if (d >= TB.inlineDepth) return null;
  const texts = [];
  const re = /'([^']*)'|"((?:[^"\\]|\\[\s\S])*)"/g;
  let m;
  while ((m = re.exec(cmd))) texts.push(m[1] !== undefined ? m[1] : m[2]);
  for (const seg of splitSegments(cmd)) {
    const ev = effectiveVerb(tokenize(seg));
    if (ev && (ev.verb === 'echo' || ev.verb === 'printf')) texts.push(ev.args.map((t) => t.text).join(' '));
  }
  for (const t of texts) {
    const hit = scanCommand(t.replace(/\\n/g, '\n'), d + 1, cwd);
    if (hit) return hit;
  }
  return null;
}

function shellScriptIsInput(shTokens, repls) {
  const ev = effectiveVerb(shTokens);
  if (!ev || !TB.shellVerbs.has(ev.verb.toLowerCase())) return false;
  let script = null;
  for (let i = 0; i < ev.args.length; i++) {
    const t = ev.args[i].text;
    if (t === '-c' || t === '--command' || /^-[a-z]*c$/.test(t)) { script = ev.args[i + 1] ? ev.args[i + 1].text : ''; break; }
    if (!t.startsWith('-') || t === '-') return t === '-';
  }
  if (script === null) return true;
  for (const r of repls) script = typeof r === 'string' ? script.split(r).join(' ') : script.replace(new RegExp(r.source, 'g'), ' ');
  return script.replace(/\$\{?[0-9@*]\}?|\b(?:eval|exec)\b|["'\s;]/g, '') === '';
}

function runnerVerdict(cmdTokens, runner, d, cmd, heredocBodies, cwd, useJev, repls) {
  const saved = S.repls;
  S.repls = repls && repls.length ? saved.concat(repls) : saved;
  try { return runnerVerdictIn(cmdTokens, runner, d, cmd, heredocBodies, cwd, useJev); } finally { S.repls = saved; }
}

function runnerVerdictIn(cmdTokens, runner, d, cmd, heredocBodies, cwd, useJev) {
  if (!cmdTokens.length) return null;
  for (const innerEv of effectiveVerbs(cmdTokens)) {
    const hit = runnerCandidateVerdict(innerEv, cmdTokens, runner, d, cmd, heredocBodies, cwd, useJev);
    if (hit) return hit;
  }
  return null;
}
function runnerCandidateVerdict(innerEv, cmdTokens, runner, d, cmd, heredocBodies, cwd, useJev) {
  const pv = placeholderVerdict(innerEv, S.repls);
  if (pv) return pv;
  const appends = runner === 'xargs' || runner === 'parallel';
  if (innerEv.verb === 'git') {
    const { sub } = gitSubcommand(innerEv.args);
    if (appends && gitSubcommand(dropRedirects(innerEv.args)).sub === null && forceishAnywhere(cmd)) return gmKey('msg_runner_no_subcommand', { runner: runner });
    if (sub === 'push' && appends) return gmKey('msg_runner_push', { runner: runner });
    if (sub === 'push' && innerEv.args.some((t) => t.text.indexOf('{}') >= 0)) return gmKey('msg_find_push');
    return gitVerdict(innerEv, d, cmd, heredocBodies, cwd, useJev);
  }
  if (innerEv.verb === 'xargs') return xargsGitVerdict(innerEv, d, cmd, heredocBodies, cwd, useJev);
  if (innerEv.verb === 'find') return findExecVerdict(innerEv, d, cmd, heredocBodies, cwd, useJev);
  if (innerEv.verb === 'parallel') return parallelVerdict(innerEv, d, cmd, heredocBodies, cwd, useJev);
  if (d < TB.inlineDepth && (innerEv.verb === 'eval' || TB.shellVerbs.has(innerEv.verb.toLowerCase()))) {
    if (shellScriptIsInput(cmdTokens, S.repls)) {
      const sv = stdinScriptVerdict(cmd, d, cwd);
      if (sv) return sv;
    }
    let text = cmdTokens.map((t) => (typeof t.raw === 'string' ? t.raw : t.text)).join(' ');
    if (appends) text += ' --force';
    return scanCommand(text, d + 1, cwd);
  }
  return null;
}

const PIPED_ECHO_SHELL_RE = /(?:^|[;&\n]|\()\s*(?:echo|printf)\s+(['"])((?:(?!\1)[\s\S])*)\1\s*\|\s*(?:bash|sh|zsh|dash|ksh|ash)\s*(?=$|[;&\n)])/g;

function pipedEchoShellPayloads(cmd) {
  const out = [];
  let m;
  PIPED_ECHO_SHELL_RE.lastIndex = 0;
  while ((m = PIPED_ECHO_SHELL_RE.exec(cmd))) out.push(m[2]);
  return out;
}

// every heredoc BODY appearing anywhere in the raw command string, as a standalone side-channel scan
function extractHeredocBodies(cmd) {
  const bodies = [];
  const n = cmd.length;
  let i = 0, inSingle = false, inDouble = false;
  while (i < n) {
    const c = cmd[i];
    const c2 = i + 1 < n ? cmd[i + 1] : '';
    if (inSingle) { if (c === "'") inSingle = false; i++; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { i += 2; continue; }
      if (c === '"') inDouble = false;
      i++;
      continue;
    }
    if (c === "'") { inSingle = true; i++; continue; }
    if (c === '"') { inDouble = true; i++; continue; }
    if (c === '<' && c2 === '<') {
      const parsed = shellScan.parseHeredocAt(cmd, i);
      if (parsed) {
        bodies.push({ word: parsed.word, quoted: parsed.quoted, body: parsed.body });
        i = parsed.end;
        if (!parsed.terminated) break;
        continue;
      }
    }
    i++;
  }
  return bodies;
}

// ---------------------------------------------------------------------------------------------------------------------
// data heredocs (guards.gitGuardHeredocData): a heredoc whose consumer is not a shell is data and is masked for the shell scans

function hdSedOk(args) {
  if (args.length < 2 || args[0].text !== '-n' || !TB.hdSedScript.test(args[1].text)) return false;
  for (let k = 2; k < args.length; k++) {
    if (!TB.hdSedOperand.test(args[k].text) || args[k].text.indexOf('__AH') >= 0) return false;
  }
  return true;
}

function hdVarAllowed(name) {
  const up = name.toUpperCase();
  return !TB.hdVarDeny.has(up) && !TB.hdVarDenyPrefix.some((x) => up.startsWith(x));
}

function hdRecordAssignments(tokens, vars) {
  const found = [];
  for (const t of tokens) {
    const m = t.quotedOnly ? null : TB.hdAssign.exec(t.text);
    if (!m || !hdVarAllowed(m[1]) || m[2].indexOf('__AH') >= 0) return false;
    found.push(m);
  }
  for (const m of found) vars.set(m[1], m[2]);
  return found.length > 0;
}

function hdExpandVar(t, vars) {
  const m = /^\$([A-Za-z_][A-Za-z0-9_]*)(?=\/|$)/.exec(t);
  return m && vars.has(m[1]) ? vars.get(m[1]) + t.slice(m[0].length) : t;
}

function hdFlagWords(args, spec) {
  const words = [];
  for (let k = 0; k < args.length; k++) {
    const w = args[k].text;
    if (w === '--') { for (k++; k < args.length; k++) words.push(args[k].text); break; }
    if (!w.startsWith('-') || w === '-') { words.push(w); continue; }
    if (w.startsWith('--')) {
      const eq = w.indexOf('=');
      const name = eq < 0 ? w.slice(2) : w.slice(2, eq);
      if (spec.L.has(name)) { if (eq < 0) k++; continue; }
      if (eq < 0 && spec.l.has(name)) continue;
      if (spec.O.has(name)) continue;
      return null;
    }
    if (spec.num && /^-[0-9]+$/.test(w)) continue;
    if (spec.strict) {
      const ch = w[1];
      if (w.length === 2 && spec.s.includes(ch)) continue;
      if (w.length === 2 && spec.v.includes(ch)) {
        if (!args[k + 1] || !/^[0-9]+$/.test(args[k + 1].text)) return null;
        k++;
        continue;
      }
      if (spec.v.includes(ch) && /^-.[0-9]+$/.test(w)) continue;
      if (spec.o.includes(ch) && /^-.[0-9]*%?$/.test(w)) continue;
      return null;
    }
    for (let c = 1; c < w.length; c++) {
      const ch = w[c];
      if (spec.v.includes(ch)) { if (c === w.length - 1) k++; break; }
      if (spec.o.includes(ch)) break;
      if (!spec.s.includes(ch)) return null;
    }
  }
  return words;
}

const HD_SAFE_PATH_WORD = /^[A-Za-z0-9_.\/~+@%:,=-]+$/;

function hdGitOk(args) {
  let k = 0;
  while (k < args.length) {
    const w = args[k].text;
    if (w === '--no-pager' || w === '-P') { k++; continue; }
    if (w === '-C') {
      const dir = args[k + 1] ? args[k + 1].text : '';
      if (!HD_SAFE_PATH_WORD.test(dir) || dir.indexOf('__AH') >= 0) return false;
      k += 2;
      continue;
    }
    break;
  }
  const sub = k < args.length ? args[k].text : '';
  const spec = TB.hdSpecs.get(sub);
  if (!spec) return false;
  const words = hdFlagWords(args.slice(k + 1), spec);
  if (!words) return false;
  if (sub === 'notes' && words.length && !TB.hdNotesSubs.has(words[0])) return false;
  return true;
}

function hdGhWords(args) {
  if (args.some((a) => a.text === '--')) return null;
  const words = hdFlagWords(args, TB.hdGhSpec);
  if (!words || words.length < 2) return null;
  if (!(TB.hdGhSubs.has(words[0])) || !TB.hdGhActions.has(words[1])) return null;
  return words;
}

function hdDeniedFirstWord(skel) {
  for (const piece of backstopPieces(skel)) {
    const w = piece.replace(/^[\s{}!"'(]+/, '').split(/[\s"']/, 1)[0];
    if (!w) continue;
    const text = typeof piece === 'string' ? piece : piece.text;
    if (TB.hdAssign.test(text.trim()) && hdVarAllowed(text.trim().split('=')[0])) continue;
    if (TB.hdSedRange.test(text.trim())) continue;
    if (/[\/$~`]/.test(w)) return true;
    const lw = w.toLowerCase();
    if (TB.hdDenyFirst.has(lw) || /^(?:python|pypy)[0-9.]*$/.test(lw)) return true;
  }
  return false;
}

function hdBadPath(p) {
  const segs = String(p).split(/[\/]+/).map((x) => x.toLowerCase());
  return segs.some((x, k) => TB.hdBadDirs.has(x) || (x === '.anti-hall' && segs[k + 1] === 'bin'));
}

function heredocDataEnabled() {
  if (S.hdOn === null) S.hdOn = gitSettingOn('git.setting_heredoc_data');
  return S.hdOn;
}

function hdSkipQuote(s, i) {
  if (s[i] === "'") { const j = s.indexOf("'", i + 1); return j < 0 ? -1 : j + 1; }
  let k = i + 1;
  while (k < s.length) {
    const c = s[k];
    if (c === '\\') { k += 2; continue; }
    if (c === '"') return k + 1;
    if (c === '$' && s[k + 1] === '(') { const e = hdSubstEnd(s, k + 2, ')'); if (e < 0) return -1; k = e + 1; continue; }
    if (c === '`') { const e = hdSubstEnd(s, k + 1, '`'); if (e < 0) return -1; k = e + 1; continue; }
    k++;
  }
  return -1;
}

function hdSubstEnd(s, i, closer) {
  let depth = 0, wordStart = true;
  while (i < s.length) {
    const c = s[i];
    if (c === closer && (closer === '`' || depth === 0)) return i;
    if (c === '\\') { i += 2; wordStart = false; continue; }
    if (c === "'" || c === '"') { const j = hdSkipQuote(s, i); if (j < 0) return -1; i = j; wordStart = false; continue; }
    if (c === '$' && s[i + 1] === '(') { const e = hdSubstEnd(s, i + 2, ')'); if (e < 0) return -1; i = e + 1; continue; }
    if (c === '`' && closer !== '`') { const e = hdSubstEnd(s, i + 1, '`'); if (e < 0) return -1; i = e + 1; continue; }
    if (c === '#' && wordStart) { const nl = s.indexOf('\n', i); if (nl < 0) return -1; i = nl; continue; }
    if (closer === ')' && c === '(') depth++;
    else if (closer === ')' && c === ')') depth--;
    wordStart = /[\s;&|()]/.test(c);
    i++;
  }
  return -1;
}

function hdSkeleton(cmd) {
  const docs = [];
  let out = [], i = 0;
  const n = cmd.length;
  const stack = [];
  let pending = null, wordStart = true;
  while (i < n) {
    const c = cmd[i];
    const top = stack[stack.length - 1];
    if (c === '\n') {
      if (top === 'D') return null;
      out.push(c); i++; wordStart = true;
      if (pending) {
        if (pending.lineEnd !== i - 1) return null;
        docs.push(pending);
        i = pending.end;
        pending = null;
      }
      continue;
    }
    if (top === 'D') {
      if (c === '\\') { out.push(cmd.slice(i, i + 2)); i += 2; continue; }
      if (c === '"') { stack.pop(); out.push(c); i++; continue; }
      if (c === '$' && cmd[i + 1] === '(') { stack.push('C'); out.push('$('); i += 2; wordStart = true; continue; }
      if (c === '`') { stack.push('B'); out.push(c); i++; wordStart = true; continue; }
      out.push(c); i++;
      continue;
    }
    if (c === '\\') { if (cmd[i + 1] === '\n') return null; out.push(cmd.slice(i, i + 2)); i += 2; wordStart = false; continue; }
    if (c === "'") {
      const j = cmd.indexOf("'", i + 1);
      if (j < 0 || cmd.slice(i, j).indexOf('\n') >= 0) return null;
      out.push(cmd.slice(i, j + 1)); i = j + 1; wordStart = false;
      continue;
    }
    if (c === '"') { stack.push('D'); out.push(c); i++; wordStart = false; continue; }
    if (c === '#' && wordStart) {
      const nl = cmd.indexOf('\n', i);
      const end = nl < 0 ? n : nl;
      if (cmd.slice(i, end).indexOf('<<') >= 0 && pending) return null;
      out.push(cmd.slice(i, end)); i = end;
      continue;
    }
    if (c === '$' && cmd[i + 1] === '(') { stack.push('C'); out.push('$('); i += 2; wordStart = true; continue; }
    if (c === '`') {
      if (top === 'B') stack.pop(); else stack.push('B');
      out.push(c); i++; wordStart = true;
      continue;
    }
    if (c === '(') { stack.push('P'); out.push(c); i++; wordStart = true; continue; }
    if (c === ')') {
      if (top === 'C' || top === 'P') stack.pop(); else return null;
      out.push(c); i++; wordStart = true;
      continue;
    }
    if (c === '<' && cmd[i + 1] === '<' && cmd[i + 2] !== '<' && cmd[i - 1] !== '<') {
      if (pending) return null;
      const p = shellScan.parseHeredocAt(cmd, i);
      if (!p || !p.terminated || typeof p.lineEnd !== 'number') return null;
      const bodyStart = p.lineEnd + 1;
      const termLines = cmd.slice(bodyStart, p.end).split('\n');
      if (termLines[termLines.length - 1] === '') termLines.pop();
      termLines.pop();
      for (const ln of termLines) if (ln.replace(/^[ \t]+/, '').startsWith(p.word)) return null;
      if (!p.quoted && /\$\(|`|\$\[|\\\n/.test(p.body)) return null;
      const id = docs.length;
      pending = { id: id, word: p.word, quoted: p.quoted, lineEnd: p.lineEnd, end: p.end, body: p.body };
      out.push(' __AHDOC' + id + '__ ');
      i = p.openerEnd;
      wordStart = false;
      continue;
    }
    wordStart = /[\s;&|<>]/.test(c);
    out.push(c);
    i++;
  }
  if (pending || stack.length) return null;
  return { skeleton: out.join(''), docs: docs };
}

function hdLevels(text, out, depth, ownId) {
  if (depth > TB.heredocLevels) return false;
  let flat = [], i = 0;
  const inner = [];
  const lift = (start, end) => {
    const id = out.nextId++;
    inner.push({ text: text.slice(start, end), id: id });
    flat.push(' __AHSUB' + id + '__ ');
  };
  while (i < text.length) {
    const c = text[i];
    if (c === '\\') { flat.push(text.slice(i, i + 2)); i += 2; continue; }
    if (c === "'") { const j = text.indexOf("'", i + 1); if (j < 0) return false; flat.push(text.slice(i, j + 1)); i = j + 1; continue; }
    if (c === '$' && text[i + 1] === '(') {
      const e = hdSubstEnd(text, i + 2, ')');
      if (e < 0) return false;
      lift(i + 2, e); i = e + 1;
      continue;
    }
    if (c === '`') {
      const e = hdSubstEnd(text, i + 1, '`');
      if (e < 0) return false;
      lift(i + 1, e); i = e + 1;
      continue;
    }
    if (c === '"') {
      flat.push(c); i++;
      while (i < text.length && text[i] !== '"') {
        const d = text[i];
        if (d === '\\') { flat.push(text.slice(i, i + 2)); i += 2; continue; }
        if (d === '$' && text[i + 1] === '(') {
          const e = hdSubstEnd(text, i + 2, ')');
          if (e < 0) return false;
          lift(i + 2, e); i = e + 1;
          continue;
        }
        if (d === '`') {
          const e = hdSubstEnd(text, i + 1, '`');
          if (e < 0) return false;
          lift(i + 1, e); i = e + 1;
          continue;
        }
        flat.push(d); i++;
      }
      if (i >= text.length) return false;
      flat.push('"'); i++;
      continue;
    }
    flat.push(c); i++;
  }
  out.levels.push({ text: flat.join(''), id: ownId });
  for (const t of inner) if (!hdLevels(t.text, out, depth + 1, t.id)) return false;
  return true;
}

function hdIsDataSink(t) {
  if (/^\/dev\/(?:null|stdout|stderr)$/.test(t)) return true;
  const base = t.split('/').pop() || '';
  const dot = base.lastIndexOf('.');
  return dot > 0 && TB.hdDataExt.has(base.slice(dot + 1).toLowerCase());
}

function expandTilde(p, home) {
  if (p === '~') return home || p;
  if (p.startsWith('~/')) return home ? home.replace(/[\\/]+$/, '') + '/' + p.slice(2) : p;
  return p;
}

function hdTargetOk(t, dirs) {
  if (!t) return false;
  t = t.replace(/^\$(?:HOME|\{HOME\})(?=\/|$)/, '~');
  if (TB.hdSinks.has(t)) return true;
  if (!HD_SAFE_PATH_WORD.test(t) || t.indexOf('__AH') >= 0) return false;
  if (hdBadPath(t)) return false;
  const base = t.split('/').pop();
  if (!base || base.startsWith('.')) return false;
  if (TB.gitHookNames.has(base.replace(/\.[^.]*$/, '').toLowerCase()) || TB.gitHookNames.has(base.toLowerCase())) return false;
  const home = S.home;
  for (const dir of dirs) {
    const abs = posix.resolveIn(S.procCwd, [dir || S.procCwd, t.startsWith('~/') && home ? posix.join(home, t.slice(2)) : t]);
    const st = ah.fs.lstat(abs);
    if (st !== null) {
      if (st.kind === 'link' || st.kind === 'error') return false;
    }
    let real = posix.dirname(abs);
    const rp = ah.fs.realpathEx(real);
    if (rp.path !== undefined) real = rp.path; else if (rp.error !== 'NotFound') return false;
    if (hdBadPath(real) || hdBadPath(abs)) return false;
  }
  return true;
}

function hdWriteTargets(tokens, ev) {
  const out = [];
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.quotedOnly) continue;
    const m = /^([0-9]*|&)(>>?|>\|)(.*)$/s.exec(t.text);
    if (!m) { if (t.text.indexOf('>') >= 0) return null; continue; }
    let w = m[3];
    if (w.startsWith('&')) { if (/^&[0-9-]?$/.test(w)) continue; return null; }
    if (w.startsWith('(')) return null;
    if (!w) { w = tokens[i + 1] ? tokens[i + 1].text : ''; i++; }
    out.push({ t: w, stdout: m[1] === '' || m[1] === '1' || m[1] === '&' });
  }
  if (ev && ev.verb === 'tee') {
    for (let k = 0; k < ev.args.length; k++) {
      const a = ev.args[k].text;
      if (/^(?:[0-9]*|&)>/.test(a)) { if (/^(?:[0-9]*|&)>>?\|?$/.test(a)) k++; continue; }
      if (a.startsWith('-') || /^__AHDOC[0-9]+__$/.test(a)) continue;
      out.push({ t: a, stdout: true });
    }
  }
  return out.some((w) => w.t.indexOf('__AH') >= 0) ? null : out;
}

function hdMarkers(tokens, re) {
  const ids = [];
  for (const t of tokens) {
    let m;
    const g = new RegExp(re.source, 'g');
    while ((m = g.exec(t.text)) !== null) ids.push(Number(m[1]));
  }
  return ids;
}

function hdMessageTaker(ev) {
  if (ev.verb === 'git') return TB.heredocGitMsgSubs.has(gitSubcommand(ev.args).sub);
  if (ev.verb === 'gh') return !!hdGhWords(ev.args);
  return false;
}

function maskDataHeredocs(cmd, baseCwd) {
  try {
    if (typeof cmd !== 'string' || cmd.indexOf('<<') === -1) return cmd;
    if (/[\r\0]/.test(cmd)) return cmd;
    if (!heredocDataEnabled()) return cmd;
    const sk = hdSkeleton(cmd);
    if (!sk || !sk.docs.length) return cmd;
    const skel = sk.skeleton;
    if (/[<>]\(|\$\{|\$'|\\\n/.test(skel)) return cmd;
    if (hdDeniedFirstWord(skel)) return cmd;
    const lv = { levels: [], nextId: 0 };
    if (!hdLevels(skel, lv, 0, null)) return cmd;
    const dirs = [(typeof baseCwd === 'string' && baseCwd) ? baseCwd : S.procCwd];
    if (hdBadPath(dirs[0])) return cmd;
    const vars = new Map(), outerOf = new Map(), consumers = [], seenDocs = new Set();
    for (const lvl of lv.levels) {
      for (const seg of splitSegments(lvl.text)) {
        const tokens = tokenize(seg);
        if (!tokens.length) continue;
        if (!tokens[0].quotedOnly && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[0].text)) {
          if (lvl.id !== null || !hdRecordAssignments(tokens, vars)) return cmd;
          continue;
        }
        const ev = effectiveVerb(tokens);
        if (!ev || !TB.heredocSafeVerbs.has(ev.verb) || tokens[0].quotedOnly || tokens[0].text !== ev.verb) return cmd;
        if (ev.verb === 'sed' && !hdSedOk(ev.args)) return cmd;
        if (ev.verb === 'gh' && !hdGhWords(ev.args)) return cmd;
        if (ev.verb === 'git' && !hdGitOk(ev.args)) return cmd;
        if (ev.verb === 'cd' || ev.verb === 'pushd') {
          const dirTok = ev.args.find((t) => !t.text.startsWith('-'));
          if (dirTok) {
            if (!HD_SAFE_PATH_WORD.test(dirTok.text) || dirTok.text.indexOf('__AH') >= 0) return cmd;
            const home = S.home;
            const next = posix.resolveIn(S.procCwd, [dirs[dirs.length - 1], dirTok.text.startsWith('~/') && home ? posix.join(home, dirTok.text.slice(2)) : dirTok.text]);
            if (hdBadPath(next)) return cmd;
            dirs.push(next);
          }
        }
        const targets = hdWriteTargets(tokens, ev);
        if (targets === null) return cmd;
        if (lvl.id === null) for (const w of targets) w.t = hdExpandVar(w.t, vars);
        for (const w of targets) if (!hdTargetOk(w.t, dirs)) return cmd;
        for (const id of hdMarkers(tokens, /__AHSUB(\d+)__/)) outerOf.set(id, ev);
        const docIds = hdMarkers(tokens, /__AHDOC(\d+)__/);
        if (docIds.length) {
          for (const id of docIds) seenDocs.add(id);
          consumers.push({ ev: ev, targets: targets, levelId: lvl.id });
        }
      }
    }
    for (const d of sk.docs) if (!seenDocs.has(d.id)) return cmd;
    for (const c of consumers) {
      if (c.ev.verb === 'git' || c.ev.verb === 'gh') {
        if (!hdMessageTaker(c.ev)) return cmd;
        continue;
      }
      const sinks = c.targets.filter((w) => w.stdout);
      if (sinks.length) {
        if (!sinks.every((w) => hdIsDataSink(w.t))) return cmd;
        continue;
      }
      const outer = c.levelId === null ? null : outerOf.get(c.levelId);
      if (!outer || !hdMessageTaker(outer)) return cmd;
    }
    let out = '', last = 0;
    for (const d of sk.docs) {
      out += cmd.slice(last, d.lineEnd + 1);
      last = d.end;
    }
    return out + cmd.slice(last);
  } catch (e) {
    if (gitFatal(e)) throw e;
    return cmd; // fail closed: scan the raw text
  }
}

function extractQuotedLiterals(cmd) {
  const out = [];
  let i = 0;
  while (i < cmd.length) {
    const c = cmd[i];
    if (c === "'" || c === '"') {
      const j = cmd.indexOf(c, i + 1);
      if (j < 0) break;
      out.push(cmd.slice(i + 1, j));
      i = j + 1;
    } else i++;
  }
  return out;
}

function extractQuotedLiteralsCached(cmd) {
  if (S.quotedLiteralsCache && S.quotedLiteralsCache.cmd === cmd) return S.quotedLiteralsCache.result;
  const result = extractQuotedLiterals(cmd);
  S.quotedLiteralsCache = { cmd: cmd, result: result };
  return result;
}

function stdinCandidateTextCached(cmd, heredocBodies) {
  const c = S.stdinCandidateCache;
  if (c && c.cmd === cmd && c.heredocBodies === heredocBodies) return c;
  const candidates = [];
  if (heredocBodies.length) candidates.push(...heredocBodies.map((h) => h.body));
  candidates.push(...extractQuotedLiteralsCached(cmd));
  const text = candidates.length ? candidates.join('\n') : null;
  const credit = text !== null && creditRegexes(text);
  S.stdinCandidateCache = { cmd: cmd, heredocBodies: heredocBodies, text: text, hasSelfCredit: credit };
  return S.stdinCandidateCache;
}

// command-valued config/env: git runs some values as commands
function scanCommandValue(v, d) {
  if (d >= TB.inlineDepth || !/push/.test(v)) return null;
  const s = v.trim();
  const cands = [s];
  const kv = /^'?[A-Za-z_][\w.-]*=([\s\S]*?)'?$/.exec(s);
  if (kv) cands.push(kv[1].trim());
  for (const c of cands) {
    const cmd = c.replace(/^!/, '');
    const hit = inTextScan(() => scanCommand(cmd, d + 1) || scanCommand('git ' + cmd, d + 1));
    if (hit) return hit;
  }
  return null;
}

const CONFIG_LINE_RE = /^[ \t]*(?:\[[^\]\n]*\][ \t]*)?[A-Za-z][\w.-]*[ \t]*=[ \t]*(.+)$/gm;

function scanConfigLines(text, d) {
  for (const m of text.matchAll(CONFIG_LINE_RE)) {
    const hit = scanCommandValue(m[1], d);
    if (hit) return hit;
  }
  return null;
}

// ---------------------------------------------------------------------------------------------------------------------
// the launcher directory (~/.anti-hall/bin): any write into it is blocked, literally or through a link

function normalizeGuardPath(raw, cdDir) {
  if (typeof raw !== 'string' || !raw) return '';
  const home = S.home;
  let base = expandTilde(raw.replace(/\\/g, '/'), home);
  if (!base.startsWith('/') && cdDir) {
    const dir = expandTilde(String(cdDir).replace(/\\/g, '/'), home);
    base = dir.replace(/\/+$/, '') + '/' + base;
  }
  return posix.normalize(base);
}

function pathHasLauncherSegment(normalized) {
  if (!normalized) return false;
  const segs = normalized.split('/').filter(Boolean).map((s) => s.toLowerCase());
  for (let i = 0; i < segs.length; i++) if (segs[i] === '.anti-hall' && segs[i + 1] === 'bin') return true;
  return false;
}

function isLauncherDirRoot(normalized) {
  if (!normalized) return false;
  const home = S.home;
  if (!home) return false;
  const want = posix.normalize(home.replace(/\\/g, '/').replace(/\/+$/, '') + '/.anti-hall');
  return normalized.replace(/\/+$/, '').toLowerCase() === want.replace(/\/+$/, '').toLowerCase();
}

function hasAntiHallBinSegment(p, cdDir) {
  if (!p) return false;
  return pathHasLauncherSegment(normalizeGuardPath(p, cdDir));
}

function linkTargetOf(p, linkText) {
  const target = linkText.replace(/\\/g, '/');
  return target.startsWith('/') ? posix.normalize(target) : posix.normalize(posix.dirname(p) + '/' + target);
}

function resolveDanglingLinkTarget(p, hops) {
  const n = typeof hops === 'number' ? hops : 0;
  if (n > TB.launcherHops) return null;
  const linkText = ah.fs.readlink(p);
  if (linkText === null) return null;
  const target = linkTargetOf(p, linkText);
  const st = ah.fs.lstat(target);
  if (st !== null && st.kind === 'link') return resolveDanglingLinkTarget(target, n + 1);
  return target;
}

function targetResolvesIntoLauncherDir(rawPath, cdDir, opts) {
  const normalized = normalizeGuardPath(rawPath, cdDir);
  if (!normalized || !normalized.startsWith('/')) return false;
  if (S.launcherFsBudget <= 0) return false;
  S.launcherFsBudget--;
  if (opts && opts.deleteOnly) {
    if (normalized.endsWith('/')) {
      const r = ah.fs.realpath(normalized);
      return r === null ? false : pathHasLauncherSegment(r);
    }
    const st = ah.fs.lstat(normalized);
    if (st !== null && st.kind !== 'error') {
      if (st.kind === 'link') {
        const linkText = ah.fs.readlink(normalized);
        if (linkText === null) return false;
        return pathHasLauncherSegment(linkTargetOf(normalized, linkText));
      }
      const r = ah.fs.realpath(normalized);
      if (r !== null) return pathHasLauncherSegment(r);
    }
    const parent = posix.dirname(normalized), base = posix.basename(normalized);
    const rp = ah.fs.realpath(parent);
    return rp === null ? false : pathHasLauncherSegment(rp.replace(/\/+$/, '') + '/' + base);
  }
  const r0 = ah.fs.realpath(normalized);
  if (r0 !== null) return pathHasLauncherSegment(r0);
  const st0 = ah.fs.lstat(normalized);
  if (st0 !== null && st0.kind === 'link') {
    const target = resolveDanglingLinkTarget(normalized, 0);
    return target === null ? true : pathHasLauncherSegment(target);
  }
  const segs = normalized.split('/').filter(Boolean);
  let existing = '', cur = '';
  for (let i = 0; i < segs.length - 1; i++) {
    cur += '/' + segs[i];
    const st = ah.fs.lstat(cur);
    if (st === null || st.kind === 'error') break;
    existing = cur;
    if (st.kind === 'link') {
      const real = ah.fs.realpath(cur);
      if (real === null) return true; // unresolvable symlink in the chain: fail closed
      if (pathHasLauncherSegment(real)) return true;
    }
  }
  if (!existing) return false;
  const resolvedExisting = ah.fs.realpath(existing);
  if (resolvedExisting === null) return false;
  if (resolvedExisting === existing) return false;
  return pathHasLauncherSegment(posix.normalize(resolvedExisting + normalized.slice(existing.length)));
}

function redirectWords(raw) {
  const out = [];
  const n = raw.length;
  for (let k = raw.indexOf('>'); k >= 0; k = raw.indexOf('>', k + 1)) {
    let i = k + 1;
    if (raw[i] === '>' || raw[i] === '|') i++;
    if (raw[i] === '&' || raw[i] === '(') continue;
    while (raw[i] === ' ' || raw[i] === '\t') i++;
    let w = [];
    while (i < n) {
      const c = raw[i];
      if (c === '"' || c === "'") {
        let j = i + 1;
        while (j < n && raw[j] !== c) j += (c === '"' && raw[j] === '\\') ? 2 : 1;
        if (j >= n) { i = n; break; }
        w.push(raw.slice(i + 1, j));
        i = j + 1;
      } else if (/[\s;&|<>()]/.test(c)) {
        break;
      } else if (c === '\\' && i + 1 < n) {
        w.push(raw[i + 1]);
        i += 2;
      } else { w.push(c); i++; }
    }
    if (w.join('')) out.push(w.join(''));
  }
  return out;
}

function globCouldHitLauncher(p, cdDir) {
  if (!/[?*[]/.test(p)) return false;
  const home = S.home;
  if (!home) return false;
  const norm = normalizeGuardPath(p.replace(/^\$\{HOME\}|^\$HOME(?![\w])/, home), cdDir);
  if (!norm.startsWith('/')) return false;
  const want = (home.replace(/\\/g, '/').replace(/\/+$/, '') + '/.anti-hall/bin').split('/').filter(Boolean);
  const segs = norm.split('/').filter(Boolean);
  if (segs.length <= want.length) return false;
  return want.every((w, i) => {
    let re = [];
    const g = segs[i];
    for (let k = 0; k < g.length; k++) {
      const c = g[k];
      if (c === '*') re.push('[^/]*');
      else if (c === '?') re.push('[^/]');
      else if (c === '[') {
        const end = g.indexOf(']', k + 2);
        if (end < 0) { re.push('\\['); continue; }
        let cls = g.slice(k + 1, end).replace(/\\/g, '\\\\');
        if (cls[0] === '!') cls = '^' + cls.slice(1);
        re.push('[' + cls + ']');
        k = end;
      } else re.push(c.replace(/[.+^${}()|\\\]]/g, '\\$&'));
    }
    try { return new RegExp('^' + re.join('') + '$', 'i').test(w); } catch (e) { return true; }
  });
}

function varTargetHitsLauncher(p, cdDir, hops) {
  const m = /^\$(?:\{([A-Za-z_]\w*)\}|([A-Za-z_]\w*))(.*)$/s.exec(p);
  if (!m || !S.launcherCmdText || (hops || 0) > TB.varHops) return false;
  const name = m[1] || m[2], suffix = m[3];
  const re = new RegExp('(?:^|[\\s;&|(])(?:(?:export|local|declare|typeset)[ \\t]+(?:-\\w+[ \\t]+)*)?' + name +
    '=("[^"\\n]*"|\'[^\'\\n]*\'|[^\\s;&|)]*)', 'g');
  let a;
  while ((a = re.exec(S.launcherCmdText)) !== null) {
    const value = a[1].replace(/^["']|["']$/g, '');
    const c2 = (value + suffix).replace(/^\$\{HOME\}|^\$HOME(?![\w])/, S.home || '$HOME');
    if (/^\$/.test(c2)) {
      if (varTargetHitsLauncher(c2, cdDir, (hops || 0) + 1)) return true;
      continue;
    }
    if (TB.launcherDirRe.test(c2) || hasAntiHallBinSegment(c2, cdDir) || globCouldHitLauncher(c2, cdDir)) return true;
  }
  return false;
}

function launcherTargetHit(p, cdDir, opts) {
  return TB.launcherDirRe.test(p) || hasAntiHallBinSegment(p, cdDir) || targetResolvesIntoLauncherDir(p, cdDir, opts) ||
    globCouldHitLauncher(p, cdDir) || varTargetHitsLauncher(p, cdDir);
}

function writesLauncherDir(tokens, ev, cdDir) {
  const targets = [];
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.quotedOnly) continue;
    for (let k = t.text.indexOf('>'); k >= 0; k = t.text.indexOf('>', k + 1)) {
      let rest = t.text.slice(k + 1);
      const nl = rest.indexOf('\n');
      if (nl >= 0) rest = rest.slice(0, nl);
      let after = rest.replace(/^>/, '').replace(/^\|/, '');
      if (after.startsWith('&') || after.startsWith('(')) continue;
      const word = after.replace(/^\s+/, '').split(/\s/, 1)[0];
      if (word && (/^\$(?:\{[A-Za-z_]\w*\}|[A-Za-z_]\w*)(?:\/[^`$(){}'"\\]*)?$/.test(word) || !/[`$(){}'"\\]/.test(word))) after = word;
      if (after) targets.push(after);
      else if (nl < 0) targets.push(tokens[i + 1] ? tokens[i + 1].text : '');
    }
    if (t.raw && t.raw.indexOf('>') >= 0) targets.push(...redirectWords(t.raw));
  }
  const ops = ev.args.map((a) => a.text);
  const operands = ops.filter((w) => !w.startsWith('-'));
  if (ev.verb === 'tee' || ev.verb === 'truncate') targets.push(...operands);
  if (TB.copyVerbs.has(ev.verb)) {
    if (operands.length) targets.push(operands[operands.length - 1]);
    ops.forEach((w, j) => {
      if (w === '-t' || w === '--target-directory') targets.push(ops[j + 1] || '');
      else if (w.startsWith('--target-directory=')) targets.push(w.slice(19));
    });
  }
  if (ev.verb === 'ln' && operands.length >= 2) targets.push(...operands.slice(0, -1));
  if (ev.verb === 'mv' && operands.length >= 2) targets.push(...operands.slice(0, -1));
  const hardlinkFlag = ev.verb === 'cp' && ops.some((w) => w === '--link' || (/^-[a-zA-Z]+$/.test(w) && w.includes('l')));
  if (hardlinkFlag && operands.length >= 2) targets.push(...operands.slice(0, -1));
  if (ev.verb === 'dd') ops.forEach((w) => { if (w.startsWith('of=')) targets.push(w.slice(3)); });
  if ((ev.verb === 'sed' || ev.verb === 'perl') && ops.some((w) => /^-(?:[a-zA-Z]*i|-in-place)/.test(w))) targets.push(...operands);
  if (ev.verb === 'rm' && operands.length) targets.push(...operands);

  const rootTargets = [];
  if (ev.verb === 'mv' && operands.length >= 2) rootTargets.push(...operands.slice(0, -1));
  if (ev.verb === 'ln' && operands.length >= 2) rootTargets.push(...operands.slice(0, -1));
  if (ev.verb === 'rm' && operands.length) rootTargets.push(...operands);

  if (TB.copyVerbs.has(ev.verb) && operands.length >= 2) {
    const destNorm = normalizeGuardPath(operands[operands.length - 1], cdDir);
    let destIsDir = false;
    if (destNorm && destNorm.startsWith('/')) destIsDir = ah.fs.isDir(destNorm);
    if (destIsDir) {
      const destBase = destNorm.replace(/\/+$/, '');
      for (const src of operands.slice(0, -1)) {
        const srcBase = posix.basename(String(src).replace(/\\/g, '/').replace(/\/+$/, ''));
        if (srcBase) targets.push(destBase + '/' + srcBase);
      }
    }
  }

  const targetOpts = ev.verb === 'rm' ? { deleteOnly: true } : undefined;
  return targets.some((p) => launcherTargetHit(p, cdDir, targetOpts)) ||
    rootTargets.some((p) => isLauncherDirRoot(normalizeGuardPath(p, cdDir)));
}

const CALL_LITERAL_RE = /(?:\(|\b(?:system|exec)[ \t]+)[ \t]*[['"]/g;

function callLiteralCommands(cmd) {
  const src = cmd.replace(/\\(['"])/g, '$1');
  const out = [];
  for (const m of src.matchAll(CALL_LITERAL_RE)) {
    const parts = [];
    let i = m.index + m[0].length - 1;
    while (i < src.length && src[i] !== ')' && src[i] !== ';' && src[i] !== '\n') {
      const q = src[i];
      if (q === "'" || q === '"') {
        const j = src.indexOf(q, i + 1);
        if (j < 0) break;
        parts.push(src.slice(i + 1, j));
        i = j + 1;
      } else i++;
    }
    const joined = parts.join(' ');
    if (/push/.test(joined)) out.push(joined);
  }
  return out;
}

// ---------------------------------------------------------------------------------------------------------------------
// handover commits (guards.handoverCommitGuard): a commit that includes a session handover is blocked

function gitRun(argv, dir, env, timeoutMs) {
  // a query that names its repository (`-C dir`) runs wherever the engine is; one given a directory runs there
  const cwd = dir && ah.fs.isDir(dir) ? dir : undefined;
  const r = ah.exec(ah.cfg('git.git_binary'), argv, { cwd: cwd, env: env || undefined, timeoutMs: timeoutMs });
  return r !== null && r.status === 0 ? r.stdout : null;
}

function isHandoverPath(p) {
  let norm = String(p || '').replace(/\\/g, '/').replace(/^(?:\.\/)+/, '');
  const hd = ah.cfg('git.handover_dir_prefix');
  if (norm.startsWith(hd) || norm.indexOf('/' + hd) >= 0) return true;
  return norm.indexOf('/') < 0 && /^(?:HANDOVER(?:-[^/]*)?\.md|CONTINUE-HERE\.md|[^/]*\.continue-here\.md)$/.test(norm);
}

function committedHandovers(ev, lastCdDir) {
  const { sub, rest } = gitSubcommand(ev.args);
  if (sub !== 'commit') return null;
  let dir = lastCdDir || S.procCwd;
  for (let k = 0; k < ev.args.length; k++) {
    const t = ev.args[k].text;
    if (t === '-C' && k + 1 < ev.args.length) { dir = posix.resolveIn(S.procCwd, [dir, ev.args[k + 1].text]); k++; continue; }
    if (t === '--git-dir' || t === '--work-tree' || t.startsWith('--git-dir=') || t.startsWith('--work-tree=')) return null;
    if (t === '-c' || t === '--namespace' || t === '--config-env') { k++; continue; }
    if (t.startsWith('-')) continue;
    break;
  }
  let all = false;
  const specs = [];
  let afterDashDash = false;
  for (let i = 0; i < rest.length; i++) {
    const t = rest[i].text;
    if (afterDashDash || !t.startsWith('-')) { specs.push(t); continue; }
    if (t === '--') { afterDashDash = true; continue; }
    if (t === '--all') { all = true; continue; }
    if (t.startsWith('--pathspec-from-file')) return null;
    if (t.startsWith('--')) { if (TB.commitValueOpts.has(t)) i++; continue; }
    const cluster = t.slice(1);
    for (let c = 0; c < cluster.length; c++) {
      if (cluster[c] === 'a') all = true;
      if (TB.commitClusterValueFlags.includes(cluster[c])) { if (c === cluster.length - 1) i++; break; }
      if ('Su'.includes(cluster[c])) break;
    }
  }
  const relative = ah.cfg('git.argv_diff_relative');
  // null = unknown (the query failed or timed out); undefined = the budget ran out (counted as skipped by the caller)
  const query = (args, parse) => {
    const key = dir + '\0' + args.join('\0');
    if (S.handoverQueryCache.has(key)) return S.handoverQueryCache.get(key);
    if (S.handoverQueryBudget <= 0) return undefined;
    S.handoverQueryBudget--;
    const out = gitRun(['-C', dir].concat(relative, args), null, null, ah.cfg('git.handover_git_timeout_ms'));
    const parsed = out !== null ? parse(out) : null;
    S.handoverQueryCache.set(key, parsed);
    return parsed;
  };
  const names = (s) => s.split('\0').filter(Boolean);
  const diffNames = ah.cfg('git.argv_diff_names');
  const diff = (args) => query(diffNames.concat(args), names);
  let paths;
  if (specs.length) {
    paths = diff(['HEAD', '--'].concat(specs));
  } else {
    paths = diff(['--cached']);
    if (paths && all) {
      const tracked = diff([]);
      paths = tracked ? paths.concat(tracked) : tracked;
    }
  }
  if (paths && !specs.length && S.handoverAdds.length) {
    const st = query(['status', '--porcelain', '-z', '--untracked-files=all', '--',
      ':(top,glob)**/.anti-hall/handovers/**', ':(top,glob)HANDOVER.md', ':(top,glob)HANDOVER-*.md',
      ':(top,glob)CONTINUE-HERE.md', ':(top,glob)*.continue-here.md'],
    (s) => names(s).filter((e) => !/^( D|D |.D)/.test(e)).map((e) => e.slice(3)));
    if (st === undefined) paths = undefined;
    else if (st) {
      const covered = (p) => S.handoverAdds.some((a) => a === '.' || a === p || p.startsWith(a.replace(/\/+$/, '') + '/'));
      paths = paths.concat(st.filter(covered));
    }
  }
  if (paths === undefined) { S.handoverSkipped++; return null; }
  if (!paths) return null;
  const hits = paths.filter(isHandoverPath);
  if (!hits.length) return null;
  // mid merge / cherry-pick / revert / rebase: the incoming history may already carry a handover; fail open
  const gd = gitRun(['-C', dir].concat(ah.cfg('git.argv_git_dir')), null, null, ah.cfg('git.handover_git_timeout_ms'));
  if (gd === null || !gd.trim()) return null;
  const gitDir = posix.resolveIn(S.procCwd, [dir, gd.trim()]);
  for (const m of ['MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD', 'rebase-merge', 'rebase-apply']) {
    if (ah.fs.realpath(posix.join(gitDir, m)) !== null) return null; // existsSync follows links
  }
  return hits;
}

// GH #457 / PR #469 / GH #506: a push is refused while a local commit it sends that no remote has carries an AI credit. Only a
// push whose sent revisions the command line names and the configuration cannot widen is narrowed (pushScope, pushConfigNarrow);
// any other form (every branch, a mirror, a glob, -c, a configured push refspec) counts every unpushed commit of the repository,
// so no form of the push routes around the check. One scan per repository and call (S.pushChecks: commits, annotated tags, submodules); a git query that
// cannot run, fails or times out lets the push go with an advisory (S.pushUnchecked). Names the hashes and the fix; never rewrites anything.
function pushCreditVerdict(ev, lastCdDir) {
  try {
    if (!gitSettingOn('git.setting_push_credit')) return null;
    if (gitSubcommand(ev.args).rest.some((t) => TB.pushSkipOpts.has(t.text))) return null;
    let dir = lastCdDir || S.procCwd;
    const scopeOn = gitSettingOn('git.setting_push_credit_scope');
    const proven = scopeOn && pushNarrowProven(S.raw);
    // a proven chain names its own directory, so the call-time pass and the backstop pass judge the same repository
    if (proven) dir = pushNarrowDir(S.raw, S.procCwd) || dir;
    const repo = [];
    const repoOpts = ah.cfg('git.push_repo_opts');
    if (ev.dynEnv && ev.dynEnv.length) return gmKey('msg_push_dynamic_repo', { arg: ev.dynEnv[0] });
    for (let k = 0; k < ev.args.length; k++) {
      const t = ev.args[k].text;
      const eq = t.indexOf('=');
      const opt = repoOpts.includes(t) ? t : (t.startsWith('--') && eq > 0 && repoOpts.includes(t.slice(0, eq)) ? t.slice(0, eq) : null);
      if (opt !== null) {
        const sep = opt === t;
        if (sep && k + 1 >= ev.args.length) break;
        const tok = sep ? ev.args[k + 1] : ev.args[k];
        const raw = String(tok.raw === undefined ? tok.text : tok.raw);
        const rawVal = sep ? raw : raw.slice(raw.indexOf('=') + 1);
        if (dynamicRepoPath(rawVal) || /[$`]/.test(tok.text) || tok.text.indexOf(CMDSUBST_SENTINEL) !== -1) return gmKey('msg_push_dynamic_repo', { arg: opt + ' ' + rawVal });
        const val = homePath(sep ? tok.text : t.slice(eq + 1));
        if (opt === '-C') dir = posix.resolveIn(S.procCwd, [dir, val]);
        else repo.push(opt + '=' + val);
        if (sep) k++;
        continue;
      }
      if (t === '-c' || t === '--namespace' || t === '--config-env') { k++; continue; }
      if (t.startsWith('-')) continue;
      break;
    }
    // a cd or pushd whose target the shell expands at run time (cd -, cd '-', cd "$X", a bare cd) leaves the directory unknown
    if (scopeOn) {
      const wordRe = new RegExp(ah.cfg('git.push_cd_word_re'), 'g');
      const litRe = new RegExp(ah.cfg('git.push_cd_literal_re'));
      let dm;
      while ((dm = wordRe.exec(S.raw)) !== null) {
        if (dm[0].length === 0) { wordRe.lastIndex++; continue; }
        if (!litRe.test(dm[1] || '')) return gmKey('msg_push_dynamic_repo', { arg: dm[0].replace(/^[\s;&|(){}`'"]+/, '').trim() });
      }
    }
    const key = [dir].concat(repo).join('\n');
    const scope = proven ? pushScope(ev) : null;
    const recurse = scope ? pushRecursesByFlag(ev) : false;
    const ckey = key + '\n' + (scope ? scope.join('\u0001') : '') + (recurse ? '\nrecurse' : '');
    if (!S.pushChecks.has(ckey)) {
      const fresh = unpushedCredit(dir, repo, ev.env, scope, recurse);
      if (fresh.scoped) ah.metric('git_push_scoped', []);
      if (scopeOn && !proven) ah.metric('git_push_narrow_unproven', []);
      if (scopeOn && !fresh.scoped) ah.metric('git_push_unscoped', ['reason', !proven ? ah.cfg('git.unscoped_reason_unproven') : scope === null ? ah.cfg('git.unscoped_reason_form') : fresh.why || ah.cfg('git.unscoped_reason_query')]);
      S.pushChecks.set(ckey, fresh);
    }
    const r = S.pushChecks.get(ckey);
    if (r.tags.length) return gmKey('msg_push_tag_credit', { tags: r.tags.slice(0, TB.shown).join(', ') + (r.tags.length > TB.shown ? ah.cfg('git.more_marker') : '') });
    const left = r.hits.length ? pushAck(ckey, r.hits) : r.hits;
    if (left.length) return gmKey('msg_push_credit', { shown: hitList(left) });
    // more unpushed commits than the cap: a credit past it cannot be ruled out, so the push is refused, never allowed unread
    if (r.over) return gmKey('msg_push_over_cap', { cap: ah.cfg('git.push_max_commits'), repo: dir, count: r.count });
    if (r.unchecked) S.pushUnchecked = true;
    return null;
  } catch (e) {
    if (gitFatal(e)) throw e;
    S.pushUnchecked = true;
    return null; // fail open, with the advisory
  }
}

function hitList(hits) {
  return hits.slice(0, TB.shown).map(hitText).join(', ') + (hits.length > TB.shown ? ah.cfg('git.more_marker') : '');
}

// PR #469 round 6: a public commit whose remote-tracking ref was pruned looks unpushed, and offline nothing tells it from a new
// one. A push blocked on credited commits records them (with the command text and directory) in a per-session stamp; the
// identical push retried unchanged acknowledges them, and an acknowledged commit gets git.push_ack_advisory instead of a block
// for the rest of the session. A commit not yet blocked once still blocks. Bounded by git.push_ack_max_shas (0: off, the default); no session
// id: never acknowledged; a stamp that cannot be written lets the commits through with the advisory. Returns the hits to block.
function pushAck(key, hits) {
  const max = ah.cfg('git.push_ack_max_shas');
  if (!max || !S.session) return hits;
  if (!S.pushAck) S.pushAck = new Map();
  if (S.pushAck.has(key)) return S.pushAck.get(key);
  const name = ah.cfg('git.push_ack_state_prefix') + S.session.replace(/[^A-Za-z0-9_.-]/g, '_') + ah.cfg('replykit.json_ext');
  const rel = ah.cfg('replykit.state_dir') + '/' + name;
  let st = null;
  try { st = JSON.parse(ah.state.readText(rel) || 'null'); } catch (e) { st = null; }
  if (!st || typeof st !== 'object' || !Array.isArray(st.acked)) st = { acked: [], last: null };
  const push = ah.sha1(S.raw + '\n' + key);
  const lastIds = st.last && st.last.push === push && Array.isArray(st.last.ids) ? st.last.ids : [];
  const acked = st.acked.filter((x) => typeof x === 'string');
  const idOf = (h) => (h.sub || '') + ':' + h.sha;
  let left = [];
  const passed = [];
  for (const h of hits) {
    const id = idOf(h);
    if (acked.includes(id)) passed.push(h);
    else if (lastIds.includes(id)) { acked.push(id); passed.push(h); }
    else left.push(h);
  }
  let ok = false;
  try { ok = ah.state.writeAtomic(rel, JSON.stringify({ acked: acked.slice(-max), last: left.length ? { push: push, ids: left.map(idOf) } : null })) === true; } catch (e) { ok = false; }
  if (ok) { try { ah.state.prune(ah.cfg('git.push_ack_state_prefix'), name); } catch (e) { /* retention only */ } }
  else { passed.push(...left); left = []; } // fails toward the advisory
  if (passed.length) { try { ah.metric('git_push_ack_downgraded', []); } catch (e) { /* counting never fails a hook */ } }
  if (passed.length) S.pushAckNote = text.render(ah.cfg('git.push_ack_advisory'), { shown: hitList(passed) });
  S.pushAck.set(key, left);
  return left;
}

// `~` and `~/x` are the agent's own home; anything else is used as written
function homePath(p) {
  if (S.home && (p === '~' || p.startsWith('~/'))) return posix.join(S.home, p.slice(1));
  return p;
}

// true when a repository path as written (raw shell text) expands at run time: a live $ or backtick, or git.push_dynamic_path_res
function dynamicRepoPath(raw) {
  if (unresolvedExpansion(raw)) return true;
  if (!S.pushDynRes) S.pushDynRes = ah.cfg('git.push_dynamic_path_res').map((x) => new RegExp(x));
  return S.pushDynRes.some((re) => re.test(raw));
}

// "sha on branch, branch" for the block (git.push_hit_format); the lookup is bounded by push_timeout_ms and never decides the verdict
function hitText(h) {
  const where = h.sub ? ah.cfg('git.push_hit_where_format').split('{path}').join(h.sub) : '';
  const argv = fillPushArgv(ah.cfg('git.push_argv_branch_contains'), h.dir, h.repo, 0).map((a) => a.split('{sha}').join(h.sha));
  const r = ah.exec(ah.cfg('git.git_binary'), argv, { env: h.env, timeoutMs: ah.cfg('git.push_timeout_ms') });
  const br = r !== null && r.status === 0 ? String(r.stdout || '').split('\n').map((x) => x.trim()).filter(Boolean) : [];
  if (!br.length) return ah.cfg('git.push_hit_no_branch_format').split('{sha}').join(h.sha).split('{where}').join(where);
  const list = br.slice(0, TB.shown).join(', ') + (br.length > TB.shown ? ah.cfg('git.more_marker') : '');
  return ah.cfg('git.push_hit_format').split('{sha}').join(h.sha).split('{branches}').join(list).split('{where}').join(where);
}

function fillPushArgv(tpl, dir, repo, n, revs) {
  const argv = [];
  for (const a of tpl) {
    if (a === '{repo}') argv.push(...repo);
    else if (a === '{revs}') argv.push(...(revs || []));
    else argv.push(a.split('{dir}').join(dir).split('{n}').join(String(n)));
  }
  return argv;
}

// The unpushed commits of one repository and of each checked-out submodule (git.push_argv_log), plus the newest local annotated
// tags (git.push_argv_tags): { hits } ({ sha, dir, repo, sub }), { tags } (names with a credit), { over } (past the cap or output
// cut short), { unchecked } (a git query could not run, failed or timed out: the push goes on with the advisory).
// GH #506: the revisions a push sends, read from its command line: its refspec sources, or HEAD for a bare push or a push naming
// only a remote. null = the commits cannot be read from the command line (every branch, a mirror, a glob, a bare `:`, a changed
// configuration), so the push is judged on every unpushed commit of the repository.
// The push option table (git.push_value_opts + git.push_flag_opts): every name with its negated `--no-` form (which takes no
// value), as { name (the positive form), spelled, value, negated }.
function pushLongOptTable(valueOpts, flagOpts) {
  const out = [];
  for (const [list, value] of [[valueOpts, true], [flagOpts, false]]) {
    for (const n of list) {
      out.push({ name: n, spelled: n, value: value, negated: false });
      if (n.startsWith('--') && !n.startsWith('--no-') && !list.includes('--no-' + n.slice(2))) out.push({ name: n, spelled: '--no-' + n.slice(2), value: false, negated: true });
    }
  }
  return out;
}

// git's long-option lookup: an exact spelling wins, else the one entry the word is a prefix of; none or several = null.
function resolvePushLongOpt(table, word) {
  const exact = table.find((o) => o.spelled === word);
  if (exact) return exact;
  if (word.length <= 2) return null;
  const hits = table.filter((o) => o.spelled.startsWith('--') && o.spelled.startsWith(word));
  return hits.length === 1 ? hits[0] : null;
}

// GH #506 / PR #524 review: the narrowed scan reads git configuration and HEAD when the push is checked, BEFORE the call has run
// anything, so it is valid only on positive proof that nothing in the same Bash call runs before the push and changes what it
// publishes. Proof (all of it patterns in plugin TOML, git.push_narrow_*): no character that chains or substitutes commands,
// every `&&` segment before the push matches the non-mutating allowlist (so none of them is a git command), and the last segment is
// the one and only git command, the push itself, with no env prefix and no option before `push` (but -C <plain path>).
// Anything else is read whole, as before #506: at worst the old false positive, never a credit leak.
function pushNarrowProven(cmd) {
  if (typeof cmd !== 'string') return false;
  const flags = ah.cfg('git.push_narrow_re_flags');
  // a harmless output tail (2>&1, | tail -5) on the push changes nothing it publishes: it is cut off before the rest is proven
  cmd = cmd.replace(new RegExp(ah.cfg('git.push_narrow_tail_re')), '');
  if (new RegExp(ah.cfg('git.push_narrow_forbidden_re')).test(cmd)) return false;
  const segs = cmd.split(ah.cfg('git.push_narrow_separator'));
  const last = segs.pop();
  const pm = new RegExp(ah.cfg('git.push_narrow_push_re'), flags).exec(last);
  if (!pm) return false;
  // plain NAME=value assignments before the push leave it narrowed, unless a name can change what git reads or runs
  const deny = new RegExp(ah.cfg('git.push_narrow_env_deny_re'));
  const names = (pm[1] || '').match(new RegExp(ah.cfg('git.push_narrow_env_name_re'), 'g')) || [];
  if (names.some((n) => deny.test(n))) return false;
  const allow = ah.cfg('git.push_narrow_before_res').map((r) => new RegExp(r, flags));
  return segs.every((sg) => allow.some((re) => re.test(sg)));
}

// The directory a proven chain pushes from: each `cd` segment before the push (they all matched git.push_narrow_before_res, whose
// capture group 1 is the target) applied in order from the call's directory (S.procCwd), the way scanCommand tracks it.
function pushNarrowDir(cmd, dir) {
  const segs = cmd.split(ah.cfg('git.push_narrow_separator'));
  segs.pop();
  const flags = ah.cfg('git.push_narrow_re_flags');
  const res = ah.cfg('git.push_narrow_before_res').map((r) => new RegExp(r, flags));
  let at = dir;
  for (const sg of segs) {
    for (const re of res) {
      const m = re.exec(sg);
      const tgt = m ? m[m.length - 1] : null; // the target is the last capture group (an optional opening quote and its closing twin come before it)
      if (tgt) { at = normalizeGuardPath(tgt, at) || tgt; break; }
    }
  }
  return at;
}

function pushScope(ev) {
  const globals = ah.cfg('git.push_unscoped_globals');
  for (const a of ev.args) {
    if (globals.some((g) => a.text === g || a.text.startsWith(g + '='))) return null;
  }
  const envPrefixes = ah.cfg('git.push_unscoped_env_prefixes');
  if (ev.env && Object.keys(ev.env).some((n) => envPrefixes.some((pre) => n.startsWith(pre)))) return null;
  const unscoped = ah.cfg('git.push_unscoped_opts'), valueOpts = ah.cfg('git.push_value_opts');
  const longOpts = pushLongOptTable(valueOpts, ah.cfg('git.push_flag_opts'));
  const refRe = new RegExp(ah.cfg('git.push_refspec_unscoped_re'));
  const pos = [];
  // the only redirect a proven push carries is the output tail (push_narrow_tail_re): it names no ref
  const redirRe = new RegExp(ah.cfg('git.push_scope_redirect_re'));
  const rest = gitSubcommand(ev.args).rest.filter((t) => !redirRe.test(t.text));
  for (let i = 0; i < rest.length; i++) {
    const t = rest[i].text;
    if (t === '--') { for (let j = i + 1; j < rest.length; j++) pos.push(rest[j].text); break; }
    if (t.startsWith('--')) {
      // resolved the way git does: an exact name, else a unique prefix; none or several = not understood, read whole
      const eq = t.indexOf('=');
      const o = resolvePushLongOpt(longOpts, eq < 0 ? t : t.slice(0, eq));
      if (o === null) return null;
      if (!o.negated && unscoped.includes(o.name)) return null;
      if (o.value && eq < 0) i++;
      continue;
    }
    if (t.startsWith('-') && t.length > 1) {
      // a short cluster (-fu, -oX, -qo X): a value option takes the rest of the cluster, else the next word
      for (let c = 1; c < t.length; c++) {
        const s = '-' + t[c];
        if (valueOpts.includes(s)) { if (c === t.length - 1) i++; break; }
        if (!longOpts.some((x) => x.name === s)) return null;
      }
      continue;
    }
    pos.push(t);
  }
  if (pos.length <= 1) return [ah.cfg('git.push_bare_rev')];
  const revs = [];
  for (const spec of pos.slice(1)) {
    const body = spec.replace(/^\+/, '');
    if (body.startsWith(':') && body.length > 1) continue; // a deletion sends no commit
    const src = body.split(':')[0];
    if (!src || refRe.test(src)) return null;
    if (!revs.includes(src)) revs.push(src);
  }
  if (!revs.length) return null;
  revs.explicit = true; // the command line names the refspec: git ignores push.default and remote.<name>.push then (pushConfigNarrow)
  return revs;
}

// GH #506: true when the repository's configuration cannot make a push send more than the refs its command line names. Git itself
// reads and interprets the configuration (every spelling of a boolean, included files, includeIf); a query that fails, is cut
// short or returns a line this code cannot read counts as "may send more" (the blocking side), never as "sends only HEAD".
function pushConfigQuery(tplKey, pattern, dir, repo, env) {
  const tpl = ah.cfg(tplKey).map((a) => a.split('{pattern}').join(pattern));
  const r = ah.exec(ah.cfg('git.git_binary'), fillPushArgv(tpl, dir, repo, 0), { env: env, timeoutMs: ah.cfg('git.push_timeout_ms') });
  if (r === null || r.truncated === true) return null;
  const out = String(r.stdout || '');
  if (r.status === 1 && out.trim() === '') return []; // no key matched
  if (r.status !== 0) return null;
  return out.split('\n').map((l) => l.trim()).filter(Boolean);
}

function pushConfigNarrow(dir, repo, env, explicit) {
  for (const p of ah.cfg('git.push_scope_bool_patterns')) {
    const lines = pushConfigQuery('git.push_argv_config_bool', p, dir, repo, env);
    if (lines === null) return false;
    if (lines.some((l) => !/ false$/.test(l))) return false; // true, or anything git did not report as false
  }
  // GH #593: a refspec on the command line overrides remote.<name>.push and push.default (git reads both only when none is named),
  // so neither can widen a push that names its refspec; the boolean widening above (mirror, followTags) holds either way
  if (explicit) return true;
  for (const p of ah.cfg('git.push_scope_any_patterns')) {
    const lines = pushConfigQuery('git.push_argv_config_raw', p, dir, repo, env);
    if (lines === null || lines.length) return false;
  }
  const defaults = pushConfigQuery('git.push_argv_config_raw', ah.cfg('git.push_scope_default_pattern'), dir, repo, env);
  if (defaults === null) return false;
  const narrow = ah.cfg('git.push_default_narrow');
  return defaults.every((l) => narrow.includes(l.slice(l.indexOf(' ') + 1).trim().toLowerCase()));
}

// GH #506: true when the push command line may publish submodule commits: an option starting with git.push_recurse_flag_prefix
// (--recurse-submodules or anything it may abbreviate) whose value, `=value` or the next word, is not one of git.push_recurse_off_values.
function pushRecursesByFlag(ev) {
  const prefix = ah.cfg('git.push_recurse_flag_prefix'), off = ah.cfg('git.push_recurse_off_values');
  const rest = gitSubcommand(ev.args).rest;
  for (let i = 0; i < rest.length; i++) {
    const t = rest[i].text;
    if (!t.startsWith(prefix)) continue;
    const eq = t.indexOf('=');
    const val = eq >= 0 ? t.slice(eq + 1) : (i + 1 < rest.length ? rest[i + 1].text : '');
    if (!off.includes(val.toLowerCase())) return true;
  }
  return false;
}

// GH #506: true when the repository's configuration makes a push publish submodule commits; a query that fails counts as recursing
function pushRecursesByConfig(dir, repo, env) {
  const lines = pushConfigQuery('git.push_argv_config_raw', ah.cfg('git.push_recurse_config_pattern'), dir, repo, env);
  if (lines === null) return true;
  const off = ah.cfg('git.push_recurse_off_values');
  return lines.some((l) => !off.includes(l.slice(l.indexOf(' ') + 1).trim().toLowerCase()));
}

// GH #506: the submodule gitlinks the pushed commits change, as Map(path -> new commit ids), or null when the listing cannot be
// read (the caller then reads every submodule, never fewer).
function pushedGitlinks(dir, repo, env, scope, cap) {
  const r = ah.exec(ah.cfg('git.git_binary'), fillPushArgv(ah.cfg('git.push_argv_gitlinks'), dir, repo, cap + 1, scope), { env: env, timeoutMs: ah.cfg('git.push_timeout_ms') });
  if (r === null || r.status !== 0 || r.truncated === true) return null;
  const re = new RegExp(ah.cfg('git.push_gitlink_line_re'));
  const mode = ah.cfg('git.push_gitlink_mode');
  const out = new Map();
  for (const l of String(r.stdout || '').split('\n')) {
    if (!l.trim()) continue;
    const m = re.exec(l);
    if (!m) return null;
    if (m[1] !== mode && m[2] !== mode) continue;
    if (m[5].startsWith('"')) return null; // a quoted path: not read here
    if (m[2] !== mode || /^0+$/.test(m[4])) continue; // a removed gitlink publishes no submodule commit
    if (!out.has(m[5])) out.set(m[5], []);
    if (!out.get(m[5]).includes(m[4])) out.get(m[5]).push(m[4]);
  }
  return out;
}

function unpushedCredit(dir, repo, env, scope, recurse) {
  const cap = ah.cfg('git.push_max_commits');
  const out = { unchecked: false, hits: [], tags: [], over: false, scoped: false, count: 0 };
  const unpushed = new Set(); // full hashes of the repository's own unpushed commits: the tags in scope point at one
  const execEnv = env && Object.keys(env).length ? env : undefined;
  const run = (argv, e) => {
    const r = ah.exec(ah.cfg('git.git_binary'), argv, { env: e, timeoutMs: ah.cfg('git.push_timeout_ms') });
    if (r === null || r.status !== 0) { out.unchecked = true; return null; }
    if (r.truncated === true) out.over = true;
    return String(r.stdout || '');
  };
  const rs = ah.cfg('git_audit.record_sep'), us = ah.cfg('git_audit.field_sep');
  let count = 0;
  const scan = (d, rp, e, sub, revs) => {
    const txt = run(fillPushArgv(ah.cfg(revs ? 'git.push_argv_log_scoped' : 'git.push_argv_log'), d, rp, cap + 1 - count, revs), e);
    if (txt === null) return;
    for (const rec of txt.split(rs)) {
      const f = rec.replace(/^\n/, '').split(us);
      const sha = (f[0] || '').trim();
      if (!sha) continue;
      count++;
      if (sub === null) unpushed.add(sha);
      if (count <= cap && f[1] && hasSelfCredit(f[1])) out.hits.push({ sha: sha.slice(0, TB.commitHashShort), dir: d, repo: rp, env: e, sub: sub });
    }
  };
  // GH #506: a push the command line and the configuration narrow reads only the commits it sends (its refspec sources, or HEAD,
  // not on any remote), so unpushed work on other branches or worktrees neither blocks it nor fills the cap. A scoped query that
  // fails (an unknown revision, a timeout) falls back to every unpushed commit of the repository, never to fewer.
  if (scope && gitSettingOn('git.setting_push_credit_scope')) {
    if (!pushConfigNarrow(dir, repo, execEnv, scope.explicit === true)) out.why = ah.cfg('git.unscoped_reason_config');
    else {
      scan(dir, repo, execEnv, null, scope);
      if (out.unchecked) { out.unchecked = false; out.over = false; out.hits = []; count = 0; unpushed.clear(); out.why = ah.cfg('git.unscoped_reason_query'); }
      else out.scoped = true;
    }
  }
  if (!out.scoped) scan(dir, repo, execEnv, null);
  out.over = out.over || count > cap;
  out.count = count;
  if (out.unchecked || out.over) return out;
  // annotated tags: the newest {n}, and only those on an unpushed commit (one on a commit a remote has is public, a fetched tag
  // included); lightweight tags are commits (scanned above)
  const tagTxt = unpushed.size ? run(fillPushArgv(ah.cfg('git.push_argv_tags'), dir, repo, cap + 1), execEnv) : null;
  if (tagTxt !== null) {
    for (const rec of tagTxt.split(rs)) {
      const f = rec.replace(/^\n/, '').split(us);
      if ((f[0] || '').trim() === ah.cfg('git.push_tag_object_type') && unpushed.has((f[2] || '').trim()) && f[3] && hasSelfCredit(f[3])) out.tags.push(f[1]);
    }
  }
  // submodules: each checked-out one is scanned the same way, inside the same commit cap. A narrowed push that does not recurse
  // publishes only the submodule commits its gitlinks name, so only those are read (and only from the new gitlink back).
  let gitlinks = null;
  if (out.scoped && !recurse && !pushRecursesByConfig(dir, repo, execEnv)) {
    gitlinks = pushedGitlinks(dir, repo, execEnv, scope, cap);
    if (gitlinks !== null && gitlinks.size === 0) return out;
  }
  const cdup =run(fillPushArgv(ah.cfg('git.push_argv_cdup'), dir, repo, 0), execEnv);
  if (cdup === null) return out;
  const top = posix.resolveIn(S.procCwd, [dir, cdup.trim() || '.']);
  if (ah.fs.realpath(posix.join(top, ah.cfg('git.push_gitmodules_file'))) === null) return out;
  const subs = run(fillPushArgv(ah.cfg('git.push_argv_submodules'), dir, repo, 0), execEnv);
  if (subs === null) return out;
  let subEnv;
  if (execEnv) {
    subEnv = Object.assign({}, execEnv);
    for (const n of ah.cfg('git.push_repo_env_names')) delete subEnv[n];
  }
  for (const p of subs.split('\n').map((x) => x.trim()).filter(Boolean)) {
    if (count > cap || out.unchecked) break;
    // git prints real paths; the top directory may be spelled through a symlink (/tmp), so try both spellings
    let rel = p.startsWith(top + '/') ? p.slice(top.length + 1) : p;
    if (gitlinks !== null && rel === p) { const realTop = ah.fs.realpath(top); if (realTop && p.startsWith(realTop + '/')) rel = p.slice(realTop.length + 1); }
    const subEnvArg = subEnv && Object.keys(subEnv).length ? subEnv : undefined;
    if (gitlinks === null || rel === p) scan(p, [], subEnvArg, rel); // a path not under the top directory cannot be matched: read it whole
    else if (gitlinks.has(rel)) scan(p, [], subEnvArg, rel, gitlinks.get(rel));
  }
  out.over = out.over || count > cap;
  return out;
}

// Every git command of a Bash call with the directory it runs in: `cd` is followed, eval and `sh -c` payloads are read (up to
// git_audit.max_depth). visit(ev, sub, rest, dir, seg) for each; ev.env is the git environment the command sets.
function forEachGitCommand(cmd, base, depth, visit) {
  cmd = gitReading(cmd, shellScan.normalize(cmd));
  let cdDir = base;
  const persist = {};
  const persistDyn = {};
  for (const seg of splitSegments(cmd)) {
    const tokens = tokenize(seg);
    if (!tokens.length) continue;
    const se = segmentEnv(tokens);
    const env = Object.assign({}, persist, se.inline);
    Object.assign(persist, se.persist);
    for (const n of Object.keys(se.persist)) delete persistDyn[n];
    for (const d of se.persistDyn || []) persistDyn[d.name] = d.raw;
    for (const ev of effectiveVerbs(tokens)) {
      if (ev.verb === ah.cfg('git_audit.cd_verb')) {
        const dirTok = ev.args.find((t) => !t.text.startsWith('-'));
        if (dirTok) cdDir = posix.resolveIn(S.procCwd, [cdDir, dirTok.text]);
        continue;
      }
      const isEval = ev.verb === ah.cfg('git_audit.eval_verb');
      if (depth < ah.cfg('git_audit.max_depth') && (isEval || TB.shellVerbs.has(ev.verb.toLowerCase()))) {
        const payload = isEval ? ev.args.map((t) => t.text).join(' ') : shellPayloadOf(ev);
        if (payload) forEachGitCommand(payload, cdDir, depth + 1, visit);
        continue;
      }
      if (ev.verb !== ah.cfg('git_audit.git_verb')) continue;
      const { sub, rest } = gitSubcommand(ev.args);
      const dynEnv = Object.keys(persistDyn).filter((n) => !(n in se.inline)).map((n) => persistDyn[n]).concat((se.inlineDyn || []).map((d) => d.raw));
      visit({ ...ev, env: env, dynEnv: dynEnv }, sub, rest, cdDir, seg);
    }
  }
}

// PR #469: the subcommand of a commit this call creates whose message layer 1 cannot read (a file, stdin that no quoted heredoc
// feeds, a reused or edited message, an expansion, a commit with no literal message, an alias), or null. Allowlist: only a
// literal -m/--message, or -F - fed by a quoted heredoc, counts as read.
function unreadCommitMessage(ev, sub, rest, dir, seg) {
  if (TB.sameCallAlways.has(sub)) return sub;
  if (!TB.sameCallSubs.has(sub)) {
    const ex = expandAlias(ev.args, sub, rest, dir, undefined);
    if (ex === null) return null;
    return ex.verb === '!' || ex.verb.startsWith('-') || TB.sameCallSubs.has(ex.verb) || TB.sameCallAlways.has(ex.verb) ? sub : null;
  }
  let msg = false;
  for (let i = 0; i < rest.length; i++) {
    const w = rest[i].text;
    if (w === '--' ) break;
    if (TB.sameCallNoCommitOpts.some((re) => re.test(w))) return null;
    if (w === TB.sameCallNoEditOpt && TB.sameCallNoEditSubs.has(sub)) { msg = true; continue; }
    const mc = /^-([A-Za-z]*)m/.exec(w);
    if (mc && mc[1] && TB.sameCallOpts.some((re) => re.test('-' + mc[1]))) return sub;
    if (w === '--message' || /^-[A-Za-z]*m$/.test(w)) { msg = true; i++; continue; }
    if (w.startsWith('--message=') || /^-[A-Za-z]*m./.test(w)) { msg = true; continue; }
    if (TB.sameCallOpts.some((re) => re.test(w))) return sub;
  }
  for (const spec of fileCommitMessages(rest)) {
    if ((spec === '-' || spec === '/dev/stdin') && TB.sameCallHeredoc.test(seg) && !TB.sameCallHereString.test(seg)) { msg = true; continue; }
    return sub;
  }
  for (const tk of inlineCommitMessageToks(rest)) if (unresolvedExpansion(tk.raw)) return sub;
  return TB.sameCallNeedMsg.has(sub) && !msg ? sub : null;
}

// The arguments of a blocked-place message: a place the system has not answered for also says that a retry may work.
function blockedArgs(found, args) {
  args.place = found.place;
  args.retry = found.waiting ? ah.cfg('git.blocked_retry_hint') : '';
  return args;
}

// The blocked place among those git reads for a repository at `at`: the directory, then the `.git` of the nearest directory
// that has one and, for a linked worktree or submodule (a `.git` file), its git directory and common directory, which may sit
// in another place (T-1181).
function blockedRepo(at) {
  let found = ah.fs.blocked(at);
  for (let d = at; found === null && d !== ''; d = d.replace(/\/[^\/]*$/, '')) {
    const dot = d.replace(/\/$/, '') + '/' + ah.cfg('taskkit.git_entry');
    const kind = ah.fs.kind(dot);
    if (kind === null) continue;
    if (kind !== 'file') return ah.fs.blocked(dot);
    const m = new RegExp(ah.cfg('taskkit.gitdir_line'), 'm').exec(ah.fs.readText(dot) || '');
    if (m === null) return null;
    const gitDir = posix.resolveIn(S.procCwd, [d, m[1]]);
    found = ah.fs.blocked(gitDir);
    if (found !== null) return found;
    const common = (ah.fs.readText(gitDir + '/' + ah.cfg('git.common_dir_file')) || '').trim();
    return common === '' ? null : ah.fs.blocked(posix.resolveIn(S.procCwd, [gitDir, common]));
  }
  return found;
}

// T-1181: macOS may keep the engine from a repository the call's own shell can reach. A call
// that can reach a shared remote (git.blocked_repo_subs, or a subcommand git does not have, which may be an alias of one) cannot
// be checked there: git.push_blocked_action decides it ('block', else an advisory)
function blockedRepoVerdict(ev, sub, lastCdDir) {
  if (sub === null || (TB.gitBuiltins.has(sub) && ah.cfg('git.blocked_repo_subs').indexOf(sub) < 0)) return null;
  let dir = lastCdDir || S.procCwd;
  // the prepass joins a `cd ~/x` target to the directory before it as written: the home is meant
  const tilde = dir.lastIndexOf('/~/');
  if (tilde >= 0) dir = homePath(dir.slice(tilde + 1));
  const named = [];
  const repoOpts = ah.cfg('git.push_repo_opts');
  for (let k = 0; k < ev.args.length; k++) {
    const t = ev.args[k].text;
    const eq = t.indexOf('=');
    const opt = repoOpts.includes(t) ? t : (t.startsWith('--') && eq > 0 && repoOpts.includes(t.slice(0, eq)) ? t.slice(0, eq) : null);
    if (opt !== null) {
      if (opt === t && k + 1 >= ev.args.length) break;
      const val = homePath(opt === t ? ev.args[++k].text : t.slice(eq + 1));
      if (opt === '-C') dir = posix.resolveIn(S.procCwd, [dir, val]);
      else named.push(val);
      continue;
    }
    if (t === '-c' || t === '--namespace' || t === '--config-env') { k++; continue; }
    if (t.startsWith('-')) continue;
    break;
  }
  for (const key of ah.cfg('git.push_repo_env_names')) {
    if (ev.env && ev.env[key]) named.push(homePath(String(ev.env[key])));
  }
  for (const p of [dir].concat(named.map((n) => posix.resolveIn(S.procCwd, [dir, n])))) {
    const at = posix.resolveIn(S.procCwd, [p]);
    const found = blockedRepo(at);
    if (found === null) continue;
    const args = blockedArgs(found, { sub: sub, dir: at });
    if (ah.cfg('git.push_blocked_action') === 'block') return gmKey('msg_repo_blocked', args);
    S.repoBlocked = text.render(ah.cfg('git.repo_blocked_advisory'), args);
    return null;
  }
  return null;
}

// PR #469: before the scan spends the call's git-query budget, every push of the call is checked (cached for the scan), and a
// commit whose message layer 1 cannot read is refused together with a push in the same call: it would be published first, and a
// published commit cannot be reworded without a force push.
function pushPrepass(cmd, cwd) {
  const pushes = [], unread = [];
  let blocked = null;
  try {
    forEachGitCommand(cmd, cwd, 0, (ev, sub, rest, dir, seg) => {
      if (sub === null) return;
      // before any query of the repository: one that cannot be read answers here, not by timing out
      blocked = blocked || blockedRepoVerdict(ev, sub, dir);
      if (blocked) return;
      if (sub === 'push') { pushes.push({ ev: ev, dir: dir }); return; }
      const u = unreadCommitMessage(ev, sub, rest, dir, seg);
      if (u) unread.push(u);
    });
  } catch (e) {
    if (gitFatal(e)) throw e;
    return blocked;
  }
  if (blocked) return blocked;
  if (gitSettingOn('git.setting_push_credit')) {
    // an unquoted substitution in the repository path cuts the segment before the push: matched on the whole command
    const dm = new RegExp(ah.cfg('git.push_dynamic_repo_cmd_re')).exec(cmd);
    if (dm) return gmKey('msg_push_dynamic_repo', { arg: dm[0].slice(0, ah.cfg('git.expansion_shown_chars')) });
  }
  if (!pushes.length || !gitSettingOn('git.setting_push_credit')) return null;
  for (const p of pushes) {
    const v = pushCreditVerdict(p.ev, p.dir);
    if (v) return v;
  }
  if (unread.length) return gmKey('msg_push_same_call', { sub: unread[0] });
  return null;
}

// The script an interpreter call names: its first word that is not an option and not a redirection (`bash 2>/dev/null x.sh`, `bash 2> /dev/null x.sh`).
function scriptArgOf(args) {
  const redir = new RegExp(ah.cfg('git.script_redirect_re')), bare = new RegExp(ah.cfg('git.script_redirect_bare_re')), opd = ah.cfg('git.shell_operand_opts'), letters = ah.cfg('git.shell_operand_letters');
  for (let i = 0; i < args.length; i++) {
    const t = args[i];
    if (t.text === '--') return args[i + 1]; // after `--` the next word is the script, whatever it starts with
    if (opd.indexOf(t.text) >= 0) { i++; continue; }
    // a bundle of short options ends the way its last letter says: -eo pipefail, -Oe extglob take the next word as the operand
    if (/^[-+][A-Za-z]+$/.test(t.text) && Array.prototype.some.call(t.text.slice(1), function (ch) { return letters.indexOf(ch) >= 0; })) { i++; continue; } // an option that takes an operand (--rcfile x, -o pipefail): the next word is not the script
    if (t.text.startsWith('-') || t.text.startsWith('+')) continue;
    if (bare.test(t.text)) { i++; continue; } // the operator stands alone: the next word is its target
    if (redir.test(t.raw !== undefined ? t.raw : t.text)) continue;
    return t;
  }
  return undefined;
}

// Text read back as a command (a quoted string of an interpreter call, a `name = value` line) is mostly data: there a word without a
// script ending (git.script_ext_re) is not reported as an unchecked script when it would be a program run by path, or has no "/"
// (prose after a "."). An interpreter given a path (bash bin/release) is still reported. What such text runs is still scanned.
function noteUncheckedScript(name, byPath) {
  if (S.textScan > 0 && (byPath || name.indexOf('/') < 0) && !new RegExp(ah.cfg('git.script_ext_re')).test(name)) return;
  S.scriptUnchecked = name;
}
function inTextScan(run) {
  S.textScan++;
  try { return run(); } finally { S.textScan--; }
}

// The text of a script this same call writes before it runs it (`cat > x.sh <<'E' ... E; bash x.sh`), or null when that cannot be
// told for certain: the delimiter must be quoted, the writer a plain `>` of git.script_writer_verbs, and nothing else in the call
// may name the file except a mode change (git.script_mode_verbs) and the runs themselves.
function writtenScriptBody(name) {
  const bare = (p) => p.replace(/^\$(?:HOME|\{HOME\})(?=\/|$)/, '~').replace(/^(?:\.\/)+/, '');
  const want = bare(name), base = want.split('/').pop();
  const sk = hdSkeleton(S.raw);
  if (!sk || !base) return null;
  let body = null, writer = -1;
  for (const seg of splitSegments(sk.skeleton)) {
    const tokens = tokenize(seg);
    if (!tokens.length) continue;
    const ev = effectiveVerb(tokens);
    const targets = hdWriteTargets(tokens, ev);
    if (targets === null) return null;
    if (writer >= 0 && ev && (ev.verb === 'cd' || ev.verb === 'pushd') && !/^[~\/]/.test(want)) return null;
    if (!tokens.some((t) => t.text.includes(base))) continue;
    if (!ev) return null;
    if (targets.some((w) => bare(w.t).split('/').pop() === base)) {
      const ids = hdMarkers(tokens, /__AHDOC(\d+)__/);
      const plain = ev.args.every((a) => /^(?:[0-9]*|&)>|^__AHDOC[0-9]+__$/.test(a.text) || bare(a.text) === want);
      const appends = tokens.some((t) => !t.quotedOnly && /^(?:[0-9]*|&)>>/.test(t.text));
      if (writer >= 0 || !plain || appends || ids.length !== 1 || targets.length !== 1 || bare(targets[0].t) !== want) return null;
      if (ah.cfg('git.script_writer_verbs').indexOf(ev.verb) < 0 || !sk.docs[ids[0]].quoted) return null;
      writer = ids[0];
      body = sk.docs[writer].body;
      continue;
    }
    if (ah.cfg('git.script_mode_verbs').indexOf(ev.verb) >= 0) continue;
    // an interpreter runs it only as its script argument: `bash -c '... >> x.sh'` names it and may change it
    const shell = TB.shellVerbs.has(ev.verb.toLowerCase());
    const arg = shell || TB.scriptRunVerbs.has(ev.verb) ? (shell && shellPayloadOf(ev) ? undefined : scriptArgOf(ev.args)) : ev.verbTok;
    const runs = !!arg && bare(arg.text) === want;
    if (!runs) return null;
  }
  if (writer < 0 || sk.docs.some((d, k) => k !== writer && d.body.includes(base))) return null;
  return body;
}

// PR #469: a script a call runs by literal path (bash x.sh, ./x.sh, source x) is read and scanned like a commit message: a
// credit line on any line is refused (naming the file and line), and so is a commit whose message layer 1 cannot read together
// with a push in it, as in one call. A missing, oversized or non-literal path is let through with an advisory.
function scriptFileVerdict(tok, cdDir, byPath) {
  if (!tok) return null;
  const raw0 = tok.raw !== undefined ? tok.raw : tok.text;
  // a leading $HOME / ${HOME} is the user's home directory (as for a heredoc target): a path under it is literal
  const homeRe = /^\$(?:HOME|\{HOME\})(?=\/|$)/;
  const raw = raw0.replace(homeRe, '~');
  // a redirection (2>/dev/null) is no script path; a variable assignment / parameter expansion (d=${d%/}) is none either when it stands
  // where a program is (byPath), but bash takes `release=nightly.sh` as the script name
  if (new RegExp(ah.cfg('git.script_redirect_re')).test(raw0)) return null;
  if (byPath && new RegExp(ah.cfg('git.script_assign_re')).test(raw0)) return null;
  // T-1184: a word ending in "/" names a folder (or a `//` comment line of a rescanned string): nothing there can be executed
  if (byPath && tok.text && tok.text.endsWith('/')) return null;
  // a program run directly by a path that is not literal is named only when it looks like a script (an extension of git.script_ext_re): a
  // binary behind a variable ($B/ah-engine) is no script; an interpreter (bash x.sh, source x) always names the script it runs
  if (/[$`*?[]/.test(raw) || !tok.text) {
    if (!byPath || new RegExp(ah.cfg('git.script_ext_re')).test(tok.text || raw0)) noteUncheckedScript(tok.text || raw0, byPath);
    return null;
  }
  const path = scriptRealPath(tok.text.replace(homeRe, '~'), cdDir || S.procCwd);
  if (path === null) { if (!byPath) noteUncheckedScript(tok.text, byPath); return null; }
  const size = ah.fs.size(path);
  // a path run directly that is not there is a script only when this very call writes it (cat > x.sh <<EOF ... ./x.sh)
  if (size === null && byPath && !new RegExp(ah.cfg('git.script_written_prefix_re') + '(?:[^\\s\'"]*/)?' + tok.text.split('/').pop().replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ah.cfg('git.script_written_end_re')).test(S.raw)) return null;
  // the host reads at most script.read_max_bytes: a larger cap would scan a cut-off script
  const cap = Math.min(ah.cfgNum('git.script_scan_max_bytes'), ah.cfgNum('script.read_max_bytes'));
  let body = size === null || size > cap ? null : ah.fs.readText(path, cap);
  let fromCall = false;
  if (size === null) {
    const written = writtenScriptBody(tok.text);
    if (written !== null && written.length <= cap) { body = written; fromCall = true; }
  }
  if (body === null) {
    // T-1181: a script in a place the engine is kept from reading is said so (before the head probe, which would read nothing
    // either and pass it in silence); git.script_blocked_action decides it
    const found = size === null ? null : ah.fs.blocked(path);
    if (found !== null) {
      const args = blockedArgs(found, { file: tok.text });
      if (ah.cfg('git.script_blocked_action') === 'block') return gmKey('msg_script_blocked', args);
      S.scriptBlocked = text.render(ah.cfg('git.script_blocked_advisory'), args);
      return null;
    }
    // a program run by path that is no script (a binary over the cap) is not reported
    const head = size !== null && byPath ? ah.fs.readText(path, 2) : '#!';
    if (head === '#!') noteUncheckedScript(tok.text, byPath);
    return null;
  }
  // a compiled program (a NUL byte in it) run by path is no shell script: only its printable runs are scanned, as a script body
  if (body.indexOf('\0') >= 0) body = (body.match(new RegExp(ah.cfg('git.script_binary_run_re'), 'g')) || []).join('\n');
  // comment lines and greps of a pattern cannot reach a message; blanked, so line numbers stay
  const live = body.split('\n').map((l) => (TB.scriptInertLine.test(l) ? '' : l));
  const liveBody = live.join('\n');
  let reaches = false, pushes = 0, msgHit = null;
  const unread = [];
  try {
    forEachGitCommand(body, cdDir || S.procCwd, 0, (ev, sub, rest, dir, seg) => {
      if (sub === null) return;
      if (sub === 'push') { pushes++; reaches = true; return; }
      if (TB.sameCallSubs.has(sub)) reaches = true;
      // an inline -m message is judged the way a direct commit's is (a credit trailer sits mid-line in the script, never at a line start)
      if (msgHit === null && TB.backstopCommitSubs.has(sub)) {
        for (const m of inlineCommitMessages(rest)) {
          if (creditRegexes(m) || creditRegexes(normEscapes(m))) { msgHit = m; break; }
        }
      }
      const u = unreadCommitMessage(ev, sub, rest, dir, seg);
      if (u) unread.push(u);
    });
  } catch (e) {
    if (gitFatal(e)) throw e;
    reaches = true; // unparsed: keep the credit scan, as before
  }
  if (msgHit !== null) {
    const ml = live.findIndex((l) => l.includes(msgHit));
    const cl = ml < 0 ? live.findIndex((l) => /\bgit\b/.test(l)) : ml;
    return gmKey('msg_script_credit', { file: tok.text, line: cl < 0 ? 1 : cl + 1 });
  }
  // PR #469 round 10: a gh pr/issue/release command (gh_subs x gh_actions) publishes its body text like a commit does; its body
  // and --body-file / --notes-file text are checked as the direct command is
  let ghHit = null;
  try {
    for (const seg of splitSegments(liveBody)) {
      const gev = effectiveVerb(tokenize(seg));
      if (gev && gev.verb === 'gh' && ghSelfCreditMessage(gev.args)) { ghHit = seg; break; }
    }
  } catch (e) {
    if (gitFatal(e)) throw e;
  }
  if (ghHit !== null) {
    const first = ghHit.trim().split(/\s+/)[0] || '';
    const gl = live.findIndex((l) => l.includes(first) && /\bgh\b/.test(l));
    return gmKey('msg_script_credit', { file: tok.text, line: gl < 0 ? 1 : gl + 1 });
  }
  // a script that never commits, merges, tags or pushes cannot publish a credit line it mentions
  if (reaches && hasSelfCredit(liveBody)) {
    const line = live.findIndex((l) => hasSelfCredit(l));
    return gmKey('msg_script_credit', { file: tok.text, line: line < 0 ? 1 : line + 1 });
  }
  // a script of this call is not said to be checked when it could commit or push: only its credit lines were read
  if (fromCall && new RegExp(ah.cfg('git.script_written_risk_re')).test(liveBody)) noteUncheckedScript(tok.text, byPath);
  if (!gitSettingOn('git.setting_push_credit')) return null;
  return pushes && unread.length ? gmKey('msg_push_same_call', { sub: unread[0] }) : null;
}

// The file a script path runs: the kernel resolves symlinks before `..` (link/../x.sh is the link target's parent), so a lexical
// normalisation can name another file. realpath follows the links; a path that does not resolve and holds `..` is unverifiable.
function scriptRealPath(text, cwd) {
  let abs = expandTilde(text.replace(/\\/g, '/'), S.home);
  if (!abs.startsWith('/')) abs = expandTilde(String(cwd).replace(/\\/g, '/'), S.home).replace(/\/+$/, '') + '/' + abs;
  const real = ah.fs.realpath(abs);
  if (real) return real;
  return /(^|\/)\.\.(\/|$)/.test(abs) ? null : normalizeGuardPath(text, cwd);
}

function handoverCommitVerdict(ev, lastCdDir) {
  if (!ev.args.some((t) => t.text === 'commit')) return null;
  if (S.handoverEvalBudget-- <= 0) { S.handoverSkipped++; return null; }
  try {
    if (S.handoverOn === null) S.handoverOn = gitSettingOn('git.setting_handover_guard');
    if (!S.handoverOn) return null;
    const hits = committedHandovers(ev, lastCdDir);
    if (!hits) return null;
    const shown = hits.slice(0, TB.shown).join(', ') + (hits.length > TB.shown ? ah.cfg('git.more_marker') : '');
    return gmKey('msg_handover', { shown: shown, skip: skipCmd(ah.cfg('git.guard_name')) });
  } catch (e) {
    if (gitFatal(e)) throw e;
    return null; // fail open
  }
}

// ---------------------------------------------------------------------------------------------------------------------
// aliases and reused commit messages (hooks/lib/git-alias-scan.js)

function aliasEnabled() { if (S.aliasOn === null) S.aliasOn = gitSettingOn('git.setting_alias_resolve'); return S.aliasOn; }
function reuseEnabled() { if (S.reuseOn === null) S.reuseOn = gitSettingOn('git.setting_reused_message'); return S.reuseOn; }

function repoArgs(args) {
  const out = [];
  for (let k = 0; k < args.length; k++) {
    const t = args[k].text;
    if ((t === '-C' || t === '--git-dir' || t === '--work-tree') && k + 1 < args.length) { out.push(t, args[k + 1].text); k++; continue; }
    if (/^--(git-dir|work-tree)=/.test(t)) { out.push(t); continue; }
    if (t === '-c' || t === '--namespace' || t === '--exec-path' || t === '--config-env') { k++; continue; }
    if (t.startsWith('-')) continue;
    break;
  }
  return out;
}

function forwardable(tokens) {
  const out = {};
  const re = TB.forwardEnvRe;
  for (const t of tokens) {
    if (t.quotedOnly) continue;
    const m = /^([A-Za-z_][A-Za-z0-9_]*)=([\s\S]*)$/.exec(t.text);
    if (!m || !re.test(m[1])) continue;
    if (/[$`]/.test(m[2]) || m[2].indexOf(CMDSUBST_SENTINEL) !== -1) continue;
    out[m[1]] = m[2];
  }
  return out;
}

// { name, raw } of each git.push_repo_env_names assignment whose value the shell expands at run time (dynamicRepoPath)
function dynamicRepoEnv(tokens) {
  const names = ah.cfg('git.push_repo_env_names');
  const out = [];
  for (const t of tokens) {
    if (t.quotedOnly) continue;
    const m = /^([A-Za-z_][A-Za-z0-9_]*)=/.exec(t.text);
    if (!m || !names.includes(m[1])) continue;
    const raw = String(t.raw === undefined ? t.text : t.raw);
    if (dynamicRepoPath(raw.slice(raw.indexOf('=') + 1))) out.push({ name: m[1], raw: raw });
  }
  return out;
}

function segmentEnv(tokens) {
  let env = ENV_MEMO.get(tokens);
  if (env === undefined) { env = readSegmentEnv(tokens); ENV_MEMO.set(tokens, env); }
  return env;
}
function readSegmentEnv(tokens) {
  try {
    const gi = tokens.findIndex((t) => !t.quotedOnly && t.text === 'git');
    if (gi >= 0) return { inline: forwardable(tokens.slice(0, gi)), persist: {}, inlineDyn: dynamicRepoEnv(tokens.slice(0, gi)) };
    const first = tokens[0] && !tokens[0].quotedOnly ? tokens[0].text : '';
    const allAssign = tokens.every((t) => !t.quotedOnly && /^[A-Za-z_][A-Za-z0-9_]*=/.test(t.text));
    if (first === 'export' || first === 'declare' || allAssign) return { inline: {}, persist: forwardable(tokens), persistDyn: dynamicRepoEnv(tokens) };
  } catch (e) { if (gitFatal(e)) throw e; }
  return { inline: {}, persist: {} };
}

function spawnDir(dir) { return dir && ah.fs.isDir(dir) ? dir : undefined; }

// memoized per (argv, dir, env): each query runs git once
function gitq(argv, dir, env) {
  const key = JSON.stringify([argv, spawnDir(dir) || '', env || null]);
  if (!S.gitCache.has(key)) {
    const r = ah.exec(ah.cfg('git.git_binary'), argv, { cwd: spawnDir(dir) || S.procCwd, env: env && Object.keys(env).length ? env : undefined, timeoutMs: ah.cfg('git.git_timeout_ms') });
    if (r === null && ah.execUnanswered()) S.lookupCut = true; // no answer, not "nothing found" (decideScan)
    S.gitCache.set(key, r !== null && r.status === 0 ? r.stdout : null);
  }
  return S.gitCache.get(key);
}

function aliasesFor(args, dir, env) {
  const ra = repoArgs(args);
  const key = JSON.stringify([ra, spawnDir(dir) || '', env || null]);
  if (S.aliasCache.has(key)) return S.aliasCache.get(key);
  const map = new Map();
  const out = gitq(ra.concat(ah.cfg('git.argv_alias_list')), dir, env);
  if (out) {
    for (const rec of out.split('\0')) {
      const nl = rec.indexOf('\n');
      if (nl <= 0) continue;
      const name = rec.slice(0, nl).replace(/^alias\./i, '').toLowerCase();
      if (name && !map.has(name)) map.set(name, rec.slice(nl + 1));
    }
  }
  S.aliasCache.set(key, map);
  return map;
}

function shellWords(tokens) {
  return tokens.map((t) => {
    if (t.text.indexOf(CMDSUBST_SENTINEL) !== -1) return '"$(:)"';
    if (/^[A-Za-z0-9_@%+=:,./-]+$/.test(t.text)) return t.text;
    return "'" + t.text.replace(/'/g, "'\\''") + "'";
  }).join(' ');
}

function firstWord(v) {
  const m = /^\s*(?:"([^"]*)"|'([^']*)'|(\S+))([\s\S]*)$/.exec(v);
  if (!m) return { word: '', tail: '' };
  return { word: m[1] !== undefined ? m[1] : m[2] !== undefined ? m[2] : m[3], tail: m[4] };
}

function aliasable(sub) { return typeof sub === 'string' && /^[A-Za-z0-9][\w.-]*$/.test(sub) && !TB.gitBuiltins.has(sub); }

function expandAlias(args, sub, rest, dir, env) {
  if (!aliasEnabled() || !aliasable(sub)) return null;
  const map = aliasesFor(args, dir, env);
  if (!map.size) return null;
  let name = sub.toLowerCase();
  if (!map.has(name)) return null;
  const chain = [];
  const seen = new Set();
  let suffix = shellWords(rest);
  while (chain.length < TB.maxChain) {
    if (seen.has(name)) return null;
    seen.add(name);
    const v = map.get(name);
    chain.push(name);
    if (/^\s*!/.test(v)) return { chain: chain, verb: '!', command: v.replace(/^\s*!/, '') + (suffix ? ' ' + suffix : '') };
    const { word, tail } = firstWord(v);
    if (aliasable(word) && map.has(word.toLowerCase())) {
      suffix = tail.trim() + (suffix ? ' ' + suffix : '');
      name = word.toLowerCase();
      continue;
    }
    const prefix = shellWords(repoArgs(args).map((w) => ({ text: w })));
    return { chain: chain, verb: word, command: 'git ' + (prefix ? prefix + ' ' : '') + v.trim() + (suffix ? ' ' + suffix : '') };
  }
  return null;
}

function annotate(msg, note) {
  const guard = ah.cfg('git.guard_name');
  const prefix = ah.cfg('guardkit.icons').block + ah.cfg('guardkit.msg_head') + (ah.cfg('guardkit.plain_names')[guard] || guard) + ': ';
  if (!String(msg).startsWith(prefix)) return String(msg);
  const lines = String(msg).slice(prefix.length).split('\n');
  return text.message('block', guard, { what: lines[0], instead: (lines[1] || '').replace(/^Do instead: /, ''), extra: [note] });
}

function aliasBodyCommand(v) {
  const s = String(v || '').trim();
  if (!s) return null;
  return s.startsWith('!') ? s.slice(1) : 'git ' + s;
}

function scanBody(body, rescan, note) {
  if (!body) return null;
  const hit = rescan(body);
  return hit ? annotate(hit, note) : null;
}

function gitDefinitionVerdict(args, sub, rest, rescan) {
  for (let k = 0; k + 1 < args.length; k++) {
    if (args[k].text !== '-c') continue;
    const m = /^alias\.([^=]+)=([\s\S]*)$/i.exec(args[k + 1].text);
    if (!m) continue;
    const hit = scanBody(aliasBodyCommand(m[2]), rescan, text.render(ah.cfg('git.note_git_alias_def'), { name: m[1] }));
    if (hit) return hit;
  }
  if (sub !== 'config') return null;
  for (let k = 0; k + 1 < rest.length; k++) {
    const m = /^alias\.(\S+)$/i.exec(rest[k].text);
    if (!m) continue;
    const hit = scanBody(aliasBodyCommand(rest[k + 1].text), rescan, text.render(ah.cfg('git.note_git_alias_def'), { name: m[1] }));
    if (hit) return hit;
  }
  return null;
}

function commitLong(n) {
  if (TB.commitLong.includes(n)) return n;
  const c = TB.commitLong.filter((k) => k.startsWith(n));
  return c.length === 1 ? c[0] : null;
}

function commitSources(rest) {
  const o = { message: false, reuse: null, reedit: false, amend: false, noEdit: false, edit: false, template: null };
  for (let k = 0; k < rest.length; k++) {
    const t = rest[k].text;
    if (t === '--') break;
    const next = () => (k + 1 < rest.length ? rest[++k].text : '');
    const long = /^--([a-z-]+)(?:=([\s\S]*))?$/.exec(t);
    if (long) {
      const n = commitLong(long[1]);
      const val = long[2] !== undefined ? long[2] : (TB.commitLongValue.has(n) ? next() : undefined);
      if (n === 'message' || n === 'file' || n === 'fixup' || n === 'squash') o.message = true;
      else if (n === 'reuse-message') o.reuse = val;
      else if (n === 'reedit-message') { o.reuse = val; o.reedit = true; }
      else if (n === 'template') o.template = val;
      else if (n === 'amend') o.amend = true;
      else if (n === 'no-edit') o.noEdit = true;
      else if (n === 'edit') o.edit = true;
      continue;
    }
    if (!/^-[A-Za-z]/.test(t)) continue;
    for (let j = 1; j < t.length; j++) {
      const ch = t[j];
      if (ch === 'e') { o.edit = true; continue; }
      if (ch === 'S' || ch === 'u') break;
      if (!TB.commitClusterValueFlags.includes(ch)) continue;
      const val = j + 1 < t.length ? t.slice(j + 1) : next();
      if (ch === 'm' || ch === 'F') o.message = true;
      else if (ch === 'C') o.reuse = val;
      else if (ch === 'c') { o.reuse = val; o.reedit = true; }
      else if (ch === 't') o.template = val;
      break;
    }
  }
  return o;
}

const EDITOR_SET_RE = /(?:^|[\s;&|(])(?:export\s+)?(?:GIT_EDITOR|EDITOR|VISUAL)=('[^']*'|"[^"]*"|\S*)|core\.editor[\s=]+('[^']*'|"[^"]*"|\S*)/gi;

function setsRealEditor(rawCmd) {
  const noop = new RegExp('^(?:\\S*\\/)?(?:' + TB.noopEditors.map(gitEsc).join('|') + ')$');
  for (const m of String(rawCmd || '').matchAll(EDITOR_SET_RE)) {
    const v = (m[1] !== undefined ? m[1] : m[2] || '').replace(/^(['"])([\s\S]*)\1$/, '$2').trim();
    if (!noop.test(v)) return true;
  }
  return false;
}

function readTemplate(args, dir, explicit, env) {
  let p = explicit;
  if (!p) {
    const out = gitq(repoArgs(args).concat(ah.cfg('git.argv_commit_template')), dir, env);
    p = out ? out.trim() : '';
  }
  if (!p) return null;
  if (p === '~' || p.startsWith('~/')) p = posix.join((env && env.HOME) || S.home, p.slice(1));
  const base = spawnDir(dir) || S.procCwd;
  return readFileText(posix.resolveIn(S.procCwd, [base, p]));
}

function reusedMessageVerdict(args, rest, dir, rawCmd, env) {
  if (!reuseEnabled()) return null;
  const o = commitSources(rest);
  if (o.message) return null;
  let text0 = null, origin = null, verbatim = false;
  const logArgv = (rev) => ah.cfg('git.argv_log_message').map((a) => a.split('{rev}').join(rev));
  if (o.reuse && !o.reuse.startsWith('-')) {
    text0 = gitq(repoArgs(args).concat(logArgv(o.reuse)), dir, env);
    const full = new RegExp('^[0-9a-f]{' + TB.commitHashLen + ',}$', 'i');
    origin = text.render(ah.cfg('git.origin_commit'), { ref: full.test(o.reuse) ? o.reuse.slice(0, TB.commitHashShort) : o.reuse });
    verbatim = !o.reedit && !o.edit;
    if (o.noEdit) verbatim = true;
  } else if (o.amend) {
    text0 = gitq(repoArgs(args).concat(logArgv('HEAD')), dir, env);
    origin = ah.cfg('git.origin_amend');
    verbatim = o.noEdit;
  } else if (!o.noEdit) {
    text0 = readTemplate(args, dir, o.template, env);
    origin = ah.cfg('git.origin_template');
  }
  if (!text0 || !hasSelfCredit(text0)) return null;
  if (!verbatim && setsRealEditor(rawCmd)) return null;
  return gmKey('msg_reused_message', { origin: origin });
}

function aliasGitVerdict(args, sub, rest, dir, depth, env, rescan) {
  try {
    if (aliasEnabled()) {
      const def = gitDefinitionVerdict(args, sub, rest, (c) => rescan(c, dir));
      if (def) return def;
      if (depth < TB.aliasDepth) {
        const ex = expandAlias(args, sub, rest, dir, env);
        if (ex) {
          const hit = rescan(ex.command, dir);
          if (hit) return annotate(hit, text.render(ah.cfg('git.note_git_alias_use'), { chain: ex.chain.join(ah.cfg('git.chain_joiner')) }));
        }
      }
    }
    if (sub === 'commit') return reusedMessageVerdict(args, rest, dir, S.raw, env);
  } catch (e) { if (gitFatal(e)) throw e; }
  return null;
}

function unquoteWord(v) { return v.replace(/^'([\s\S]*)'$/, '$1').replace(/^"([\s\S]*)"$/, '$1'); }

function matchingClose(text0, open) {
  const want = text0[open] === '{' ? '}' : ')';
  let depth = 0;
  for (let k = open; k < text0.length; k++) {
    if (text0[k] === text0[open]) depth++;
    else if (text0[k] === want && --depth === 0) return k;
  }
  return -1;
}

function shellDefs(rawCmd) {
  const raw = String(rawCmd || '');
  if (S.shellDefsCache.has(raw)) return S.shellDefsCache.get(raw);
  const defs = new Map();
  const aliasRe = /(?:^|[\s;&|(])alias[ \t]+([A-Za-z_][\w.-]*)=('[^']*'|"(?:[^"\\]|\\.)*"|[^\s;&|]*)/g;
  for (const m of raw.matchAll(aliasRe)) defs.set(m[1], { kind: 'alias', body: unquoteWord(m[2]) });
  const fnRe = /(?:^|[\s;&|('"`]|\bfunction[ \t]+)[ \t]*([A-Za-z_][\w.-]*)[ \t]*(?:\([ \t]*\))?[ \t\n]*([{(])/g;
  for (const m of raw.matchAll(fnRe)) {
    const open = m.index + m[0].length - 1;
    if (!/\(\s*\)\s*[{(]$/.test(m[0]) && !/\bfunction[ \t]/.test(m[0])) continue;
    const close = matchingClose(raw, open);
    if (close > open) defs.set(m[1], { kind: 'function', body: raw.slice(open + 1, close) });
  }
  S.shellDefsCache.set(raw, defs);
  return defs;
}

const ARG_ASSIGN_RE = /(^|[\s;&|({])((?:(?:local|declare|typeset|readonly|export)[ \t]+(?:-[A-Za-z]+[ \t]+)?)?([A-Za-z_]\w*)=)("\$(?:[1-9]|\{[1-9]\})"|\$(?:[1-9]|\{[1-9]\}))(?=[\s;&|)}]|$)/g;
const SHELL_WORD_RE = /(?:^|[\s(])(?:eval|exec|source|\.|(?:ba|z|da|k|c)?sh|xargs|env|command|builtin|nohup|sudo|time)(?=\s|$)/;

function varRef(n) { return new RegExp('\\$(?:\\{' + n + '\\b|' + n + '\\b)'); }

function varIsExecuted(body, name, names) {
  const pipeToShell = /\|[ \t]*(?:\S*\/)?(?:(?:ba|z|da|k|c)?sh)\b/.test(body);
  const cmdPos = new RegExp('(?:^|[;&|(\\n{]|\\b(?:then|do|else)\\b)[ \\t]*(?:[A-Za-z_]\\w*=\\S*[ \\t]+)*"?\\$(?:\\{' + name + '\\}|' + name + '\\b)"?(?![\\w])');
  if (cmdPos.test(body) || pipeToShell) return true;
  const ref = varRef(name);
  for (const seg of body.split(/[;&|\n]+/)) if (ref.test(seg) && SHELL_WORD_RE.test(seg)) return true;
  for (const m of body.matchAll(/(?:^|[\s;&|({])(?:local[ \t]+)?([A-Za-z_]\w*)=([^;\n]*)/g)) {
    if (m[1] === name || names.has(m[1]) || !ref.test(m[2])) continue;
    names.add(m[1]);
    if (varIsExecuted(body, m[1], names)) return true;
  }
  return false;
}

function neutraliseDataArgAssignments(body) {
  return body.replace(ARG_ASSIGN_RE, (all, pre, lhs, name) => (varIsExecuted(body, name, new Set([name])) ? all : pre + lhs + '""'));
}

function wrapperExpansion(def, args) {
  const words = shellWords(args);
  if (def.kind === 'alias') return def.body + (words ? ' ' + words : '');
  return neutraliseDataArgAssignments(def.body)
    .replace(/"\$[@*]"|\$[@*]|"\$\{[@*]\}"|\$\{[@*]\}/g, words)
    .replace(/"?\$\{?([1-9])\}?"?/g, (_, n) => shellWords(args.slice(Number(n) - 1, Number(n))));
}

function shellDefinitionVerdict(tokens, ev, rescan, depth, rawCmd) {
  try {
    if (!aliasEnabled()) return null;
    if (ev.verb === 'alias') {
      for (const t of ev.args) {
        const m = /^([^=\s]+)=([\s\S]+)$/.exec(t.text);
        if (!m) continue;
        const hit = scanBody(m[2], rescan, text.render(ah.cfg('git.note_shell_alias_def'), { name: m[1] }));
        if (hit) return hit;
      }
    }
    for (const t of tokens) {
      if (t.quotedOnly) continue;
      const m = /^(GIT_CONFIG_VALUE_\d+)=([\s\S]+)$/.exec(t.text);
      if (!m) continue;
      const hit = scanBody(aliasBodyCommand(m[2]), rescan, text.render(ah.cfg('git.note_env_alias_def'), { name: m[1] }));
      if (hit) return hit;
    }
    if (depth < TB.aliasDepth && ev.args.length) {
      const def = shellDefs(rawCmd).get(ev.verb);
      if (def) {
        const kind = ah.cfg(def.kind === 'alias' ? 'git.word_alias' : 'git.word_function');
        const hit = scanBody(wrapperExpansion(def, ev.args), rescan, text.render(ah.cfg('git.note_shell_def_use'), { kind: kind, name: ev.verb }));
        if (hit) return hit;
      }
    }
  } catch (e) { if (gitFatal(e)) throw e; }
  return null;
}

// ---------------------------------------------------------------------------------------------------------------------
// the scan

function scanCommand(cmd, depth, baseCwd) {
  // Join before splitting so the backstop for a quoted executable sees the very same command.
  cmd = gitReading(cmd, shellScan.normalize(cmd));
  const d = typeof depth === 'number' ? depth : 0;
  if (d === 0) S.launcherCmdText = cmd;
  // heredoc bodies whose consumer is not a shell are data: blanked for the segment, call-literal and backstop scans
  const scanText = maskDataHeredocs(cmd, baseCwd);
  const segments = splitSegments(scanText);
  const heredocBodies = extractHeredocBodies(cmd);
  let lastCdDir = (typeof baseCwd === 'string' && baseCwd) ? baseCwd : null;

  if (d < TB.inlineDepth) {
    for (const lit of callLiteralCommands(withoutGhTextValues(scanText))) {
      const hit = inTextScan(() => scanCommand(lit, d + 1, baseCwd));
      if (hit) return hit;
    }
  }
  for (const h of heredocBodies) {
    const hit = scanConfigLines(h.body, d);
    if (hit) return hit;
  }

  const persistEnv = {};
  for (const seg of segments) {
    const tokens = tokenize(seg);
    if (!tokens.length) continue;
    const segEnv = segmentEnv(tokens);
    const gitEnv = Object.assign({}, persistEnv, segEnv.inline);
    Object.assign(persistEnv, segEnv.persist);

    for (const t of tokens) {
      if (t.quotedOnly) continue;
      const a = /^[A-Za-z_][A-Za-z0-9_]*=([\s\S]+)$/.exec(t.text);
      if (a) {
        const hit = scanCommandValue(a[1], d);
        if (hit) return hit;
      }
    }

    for (const reading of effectiveVerbs(tokens)) {
      const ev = { ...reading, env: gitEnv };

      const aliasDef = shellDefinitionVerdict(tokens, ev, (c) => scanCommand(c, d + 1, lastCdDir), d, S.raw);
      if (aliasDef) return aliasDef;

      const pv = placeholderVerdict(ev, S.repls);
      if (pv) return pv;

      if (writesLauncherDir(tokens, ev, lastCdDir)) return gmKey('msg_launcher');

      if (ev.verb === 'echo' || ev.verb === 'printf') {
        const text0 = ev.args.map((t) => t.text).join(' ').replace(/\\[nt]/g, '\n');
        const hit = scanConfigLines(text0, d);
        if (hit) return hit;
        continue;
      }

      if (ev.verb === 'cd' || ev.verb === 'pushd') {
        const dirTok = ev.args.find((t) => !t.text.startsWith('-'));
        if (dirTok) {
          if (lastCdDir && (lastCdDir.length > TB.cdMaxChars || lastCdDir.split('/').length > ah.cfg('git.cd_max_segments'))) lastCdDir = null;
          else lastCdDir = normalizeGuardPath(dirTok.text, lastCdDir) || dirTok.text;
        }
        continue;
      }

      if (ev.verb === 'eval') {
        if (d < TB.inlineDepth) {
          const payload = ev.args.map((t) => t.text).filter(Boolean).join(' ');
          if (payload) {
            const nested = scanCommand(payload, d + 1, lastCdDir);
            if (nested) return nested;
          }
        }
        continue;
      }

      if (TB.shellVerbs.has(ev.verb.toLowerCase())) {
        if (d < TB.inlineDepth) {
          const payload = shellPayloadOf(ev);
          if (payload) {
            const nested = scanCommand(payload, d + 1, lastCdDir);
            if (nested) return nested;
          } else if (shellScriptIsInput(tokens, [])) {
            const sv = stdinScriptVerdict(cmd, d, lastCdDir);
            if (sv) return sv;
          } else {
            const fv = scriptFileVerdict(scriptArgOf(ev.args), lastCdDir, false);
            if (fv) return fv;
          }
        }
        continue;
      }

      if (TB.scriptRunVerbs.has(ev.verb)) {
        const fv = scriptFileVerdict(scriptArgOf(ev.args), lastCdDir, false);
        if (fv) return fv;
        continue;
      }

      if (ev.verb === 'gh') {
        const ghMsg = ghSelfCreditMessage(ev.args);
        if (ghMsg) return ghMsg;
        continue;
      }

      if (ev.verb === 'xargs') {
        const xv = xargsGitVerdict(ev, d, cmd, heredocBodies, lastCdDir, true);
        if (xv) return xv;
        continue;
      }
      if (ev.verb === 'find') {
        const fv = findExecVerdict(ev, d, cmd, heredocBodies, lastCdDir, true);
        if (fv) return fv;
        continue;
      }
      if (ev.verb === 'parallel') {
        const pa = parallelVerdict(ev, d, cmd, heredocBodies, lastCdDir, true);
        if (pa) return pa;
        continue;
      }

      if (ev.verb !== 'git') {
        if (ev.verbTok && ev.verbTok.text.indexOf('/') !== -1) {
          const fv = scriptFileVerdict(ev.verbTok, lastCdDir, true);
          if (fv) return fv;
        }
        continue;
      }

      const gv = gitVerdict(ev, d, cmd, heredocBodies, lastCdDir, true);
      if (gv) return gv;
      if (S.handoverAdds.length < TB.handoverAddsMax && ev.args.some((t) => t.text === 'add')) {
        const { sub: addSub, rest: addRest } = gitSubcommand(ev.args);
        if (addSub === 'add') {
          const specs = addRest.filter((t) => !t.text.startsWith('-') || t.text === '--').map((t) => t.text).filter((x) => x !== '--');
          const broad = !specs.length || addRest.some((t) => /^-(?:[A-Za-z]*[Au][A-Za-z]*|-all|-update)$/.test(t.text));
          if (broad) S.handoverAdds.push('.');
          for (const s of specs) S.handoverAdds.push(s.replace(/^\.\//, '') || '.');
        }
      }
      const hv = handoverCommitVerdict(ev, lastCdDir);
      if (hv) return hv;
    }
  }
  if (d === 0) {
    const lb = launcherBackstop(scanText, baseCwd);
    if (lb) return lb;
  }
  return gitBackstop(withoutGhTextValues(scanText), d, heredocBodies, baseCwd);
}

function launcherBackstop(rawCmd, baseCwd) {
  if (rawCmd.replace(/[\s'"\\$]/g, '').indexOf('anti-hall') === -1 &&
      !(typeof baseCwd === 'string' && baseCwd.indexOf('/.anti-hall') !== -1)) return null;
  const cmd = rawCmd.replace(/(?<!\\)(\\+)\r?\n/g, (m, bs) => (bs.length % 2 ? bs.slice(1) : m));
  let cdDir = (typeof baseCwd === 'string' && baseCwd) ? baseCwd : null;
  const baseDir = cdDir;
  const msg = () => gmKey('msg_launcher');
  for (const raw of backstopPieces(cmd)) {
    const trimmed = raw.replace(/^\s+/, '');
    const variants = [trimmed];
    if (/^["']/.test(trimmed)) variants.push(trimmed.replace(/^["']+/, ''));
    for (const v of variants) {
      const tokens = tokenize(v);
      if (!tokens.length) continue;
      for (const ev of backstopVerbs(v)) {
        if (ev.verb === 'cd' || ev.verb === 'pushd') {
          const dirTok = ev.args.find((t) => !t.text.startsWith('-'));
          if (dirTok) {
            cdDir = (cdDir && (cdDir.length > TB.cdMaxChars || cdDir.split('/').length > ah.cfg('git.cd_max_segments')))
              ? null : (normalizeGuardPath(dirTok.text, cdDir) || dirTok.text);
          }
          continue;
        }
        if (writesLauncherDir(tokens, ev, cdDir)) return msg();
      }
    }
  }
  for (const w of redirectWords(cmd)) {
    if (launcherTargetHit(w, baseDir) || (cdDir !== baseDir && launcherTargetHit(w, cdDir))) return msg();
  }
  return null;
}

function gitVerdict(ev, d, cmd, heredocBodies, lastCdDir, useJev) {
  for (let j = 0; j + 1 < ev.args.length; j++) {
    if (ev.args[j].text !== '-c') continue;
    const cv = /^[^=]+=([\s\S]*)$/.exec(ev.args[j + 1].text);
    const hit = cv ? scanCommandValue(cv[1], d) : null;
    if (hit) return hit;
  }
  const { sub, rest } = gitSubcommand(ev.args);
  if (sub === null) return null;

  const blockedRepo = blockedRepoVerdict(ev, sub, lastCdDir);
  if (blockedRepo) return blockedRepo;

  const aliasHit = aliasGitVerdict(ev.args, sub, rest, lastCdDir, d, ev.env, (c, dir) => scanCommand(c, d + 1, dir));
  if (aliasHit) return aliasHit;

  if (sub === 'config') {
    for (const t of rest) {
      if (t.text.startsWith('-')) continue;
      const hit = scanCommandValue(t.text, d);
      if (hit) return hit;
    }
  }

  if (sub === 'push') {
    if (isForcePush(rest)) return gmKey('msg_force_push');
    if (isDeleteRefPush(rest)) return gmKey('msg_delete_ref', { skip: skipCmd(ah.cfg('git.guard_name')) });
    if (hasCmdSubstArg(rest)) {
      const m = ah.cfg('git.msg_push_cmdsubst');
      const note = /<<-?[ \t]*['"\\]?[A-Za-z_]/.test(S.raw) ? ah.cfg('git.push_cmdsubst_heredoc_note') : '';
      return gm({ what: m.what, why: m.why, instead: m.instead + note });
    }
    const pv = pushCreditVerdict(ev, lastCdDir);
    if (pv) return pv;
  }

  if (TB.backstopCommitSubs.has(sub)) {
    if (hasSelfCreditTrailerKeyRemap(ev.args)) return gmKey('msg_trailer_remap');
    const msgs = inlineCommitMessages(rest);
    for (const m of msgs) {
      if (creditRegexes(m) || creditRegexes(normEscapes(m))) return gmKey('msg_commit_credit');
    }
    if (gitSettingOn('git.setting_commit_expansion')) {
      for (const tk of inlineCommitMessageToks(rest)) {
        const x = unresolvedExpansion(tk.raw);
        if (x) return gmKey('msg_commit_expansion', { shown: x });
      }
    }
    for (const m of msgs) if (m && useJev && consultJev(m)) return gmKey('msg_commit_jev');

    const fileSpecs = fileCommitMessages(rest);
    for (const spec of fileSpecs) {
      let text0 = null;
      let verdict = null;
      if (spec === '-' || spec === '/dev/stdin') {
        const cached = stdinCandidateTextCached(cmd, heredocBodies);
        text0 = cached.text;
        verdict = cached.hasSelfCredit;
      } else {
        let filePath = spec;
        if (!posix.isAbsolute(filePath) && lastCdDir) filePath = posix.join(lastCdDir, filePath);
        text0 = readFileText(posix.isAbsolute(filePath) ? filePath : posix.resolveIn(S.procCwd, [filePath]));
      }
      if (text0 === null) continue;
      if (verdict === null ? creditRegexes(text0) : verdict) return gmKey('msg_commit_file_credit');
      if (useJev && consultJev(text0)) return gmKey('msg_commit_file_jev');
    }
  }

  if (TB.commitCreating.has(sub) && hasSelfCredit(S.raw)) {
    const elsewhere = creditElsewhereLabel('git');
    if (elsewhere) return gmKey('msg_creating_credit_elsewhere', { sub: sub, elsewhere: elsewhere });
    return gmKey('msg_creating_credit', { sub: sub });
  }
  return null;
}

// ---- the quote-blind backstop ----

function backstopPieces(cmd) {
  const s = cmd.replace(/\\\r?\n/g, ' ');
  const n = s.length;
  const pieces = [];
  let start = 0, tightPipe = false, lineIndex = 0;
  function cut(end, next, subst, nextTight, newLine) {
    pieces.push({ text: s.slice(start, end) + (subst ? ' ' + CMDSUBST_SENTINEL + ' ' : ''), tightPipe: tightPipe, line: lineIndex });
    start = next;
    tightPipe = nextTight;
    if (newLine) lineIndex++;
  }
  for (let i = 0; i < n; i++) {
    const c = s[i];
    if (c === '\n') { cut(i, i + 1, false, false, true); continue; }
    if (c === ';' || c === ')') { cut(i, i + 1, false, false); continue; }
    if (c === '(') { cut(i, i + 1, i > 0 && s[i - 1] === '$', false); continue; }
    if (c === '`') { cut(i, i + 1, true, false); continue; }
    if (c === '|') {
      if (i > 0 && s[i - 1] === '>') continue;
      if (s[i + 1] === '|' || s[i + 1] === '&') { cut(i, i + 2, false, false); i++; continue; }
      const tight = i > 0 && !/\s/.test(s[i - 1]) && i + 1 < n && !/\s/.test(s[i + 1]);
      cut(i, i + 1, false, tight);
      continue;
    }
    if (c === '&') {
      if (s[i + 1] === '&') { cut(i, i + 2, false, false); i++; continue; }
      if ((i > 0 && (s[i - 1] === '>' || s[i - 1] === '<')) || s[i + 1] === '>') continue;
      cut(i, i + 1, false, false);
    }
  }
  cut(n, n, false, false);
  const out = [];
  let pending = null, dqParity = 0, sqParity = 0;
  for (const p of pieces) {
    const dq = (p.text.split('"').length - 1) % 2;
    const sq = (p.text.split("'").length - 1) % 2;
    const enteringDQ = dqParity, enteringSQ = sqParity;
    dqParity ^= dq;
    sqParity ^= sq;
    if (pending && p.line !== pending.line) { out.push(...pending.parts); pending = null; }
    if (pending) {
      pending.parts.push(p.text);
      if (!dqParity && !sqParity) {
        if (out.length) out[out.length - 1] += '|' + pending.parts.join('|'); else out.push(pending.parts.join('|'));
        pending = null;
      }
      continue;
    }
    if (p.tightPipe && out.length && (enteringDQ || enteringSQ)) {
      pending = { parts: [p.text], line: p.line };
      if (!dqParity && !sqParity) { out[out.length - 1] += '|' + pending.parts.join('|'); pending = null; }
      continue;
    }
    out.push(p.text);
  }
  if (pending) out.push(...pending.parts);
  return out;
}

function backstopVerbs(text0) {
  let tokens = tokenize(text0.replace(/^(?:\s*[{}!](?=\s|$))+/, ''));
  let idx = 0;
  while (idx < tokens.length && !tokens[idx].quotedOnly && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[idx].text)) idx++;
  if (idx < tokens.length && tokens[idx].quotedOnly) {
    tokens = tokens.slice();
    tokens[idx] = { text: tokens[idx].text, quotedOnly: false };
  }
  return effectiveVerbs(tokens);
}

function backstopEnv(cmd) {
  const env = {};
  try {
    for (const seg of splitSegments(cmd)) {
      const e = segmentEnv(tokenize(seg));
      Object.assign(env, e.persist, e.inline);
    }
  } catch (e) { if (gitFatal(e)) throw e; }
  return env;
}

// The command with the BODY of every terminated heredoc removed, unless a shell reads it (`bash <<EOF`, `cat <<EOF | sh`, `eval`, ...):
// the body of any other consumer is text, not a command of this chain, so the line-by-line backstop must not read it as one. A shell
// body is scanned by stdinScriptVerdict; an unterminated heredoc keeps its tail (stricter, as in the command check).
function withoutPlainHeredocBodies(cmd) {
  if (cmd.indexOf('<<') === -1) return cmd;
  let out = [], last = 0, i = 0, inSingle = false, inDouble = false;
  const n = cmd.length;
  while (i < n) {
    const c = cmd[i];
    const c2 = i + 1 < n ? cmd[i + 1] : '';
    if (inSingle) { if (c === "'") inSingle = false; i++; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { i += 2; continue; }
      if (c === '"') inDouble = false;
      i++;
      continue;
    }
    if (c === "'") { inSingle = true; i++; continue; }
    if (c === '"') { inDouble = true; i++; continue; }
    if (c === '<' && c2 === '<') {
      const parsed = shellScan.parseHeredocAt(cmd, i);
      if (parsed) {
        if (parsed.terminated && parsed.lineEnd !== undefined && !heredocOpenerLineHasShell(cmd, i, parsed.lineEnd)) {
          out.push(cmd.slice(last, parsed.lineEnd + 1));
          last = parsed.end;
        }
        i = parsed.end;
        if (!parsed.terminated) break;
        continue;
      }
    }
    i++;
  }
  return last === 0 ? cmd : out.join('') + cmd.slice(last);
}

function heredocOpenerLineHasShell(cmd, openerAt, lineEnd) {
  const line = cmd.slice(cmd.lastIndexOf('\n', openerAt - 1) + 1, lineEnd);
  for (const seg of splitSegments(line)) {
    const ev = effectiveVerb(tokenize(seg));
    if (ev && (ev.verb === 'eval' || TB.shellVerbs.has(ev.verb.toLowerCase()))) return true;
  }
  return false;
}

function gitBackstopLines(cmd, d, heredocBodies, cwd) {
  const benv = backstopEnv(cmd);
  const joined = cmd.replace(/\\\r?\n/g, ' ');
  for (const line of joined.split('\n')) {
    if (!/\bgit\b/.test(line)) continue;
    for (const seg of splitSegments(line)) {
      const tokens = tokenize(seg);
      if (!tokens.length) continue;
      for (const ev of effectiveVerbs(tokens)) {
        if (ev.verb === 'xargs') { const xv = xargsGitVerdict(ev, d, cmd, heredocBodies, cwd, false); if (xv) return xv; continue; }
        if (ev.verb === 'find') { const fv = findExecVerdict(ev, d, cmd, heredocBodies, cwd, false); if (fv) return fv; continue; }
        if (ev.verb === 'parallel') { const pa = parallelVerdict(ev, d, cmd, heredocBodies, cwd, false); if (pa) return pa; continue; }
        if (ev.verb !== 'git') continue;
        const hit = gitVerdict({ ...ev, env: benv }, d, cmd, heredocBodies, cwd, false);
        if (hit) return hit;
      }
    }
  }
  return null;
}

// #907: the free text a gh pr/issue/release command publishes (its --body / --title / --notes value, a --body-file path) is data, never a
// command of this chain: the quote-blind backstop must not read "a; <command words>" inside it as one. The value is blanked in the text the
// backstop and call-literal scans read (the credit scan keeps reading it); a value that can run something (`$(..)`, a backtick, `${..}`
// outside single quotes) stays live. A gh command that itself merges or deletes is untouched: only the value words go.
function withoutGhTextValues(cmd) {
  if (typeof cmd !== 'string' || cmd.indexOf('gh') === -1) return cmd;
  let out = cmd;
  try {
    for (const seg of splitSegments(cmd)) {
      const ev = effectiveVerb(tokenize(seg));
      if (!ev || ev.verb !== 'gh') continue;
      const words = ev.args.map((a) => a.text);
      if (!TB.ghSubs.some((w) => words.includes(w))) continue;
      let masked = seg;
      for (let i = 0; i < ev.args.length; i++) {
        const w = ev.args[i].text;
        let val = null;
        if (TB.ghValueOpts.has(w) || TB.ghFileOpts.has(w)) { if (i + 1 < ev.args.length) { val = ev.args[i + 1]; i++; } }
        else if (TB.ghValuePrefixes.some((p) => w.startsWith(p)) || TB.ghFilePrefixes.some((p) => w.startsWith(p))) val = ev.args[i];
        if (!val || typeof val.raw !== 'string' || val.raw === '') continue;
        if (/^'[^']*'$/.test(val.raw) === false && /[$`]/.test(val.raw)) continue; // can run something: stays live
        const at = masked.indexOf(val.raw);
        if (at < 0) continue;
        const eq = ev.args[i] === val && val.raw.indexOf('=') >= 0 && !TB.ghValueOpts.has(w) ? val.raw.indexOf('=') + 1 : 0;
        masked = masked.slice(0, at + eq) + '""' + masked.slice(at + val.raw.length);
      }
      if (masked !== seg && out.indexOf(seg) >= 0) out = out.replace(seg, () => masked);
    }
  } catch (e) {
    if (gitFatal(e)) throw e;
    return cmd;
  }
  return out;
}

function gitBackstop(cmd, d, heredocBodies, baseCwd) {
  const benv = backstopEnv(cmd);
  const scanned = withoutPlainHeredocBodies(cmd);
  const cwd = (typeof baseCwd === 'string' && baseCwd) ? baseCwd : null;
  if (d < TB.inlineDepth) {
    for (const payload of pipedEchoShellPayloads(cmd)) {
      const hit = gitBackstop(payload, d + 1, extractHeredocBodies(payload), cwd);
      if (hit) return hit;
    }
  }
  for (const raw of backstopPieces(scanned)) {
    const trimmed = raw.replace(/^\s+/, '');
    const variants = [trimmed];
    if (/^["']/.test(trimmed)) variants.push(trimmed.replace(/^["']+/, ''));
    for (const v of variants) {
      if (d < TB.inlineDepth) {
        const envPayload = wrapperReadings(tokenize(v)).envPayload;
        if (envPayload) {
          const hit = gitBackstop(envPayload, d + 1, extractHeredocBodies(envPayload), cwd);
          if (hit) return hit;
          continue;
        }
      }
      for (const ev of backstopVerbs(v)) {
        if (ev.verb === 'git') {
          const hit = gitVerdict({ ...ev, env: benv }, d, cmd, heredocBodies, cwd, false);
          if (hit) return hit;
        } else if (d < TB.inlineDepth && (ev.verb === 'eval' || TB.shellVerbs.has(ev.verb.toLowerCase()))) {
          const payload = ev.verb === 'eval' ? ev.args.map((t) => t.text).join(' ') : shellPayloadOf(ev);
          if (payload) {
            const hit = gitBackstop(payload, d + 1, extractHeredocBodies(payload), cwd);
            if (hit) return hit;
          }
        }
      }
    }
  }
  return gitBackstopLines(scanned, d, heredocBodies, cwd);
}

// ---------------------------------------------------------------------------------------------------------------------
// entry

// a stack overflow, memory or time-limit exception must reach the engine (its policy applies), never be swallowed by a fail-open catch
function gitFatal(e) {
  return e instanceof RangeError || (e && /stack|memory|interrupt/i.test(String(e.message || e)));
}

function looksLikeFileWriteShape(cmd) {
  const hd = new RegExp(TB.fileWriteHeredoc).test(cmd);
  const redirects = new RegExp(TB.fileWriteRedirect).test(cmd);
  if (hd) return redirects || new RegExp(TB.fileWriteTee).test(cmd);
  return new RegExp(TB.fileWriteEcho).test(cmd) && redirects;
}

// GH #457: every block is counted by reason (its message key); a blocked push also by its own counter
function countBlock(hit) {
  try {
    const key = S.keyOf.get(hit);
    const reason = key ? key.replace(ah.cfg('git.block_key_prefix'), '') : ah.cfg('git.block_reason_other');
    ah.metric('git_blocked', ['reason', reason]);
    if (key === 'msg_push_credit') ah.metric('git_push_blocked', []);
  } catch (e) { /* counting never fails a hook */ }
}

// The config advisory for a dropped commit_expansion_patterns entry: shown once per session (a stamp in the state directory; without a
// session id, or when the stamp cannot be written, on each call, which is loud rather than silent).
function badExpansionAdvisory(session, bad) {
  const msg = text.render(ah.cfg('git.expansion_pattern_advisory'), { shown: bad.map((p) => JSON.stringify(p)).join(', ') });
  if (!session) return msg;
  const name = ah.cfg('git.expansion_advisory_state_prefix') + session.replace(/[^A-Za-z0-9_.-]/g, '_') + ah.cfg('replykit.json_ext');
  const rel = ah.cfg('replykit.state_dir') + '/' + name;
  let told = false;
  try { const prev = ah.state.readText(rel); told = prev !== null && prev !== ''; } catch (e) { told = false; }
  if (told) return '';
  try { ah.state.writeAtomic(rel, JSON.stringify({ told: bad })); } catch (e) { /* the advisory is shown regardless */ }
  return msg;
}

function decide(p, opts, event) {
  try { return decideScan(p, opts, event); } finally { TOK_MEMO.clear(); SEG_MEMO.clear(); WRAPPER_MEMO.clear(); ENV_MEMO.clear(); XARGS_MEMO.clear(); }
}
function decideScan(p, opts, event) {
  if (event !== 'PreToolUse' || !p || p.tool_name !== 'Bash') return null;
  const ti = p.tool_input;
  if (!ti || typeof ti !== 'object' || typeof ti.command !== 'string') return null;
  TB = gitTables();
  if (!gitSettingOn('git.setting_git_guard')) return 'allow';
  if (ah.settings.skipped(ah.cfg('git.guard_name'))) return 'allow';
  const cmd = ti.command;
  if (cmd === '') return 'allow';
  // `payload.cwd || process.cwd()`: without one, the hook process's own directory (lib/73-state.js (78-hook-proc))
  // a relative payload cwd resolves against the stand-in for the hook process's directory (counted)
  if (typeof p.cwd === 'string' && p.cwd !== '' && p.cwd.charAt(0) !== '/') ah.unable('git:relative_cwd'); // resolved against the stand-in directory (hookProc.cwd)
  const cwdIn = hookProc.cwd(p);
  let home = ah.env.get(ah.cfg('env.home'));
  if (home === null) home = ah.env.get(ah.cfg('env.home_alt'));
  const session = p.session_id ? String(p.session_id) : null;
  S = gitFreshState(cmd, cwdIn, session);
  S.home = home || '';
  S.abs = (q) => (q.charAt(0) === '/' ? q : posix.resolveIn(cwdIn, [q]));
  S.pluginRoot = (opts && typeof opts.plugin_root === 'string' && opts.plugin_root) || ah.env.get(ah.cfg('env.plugin_root')) || '';
  shellScan.reset();
  let scannedHit = pushPrepass(cmd, cwdIn) || scanCommand(cmd, 0, cwdIn);
  if (!scannedHit && !S.wrapperUnsure && S.anotherReading) {
    // Share the request's query budgets, caches and original acknowledgement key. Rebuild only the
    // affected parses and the staging history. Nested shell scripts use this same pass, never a fork per level.
    S.shellReading = true;
    S.handoverAdds = [];
    SEG_MEMO.clear();
    WRAPPER_MEMO.clear();
    shellScan.reset();
    scannedHit = pushPrepass(cmd, cwdIn) || scanCommand(cmd, 0, cwdIn);
  }
  const hit = S.wrapperUnsure ? gmKey('msg_wrapper_ambiguous') : scannedHit;
  if (hit) countBlock(hit);
  if (hit) return { block: looksLikeFileWriteShape(cmd) ? hit + ah.cfg('git.file_write_tip') : hit };
  // a lookup without an answer (an alias, a reused message) leaves the command half read: no verdict, so the engine's policy for a guard
  // that cannot answer decides (a risky call is held and told to try again, any other passes and the user is told)
  if (S.lookupCut) return { unsure: ah.cfg('git.lookup_cut_error') };
  const notes = [];
  if (S.pushUnchecked) notes.push(ah.cfg('git.push_unchecked_advisory'));
  if (S.scriptUnchecked !== null) notes.push(text.render(ah.cfg('git.script_unchecked_advisory'), { file: S.scriptUnchecked }));
  if (S.scriptBlocked) notes.push(S.scriptBlocked);
  if (S.repoBlocked) notes.push(S.repoBlocked);
  if (S.pushAckNote) notes.push(S.pushAckNote);
  if (TB.badExpansion.length) {
    const bad = badExpansionAdvisory(session, TB.badExpansion);
    if (bad) notes.push(bad);
  }
  if (S.handoverSkipped > 0) notes.push(text.render(ah.cfg('git.handover_skipped_advisory'), { n: S.handoverSkipped }));
  if (notes.length) {
    return { advisory: JSON.stringify({ hookSpecificOutput: { hookEventName: 'PreToolUse', additionalContext: notes.join('\n') } }) };
  }
  return 'allow';
}
