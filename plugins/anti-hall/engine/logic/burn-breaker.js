// check = "burn-breaker" (PreToolUse on every tool; engine-only, no Node twin). GH #270: tokens spent versus outcome. The agent tracker
// (ah-engine, src/agents/signals.rs) keeps the hard burn flag of an agent that spent burn.hard_tokens_no_outcome tokens since its last
// commit, finished step, passing check or new file, and mirrors it in <state>/agent-tracker/breaker/<agent key>.json. While that marker
// is fresh this check blocks the SUBAGENT's tool calls except a lone commit or restore (burn.exempt, any message form), push, status and read-only inspection commands (grep, rg, ls, cat, head, tail, wc, git log/diff/show) and SendMessage (its report); the main
// session is never blocked (no agent_id in its payload). An anti-hall report (burn.dogfood_bash_re, burn.dogfood_path) always passes and never lifts it. A marker with report_only (T-1180: a read-only role, or nothing left to commit) asks for the report instead of a commit; with final_reply (burn.final_reply_types) it says to end, the final reply being the report. The marker is removed by the tracker when the agent produces an outcome, and at once by this check for a report write, a report-only agent's report to its lead and for the PostToolUse result of a successful commit (burn.post, #1531); a commit passes per call before it lands (PR #472).
// Every name, number, pattern and text is in burn.toml. A Bash judge says yes only to a shape it fully parsed; an error while judging is
// classification doubt and allows the call (GH #458), as a crash of the script itself does (script.failure_mode_by_check). A commit in any
// form (the heredoc message too) and the restore class (burn.restore_bash_res) are never paused.
'use strict';

// A command is allowed only when every check below passes (an error inside them is doubt, which decide() allows: GH #458).
// The command is screened as a whole first (length bound, printable ASCII only, no backslash, backtick, `$` or heredoc: burn.max_cmd_chars,
// burn.charset_re, burn.reject_re) and burn.deny_res runs on the RAW text, before any quote handling. What is left has no escape, no
// expansion and no second line, so a quoted string is inert and can be blanked to split the command on `&&` and `;`.
function bbScreen(cmd) {
  if (cmd === '' || cmd.length > ah.cfg('burn.max_cmd_chars')) return false;
  if (!ah.re.test(ah.cfg('burn.charset_re'), 'r', cmd)) return false;
  if (ah.re.test(ah.cfg('burn.reject_re'), 'r', cmd)) return false;
  return !bbDenied(cmd);
}

// True when burn.deny_res matches `text`, as it stands or with its quote characters taken out: the shell joins the quoted parts of a word
// (PR #1533). Nothing is cut out of the text first.
function bbDenied(text) {
  var marks = ah.re.findAll(ah.cfg('burn.quote_char_re'), 'r', text), joined = '', from = 0, deny = ah.cfg('burn.deny_res');
  for (var q = 0; q < marks.length; q++) {
    joined += text.slice(from, marks[q][0]);
    from = marks[q][1];
  }
  joined += text.slice(from);
  for (var i = 0; i < deny.length; i++) if (ah.re.test(deny[i], 'r', text) || ah.re.test(deny[i], 'r', joined)) return true;
  return false;
}

// The command with each quoted string (quotes included) blanked to `x`, same length, or null when a stray quote is left (an unbalanced quote is not judged).
function bbBlank(cmd) {
  var spans = ah.re.findAll(ah.cfg('burn.quoted_re'), 'r', cmd), out = '', at = 0;
  for (var i = 0; i < spans.length; i++) {
    out += cmd.slice(at, spans[i][0]) + new Array(spans[i][1] - spans[i][0] + 1).join('x');
    at = spans[i][1];
  }
  out += cmd.slice(at);
  return ah.re.test(ah.cfg('burn.quote_char_re'), 'r', out) ? null : out;
}

// Splits on `&&` and `;` outside quotes. Returns [{raw, plain}] (the segment and its blanked twin, tails already cut) or null.
function bbSegments(cmd) {
  var blank = bbBlank(cmd);
  if (blank === null) return null;
  var seps = ah.re.findAll(ah.cfg('burn.separator_re'), 'r', blank), out = [], at = 0;
  for (var i = 0; i <= seps.length; i++) {
    var end = i < seps.length ? seps[i][0] : cmd.length;
    var raw = cmd.slice(at, end), plain = blank.slice(at, end);
    var tail = ah.re.find(ah.cfg('burn.allowed_suffix_re'), 'r', plain);
    if (tail) { raw = raw.slice(0, tail[0]); plain = plain.slice(0, tail[0]); }
    if (plain.replace(/\s+/g, '') !== '') out.push({ raw: raw, plain: plain });
    at = i < seps.length ? seps[i][1] : at;
  }
  return out.length > 0 ? out : null;
}

