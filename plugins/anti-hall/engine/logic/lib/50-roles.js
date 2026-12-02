// Caller roles (owner feature 22): who is calling, which engine verbs that role may run, and the refusal text. The matrix, the
// markers and every text are in roles.toml (roles.*). Mirrors ah-engine src/roles.rs, which gates the command line.
'use strict';
var roles = {
  // 'subagent' | 'workspace' | 'codex' | 'main'; the payload tells a subagent, the environment a workspace child.
  detect: function (p, host) {
    if (coordinator.subagentByPayload(p)) return 'subagent';
    var branch = ah.env.get(ah.cfg('roles.branch_env'));
    if (branch !== null && branch !== '') return 'workspace';
    return host === 'codex' || coordinator.payloadIsCodex(p) ? 'codex' : 'main';
  },
  row: function (verb) {
    var m = ah.cfg('roles.matrix');
    return Object.prototype.hasOwnProperty.call(m, verb) ? m[verb] : null;
  },
  verbsFor: function (role) {
    var m = ah.cfg('roles.matrix');
    return Object.keys(m).filter(function (v) { return m[v].roles.indexOf(role) >= 0; });
  },
  // null when the role may run it, else the refusal text.
  refusal: function (role, verb, args) {
    var r = roles.row(verb);
    if (r === null) return null;
    var ownerRoles = ah.cfg('roles.owner_roles');
    var ownerArgs = r.owner_args || [];
    var owner;
    if (r.owner_first_word === true) { // the verb is the first word once --json (mesh strips it before picking its verb) and a bare `--` are set aside
      var jsonFlag = ah.cfg('mesh_write.roles_json_flag'), verbWord = args.filter(function (a) { return a !== jsonFlag && a !== '--'; })[0];
      owner = verbWord !== undefined && ownerArgs.indexOf(verbWord) >= 0;
    } else owner = ownerArgs.some(function (o) { return args.indexOf(o) >= 0; });
    if (r.roles.indexOf(role) < 0 || (owner && ownerRoles.indexOf(role) < 0)) {
      var pool = owner ? r.roles.filter(function (x) { return ownerRoles.indexOf(x) >= 0; }) : r.roles;
      return text.render(ah.cfg('roles.msg_refuse'), {
        verb: verb, role: role, allowed: pool.join(', '),
        why: ah.cfg(owner ? 'roles.msg_why_owner' : 'roles.msg_why_other'),
      });
    }
    if ((r.self_only || []).indexOf(role) >= 0) {
      var me = ah.env.get(ah.cfg('roles.builder_env')) || '';
      var flags = ah.cfg('roles.self_flags');
      for (var i = 0; i < args.length; i++) {
        // `--id ws-2` and `--id=ws-2`
        var eq = args[i].indexOf('='), named = null;
        if (eq > 0 && flags.indexOf(args[i].slice(0, eq)) >= 0) named = args[i].slice(eq + 1);
        else if (flags.indexOf(args[i]) >= 0 && i + 1 < args.length) named = args[i + 1];
        if (named !== null && named !== me) {
          return text.render(ah.cfg('roles.msg_refuse_self'), { verb: verb, target: named, self: me });
        }
      }
      // the same check for a workspace id given as a bare word (`mesh read ws-2`)
      var bare = roles.bareTargets(verb, args);
      for (var j = 0; j < bare.length; j++) {
        if (bare[j] !== me) return text.render(ah.cfg('roles.msg_refuse_self'), { verb: verb, target: bare[j], self: me });
      }
    }
    return null;
  },
  // The words that are not flags, split as the mesh command line splits them (mesh_write.value_required_flags / boolean_only_flags).
  bareWords: function (args) {
    var required = ah.cfg('mesh_write.value_required_flags'), boolean = ah.cfg('mesh_write.boolean_only_flags');
    var words = [];
    for (var i = 0; i < args.length; i++) {
      if (args[i].indexOf('--') === 0) {
        var name = args[i].slice(2);
        if (name.indexOf('=') < 0 && boolean.indexOf(name) < 0 && i + 1 < args.length && (required.indexOf(name) >= 0 || args[i + 1].indexOf('--') !== 0)) i++;
      } else words.push(args[i]);
    }
    return words;
  },
  // The workspace ids `args` name as a bare word for `verb` (mesh_write.roles_self_positional); the store reader's words also read the
  // second word whatever flags precede it, so both readings are returned. Mirrors positional_targets in roles.rs.
  bareTargets: function (verb, args) {
    var table = ah.cfg('mesh_write.roles_self_positional');
    if (!Object.prototype.hasOwnProperty.call(table, verb)) return [];
    var words = roles.bareWords(args);
    if (words.length === 0 || !Object.prototype.hasOwnProperty.call(table[verb], words[0])) return [];
    var found = [];
    var at = table[verb][words[0]];
    if (at < words.length) found.push(words[at]);
    // the reader sees the command line with the JSON flag removed (`mesh read --json ws-2`)
    var json = ah.cfg('mesh_write.roles_json_flag');
    var seen = args.filter(function (a) { return a !== json; });
    if (ah.cfg('mesh.store_reader_verbs').indexOf(words[0]) >= 0 && seen.length > 1 && seen[1].indexOf('-') !== 0) found.push(seen[1]);
    return found;
  },
  // The quoted spans of a Bash command as { s, e, kind } (kind "'" or '"', s the opening quote, e one past the closing one or
  // the end of the text). A heredoc body is a span of kind "h" (`quoted`: its delimiter is quoted, so nothing in it is expanded):
  // it is text for `cat`/`tee`, and runs only where a shell or script word reads it (quotedRuns).
  quotedSpans: function (cmd) {
    var spans = [];
    roles.scanQuoted(cmd, 0, false, spans);
    return spans;
  },
  // Scans cmd from `from`, pushing spans; with `inSubst` it stops after the `)` that closes a `$(` (depth 0) and returns the index
  // after it. A double-quoted span recurses into its `$( ... )` so a heredoc or quote inside the substitution is read as shell code,
  // not as the end of the outer span (the `git commit -m "$(cat <<'EOF' ... EOF)"` shape).
  scanQuoted: function (cmd, from, inSubst, spans) {
    var n = cmd.length, j = from, depth = 0;
    while (j < n) {
      var c = cmd[j];
      if (c === '\\') { j += 2; continue; }
      if (inSubst && c === '(') { depth++; j++; continue; }
      if (inSubst && c === ')') { if (depth === 0) return j + 1; depth--; j++; continue; }
      if (c === '<' && cmd[j + 1] === '<') {
        var h = shellScan.parseHeredocRaw(cmd, j);
        if (h) { spans.push({ s: j, e: h.end, kind: 'h', quoted: h.quoted }); j = Math.max(h.end, j + 2); continue; }
        j += 2; continue;
      }
      if (c === "'" || c === '"') {
        var k = j + 1, mine = { s: j, e: n, kind: c }, inner = [];
        spans.push(mine);
        while (k < n && cmd[k] !== c) {
          if (c === '"' && cmd[k] === '\\') { k += 2; continue; }
          if (c === '"' && cmd[k] === '$' && cmd[k + 1] === '(') { k = roles.scanQuoted(cmd, k + 2, true, inner); continue; }
          k++;
        }
        mine.e = Math.min(k + 1, n);
        for (var q = 0; q < inner.length; q++) spans.push(inner[q]);
        j = k + 1; continue;
      }
      j++;
    }
    return n;
  },
  // Whether the engine name at `at` inside quoted span `q` runs: a `$(` or backtick before it in a double-quoted span (a command
  // substitution), or a span that is the script of a shell or of one of roles.script_words in the same simple command
  // (`sh -c '...'`, `eval "..."`). Anything else in quotes is text, such as a commit message that names a verb.
  quotedRuns: function (cmd, q, at) {
    if ((q.kind === '"' || (q.kind === 'h' && !q.quoted)) && /\$\(|`/.test(cmd.slice(q.s + 1, at))) return true;
    var head = cmd.slice(0, q.s), cut = Math.max(head.lastIndexOf(';'), head.lastIndexOf('&'), head.lastIndexOf('|'), head.lastIndexOf('\n'), head.lastIndexOf('('));
    var words = head.slice(cut + 1).split(/\s+/), shells = shellScan.shellVerbs(), extra = ah.cfg('roles.script_words');
    return words.some(function (w) { var b = shellScan.basename(w.replace(/^["']+|["']+$/g, '')); return shells.has(b) || extra.indexOf(b) >= 0; });
  },
  // The words of an engine call's argument text the way the shell splits them (#844 item 9): a quoted run is one word with its
  // quotes removed (so `--text "a rule"` gives the word `a rule`, never a bare `rule`), a backslash escapes the next character, and
  // the call ends at the first unquoted ; & | newline ) or backtick.
  argWords: function (rest) {
    var words = [], cur = [], has = false, i = 0, n = rest.length;
    while (i < n) {
      var c = rest.charAt(i);
      if (c === '\\' && i + 1 < n) { cur.push(rest.charAt(i + 1)); has = true; i += 2; continue; }
      if (c === "'" || c === '"') {
        var j = i + 1;
        while (j < n && rest.charAt(j) !== c) { if (c === '"' && rest.charAt(j) === '\\' && j + 1 < n) j++; j++; }
        var body = rest.slice(i + 1, j);
        cur.push(c === '"' ? body.replace(/\\(.)/g, '$1') : body); has = true; i = j + 1; continue;
      }
      if (/[;&|\n)`]/.test(c)) break;
      if (/\s/.test(c)) { if (has) words.push(cur.join('')); cur = []; has = false; i++; continue; }
      cur.push(c); has = true; i++;
    }
    if (has) words.push(cur.join(''));
    return words.filter(function (w) { return w !== ''; });
  },
  // Every engine invocation in a Bash command as { verb, args }, leading flags such as --json skipped. An engine name inside
  // quoted text counts only where the shell would run it (quotedRuns).
  invocations: function (cmd) {
    var out = [], hits = ah.re.findAll(ah.cfg('roles.bash_re'), 'r', cmd), spans = null, bin = ah.cfg('roles.engine_bin');
    for (var i = 0; i < hits.length; i++) {
      var at = cmd.lastIndexOf(bin, hits[i][1]);
      if (spans === null) spans = roles.quotedSpans(cmd);
      var q = null;
      for (var si = 0; si < spans.length; si++) { var x = spans[si]; if (at > x.s && at < x.e && (q === null || x.s >= q.s)) q = x; }
      if (q && !roles.quotedRuns(cmd, q, at)) continue;
      // an engine call inside the quote it ran in (`sh -c "ah-engine stop"`) ends at that quote's closing mark
      var end = cmd.length;
      if (q && q.kind !== 'h') end = cmd.charAt(q.e - 1) === q.kind && q.e - 1 >= hits[i][1] ? q.e - 1 : q.e;
      var toks = roles.argWords(cmd.slice(hits[i][1], end));
      while (toks.length > 0 && toks[0].charAt(0) === '-') toks.shift();
      if (toks.length > 0) out.push({ verb: toks[0], args: toks.slice(1) });
    }
    return out;
  },
};