function bbSegmentAllowed(seg) {
  if (ah.re.test(ah.cfg('burn.forbidden_bash_re'), 'r', seg.plain)) return false;
  // a replaced heredoc text (bbMessages) was never screened: it is inert as a commit message only, never as another command's argument
  if (seg.raw.indexOf(ah.cfg('burn.heredoc').placeholder) >= 0) return ah.re.test(ah.cfg('burn.commit_re'), 'r', seg.raw);
  if (ah.re.test(ah.cfg('burn.commit_re'), 'r', seg.raw) || ah.re.test(ah.cfg('burn.rm_target_re'), 'r', seg.raw)) return true;
  return ah.re.test(ah.cfg('burn.allowed_bash_re'), 'r', seg.plain) || ah.re.test(ah.cfg('burn.allowed_readonly_re'), 'r', seg.plain) || ah.re.test(ah.cfg('burn.allowed_cd_re'), 'r', seg.plain);
}

// Returns {commits} when every segment is allowed (commits: some segment is a git commit/push, burn.lift_bash_re), else null.
function bbAllowedBash(cmd) {
  if (!bbScreen(cmd)) return null;
  var segs = bbSegments(cmd), commits = false;
  if (segs === null) return null;
  for (var i = 0; i < segs.length; i++) {
    if (!bbSegmentAllowed(segs[i])) return null;
    if (ah.re.test(ah.cfg('burn.lift_bash_re'), 'r', segs[i].plain)) commits = true;
  }
  return { commits: commits };
}

// True when `path` is a report location (burn.report_path_res: a scratchpad, a reports directory, the handover/history/progress notes) with no `..`.
function bbReportPath(path) {
  if (typeof path !== 'string' || path === '' || path.indexOf('..') >= 0) return false;
  var res = ah.cfg('burn.report_path_res');
  for (var i = 0; i < res.length; i++) if (ah.re.test(res[i], 'r', path)) return true;
  return false;
}

// One screened line that only writes a report file: burn.report_bash_re, the target after the last `>` in burn.report_path_res, no `#` or chain
// outside quotes (burn.forbidden_bash_re on the blanked line, minus the one redirect).
function bbReportWrite(cmd) {
  if (!bbScreen(cmd) || !ah.re.test(ah.cfg('burn.report_bash_re'), 'r', cmd)) return false;
  var blank = bbBlank(cmd), at = cmd.lastIndexOf('>');
  if (blank === null || at < 0 || blank.charAt(at) !== '>') return false;
  var chars = blank.split('');
  chars[at] = ' ';
  if (at > 0 && chars[at - 1] === '>') chars[at - 1] = ' ';
  if (ah.re.test(ah.cfg('burn.forbidden_bash_re'), 'r', chars.join(''))) return false;
  return bbReportPath(cmd.slice(at + 1).trim());
}

// One screened line that is a mesh/agents `send` (the escalation to the parent and the other mesh sends): burn.send_bash_re, nothing chained.
function bbSend(cmd) {
  if (!bbScreen(cmd) || !ah.re.test(ah.cfg('burn.send_bash_re'), 'r', cmd)) return false;
  var blank = bbBlank(cmd);
  return blank !== null && !ah.re.test(ah.cfg('burn.forbidden_bash_re'), 'r', blank) && !ah.re.test(ah.cfg('burn.separator_re'), 'r', blank);
}

// One line that is an anti-hall report (burn.dogfood_bash_re: `ah-engine defect dogfood|report ...`), nothing chained. Its own charset
// (burn.dogfood_charset_re) admits non-ASCII text; the rest of the screen (length, burn.reject_re, burn.deny_res) is the usual one.
function bbDogfood(cmd) {
  if (cmd === '' || cmd.length > ah.cfg('burn.max_cmd_chars') || !ah.re.test(ah.cfg('burn.dogfood_charset_re'), 'r', cmd)) return false;
  if (ah.re.test(ah.cfg('burn.reject_re'), 'r', cmd) || !ah.re.test(ah.cfg('burn.dogfood_bash_re'), 'r', cmd)) return false;
  var deny = ah.cfg('burn.deny_res');
  for (var i = 0; i < deny.length; i++) if (ah.re.test(deny[i], 'r', cmd)) return false;
  var blank = bbBlank(cmd);
  return blank !== null && !ah.re.test(ah.cfg('burn.forbidden_bash_re'), 'r', blank) && !ah.re.test(ah.cfg('burn.separator_re'), 'r', blank);
}

// Whether a report tool writes exactly the dogfood inbox (burn.dogfood_path), with no parent-directory step.
function bbInbox(path) {
  var home = ah.home();
  if (typeof path !== 'string' || !home || path.indexOf('..') >= 0) return false;
  return path === text.render(ah.cfg('burn.dogfood_path'), { home: home, base: ah.cfg('paths.base_dir'), file: ah.cfg('defect.dogfood_file') });
}

// `text` read as the shell reads its quotes (burn.shell_quotes.span_re: an escape, a single-quoted, a `$'..'` and a double-quoted string with
// its escapes): bare, the text outside them with each one replaced by `x`; words, the text with every escape inside a quoted string
// replaced by plain characters, so ahHost.shellTokenize (which knows no escape) splits it where the shell does. words is null when an
// escape stands outside quotes: the two could then disagree about which word is which.
function bbQuotes(text) {
  var spans = ah.re.findAll(ah.cfg('burn.shell_quotes').span_re, 'r', text), bare = '', words = '', at = 0, escaped = false;
  for (var i = 0; i < spans.length; i++) {
    var s = text.slice(spans[i][0], spans[i][1]), lead = text.slice(at, spans[i][0]);
    if (s.charAt(0) === '\\') escaped = true;
    if (s.charAt(0) === '$') s = s.slice(1).replace(/\\[\s\S]/g, '__');
    // a backslash-newline inside double quotes is taken out, so a word split that way is one (T-1148)
    else if (s.charAt(0) === '"') s = s.replace(/\\([\s\S])/g, function (m, next) { return next === '\n' ? '' : '__'; });
    bare += lead + 'x';
    words += lead + s;
    at = spans[i][1];
  }
  return { bare: bare + text.slice(at), words: escaped ? null : words + text.slice(at) };
}

// The heredoc commit message (burn.heredoc, GH #458): `"$(cat <<'EOF'` / body / `EOF` / `)"`, anywhere in the command and more than once. The
// body is literal (the delimiter is quoted), so each is replaced whole by the placeholder message and what is left is judged by the usual
// rules; a segment holding the placeholder can only be a commit (bbSegmentAllowed). Returns the command unchanged when it holds none,
// or null when one does not end exactly where the shell ends it (PR #1533): an opener inside a quote or after a comment or another
// redirect, no end line, an end line the shell would not accept (trailing blanks) with a real one after it, or anything but `)"` after it.
function bbMessages(cmd) {
  var h = ah.cfg('burn.heredoc'), out = '', rest = cmd;
  if (cmd.indexOf('\n') < 0) return cmd;
  for (;;) {
    var open = ah.re.find(h.open_re, 'r', rest);
    if (!open) return out + rest;
    if (ah.re.test(h.bad_re, 'r', cmd)) return null;
    out += rest.slice(0, open[0]);
    if (ah.re.test(h.live_re, 'r', bbQuotes(out).bare)) return null;
    var head = rest.slice(open[0], open[1]), delim = /\w+(?=\W+$)/.exec(head)[0], tabs = head.indexOf('<<-') >= 0;
    var lines = rest.slice(open[1]).split('\n'), end = -1, at = open[1];
    var ends = function (l) { return (tabs ? l.replace(/^\t+/, '') : l) === delim; };
    for (var i = 0; i < lines.length && end < 0; i++) {
      at += lines[i].length + 1;
      if (lines[i].trim() === delim) end = i;
    }
    if (end < 0) return null;
    if (!ends(lines[end]) && lines.slice(end + 1).some(ends)) return null;
    rest = rest.slice(at);
    var close = ah.re.find(h.close_re, 'r', rest);
    if (!close) return null;
    out += h.placeholder;
    rest = rest.slice(close[1]);
  }
}

// The restore class (burn.restore_bash_res, GH #458): putting earlier state back is never paused. The command must pass the same screen as
// every other (burn.max_cmd_chars, charset_re, reject_re, deny_res); then each segment is judged on its quoted-blanked text: a segment that
// names the restore class (its verb, script or unquoted URL; a word inside a quoted message or after `#` does not count) with no pipe,
// redirect or comment (burn.forbidden_bash_re), or a segment the usual rules allow. At least one segment must be a restore. A restore
// segment with a quoted part is not judged here (PR #1533: blanked, the quote could hide an option glued to the script's name); the
// per-call exemption (bbExempt) judges its real words.
function bbRestoreSeg(seg) {
  if (seg.raw !== seg.plain) return false;
  if (ah.re.test(ah.cfg('burn.forbidden_bash_re'), 'r', seg.plain)) return false;
  var deny = ah.cfg('burn.restore_deny_res');
  for (var d = 0; d < deny.length; d++) if (ah.re.test(deny[d], 'r', seg.plain)) return false;
  var res = ah.cfg('burn.restore_bash_res');
  for (var i = 0; i < res.length; i++) if (ah.re.test(res[i], 'r', seg.plain)) return true;
  return false;
}

function bbRestore(cmd) {
  if (!bbScreen(cmd)) return false;
  var segs = bbSegments(cmd), any = false;
  if (segs === null) return false;
  for (var i = 0; i < segs.length; i++) {
    if (bbRestoreSeg(segs[i])) any = true;
    else if (!bbSegmentAllowed(segs[i])) return false;
  }
  return any;
}

// PR #472 the commit/restore exemption: a lone `git commit` or a restore-class command is never paused. It is per call and gives no credit
// (the marker stays; only the tracker clears it once it sees a real outcome), and the burn is counted in model tokens, so a wrong exemption
// costs at most that one tool call. The one thing that disqualifies it is a second command riding along: a top-level `;` `&&` `||` `|`
// `&` or newline, or a command substitution outside quotes and heredoc bodies. That is judged by the engine's quote- and heredoc-aware
// shell splitter (ahHost.shellSplit / shellSubstitutions / shellTokenize, the `command` check's scanners), so `$` and `<<` text inside a
// message is inert. The only substitution allowed is the heredoc message idiom, which bbMessages has replaced before (a quoted
// delimiter, nothing else in it). The words are then rebuilt (burn.exempt: a message or any word outside word_re becomes the placeholder)
// and judged by burn.commit_re or burn.restore_bash_res minus burn.deny_res / burn.restore_deny_res. Returns 'commit', 'restore' or null.
// One command judged on its rebuilt words. A redirect outside quotes (burn.exempt.redirect_re) disqualifies it wherever it stands: glued to
// a message or an assignment it would vanish with the word the placeholder replaces (PR #1533).
function bbExemptSeg(seg) {
  var x = ah.cfg('burn.exempt'), quotes = bbQuotes(seg);
  if (quotes.words === null || ah.re.test(x.redirect_re, 'r', quotes.bare)) return null;
  var words = ahHost.shellTokenize(quotes.words), out = [], a = 0;
  // a commit may carry leading environment assignments (`FOO=1 git commit ...`, `FOO='a b' git commit ...`, burn.exempt.assign_re),
  // never one that names a command or changes what git runs (burn.exempt.assign_deny_re: an editor, pager, ssh command, config, exec
  // path, loader or shell variable). They are read from the splitter's own words (ahHost.shellTokenize, quotes already resolved), before
  // a quoted value is masked to the placeholder, so a quoted value neither hides an assignment nor turns it into a message.
  while (a < words.length && ah.re.test(x.assign_re, 'r', words[a])) {
    if (ah.re.test(x.assign_deny_re, 'r', words[a])) return null;
    a++;
  }
  for (var w = 0; w < words.length; w++) {
    var msg = w > 0 && ah.re.test(x.message_flag_re, 'r', words[w - 1]);
    out.push(msg || !ah.re.test(x.word_re, 'r', words[w]) ? x.placeholder : words[w]);
  }
  var line = out.join(' ');
  if (bbDenied(line)) return null;
  if (ah.re.test(ah.cfg('burn.commit_re'), 'r', out.slice(a).join(' '))) return 'commit';
  var rdeny = ah.cfg('burn.restore_deny_res');
  for (var k = 0; k < rdeny.length; k++) if (ah.re.test(rdeny[k], 'r', line)) return null;
  var res = ah.cfg('burn.restore_bash_res');
  for (var j = 0; j < res.length; j++) if (ah.re.test(res[j], 'r', line)) return 'restore';
  return null;
}

// The whole command: segments joined only by burn.exempt.chain_delims (`&&`, `;`, newline), each a commit/restore or a command the usual
// rules allow on its own (git add/push/status, cd, read-only inspection), at least one a commit or restore. Returns its kind or null.
// `cmd` has its heredoc messages replaced already (bbMessages; null: one of them could not be read). What is left may hold no
// substitution, and no expansion that runs its value as shell text (burn.exempt.expand_re).
function bbExempt(cmd) {
  var x = ah.cfg('burn.exempt');
  if (cmd === null || cmd === '') return null;
  if (ahHost.shellSubstitutions(cmd).length > 0 || ah.re.test(x.expand_re, 'r', cmd)) return null;
  var r = ahHost.shellSplit(cmd), segs = r[0], delims = r[1], kind = null;
  if (segs.length === 0 || x.end_delims.indexOf(delims[segs.length - 1]) < 0) return null;
  for (var s = 0; s < segs.length; s++) {
    if (s < segs.length - 1 && x.chain_delims.indexOf(delims[s]) < 0) return null;
    var k = bbExemptSeg(segs[s]);
    if (k !== null) kind = kind || k;
    else if (bbAllowedBash(segs[s].trim()) === null) return null;
  }
  return kind;
}

// `text` with each quoted string and escape blanked to `x`, same length; `singleOnly`: only the plain single-quoted strings.
function bbMask(text, singleOnly) {
  var spans = ah.re.findAll(ah.cfg('burn.shell_quotes').span_re, 'r', text), out = '', at = 0;
  for (var i = 0; i < spans.length; i++) {
    var s = text.slice(spans[i][0], spans[i][1]);
    out += text.slice(at, spans[i][0]) + (!singleOnly || s.charAt(0) === '\'' ? new Array(s.length + 1).join('x') : s);
    at = spans[i][1];
  }
  return out + text.slice(at);
}

// T-1148: a commit with a plain output tail (burn.allowed_suffix_re with a pipe) whose `$`, backtick or denied-looking text stands only
// in single quotes, where the shell takes it literally. The command without the tail is judged by the per-call exemption; outside single
// quotes it may hold nothing burn.reject_re or burn.deny_res match, so an expansion in double quotes stays refused. It never lifts the
// pause: the call's exit code is the tail's.
function bbTailedCommit(cmd) {
  if (cmd === null) return false;
  var tail = ah.re.find(ah.cfg('burn.allowed_suffix_re'), 'r', bbMask(cmd, false));
  if (!tail || cmd.slice(tail[0]).indexOf('|') < 0) return false;
  var head = cmd.slice(0, tail[0]), outside = bbMask(head, true);
  return !ah.re.test(ah.cfg('burn.reject_re'), 'r', outside) && !bbDenied(outside) && bbExempt(head) === 'commit';
}

// The Post lift (burn.post, #1531): whether `cmd` is a commit whose success proves it landed. It is judged by the same rules as the
// per-call exemption (bbExempt kind commit), and every delimiter between its commands must be one of burn.post.lift_delims (`&&`), so
// the call's success covers the commit: after `;` or a newline a failed commit could still end in success.
function bbLandedCommit(text) {
  if (text.length > ah.cfg('burn.max_cmd_chars')) return false;
  var cmd = bbMessages(text);
  if (bbExempt(cmd) !== 'commit') return false;
  var r = ahHost.shellSplit(cmd), ok = ah.cfg('burn.post').lift_delims;
  for (var i = 0; i < r[0].length - 1; i++) if (ok.indexOf(r[1][i]) < 0) return false;
  return true;
}

// T-1148: whether `text` is a landed-commit command (bbLandedCommit) whose last command is a push after the commit, so a failed result
// may be the push's alone. That the commit landed is judged by the caller from HEAD, as for any lift.
function bbPushAfterCommit(text) {
  if (!bbLandedCommit(text)) return false;
  var segs = ahHost.shellSplit(bbMessages(text))[0];
  return ah.re.test(ah.cfg('burn.post').push_re, 'r', segs[segs.length - 1]);
}

// Whether a failed call's own text shows that its push failed (burn.post.push_fail_re): the `error` of the failed call's event, a
// result string, or a result object's streams. Every delimiter of a lifting command is `&&` (bbLandedCommit), so a push that ran means
// the commit succeeded; without such a line the commit itself may have failed, and the pause stays.
function bbPushFailed(p) {
  var post = ah.cfg('burn.post'), tr = p.tool_response, texts = [p[post.error_field], tr];
  if (tr && typeof tr === 'object') for (var i = 0; i < post.stream_fields.length; i++) texts.push(tr[post.stream_fields[i]]);
  for (var j = 0; j < texts.length; j++) if (typeof texts[j] === 'string' && ah.re.test(post.push_fail_re, 'r', texts[j])) return true;
  return false;
}

// Whether the call was cut short: one of burn.post.interrupt_flags on the payload or on its result.
function bbInterrupted(p) {
  var flags = ah.cfg('burn.post').interrupt_flags, tr = p.tool_response;
  for (var i = 0; i < flags.length; i++) if (p[flags[i]] === true || (tr && typeof tr === 'object' && tr[flags[i]] === true)) return true;
  return false;
}

// Whether a Bash call's result shows positive evidence that it succeeded (PR #1533: a missing exit field is no evidence, and the
// Codex PostToolUse result shape is unverified): none of burn.post.fail_flags set, and then an object with a numeric exit code
// (output_verify.exit_fields) of 0, or with no exit field but every field of burn.post.ok_fields (Claude's Bash result, whose
// PostToolUse runs only after a success); a string with the zero-exit line of burn.post.ok_re and nothing of burn.post.fail_re.
// Anything else is not known to be one.
function bbSucceeded(tr) {
  var post = ah.cfg('burn.post');
  if (typeof tr === 'string') return ah.re.test(post.ok_re, 'r', tr) && !ah.re.test(post.fail_re, 'r', tr);
  if (tr === null || typeof tr !== 'object' || Array.isArray(tr)) return false;
  var f = post.fail_flags, e = ah.cfg('output_verify.exit_fields'), exit = false;
  for (var i = 0; i < f.length; i++) if (tr[f[i]] === true) return false;
  for (var j = 0; j < e.length; j++) {
    if (tr[e[j]] === undefined || tr[e[j]] === null) continue;
    if (tr[e[j]] !== 0) return false;
    exit = true;
  }
  if (exit) return true;
  for (var k = 0; k < post.ok_fields.length; k++) if (!Object.prototype.hasOwnProperty.call(tr, post.ok_fields[k])) return false;
  return post.ok_fields.length > 0;
}

// The start of a commit call, kept beside the marker (burn.post.start_ext) from its PreToolUse to its PostToolUse: the lift credits only a
// commit made since then, never one an earlier call made (PR #1533). bbStarted returns it (ms) and removes it, or null when this call left none.
function bbStartRel(rel) {
  return rel.slice(0, rel.length - ah.cfg('burn.marker_ext').length) + ah.cfg('burn.post').start_ext;
}

function bbStart(p, rel) {
  try {
    ah.state.writeAtomic(bbStartRel(rel), JSON.stringify({ ts: ah.clock.now(), id: typeof p.tool_use_id === 'string' ? p.tool_use_id : '' }));
  } catch (e) { /* no start kept: the commit still passes, and the tracker credits it at its next tick */ }
}

function bbStarted(p, rel) {
  var file = bbStartRel(rel), raw = ah.state.readText(file);
  if (raw === null) return null;
  var s = JSON.parse(raw);
  if (s === null || typeof s.ts !== 'number' || s.id !== (typeof p.tool_use_id === 'string' ? p.tool_use_id : '')) return null;
  ah.state.remove(file);
  return s.ts;
}

// PostToolUse (or a failed call's event, burn.post.fail_event) of a Bash call: the commit that landed and changed HEAD's tree
// (ahHost.commitTreeChanged) lifts the pause now, not at the tracker's next tick. A failed call counts only when a push followed the
// commit and its text shows that the push failed (T-1148). Never blocks.
function bbPostLift(p, held) {
  var ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (ah.cfg('burn.bash_tools').indexOf(p.tool_name) < 0 || typeof ti.command !== 'string') return 'allow';
  try {
    var from = bbStarted(p, held.rel);
    if (from === null) return 'allow';
    var ok = p.hook_event_name !== ah.cfg('burn.post').fail_event && bbSucceeded(p.tool_response);
    if (ok ? !bbLandedCommit(ti.command) : bbInterrupted(p) || !bbPushAfterCommit(ti.command) || !bbPushFailed(p)) return 'allow';
    // PR #1533: only a commit this call made that changed HEAD's tree, in a real work tree outside the temp directories, is an outcome
    // (one that committed nothing, an empty commit or an amend that changes nothing lifts nothing); the one judge the tracker's commit
    // credit uses (agent_tracker.repo_state)
    if (ahHost.commitTreeChanged(typeof p.cwd === 'string' ? p.cwd : '', ti.command, ah.home() || '', from) !== true) return 'allow';
  } catch (e) {
    return 'allow'; // doubt keeps the pause until the tracker's tick; it never blocks a result
  }
  ah.state.remove(held.rel);
  bbCount('burn_breaker_bypass', 'kind', ah.cfg('burn.post').kind);
  return 'allow';
}

// One count per pass or pause (metrics burn_breaker_bypass by kind, burn_breaker_paused by reason); a lost count never changes a decision.
function bbCount(name, label, value) {
  try { ah.metric(name, [label, value]); } catch (e) { /* counting never fails a hook */ }
}

function bbPass(kind) {
  bbCount('burn_breaker_bypass', 'kind', kind);
  return 'allow';
}

// True when every white space character of `cmd` is one the shell splits words on (burn.shell_space). The patterns' `\s` matches more
// than the shell splits on, so a command with any other one would be judged on words the shell does not see (PR #1533).
function bbShellBlanks(cmd) {
  var blanks = cmd.match(/\s/g) || [], known = ah.cfg('burn.shell_space');
  for (var i = 0; i < blanks.length; i++) if (known.indexOf(blanks[i]) < 0) return false;
  return true;
}

// T-1180: whether a call is the report of a paused agent to its lead, by the tracker's own rule for a delivered one
// (agent_tracker.report_to: the recipient is a word for the lead, the text no shorter than min_chars).
function bbReportSend(tool, ti) {
  if (ah.cfg('agent_tracker.tools').report.indexOf(tool) < 0) return false;
  var r = ah.cfg('agent_tracker.report_to'), to = ti[r.field], body = ti[r.body_field];
  if (typeof to !== 'string' || typeof body !== 'string') return false;
  to = to.trim().toLowerCase();
  return r.names.some(function (n) { return n.toLowerCase() === to; }) && bbReportLong(body);
}

// Whether `text` is as long as a report is (agent_tracker.report_to.min_chars, outer blanks not counted), sent or written.
function bbReportLong(text) {
  return typeof text === 'string' && Array.from(text.trim()).length >= ah.cfg('agent_tracker.report_to').min_chars;
}

// The text a report tool writes (burn.report_content_fields), as far as it is a plain string.
function bbWritten(ti) {
  return ah.cfg('burn.report_content_fields').map(function (f) { return typeof ti[f] === 'string' ? ti[f] : ''; }).join('');
}

// The words a report redirect writes: what stands before the last `>`, without the program and the quotes.
function bbRedirected(cmd) {
  return cmd.slice(0, cmd.lastIndexOf('>')).replace(/>$/, '').replace(/^\s*\S+/, '').replace(/['"]/g, '');
}

// The block of a report-only agent (marker field report_only, T-1180). Not text.detailsMessage: that always shows the short commit order of
// guardkit.brief_instead. The details file has its own key, so it never overwrites the commit order saved for another agent of the session.
// `final` (marker field final_reply): the agent's role has no tool to send or write a report, so it is told to end.
function bbReportOrder(what, sid, final) {
  var guard = ah.cfg('burn.guard_name'), msg = {
    what: what,
    why: ah.cfg('burn.msg_why'),
    instead: ah.cfg(final ? 'burn.msg_instead_final' : 'burn.msg_instead_report'),
    allowed: ah.cfg(final ? 'burn.msg_allowed_final' : 'burn.msg_allowed_report'),
    override: ah.cfg('burn.msg_override'),
    detailsKey: final ? 'final' : 'report',
  };
  return text.message('block', guard, Object.assign({}, msg, { skipSave: true, savedDetails: text.saveDetails(guard, msg, sid) }), sid);
}

function decide(p, opts, event) {
  if (p === null || typeof p !== 'object') return 'allow';
  var held = bbMarker(p);
  if (held === null) return 'allow';
  var ran = [event, p.hook_event_name];
  if (ran.indexOf('PostToolUse') >= 0 || ran.indexOf(ah.cfg('burn.post').fail_event) >= 0) return bbPostLift(p, held);
  var m = held.marker, rel = held.rel;
  var tool = typeof p.tool_name === 'string' ? p.tool_name : '';
  var ti = p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  if (m.report_only === true && bbReportSend(tool, ti)) {
    ah.state.remove(rel);
    return bbPass('report');
  }
  if (ah.cfg('burn.allowed_tools').indexOf(tool) >= 0) return bbPass('tool');
  // writing the report IS the outcome the block asks for: a Write/Edit of a report path, or a Bash redirect into one, passes and lifts the
  // block at once (the tracker counts the new file on its next tick and raises the flag again only if the condition still holds)
  // an anti-hall report is never paused and never lifts the pause: the command (burn.dogfood_bash_re) or a write of the inbox (burn.dogfood_path)
  if (ah.cfg('burn.report_tools').indexOf(tool) >= 0 && bbInbox(ti[ah.cfg('burn.report_path_field')])) return bbPass('dogfood');
  // a command with a blank the shell does not split on is judged by none of the rules below: it stays paused
  var judged = ah.cfg('burn.bash_tools').indexOf(tool) >= 0 && typeof ti.command === 'string' && bbShellBlanks(ti.command);
  if (judged) {
    try { if (bbDogfood(ti.command) === true) return bbPass('dogfood'); } catch (e) { return bbPass('doubt'); }
  }
  if (ah.cfg('burn.report_tools').indexOf(tool) >= 0 && bbReportPath(ti[ah.cfg('burn.report_path_field')])) {
    // a write shorter than a report passes (a start on the file) and lifts nothing
    if (bbReportLong(bbWritten(ti))) ah.state.remove(rel);
    return bbPass('report');
  }
  if (judged) {
    var cmd = ti.command;
    // GH #458: classification doubt allows. Each judge below is strict and only says yes to a shape it fully parsed; an error inside
    // one (not a no) is doubt, and doubt never pauses the call.
    try {
      if (bbSend(cmd) === true) return bbPass('send'); // escalation and mesh sends always get through
      var one = cmd.length > ah.cfg('burn.max_cmd_chars') ? null : bbMessages(cmd);
      var ex = bbExempt(one); // a lone commit or restore: per call; a commit lifts at its PostToolUse result (bbPostLift)
      if (ex === 'commit') bbStart(p, rel);
      if (ex !== null) return bbPass(ex);
      if (bbTailedCommit(one)) return bbPass('commit');
      if (bbRestore(cmd)) return bbPass('restore'); // putting earlier state back is never paused
      if (bbReportWrite(cmd) === true) {
        if (bbReportLong(bbRedirected(cmd))) ah.state.remove(rel);
        return bbPass('report');
      }
      var ok = one === null ? null : bbAllowedBash(one);
      if (ok !== null && ok !== undefined) {
        // a commit passes per call (PR #472: no credit); it lifts the block when its PostToolUse result lands (bbPostLift), else the tracker clears the marker once it sees the commit
        return bbPass(ok.commits ? 'commit' : 'inspect');
      }
    } catch (e) {
      return bbPass('doubt');
    }
  }
  bbCount('burn_breaker_paused', 'reason', m.source === 'waste' ? 'waste' : 'burn');
  // the heading names the condition that really holds: the token line (tokens_text) or the waste sensor's hard mark (score, never a token count)
  var what = m.source === 'waste'
    ? text.render(ah.cfg('burn.msg_what_waste'), { score: String(m.score), hard: String(m.hard), tokens: String(m.tokens_text), reason: String(m.reason) })
    : text.render(ah.cfg('burn.msg_what'), { tokens: String(m.tokens_text !== undefined ? m.tokens_text : m.tokens) });
  var reason = m.report_only === true ? bbReportOrder(what, p.session_id, m.final_reply === true) : text.detailsMessage('block', ah.cfg('burn.guard_name'), {
    what: what,
    why: ah.cfg('burn.msg_why'),
    instead: ah.cfg('burn.msg_instead'),
    allowed: ah.cfg('burn.msg_allowed'),
    override: ah.cfg('burn.msg_override'),
  }, p.session_id);
  // exit 2 with the reason on stdout as a decision and on stderr: Claude reads the decision, Codex honors exit 2 only with the reason on stderr
  return { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } };
}
