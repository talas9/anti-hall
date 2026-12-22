// check = "command" (PreToolUse on Bash): command-guard. Blocks heavy commands in the main thread (build, test, deploy, package
// managers, state-changing git/gh), main-thread Bash writes into files edit-guard would refuse for the Edit tool, and the
// DevSwarm / git-stash data-safety guards; allows the bounded read-only forms, the per-project command allowlist, the plain
// push chain, background scratch scripts and the narrow Google Cloud reads. It is also the shared command classifier
// (`classifyBashWork`): coordinator-work-guard builds on this script (script.includes) and answers with it.
//
// Mirrors hooks/command-guard.js and the libraries it uses (hooks/edit-guard.js, hooks/lib/command-allow.js,
// hooks/lib/scratchpad.js, hooks/lib/shell-scan.js, companion/lib/identity.js `rawGitInfo`). The Node functions run here as they
// are: a small compatibility layer (`fs`, `path`, `os`, `process`, `require`, below) answers their file system, path and
// settings questions from the engine's generic primitives (`ah.*`). Every table, pattern, limit and text is in command.toml (and
// the shared messages); the engine supplies only the file system, the `git` process, the settings chain and the clock.
//
// Never weaker than Node: what needs what the daemon cannot see (the hook process's own working directory, a settings file only
// JavaScript can read, a git layout the identity port does not classify) is decided natively and counted (native_unable), towards the
// stricter verdict where it is evidence for a block. A script failure (an exception, a stack overflow, the time limit) reaches the
// engine's own failure policy.
'use strict';

// The regular expressions used inside functions (RX0..RX138) are in lib/00-core.js (54-command-rx).

// ---------------------------------------------------------------------------------------------------------------------
// per-call state and the compatibility layer

var S = null;                // the state of the call in progress
var T = null, TGEN = -1;     // the tables, rebuilt when the defaults generation changes
var __dirname = '';          // the hooks directory of the plugin (set per call)

// A relative path of the hook process resolves against the stand-in for its directory (counted, native_unable).
function cmdAbs(p) {
  p = String(p);
  if (p.charCodeAt(0) === 47) return p;
  ah.unable('command:relative_path');
  return ah.path.resolveAbs(hookProc.base() + '/' + p);
}
// A stack overflow, memory or time-limit exception must reach the engine (its policy applies), never be swallowed by a fail-open catch.
function cmdFatal(e) {
  return !!(e && (e.unsure || e instanceof RangeError || RX0.test(String(e.message || e))));
}
// What the shell splits words on (space, tab, newline), not JavaScript's `\s`.
function cmdWs(c) {
  return c === ' ' || c === '\t' || c === '\n';
}
function cmdErr(code, msg) { var e = new Error(code + ': ' + msg); e.code = code; return e; }

var path = (function () {
  var isAbs = function (p) { return String(p).charCodeAt(0) === 47; };
  var self = {
    sep: '/',
    isAbsolute: function (p) { return isAbs(p); },
    // with no absolute argument the result depends on process.cwd(): the hook's own, which the daemon cannot see
    resolve: function () {
      var a = [];
      for (var i = 0; i < arguments.length; i++) a.push(String(arguments[i]));
      if (!a.some(isAbs)) { ah.unable('command:path_resolve_cwd'); a.unshift(hookProc.base()); }
      return posix.resolveIn('/', a);
    },
    join: function () { return posix.join.apply(null, Array.prototype.map.call(arguments, String)); },
    dirname: function (p) { return posix.dirname(String(p)); },
    basename: function (p, ext) {
      var b = posix.basename(String(p));
      return ext && b.length > ext.length && b.slice(-ext.length) === ext ? b.slice(0, -ext.length) : b;
    },
    normalize: function (p) { return posix.normalize(String(p)); },
    relative: function (a, b) {
      a = String(a); b = String(b);
      if (!isAbs(a)) { ah.unable('command:path_relative'); a = cmdAbs(a); }
      if (!isAbs(b)) { ah.unable('command:path_relative'); b = cmdAbs(b); }
      return ah.path.relative(a, b);
    },
  };
  self.posix = self;
  return self;
})();

var fs = (function () {
  function stat(l) {
    return {
      isFile: function () { return l.kind === 'file'; }, isDirectory: function () { return l.kind === 'dir'; },
      isSymbolicLink: function () { return l.kind === 'link'; }, size: l.size, mode: l.mode, mtimeMs: l.mtimeMs, nlink: l.nlink || 1,
    };
  }
  function lstatSync(p) {
    p = cmdAbs(p);
    var l = ah.fs.lstat(p);
    if (l === null) throw cmdErr('ENOENT', 'no such file or directory, lstat ' + p);
    if (l.kind === 'error') throw cmdErr('EIO', 'lstat ' + p + ' ' + l.code);
    return stat(l);
  }
  // JavaScript's realpathSync resolves `..` lexically first and then walks the path one component at a time (lstat, and readlink for
  // a link): it keeps each component as it was spelled, where the native one is libc realpath, which on a case-insensitive volume
  // (macOS) also returns the spelling the directory holds (`.Anti-Hall` for `.anti-hall`).
  function jsRealpath(p0) {
    var segs = path.resolve(p0).split('/').filter(Boolean), current = '', i = 0, hops = 0;
    while (i < segs.length) {
      var base = current + '/' + segs[i], l = ah.fs.lstat(base);
      if (l === null) throw cmdErr('ENOENT', 'realpath ' + p0);
      if (l.kind === 'error') throw cmdErr('EIO', 'realpath ' + p0);
      if (l.kind !== 'link') { current = base; i++; continue; }
      var target = ah.fs.readlink(base), alive = ah.fs.realpathEx(base);
      if (target === null) throw cmdErr('EIO', 'realpath ' + p0);
      if (alive.error) throw cmdErr(alive.error === 'NotFound' ? 'ENOENT' : 'EIO', 'realpath ' + p0);
      if (++hops > ah.cfgNum('command.realpath_max_links')) throw cmdErr('EIO', 'realpath ' + p0);
      segs = path.resolve(path.resolve(current === '' ? '/' : current, target), segs.slice(i + 1).join('/')).split('/').filter(Boolean);
      current = '';
      i = 0;
    }
    return current === '' ? '/' : current;
  }
  function real(p, native) {
    p = cmdAbs(p);
    if (!native) return jsRealpath(p);
    var r = ah.fs.realpathEx(p);
    if (r.error) throw cmdErr(r.error === 'NotFound' ? 'ENOENT' : 'EIO', 'realpath ' + p);
    return r.path;
  }
  function realpathSync(p) { return real(p, false); }
  realpathSync.native = function (p) { return real(p, true); };
  function statSync(p) {
    var rp = real(p, true);
    var l = ah.fs.lstat(rp);
    if (l === null || l.kind === 'error') throw cmdErr('ENOENT', 'no such file or directory, stat ' + p);
    return stat(l);
  }
  return {
    lstatSync: lstatSync, realpathSync: realpathSync, statSync: statSync,
    existsSync: function (p) { try { real(p, true); return true; } catch (e) { if (e && e.unsure) throw e; return false; } },
    readFileSync: function (p) {
      p = cmdAbs(p);
      var t = ah.fs.readText(p);
      if (t === null) throw cmdErr('ENOENT', 'no such file or directory, open ' + p);
      return t;
    },
  };
})();

var os = {
  // os.tmpdir(): the first of the TMPDIR-like variables that is set, a trailing slash cut
  tmpdir: function () {
    var names = ah.cfg('command.tmp_env_names'), v = null;
    for (var i = 0; i < names.length && !v; i++) { var x = ah.env.get(names[i]); if (x) v = x; }
    if (!v) v = ah.cfg('command.tmp_default');
    return v.length > 1 && v.charAt(v.length - 1) === '/' ? v.slice(0, -1) : v;
  },
  // HOME, else USERPROFILE; with neither the answer is the hook process's passwd lookup, which is not reproduced
  homedir: function () {
    var h = ah.env.get(ah.cfg('env.home'));
    if (h === null || h === '') h = ah.env.get(ah.cfg('env.home_alt'));
    if (h === null || h === '') { ah.unable('command:os_homedir'); h = ah.env.passwdHome() || ''; }
    return h;
  },
  userInfo: function () { return { homedir: ah.env.passwdHome() || '' }; },
};

var process = {
  cwd: function () { ah.unable('command:process_cwd'); return hookProc.base(); },
  platform: 'linux',
  getuid: function () { return ah.uid(); },
  pid: 0,
  env: new Proxy({}, { get: function (t, k) { return typeof k === 'string' ? ahUndef(ah.env.get(k)) : undefined; } }),
};
function ahUndef(v) { return v === null ? undefined : v; }

// One bounded git run, the shape of child_process.spawnSync for `git`.
function gitSpawn(args, opts) {
  var cwdArg = opts && opts.cwd ? String(opts.cwd) : null;
  if (args[0] === '-C') { cwdArg = args[1]; args = args.slice(2); }
  if (cwdArg !== null && !path.isAbsolute(cwdArg)) cwdArg = cmdAbs(cwdArg);
  var env = opts && opts.env && opts.env.GIT_OPTIONAL_LOCKS !== undefined ? { GIT_OPTIONAL_LOCKS: opts.env.GIT_OPTIONAL_LOCKS } : undefined;
  var r = ah.exec('git', args, { cwd: cwdArg === null ? undefined : cwdArg, env: env, timeoutMs: (opts && opts.timeout) || ah.cfgNum('command.git_timeout_ms') });
  if (r === null) return { status: null, stdout: '', stderr: '', error: new Error('spawn git') };
  return { status: r.status, stdout: r.stdout, stderr: r.stderr, error: undefined };
}
var childProcess = {
  spawnSync: function (prog, args, opts) {
    if (prog !== 'git') return { status: null, stdout: '', stderr: '', error: new Error('spawn ' + prog) };
    return gitSpawn(args, opts);
  },
  execFileSync: function (prog, args, opts) {
    var r = childProcess.spawnSync(prog, args, opts);
    if (r.error || r.status !== 0) throw new Error('Command failed: ' + prog);
    return r.stdout;
  },
};

var LIB = { fs: fs, path: path, os: os, child_process: childProcess };
function require(n) {
  if (!Object.prototype.hasOwnProperty.call(LIB, n)) throw new Error('Cannot find module ' + n);
  return LIB[n];
}

// ---------------------------------------------------------------------------------------------------------------------
// tables

// remoteEntries(key) -> the parsed entries of a command.remote_* list: { bin, words, opts: [[option, value]] }
function remoteEntries(k) {
  if (S && S.remote && S.remote[k]) return S.remote[k];
  var list;
  var live = function (key) { try { return ah.cfgLive(key); } catch (_) { return ah.cfg(key); } }; // the owner's layers (config.toml), read per call
  var keys = ['command.remote_allow_add', 'command.remote_allow_remove', 'command.remote_block_add', 'command.remote_block_remove'].filter(function (x) { return x.indexOf(k) === 0; });
  var drop = live(keys[1]);
  list = live(k).filter(function (x) { return drop.indexOf(x) < 0; }).concat(live(keys[0])); // shipped - remove + add
  var out = list.map(function (line) {
    var parts = String(line).trim().split(/\s+/).filter(Boolean), e = { bin: (parts[0] || '').toLowerCase(), words: [], opts: [] };
    for (var i = 1; i < parts.length; i++) {
      if (parts[i].charAt(0) === '-') { e.opts.push([parts[i].toLowerCase(), (parts[i + 1] || '').toLowerCase()]); i++; } else e.words.push(parts[i].toLowerCase());
    }
    return e;
  }).filter(function (e) { return e.bin; });
  if (S) { S.remote = S.remote || {}; S.remote[k] = out; }
  return out;
}

function cmdTables() {
  var g = ahHost.cfgGen();
  if (T === null || g !== TGEN) { T = cmdBuildTables(); TGEN = g; }
  return T;
}

// The settings chain (hooks/lib/settings.js): `get` answers undefined when the setting is absent everywhere.
// A call asks the same few settings several times and each ask reads the settings file: the answers are kept for the call.
function cmdMemo(name, fn) {
  if (S === null) return fn();
  if (S.memo === undefined) S.memo = Object.create(null);
  if (!(name in S.memo)) S.memo[name] = fn();
  return S.memo[name];
}
var settings = {
  get: function (section, key) {
    return cmdMemo('get:' + section + '.' + key, function () { return settings.getRaw(section, key); });
  },
  getRaw: function (section, key) {
    var k = T.settings[section + '.' + key];
    if (k === undefined) { ah.unable('command:settings_key'); return undefined; }
    var entry = ah.cfg(k);
    // a free-text setting has no type: its value is a string (the entry's default when unset)
    if (entry.type === undefined && typeof entry.default === 'string') return ah.settings.str(k);
    var r = ah.settings.get(k, undefined, S.pluginRoot);
    if (r.status === 'undecidable') { ah.unable('command:setting_undecidable'); return undefined; } // the setting's default applies
    return r.status === 'value' ? r.value : undefined;
  },
  enabled: function (section, key) {
    return cmdMemo('enabled:' + section + '.' + key, function () {
      var k = T.settings[section + '.' + key];
      if (k === undefined) { ah.unable('command:settings_key'); return true; } // an unknown switch counts as on (the stricter side)
      return ah.settings.bool(k);
    });
  },
  getWithEnv: function (section, key) { var v = settings.get(section, key); return v === undefined ? '' : v; },
};
function settingsGet(section, key) { return settings.get(section, key); }
LIB['./lib/settings.js'] = settings;

// hooks/skip-guard.js
LIB['./skip-guard.js'] = { isSkipped: function (name) { return cmdSkipped(name); } };
function cmdSkipped(name) { return cmdMemo('skip:' + name, function () { return ah.settings.skipped(name); }); }

// hooks/lib/block-message.js
LIB['./lib/block-message.js'] = { blockMessage: function (p) { return text.message('block', p.guard, p); } };

// hooks/lib/host-text.js and hooks/coordinator-detect.js
LIB['./lib/host-text.js'] = {
  isCodex: function (p) { return coordinator.isCodexPayload(p); },
  get CODEX_SUBAGENT() { return ah.cfg('command.codex_subagent'); },
  get CODEX_CHEAP() { return ah.cfg('command.codex_cheap'); },
};
LIB['./coordinator-detect.js'] = {
  isCoordinator: function (p) { return coordinator.isCoordinator(p); },
  isCodexPayload: function (p) { return coordinator.isCodexPayload(p); },
  // an agent marker key is present and not null (a present but falsy value still counts)
  isSubagentByPayload: function (p) {
    return p !== null && typeof p === 'object' && !Array.isArray(p) && ah.cfg('command.agent_markers').some(function (k) {
      return Object.prototype.hasOwnProperty.call(p, k) && p[k] !== null;
    });
  },
};

// hooks/lib/devswarm-detect.js and devswarm-role.js
LIB['./lib/devswarm-detect.js'] = { isDevswarmActive: function () { return cmdMemo('dsActive', function () { return spawn.devswarmActive(); }); } };
LIB['./lib/devswarm-role.js'] = {
  isChildWorkspace: function () { var v = ah.env.get(ah.cfg('command.child_env')); return v !== null && v.trim() !== ''; },
};

// hooks/lib/devswarm-role.js isChildWorker: a DevSwarm child workspace corroborated on disk (a registered descriptor, or a working
// directory below DevSwarm's worktree root) on a live DevSwarm install. False on any doubt (a Primary), as in Node; a descriptor the
// file system refuses to show counts as corroborated, as in Node.
function cmdChildWorker(cwd) {
  if (!LIB['./lib/devswarm-detect.js'].isDevswarmActive()) return false;
  if (!LIB['./lib/devswarm-role.js'].isChildWorkspace()) return false;
  var h = os.homedir();
  var id = ah.env.get(ah.cfg('edit_guard.builder_id_env'));
  if (typeof id === 'string' && id.trim() !== '' && id.indexOf('..') < 0 && new RegExp(ah.cfg('edit_guard.builder_id_pattern')).test(id)) {
    var parts = ah.cfg('edit_guard.descriptor_dir').concat([id + ah.cfg('edit_guard.descriptor_ext')]);
    var desc = parts.reduce(function (acc, part) { return path.join(acc, part); }, h);
    try {
      if (fs.statSync(desc).isFile()) return true;
    } catch (e) {
      if (e && e.code === 'EACCES') return true;
      if (!e || e.code !== 'ENOENT') ah.unable('command:child_descriptor_stat');
    }
  }
  var c = cwd ? String(cwd) : process.cwd();
  var isDir = false;
  try { isDir = fs.statSync(c).isDirectory(); } catch (e) {
    if (!e || e.code !== 'ENOENT') ah.unable('command:child_cwd_stat');
    isDir = false;
  }
  if (!isDir) return false;
  var rootRaw = ah.cfg('edit_guard.repos_dir').reduce(function (acc, part) { return path.join(acc, part); }, h);
  var rootReal, cwdReal;
  try { rootReal = fs.realpathSync(rootRaw); } catch (e) { rootReal = path.resolve(rootRaw); }
  try { cwdReal = fs.realpathSync(c); } catch (e) { cwdReal = path.resolve(c); }
  return (cwdReal + '/').indexOf(rootReal + '/') === 0;
}

// {head, rest} of a command over the parse cap (hooks/lib/shell-writes.js bigCommandParts): its leading heredoc header, or its first
// shell_writes.head_len characters cut at a line end, and the text after the heredoc when it is short and no cd precedes it.
function cmdBigParts(command) {
  var headLen = ah.cfgNum('shell_writes.head_len'), bigLen = ah.cfgNum('shell_writes.big_len');
  var nl = command.indexOf('\n');
  var first = nl === -1 ? command : command.slice(0, nl);
  var m = nl !== -1 && first.length <= headLen ? /<<-?[ \t]*(['"]?)([A-Za-z_][A-Za-z0-9_]*)\1/.exec(first) : null;
  var cut = command.lastIndexOf('\n', headLen);
  var prefix = { head: command.slice(0, cut > 0 ? cut : headLen), rest: '' };
  if (!m) return prefix;
  var delim = m[2];
  var end = command.indexOf('\n' + delim + '\n', nl);
  var bodyEnd = end !== -1 ? end : (command.endsWith('\n' + delim) ? command.length - delim.length - 1 : -1);
  if (bodyEnd === -1) return prefix;
  var rest = end !== -1 ? command.slice(end + delim.length + 2) : '';
  return { head: first + '\n\n' + delim, rest: rest.trim() && rest.length <= bigLen && !/\bcd\b|\bpushd\b/.test(first) ? rest : '' };
}

// hooks/lib/scratchpad.js
LIB['./lib/scratchpad.js'] = (function () {
  function tmpRoots() {
    var roots = [], seen = new Set();
    var add = function (r) { if (typeof r === 'string' && r && !seen.has(r)) { seen.add(r); roots.push(r); } };
    add(os.tmpdir());
    ah.cfg('command.tmp_fixed_roots').forEach(add);
    return roots;
  }
  function encodeHarnessCwd(cwd) { return typeof cwd !== 'string' || !cwd ? null : cwd.replace(/[^A-Za-z0-9]/g, '-'); }
  function transcriptEncodedSegment(payload) {
    var tp = payload && payload.transcript_path;
    if (typeof tp !== 'string' || !tp || !path.isAbsolute(tp)) return null;
    var segment = path.basename(path.dirname(tp));
    return !segment || !RX5.test(segment) ? null : segment;
  }
  function ownScratchpadDirs(payload) {
    try {
      var cwd = payload && payload.cwd, sessionId = payload && payload.session_id;
      if (typeof sessionId !== 'string' || !RX6.test(sessionId)) return [];
      var uid = ah.uid();
      var sanitized = transcriptEncodedSegment(payload);
      if (!sanitized) {
        if (typeof cwd !== 'string' || !cwd || !path.isAbsolute(cwd)) return [];
        sanitized = encodeHarnessCwd(cwd);
      }
      if (!sanitized) return [];
      return tmpRoots().map(function (root) {
        return path.join(root, ah.cfg('command.scratch_uid_prefix') + uid, sanitized, sessionId, ah.cfg('command.scratch_leaf'));
      });
    } catch (e) {
      if (cmdFatal(e)) throw e;
      return []; // fail CLOSED: no exemption on any unexpected error
    }
  }
  function realpathOrSelf(p) {
    try { return fs.realpathSync(p); } catch (e) {
      if (e && e.unsure) throw e;
      var cur = p, suffix = [];
      for (;;) {
        var parent = path.dirname(cur);
        if (parent === cur) return p;
        suffix.unshift(path.basename(cur));
        cur = parent;
        try { return path.join.apply(null, [fs.realpathSync(cur)].concat(suffix)); } catch (e2) { if (e2 && e2.unsure) throw e2; }
      }
    }
  }
  function isInsideDir(p, dir) {
    try {
      var rel = path.relative(realpathOrSelf(dir), realpathOrSelf(path.resolve(p)));
      return !!rel && rel.indexOf('..') !== 0 && !path.isAbsolute(rel);
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  return { tmpRoots: tmpRoots, encodeHarnessCwd: encodeHarnessCwd, ownScratchpadDirs: ownScratchpadDirs, realpathOrSelf: realpathOrSelf, isInsideDir: isInsideDir };
})();

// companion/lib/identity.js (`resolveContext` from the engine's identity port, and `rawGitInfo`)
LIB['../companion/lib/identity.js'] = (function () {
  function resolveContext(cwd, opts) {
    var d = cwd == null || cwd === '' ? process.cwd() : cmdAbs(cwd);
    var c = ah.repo.context(d, !!(opts && opts.missingPath === 'ancestor'));
    if (c.unsure) { ah.unable('command:repo_context'); return { toplevel: null, worktreeRoot: null }; } // a checkout the host cannot classify
    return { toplevel: c.toplevel, worktreeRoot: c.root };
  }
  function gitdirOf(F, Tt) {
    var dotGit = path.join(Tt, '.git'), st;
    try { st = F.lstatSync(dotGit); } catch (e) { if (e && e.unsure) throw e; return null; }
    var G, isFile = false;
    try {
      if (st.isDirectory()) G = F.realpathSync(dotGit);
      else {
        isFile = true;
        var m = RX7.exec(String(F.readFileSync(dotGit, 'utf8')));
        if (!m || !m[1]) return null;
        G = F.realpathSync(path.resolve(Tt, m[1]));
        if (!F.statSync(G).isDirectory()) return null;
      }
    } catch (e) { if (e && e.unsure) throw e; return null; }
    var common = G, hasCommondir = false;
    try {
      var raw = String(F.readFileSync(path.join(G, 'commondir'), 'utf8')).trim();
      if (raw) { common = F.realpathSync(path.resolve(G, raw)); hasCommondir = true; }
    } catch (e) { if (e && e.unsure) throw e; /* no commondir: G is its own common dir */ }
    return { G: G, isFile: isFile, common: common, hasCommondir: hasCommondir, dotGitIsDir: !isFile };
  }
  function nearestDotGit(F, dir) {
    var d = dir;
    for (;;) {
      try { F.lstatSync(path.join(d, '.git')); return d; } catch (e) { if (e && e.unsure) throw e; /* keep walking */ }
      var parent = path.dirname(d);
      if (parent === d) return null;
      d = parent;
    }
  }
  function rawGitInfo(dir) {
    try {
      var abs = path.resolve(String(dir)), real;
      try { real = fs.realpathSync(abs); } catch (e) { if (e && e.unsure) throw e; return null; }
      var Tt = nearestDotGit(fs, real);
      if (!Tt) return null;
      var info = gitdirOf(fs, Tt);
      return info ? { commonDir: info.common, toplevel: Tt } : null;
    } catch (e) { if (cmdFatal(e)) throw e; return null; }
  }
  return { resolveContext: resolveContext, rawGitInfo: rawGitInfo };
})();

// hooks/lib/jev-assist.js scrubSecrets
LIB['./lib/jev-assist.js'] = { scrubSecrets: function (t) { return ah.scrub(t); } };

// ---------------------------------------------------------------------------------------------------------------------
// hooks/lib/skip-cmd.js, hooks/lib/dispatch-tier.js `noWorkspaceRepo`, hooks/lib/primary-tier.js

LIB['./lib/skip-cmd.js'] = {
  skipCommand: function (key) {
    // the native thin client records the consent; no plugin path is involved
    return text.render(ah.cfg('command.msg_edit_skip_cmd').replace('edit-guard', key), {});
  },
};

// noWorkspaceRepo(cwd): the repository opts out of workspaces (a setting, or the rule in its CLAUDE.md / AGENTS.md)
function noWorkspaceRepo(cwd) {
  var dir0 = path.resolve(cwd || process.cwd());
  var raw = settings.get('jev', 'dispatchTierNoWorkspaceRepos');
  var list = String(raw || '').split(',').map(function (s) { return s.trim(); }).filter(Boolean);
  if (list.indexOf('*') >= 0) return true;
  for (var i = 0; i < list.length; i++) {
    var e = list[i];
    if (path.isAbsolute(e) ? (dir0 === e || dir0.indexOf(e + '/') === 0) : dir0.split('/').indexOf(e) >= 0) return true;
  }
  if (settings.get('jev', 'dispatchTierDetectNoWorkspaces') === false) return false;
  var re = cmdRe(ah.cfg('command.tier_doc_pattern'));
  var root = null;
  root = LIB['../companion/lib/identity.js'].resolveContext(dir0, { missingPath: 'ancestor' }).worktreeRoot || null;
  var dir = dir0, files = ah.cfg('command.tier_doc_files');
  for (var n = 0; n < ah.cfgNum('command.tier_doc_levels'); n++) {
    for (var k = 0; k < files.length; k++) {
      var f = path.join(dir, files[k]), txt = ah.fs.readText(f);
      if (txt === null) continue;
      if (txt.indexOf('�') >= 0) ah.unable('command:tier_doc_utf8'); // not valid UTF-8: decoded as the host does
      if (re.test(txt)) return true;
    }
    if (root && dir === root) break;
    var up = path.dirname(dir);
    if (up === dir) break;
    dir = up;
  }
  return false;
}
LIB['./lib/primary-tier.js'] = {
  primaryTierTextOn: function (env, cwd) {
    if (!LIB['./lib/devswarm-detect.js'].isDevswarmActive() || LIB['./lib/devswarm-role.js'].isChildWorkspace()) return false;
    if (!settings.enabled('devswarm', 'dispatchTierText')) return false;
    if (noWorkspaceRepo(cwd || process.cwd())) return false;
    return true;
  },
};

// hooks/lib/devswarm-inbox-paths.js `classifyDevswarmPath`: a raw store file needs the store module's presence check, which
// the engine does not make
LIB['./lib/devswarm-inbox-paths.js'] = {
  classifyDevswarmPath: function (raw, home, cwd) {
    if (!raw || typeof raw !== 'string') return 'allow';
    var h = home || os.homedir();
    var abs = raw;
    if (!path.isAbsolute(abs)) abs = path.resolve(cwd && typeof cwd === 'string' ? cwd : h, abs);
    var nAbs = String(abs).replace(/\\/g, '/').replace(RX8, '');
    var nRoot = path.join(h, ah.cfg('command.devswarm_root_rel')).replace(/\\/g, '/').replace(RX8, '');
    if (nAbs !== nRoot && nAbs.indexOf(nRoot + '/') !== 0) return 'allow';
    var rel = nAbs === nRoot ? '' : nAbs.slice(nRoot.length + 1);
    if (rel === '') return 'allow';
    var seg = rel.split('/')[0];
    if (seg === ah.cfg('command.devswarm_inbox_dir')) return 'deny-inbox';
    if (seg === ah.cfg('command.devswarm_store_dir')) {
      var rest = rel.slice(seg.length + 1);
      if (ah.cfg('command.store_deny_patterns').some(function (p) { return new RegExp(p).test(rest); })) { ah.unable('command:store_file_denied'); return 'deny-inbox'; } // the installed store module is present: denied
    }
    return 'allow';
  },
};

// ---------------------------------------------------------------------------------------------------------------------
// hooks/lib/command-allow.js (the trusted per-project allowlists)

LIB['./lib/command-allow.js'] = (function () {
  var KINDS = function (kind) {
    return kind === 'edit'
      ? { rel: ah.cfg('command.edit_file_rel'), trustFile: ah.cfg('command.edit_trust_file_rel'), listKey: ah.cfg('command.edit_list_key') }
      : { rel: ah.cfg('command.allow_file_rel'), trustFile: ah.cfg('command.allow_trust_file_rel'), listKey: ah.cfg('command.allow_list_key') };
  };
  function validatePattern(p) {
    if (typeof p !== 'string') return { ok: false };
    if (p.indexOf('^') !== 0) return { ok: false };
    if (!RX9.test(p) || RX10.test(p)) return { ok: false };
    if (!RX11.test(p)) return { ok: false };
    var scan = scanPattern(p);
    if (scan.topLevelAlternation || scan.unboundedWildcard) return { ok: false };
    try { new RegExp(p); } catch (e) { return { ok: false }; }
    return { ok: true };
  }
  function scanPattern(src) {
    var depth = 0, topLevelAlternation = false, unboundedWildcard = null, groupStarts = [];
    var isUnboundedQuant = function (i) {
      var q = src[i];
      if (q === '*' || q === '+') return true;
      if (q === '{') return RX12.test(src.slice(i));
      return false;
    };
    for (var i = 0; i < src.length; i++) {
      var c = src[i];
      if (c === '\\') { i++; continue; }
      if (c === '[') {
        var j = i + 1;
        if (src[j] === '^') j++;
        if (src[j] === ']') j++;
        while (j < src.length && src[j] !== ']') { if (src[j] === '\\') j++; j++; }
        var body = src.slice(i + 1, j);
        var spansSpace = body.indexOf('^') === 0 ? !RX13.test(body) : RX14.test(body);
        if (spansSpace && isUnboundedQuant(j + 1) && !unboundedWildcard) unboundedWildcard = src.slice(i, j + 2);
        i = j;
        continue;
      }
      if (c === '(') { depth++; groupStarts.push(i); continue; }
      if (c === ')') {
        depth = Math.max(0, depth - 1);
        var start = groupStarts.length ? groupStarts.pop() : 0;
        var b2 = src.slice(start + 1, i);
        if (isUnboundedQuant(i + 1) && RX15.test(b2) && !unboundedWildcard) unboundedWildcard = src.slice(start, i + 2);
        continue;
      }
      if (c === '|' && depth === 0) topLevelAlternation = true;
      if (c === '.' && isUnboundedQuant(i + 1) && !unboundedWildcard) unboundedWildcard = src.slice(i, i + 2);
    }
    return { topLevelAlternation: topLevelAlternation, unboundedWildcard: unboundedWildcard };
  }
  function repoToplevel(cwd) {
    try { return LIB['../companion/lib/identity.js'].resolveContext(cwd || process.cwd(), { missingPath: 'ancestor' }).toplevel || null; }
    catch (e) { if (cmdFatal(e)) throw e; return null; }
  }
  function repoKey(top) { try { return fs.realpathSync(top); } catch (e) { if (e && e.unsure) throw e; return path.resolve(top); } }
  function readAllowFile(top, kind) {
    var spec = KINDS(kind), cfgPath = path.join(top, spec.rel), dir = path.dirname(cfgPath), dst, fst;
    try { dst = fs.lstatSync(dir); } catch (e) { if (e.unsure) throw e; return { state: 'missing' }; }
    if (dst.isSymbolicLink()) return { state: 'symlink' };
    try { fst = fs.lstatSync(cfgPath); } catch (e) { if (e.unsure) throw e; return { state: 'missing' }; }
    if (fst.isSymbolicLink()) return { state: 'symlink' };
    if (!fst.isFile()) return { state: 'unreadable' };
    var hash = ah.fs.sha256File(cfgPath), txt = ah.fs.readText(cfgPath);
    if (hash === null || txt === null) return { state: 'unreadable' };
    if (txt.indexOf('�') >= 0) ah.unable('command:cfg_utf8'); // not valid UTF-8: decoded as the host does
    var parsed;
    try { parsed = JSON.parse(txt); } catch (e) { return { state: 'invalid-json' }; }
    var patterns = parsed && Array.isArray(parsed[spec.listKey]) ? parsed[spec.listKey] : [];
    return { state: 'ok', hash: hash, patterns: patterns };
  }
  function readTrustRecords(home, kind) {
    try {
      var t = ah.fs.readText(path.join(home, KINDS(kind).trustFile));
      if (t === null) return {};
      if (t.indexOf('�') >= 0) ah.unable('command:trust_utf8');
      var obj = JSON.parse(t);
      return obj && typeof obj === 'object' && !Array.isArray(obj) ? obj : {};
    } catch (e) { if (cmdFatal(e)) throw e; return {}; }
  }
  function trustState(home, top, hash, kind) {
    var rec = readTrustRecords(home, kind)[repoKey(top)];
    if (typeof rec !== 'string' || !rec) return 'untrusted';
    return rec === hash ? 'trusted' : 'mismatch';
  }
  function loadTrustedPatterns(cwd, home) {
    var top = repoToplevel(cwd);
    if (!top || !home) return [];
    var f = readAllowFile(top);
    if (f.state !== 'ok') return [];
    if (trustState(home, top, f.hash) !== 'trusted') return [];
    return f.patterns.filter(function (p) { return validatePattern(p).ok; });
  }
  function validateEditPath(p) {
    if (typeof p !== 'string') return { ok: false };
    var t = p.trim();
    if (!t || t !== p) return { ok: false };
    if (t.charAt(0) === '/' || RX16.test(t)) return { ok: false };
    if (t.charAt(0) === '~') return { ok: false };
    if (t.indexOf('\\') >= 0) return { ok: false };
    if (t.split('/').some(function (seg) { return seg === '..'; })) return { ok: false };
    if (RX17.test(t)) return { ok: false };
    return { ok: true };
  }
  function loadTrustedEditPaths(cwd, home) {
    var top = repoToplevel(cwd);
    if (!top || !home) return { top: top, paths: [] };
    var f = readAllowFile(top, 'edit');
    if (f.state !== 'ok') return { top: top, paths: [] };
    if (trustState(home, top, f.hash, 'edit') !== 'trusted') return { top: top, paths: [] };
    return { top: top, paths: f.patterns.filter(function (p) { return validateEditPath(p).ok; }) };
  }
  return { loadTrustedEditPaths: loadTrustedEditPaths, loadTrustedPatterns: loadTrustedPatterns, repoToplevel: repoToplevel, repoKey: repoKey, validatePattern: validatePattern };
})();

// ---------------------------------------------------------------------------------------------------------------------
// hooks/edit-guard.js (the verdict on one path, the notes test and the delegation text)

LIB['./edit-guard.js'] = (function () {
  var sp = LIB['./lib/scratchpad.js'];
  var ownScratchpadDirs = sp.ownScratchpadDirs, realpathOrSelf = sp.realpathOrSelf;
  function basename(p) {
    if (!p) return '';
    var parts = String(p).replace(/\\/g, '/').split('/');
    return parts[parts.length - 1];
  }
  function toRelPath(filePath, cwd) {
    if (!filePath) return '';
    var p = String(filePath);
    if (cwd) {
      try { if (path.isAbsolute(p)) p = path.relative(cwd, p); } catch (e) { if (e.unsure) throw e; }
    }
    return p.replace(/\\/g, '/');
  }
  function escapeRegExpChar(c) { return RX18.test(c) ? '\\' + c : c; }
  function globToRegExp(glob) {
    var src = [], i = 0, n = glob.length;
    while (i < n) {
      var c = glob[i];
      if (c === '*' && glob[i + 1] === '*') { src.push('.*'); i += 2; continue; }
      if (c === '*') { src.push('[^/]*'); i += 1; continue; }
      src.push(escapeRegExpChar(c));
      i += 1;
    }
    return new RegExp('^' + src.join('') + '$');
  }
  function isAllowed(filePath, cwd) {
    if (!filePath) return false;
    var base = basename(filePath), rel = toRelPath(filePath, cwd);
    var def = ah.cfg('command.eg_default_allow');
    for (var d = 0; d < def.length; d++) {
      var re = globToRegExp(def[d]);
      if (def[d].indexOf('/') >= 0) { if (re.test(base) || re.test(rel)) return true; }
      else if (rel.indexOf('/') < 0 && re.test(rel)) return true;
    }
    var envAllow = String(settings.get('guards', 'editGuardAllow') || '').split(RX19).map(function (s) { return s.trim(); }).filter(Boolean);
    for (var i = 0; i < envAllow.length; i++) {
      var r2 = globToRegExp(envAllow[i]);
      if (r2.test(base) || r2.test(rel)) return true;
    }
    return false;
  }
  function samePath(a, b) {
    var norm = function (s) { return String(s).replace(/\\/g, '/').replace(RX8, ''); };
    return norm(a) === norm(b);
  }
  function allowlistIsHonest(filePath, cwd) {
    try {
      var base = cwd ? String(cwd) : process.cwd();
      var abs = path.resolve(base, String(filePath));
      var rel = path.relative(base, abs);
      var inside = rel && rel.indexOf('..') !== 0 && !path.isAbsolute(rel);
      var chain = [];
      if (inside) {
        var cur = base;
        rel.split('/').forEach(function (seg) { cur = path.join(cur, seg); chain.push(cur); });
      } else chain.push(abs);
      for (var i = 0; i < chain.length; i++) {
        var st;
        try { st = fs.lstatSync(chain[i]); } catch (e) {
          if (e && e.unsure) throw e;
          if (e && e.code === 'ENOENT') return true; // first write: nothing below exists
          return false; // unexpected fs error -> fail CLOSED
        }
        if (st.isSymbolicLink()) return false;
        if (i === chain.length - 1 && st.isFile() && st.nlink > 1) return false;
      }
      return samePath(path.dirname(fs.realpathSync(abs)), fs.realpathSync(path.dirname(abs)));
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  // handover-find.js sessionProjectRoot: the outermost checkout unless that is the real home
  function sessionProjectRoot(cwd) {
    if (typeof cwd !== 'string' || !cwd) return cwd;
    try {
      var ctx = LIB['../companion/lib/identity.js'].resolveContext(cwd);
      var home = os.homedir(), realHome = home;
      try { realHome = fs.realpathSync(home); } catch (e) { if (e.unsure) throw e; }
      if (ctx && ctx.worktreeRoot && ctx.worktreeRoot !== realHome) return ctx.worktreeRoot;
    } catch (e) { if (cmdFatal(e)) throw e; }
    return cwd;
  }
  function canonicalUnderProjectRoot(filePath, cwd) {
    try {
      if (!filePath || !cwd) return null;
      var root = realpathOrSelf(sessionProjectRoot(cwd) || cwd);
      var abs = path.resolve(String(cwd), String(filePath));
      var real = path.join(realpathOrSelf(path.dirname(abs)), path.basename(abs));
      var rel = path.relative(root, real);
      if (!rel || rel.indexOf('..') === 0 || path.isAbsolute(rel)) return null;
      return { filePath: real, root: root };
    } catch (e) { if (cmdFatal(e)) throw e; return null; }
  }
  var SOURCE_DIRS = RX20;
  var SOURCE_EXT = RX21;
  function isLikelySource(filePath) {
    if (!filePath) return false;
    var norm = String(filePath).replace(/\\/g, '/');
    return SOURCE_DIRS.test(norm) || SOURCE_EXT.test(norm);
  }
  var HANDOVER_DOC_RE = RX22;
  function isHandoverDoc(filePath) {
    if (!filePath) return false;
    var base = basename(filePath);
    return RX23.test(base) && HANDOVER_DOC_RE.test(base);
  }
  function isLegacyContinueHere(filePath, cwd) {
    if (!filePath) return false;
    var rel = posix.normalize(toRelPath(filePath, cwd));
    return rel.indexOf('/') < 0 && RX24.test(rel);
  }
  function isOwnScratchpadPath(filePath, payload) {
    if (!filePath) return false;
    var dirs = ownScratchpadDirs(payload);
    if (!dirs.length) return false;
    try {
      var base = (payload && payload.cwd) || process.cwd();
      var realAbs = realpathOrSelf(path.resolve(String(base), String(filePath)));
      for (var i = 0; i < dirs.length; i++) {
        var rel = path.relative(realpathOrSelf(dirs[i]), realAbs);
        if (rel && rel.indexOf('..') !== 0 && !path.isAbsolute(rel)) return true;
      }
      return false;
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  function isWithinCwd(filePath, cwd) {
    try {
      var base = cwd ? String(cwd) : process.cwd();
      var rel = path.relative(base, path.resolve(base, String(filePath)));
      return !!rel && rel.indexOf('..') !== 0 && !path.isAbsolute(rel);
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  function isHarnessPlanFile(filePath, cwd) {
    if (!filePath) return false;
    try {
      if (!RX23.test(String(filePath))) return false;
      var base = cwd ? String(cwd) : process.cwd();
      var abs = path.resolve(base, String(filePath));
      var plansDir = path.join(os.homedir(), ah.cfg('command.eg_plans_rel'));
      var rel = path.relative(realpathOrSelf(plansDir), realpathOrSelf(abs));
      return !!rel && rel.indexOf('..') !== 0 && !path.isAbsolute(rel);
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  function projectEditAllowOn() { return settings.get('guards', 'projectEditAllow') !== false; }
  function projectEditTarget(filePath, cwd) {
    if (!filePath) return null;
    var base = cwd ? String(cwd) : process.cwd();
    var top = LIB['./lib/command-allow.js'].repoToplevel(base);
    if (!top) return null;
    var realTop = realpathOrSelf(top), realAbs = realpathOrSelf(path.resolve(base, String(filePath)));
    var rel = path.relative(realTop, realAbs);
    if (!rel || rel.indexOf('..') === 0 || path.isAbsolute(rel)) return null;
    return { top: top, rel: rel.split('/').join('/'), realAbs: realAbs };
  }
  function foldSegment(seg) {
    var t = String(seg);
    try { t = t.normalize('NFKC'); } catch (e) { /* keep raw */ }
    return t.toLowerCase();
  }
  function isEditAllowFileTarget(filePath, cwd) {
    try {
      var t = projectEditTarget(filePath, cwd);
      return !!t && t.rel.split('/').map(foldSegment).join('/') === ah.cfg('command.eg_edit_allow_file');
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  function isProjectEditAllowed(filePath, cwd) {
    try {
      var t = projectEditTarget(filePath, cwd);
      if (!t) return false;
      var segs = t.rel.split('/').map(foldSegment), deny = ah.cfg('command.eg_project_deny_segments');
      if (segs.some(function (seg) { return deny.indexOf(seg) >= 0; })) return false;
      if (segs[segs.length - 1] === ah.cfg('command.eg_hooks_file')) return false;
      var sh = spawn.stateHome();
      if (sh.unknown) { ah.unable('command:eg_no_home'); return false; } // no home: fail closed, as for a guarded home
      if (sh.guarded) return false; // resolveHome throws under a test run on the real home: fail closed
      var home = sh.ok;
      var claudeHome = realpathOrSelf(path.join(home, ah.cfg('command.eg_claude_dir')));
      var inClaudeHome = path.relative(claudeHome, t.realAbs);
      if (inClaudeHome === '' || (inClaudeHome.indexOf('..') !== 0 && !path.isAbsolute(inClaudeHome))) return false;
      var paths = LIB['./lib/command-allow.js'].loadTrustedEditPaths(cwd || process.cwd(), home).paths;
      if (!paths.length) return false;
      if (!paths.some(function (glob) { return globToRegExp(glob).test(t.rel); })) return false;
      return allowlistIsHonest(filePath, cwd);
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  // GH #783 (triage 208): the host's own configuration folder under the home directory (command.eg_home_allow, globs relative to the home)
  // is edited directly, as the global rule says; the files in command.eg_home_deny_files (settings and hook config) never are.
  function isHomeAllowed(filePath, cwd) {
    try {
      var globs = ah.cfg('command.eg_home_allow');
      if (!filePath || !globs.length) return false;
      var sh = spawn.stateHome();
      if (sh.unknown || sh.guarded) return false;
      var home = realpathOrSelf(sh.ok);
      var base = cwd ? String(cwd) : process.cwd();
      var rel = path.relative(home, realpathOrSelf(path.resolve(base, String(filePath))));
      if (!rel || rel.indexOf('..') === 0 || path.isAbsolute(rel)) return false;
      var segs = rel.split('/').map(foldSegment);
      if (ah.cfg('command.eg_home_deny_globs').some(function (g) { return globToRegExp(g).test(segs.join('/')); })) return false;
      if (ah.cfg('command.eg_home_deny_files').indexOf(segs[segs.length - 1]) >= 0) return false;
      if (!globs.some(function (g) { return globToRegExp(g).test(segs.join('/')); })) return false;
      return allowlistIsHonest(filePath, cwd);
    } catch (e) { if (cmdFatal(e)) throw e; return false; }
  }
  function isPlanMode(payload) {
    var m = payload && payload.permission_mode;
    return typeof m === 'string' && m.toLowerCase() === ah.cfg('command.eg_plan_mode');
  }
  // GH #981: a NEW handover-shaped file at a foreign plugin's path (edit_guard.foreign_handover_globs, e.g. .omc/handoffs/**) or a
  // HANDOVER*.md anywhere outside .anti-hall/handovers/** (edit_guard.handover_home_globs). Checked before the allowlist, which lets
  // .omc/** through. A row's owner plugin that is on keeps its own folder (an OMC team stage hand-off); an existing file stays editable.
  function foreignHandover(filePath, cwd) {
    if (!filePath || !cwd || !ah.settings.bool('edit_guard.foreign_handover_setting')) return false;
    var rel = toRelPath(filePath, cwd).split('/').map(foldSegment).join('/');
    var hits = function (g) { return globToRegExp(String(g).split('/').map(foldSegment).join('/')).test(rel); };
    if (ah.cfg('edit_guard.handover_home_globs').some(hits)) return false;
    // a shell standing inside .anti-hall sees its own handover folder without that prefix: judge the full path too
    rel = path.resolve(String(cwd), String(filePath)).split('/').map(foldSegment).join('/');
    if (ah.cfg('edit_guard.handover_home_globs').some(hits)) return false;
    rel = toRelPath(filePath, cwd).split('/').map(foldSegment).join('/');
    var rows = ah.cfg('edit_guard.foreign_handover_globs').filter(function (r) { return hits(r.glob); });
    if (rows.length === 0) return false;
    var sh = spawn.stateHome(), home = sh.unknown || sh.guarded ? '' : sh.ok, tag = ah.cfg('edit_guard.guard_name');
    // every matching row must be owned by a plugin that is on for the path to be left alone (a HANDOVER*.md has no owner)
    if (rows.every(function (r) { return r.owner !== '' && omcx.ownerEnabled(r.owner, home, String(cwd), tag); })) return false;
    var exists = false;
    try { exists = fs.existsSync(path.resolve(String(cwd), String(filePath))); } catch (e) { if (e.unsure) throw e; exists = true; }
    return !exists;
  }
  function editVerdict(filePath, cwd, payload) {
    var projectEditAllow = projectEditAllowOn();
    if (projectEditAllow && isEditAllowFileTarget(filePath, cwd)) return 'block-self-edit';
    if (foreignHandover(filePath, cwd)) return 'block-handover-foreign';
    if (isAllowed(filePath, cwd) && allowlistIsHonest(filePath, cwd)) return 'allow';
    var canon = canonicalUnderProjectRoot(filePath, cwd);
    if (canon && isAllowed(canon.filePath, canon.root) && allowlistIsHonest(canon.filePath, canon.root)) return 'allow';
    if (projectEditAllow && isProjectEditAllowed(filePath, cwd)) return 'allow';
    if (isHomeAllowed(filePath, cwd)) return 'allow';
    if (isHarnessPlanFile(filePath, cwd) && allowlistIsHonest(filePath, cwd)) return 'allow';
    if (isOwnScratchpadPath(filePath, payload) && allowlistIsHonest(filePath, cwd)) return 'allow';
    if ((isHandoverDoc(filePath) || isLegacyContinueHere(filePath, cwd)) && isWithinCwd(filePath, cwd) && allowlistIsHonest(filePath, cwd)) {
      if (!cwd) return 'allow';
      var alreadyExists = false;
      try { alreadyExists = fs.existsSync(path.resolve(String(cwd), String(filePath))); } catch (e) { if (e.unsure) throw e; alreadyExists = true; }
      return alreadyExists ? 'allow' : 'block-handover';
    }
    // a handover-shaped .md that resolves outside the project gets its own redirect (hooks/edit-guard.js, owner-reported 2026-10-08)
    if (isHandoverDoc(filePath) && cwd && !isWithinCwd(filePath, cwd) && !isPlanMode(payload)) return 'block-handover-outside';
    if (isPlanMode(payload) && !isLikelySource(filePath) && allowlistIsHonest(filePath, cwd)) return 'allow';
    return 'block';
  }
  function isNotesTarget(filePath, cwd, payload) {
    if (foreignHandover(filePath, cwd)) return false; // a Bash write of a new foreign-path handover is no notes write (GH #981)
    if (isAllowed(filePath, cwd) && allowlistIsHonest(filePath, cwd)) return true;
    var canon = canonicalUnderProjectRoot(filePath, cwd);
    if (canon && isAllowed(canon.filePath, canon.root) && allowlistIsHonest(canon.filePath, canon.root)) return true;
    if (isOwnScratchpadPath(filePath, payload) && allowlistIsHonest(filePath, cwd)) return true;
    if (isHarnessPlanFile(filePath, cwd) && allowlistIsHonest(filePath, cwd)) return true;
    return false;
  }
  function delegationReason(toolLabel, cwd, payload) {
    var HT = LIB['./lib/host-text.js'];
    var codexHost = HT.isCodex(payload);
    var SUB = codexHost ? HT.CODEX_SUBAGENT : ah.cfg('command.claude_subagent');
    var devswarmActive = LIB['./lib/devswarm-detect.js'].isDevswarmActive();
    var override = text.render(ah.cfg('command.msg_edit_override'), { skip: LIB['./lib/skip-cmd.js'].skipCommand('edit-guard') });
    var NOTES = codexHost ? text.render(ah.cfg('command.msg_edit_notes_codex'), { sub: SUB }) : ah.cfg('command.msg_edit_notes');
    var what = text.render(ah.cfg('command.msg_edit_what'), { who: devswarmActive ? ah.cfg('command.msg_edit_who_orch') : ah.cfg('command.msg_edit_who_coord') });
    var guard = ah.cfg('command.edit_guard_name');
    if (devswarmActive) {
      var childWorkspace = LIB['./lib/devswarm-role.js'].isChildWorkspace();
      var tierText = !childWorkspace && LIB['./lib/primary-tier.js'].primaryTierTextOn(null, cwd);
      return text.detailsMessage('block', guard, {
        what: what, why: ah.cfg('command.msg_edit_why_orch'),
        instead: text.render(ah.cfg(tierText ? 'command.msg_edit_instead_tier' : 'command.msg_edit_instead'), { sub: SUB }),
        allowed: NOTES, override: override,
      }, payload && payload.session_id);
    }
    return text.detailsMessage('block', guard, { what: what, why: ah.cfg('command.msg_edit_why'), instead: text.render(ah.cfg('command.msg_edit_instead'), { sub: SUB }), override: override }, payload && payload.session_id);
  }
  return { isNotesTarget: isNotesTarget, editVerdict: editVerdict, delegationReason: delegationReason, foreignHandover: foreignHandover };
})();

// ---------------------------------------------------------------------------------------------------------------------
// hooks/lib/shell-scan.js (the heredoc parser and the shell-interpreter verbs are the shared shellScan of lib/00-core.js (51-shell-scan))

var basename = shellScan.basename;
function tokenizeQuoted(segment) {
  return cmdMemo('tok:' + segment, function () { return tokenizeQuotedRaw(segment); });
}
// The native scanner (ahHost.shellTokenize) answers; the walk below is the reference it is tested against (scannersReference).
function tokenizeQuotedRaw(segment) { return ahHost.shellTokenize(segment); }
function tokenizeQuotedJs(segment, rawWords) {
  const tokens = [];
  let cur = []; let q = ''; let any = false; let start = 0;
  const str = segment;
  for (let i = 0; i < str.length; i++) {
    const c = str[i];
    if (!any) start = i;
    if (c === '\\' && q !== "'") {
      if (str[i + 1] === '\n') { i++; continue; }
      if (str[i + 1] === '\\') { cur.push('\\\\'); any = true; i++; continue; }
    }
    if (q) { if (c === q) { q = ''; } else cur.push(c); any = true; continue; }
    if (c === "'" || c === '"') { q = c; any = true; continue; }
    if (cmdWs(c)) { if (any) { tokens.push(rawWords ? str.slice(start, i) : cur.join('')); cur = []; any = false; } continue; }
    cur.push(c); any = true;
  }
  if (any) tokens.push(rawWords ? str.slice(start) : cur.join(''));
  return tokens;
}

function dequoteSegment(segment) {
  return tokenizeQuoted(segment).join(' ');
}

function extractSubstitutions(s) {
  return cmdMemo('sub:' + s, function () { return extractSubstitutionsRaw(s); });
}
function extractSubstitutionsRaw(s) { return ahHost.shellSubstitutions(s); }

function heredocBodiesIn(text) {
  const out = [];
  let q = '';
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (q) {
      if (c === '\\' && q === '"') { i++; continue; }
      if (c === q) q = '';
      continue;
    }
    if (c === '\\') { i++; continue; }
    if (c === "'" || c === '"') { q = c; continue; }
    if (c === '<' && text[i + 1] === '<') {
      const h = parseHeredocAt(text, i);
      if (h) {
        out.push(h.body);
        i = Math.max(i, (h.lineEnd !== undefined ? h.end : h.openerEnd) - 1);
      } else if (text[i + 2] === '<') {
        i += 2;
      }
    }
  }
  return out;
}

function segmentHeredocBodies(segments, text) {
  const all = heredocBodiesIn(String(text || ''));
  const per = [];
  let k = 0;
  for (const s of segments) {
    const n = heredocBodiesIn(String(s || '')).length;
    per.push(all.slice(k, k + n));
    k += n;
  }
  return per;
}

// ---------------------------------------------------------------------------------------------------------------------
// hooks/command-guard.js

// anchoredAntiHallStableLauncher(scriptFile) -> RegExp for one of the two
// version-independent ~/.anti-hall/bin/ stable launchers (hooks/lib/
// stable-launcher.js: devswarm.js, wake-watch.js). ROOT CAUSE (peer report,
// downstream-project Primary, 2026-09-26): anchoredAntiHallCli('scripts', 'devswarm',
// '\\b') above only exempts the PLUGIN-RELATIVE `.../scripts/devswarm.js`
// form. Since the devswarm.stableLauncher setting defaulted on (v0.109+),
// every hook-emitted directive (mailbox wake cron, Monitor re-arm command,
// DevSwarm comms override, Stop-gate drain/handover text) instead names the
// STABLE LAUNCHER path under ~/.anti-hall/bin/ — a form the old regex never
// recognized, so it fell through to the generic `node <file>.js`
// HEAVY_PATTERN and every Primary's cron tick / inline mesh command using
// the launcher was wrongly blocked.
//
// Now shared with git-guard.js via hooks/lib/stable-launcher.js (was a
// byte-for-byte duplicate in each file — see that module's own doc comment
// for the full anchoring rationale: which home-anchor forms are accepted,
// and why the anchoring stays as narrow as anchoredAntiHallCli above).
// hivectlSegmentHasHelpFlag(seg) -> true iff this SEGMENT's argv (tokenized the
// same quote-aware way as every other token scan in this file — tokenizeQuoted,
// shared with git-guard.js via ./lib/shell-scan.js) contains a bare `--help` or
// `-h` token. A read-only `--help`/`-h` invocation of a gated hivecontrol/devswarm
// subcommand (`hivecontrol workspace read-messages --help`, `... monitor -h`,
// `... message-child --help`) never touches the mailbox/mesh — it just prints
// usage and exits — so it is not the destructive-read / native-send action this
// guard exists to stop. Checked PER SEGMENT (splitSegments already isolates
// shell-chained commands: `;`, `&&`, `||`, `|`, newlines), so a smuggled
// `hivecontrol workspace message-child --help ; hivecontrol workspace
// message-child x` still blocks on its SECOND segment, which carries no
// --help/-h token of its own. Token-exact match only (`--help`/`-h` as their
// own argv word) — a token that merely CONTAINS "help" as a substring
// (`--help-me`, a file literally named `-h`) does not count, mirroring how a
// real arg parser distinguishes a flag from an arbitrary operand.
function hivectlSegmentHasHelpFlag(seg) {
  const tokens = tokenizeQuoted(seg);
  return tokens.some((t) => t === '--help' || t === '-h');
}

// detectHivectlDestructiveRead(command, depth) -> 'monitor' | 'read-messages' | null.
// Mirrors isHeavyCommand's matching discipline so DATA and CODE are separated the
// same way the heavy path does it: the per-segment regex test runs against the
// DEQUOTED segment — dequoteSegment(seg), the SHELL-EFFECTIVE argv text — so a
// quoted subcommand or verb (`hivecontrol workspace "monitor"`, `"hivecontrol"
// workspace monitor`, a mid-token split `mes"sage-par"ent`) matches IDENTICALLY
// to its unquoted form, because that is what the shell actually executes: quoting
// a bareword does not change argv. (FIXED P0: this previously ran against
// neutralizeQuotedContents(seg), which BLANKS quoted content instead of
// dequoting it — that made every quoted variant of a blocked subcommand
// invisible to the regex, a live-verified bypass of the single-consumer
// invariant.) Quoted DATA passed to an unrelated verb still safely ALLOWS:
// `grep 'hivecontrol workspace read-messages' f` / `echo "...monitor..."`
// dequote to `grep hivecontrol workspace read-messages f` / `echo ...monitor...`,
// but COMMAND-POSITION ANCHORING below reads the FIRST token as `grep`/`echo`,
// not `hivecontrol`, so they still do NOT match. `bash -c "..."`, `eval ...`,
// `$(...)` and backtick payloads ARE unwrapped and recursed (so a smuggled
// `bash -c "hivecontrol workspace read-messages"` / `$(hivecontrol workspace
// monitor)` STILL matches). `monitor` wins over `read-messages` when both
// appear, because monitor blocks unconditionally.
function detectHivectlDestructiveRead(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const d = typeof depth === 'number' ? depth : 0;
  let sawReadMessages = false;
  for (const seg of splitSegments(command)) {
    // COMMAND-POSITION ANCHORING: only treat `hivecontrol` as the destructive verb
    // when it is actually THIS segment's command verb (mirrors the heavy path's
    // effectiveVerb discipline — basename + wrapper/assignment skipping), not merely
    // a word that happens to appear somewhere in the args. This drops the
    // false-positive where unquoted data args are literally these words in order —
    // `grep hivecontrol workspace monitor docs/KB.md`, `echo hivecontrol workspace
    // monitor` — which have verb `grep`/`echo`, not `hivecontrol`, so they ALLOW.
    // Smuggling is UNAFFECTED: `bash -c "..."`, `$(...)`, backtick, `eval`, and
    // chained (`a && hivecontrol ...`) forms each put hivecontrol at verb position
    // inside a recursively-extracted payload / its own segment, and a path- or
    // flag-prefixed form (`/usr/bin/hivecontrol workspace monitor`,
    // `sudo hivecontrol ...`) still resolves to `hivecontrol` via effectiveVerb —
    // now checked against the DEQUOTED segment (effectiveVerb(dequoted)) so a
    // quoted verb (`"hivecontrol" workspace monitor`) anchors correctly too.
    //
    // ACCEPTED LIMITATION (drift-guard threat model, NOT an adversary defense):
    // dequoting only recovers quote-delimited obfuscation. Forms that only
    // synthesize the verb/subcommand via shell PARAMETER or COMMAND expansion are
    // still NOT caught — `mon${X:-itor}`, `mon$(printf itor)`. Catching those
    // would need a full shell-expansion simulation, which is out of scope: this
    // guard prevents ACCIDENTAL and quote-obfuscated destructive reads, not a
    // determined shell-expansion bypass. Tests document these as knowingly-allowed.
    for (const candidate of commandCandidateSegments(seg)) {
      const dequoted = dequoteSegment(candidate);
      if (T.devswarmVerbs.has(effectiveVerb(dequoted)) && !hivectlSegmentHasHelpFlag(candidate)) {
        if (T.hcMonitor.test(dequoted)) return 'monitor';
        if (T.hcReadMessages.test(dequoted)) sawReadMessages = true;
      }
    }
    if (d < T.maxDepth) {
      const payload = extractShellCPayload(seg);
      if (payload) {
        const inner = detectHivectlDestructiveRead(payload, d + 1);
        if (inner === 'monitor') return 'monitor';
        if (inner === 'read-messages') sawReadMessages = true;
      }
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload) {
        const inner = detectHivectlDestructiveRead(evalPayload, d + 1);
        if (inner === 'monitor') return 'monitor';
        if (inner === 'read-messages') sawReadMessages = true;
      }
      const splitPayload = extractEnvSplitPayload(seg);
      if (splitPayload) {
        const inner = detectHivectlDestructiveRead(splitPayload, d + 1);
        if (inner === 'monitor') return 'monitor';
        if (inner === 'read-messages') sawReadMessages = true;
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      const r = detectHivectlDestructiveRead(inner, d + 1);
      if (r === 'monitor') return 'monitor';
      if (r === 'read-messages') sawReadMessages = true;
    }
  }
  return sawReadMessages ? 'read-messages' : null;
}

// detectHivectlMessageSend(command, depth) -> 'message-child' | 'message-parent' | null.
// Mirrors detectHivectlDestructiveRead's matching discipline byte-for-byte: the
// per-segment regex test runs against the DEQUOTED segment — dequoteSegment(seg),
// the SHELL-EFFECTIVE argv text — so a quoted subcommand or verb
// (`hivecontrol workspace "message-parent"`, `"hivecontrol" workspace
// message-parent`, a mid-token split `mes"sage-par"ent`) matches IDENTICALLY to
// its unquoted form, because quoting a bareword does not change argv. (FIXED
// P0: this previously ran against neutralizeQuotedContents(seg), which BLANKS
// quoted content instead of dequoting it — a live-verified bypass of v0.58's
// mesh-only-messaging invariant, since the guard's own block reason echoes the
// blocked subcommand back, making "just quote it" the natural retry.) Quoted
// DATA passed to an unrelated verb still safely ALLOWS: `grep 'hivecontrol
// workspace message-parent' docs/KB.md` / `echo "...message-child..."` dequote
// to `grep hivecontrol workspace message-parent docs/KB.md` / `echo
// ...message-child...`, but COMMAND-POSITION ANCHORING below reads the FIRST
// token as `grep`/`echo`, not `hivecontrol`, so they still do NOT match.
// `bash -c "..."`, `eval ...`, `$(...)` and backtick payloads ARE unwrapped and
// recursed (a smuggled `bash -c "hivecontrol workspace message-parent ..."` /
// `$(hivecontrol workspace message-child ...)` STILL matches).
// COMMAND-POSITION ANCHORING via effectiveVerb(dequoted) === 'hivecontrol' (the
// same false-positive protection as the destructive-read detector, now also
// dequoted so a quoted verb anchors correctly). message-child is checked first
// (arbitrary tie-break; both matching one command is not a realistic shape) —
// MUST match ONLY its own literal subcommand, never `message-count`/`create`/
// `list`/`check-merge`/`merge`.
function detectHivectlMessageSend(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const d = typeof depth === 'number' ? depth : 0;
  for (const seg of splitSegments(command)) {
    for (const candidate of commandCandidateSegments(seg)) {
      const dequoted = dequoteSegment(candidate);
      if (T.devswarmVerbs.has(effectiveVerb(dequoted)) && !hivectlSegmentHasHelpFlag(candidate)) {
        if (T.hcMessageChild.test(dequoted)) return 'message-child';
        if (T.hcMessageParent.test(dequoted)) return 'message-parent';
      }
    }
    if (d < T.maxDepth) {
      const payload = extractShellCPayload(seg);
      if (payload) {
        const inner = detectHivectlMessageSend(payload, d + 1);
        if (inner) return inner;
      }
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload) {
        const inner = detectHivectlMessageSend(evalPayload, d + 1);
        if (inner) return inner;
      }
      const splitPayload = extractEnvSplitPayload(seg);
      if (splitPayload) {
        const inner = detectHivectlMessageSend(splitPayload, d + 1);
        if (inner) return inner;
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      const r = detectHivectlMessageSend(inner, d + 1);
      if (r) return r;
    }
  }
  return null;
}

// Host-command guard (#1106 B5): a generic matcher driven by the serving harness's [guards] lists (ah.harness.guards()). `rules` is that map:
// `cli_verbs` anchors a segment (the same effectiveVerb command-position rule as the DevSwarm detectors). The argv words AFTER the cli word are
// then matched in order: each entry of `destructive`, `focus_steal` and `consuming_read` is a phrase whose words must follow the cli word
// directly, separated only by flags (`orca --json orchestration check`), so words inside a message body or later arguments never match. An entry
// word starting with a dash is a flag that must be present (`--ack`). A consuming read holds unless a `consuming_read_safe_flags` flag is
// present, except an entry that itself names a flag, which holds whatever else is there. A flag counts only before a `--` separator, never as the
// value of a `value_flags` flag, and never as `--flag=false|0|no|off`. A real --help / -h option (same flag rules) never holds.
// An `interrupt` entry (a verb that cuts or steers another session's running turn, #1260) holds only when `opts.interruptAllowed()` is not
// true: the caller asks for the role lazily, after a hit, since resolving it may run a host lookup.
// A `typed_send` entry (text typed into another agent's chat, #1450) also returns `send`: the recipient and server its order names.
// Returns { kind: 'destructive' | 'focus_steal' | 'consuming_read' | 'interrupt' | 'typed_send', entry, flagged } or null. Unwraps bash -c, eval and substitutions like the others.
function hostGuardSplit(entry) {
  const words = String(entry).split(/\s+/).filter(Boolean);
  return { pos: words.filter((w) => w[0] !== '-'), flags: words.filter((w) => w[0] === '-') };
}
// The recipient and the paired server of a typed send, '' for what is not a plain word. `verbs`: how many free words are the verb itself.
function hostGuardSend(toks, verbs, valueFlags) {
  const toFlag = ah.cfg('command.hostcmd_typed_to_flag'), onFlag = ah.cfg('command.hostcmd_typed_server_flag');
  const plain = new RegExp(ah.cfg('command.hostcmd_typed_word_re'));
  let to = '', on = '', free = 0;
  for (let i = 0; i < toks.length; i++) {
    const t = toks[i];
    if (!hostGuardIsFlag(t)) { if (++free === verbs + 1 && to === '') to = t; continue; }
    const eq = t.indexOf('='), name = eq < 0 ? t : t.slice(0, eq);
    const v = eq >= 0 ? t.slice(eq + 1) : valueFlags.indexOf(name) >= 0 ? toks[++i] || '' : '';
    if (name === toFlag) to = v;
    if (name === onFlag && ah.cfg('command.hostcmd_typed_local').indexOf(v) < 0) on = v;
  }
  if (!plain.test(to)) to = '';
  else if (to.indexOf(':') < 0) to = ah.cfg('harness.mailbox_session_prefix') + to;
  return { to, on: plain.test(on) ? on : '' };
}
// Only a literal, top-level Orca invocation can claim the caller's mailbox. Never
// infer ownership for shell expansions, wrappers, remote environments or runs.
function ownOrcaCheck(command, cliName, toks, harness) {
  if (!harness || /[^a-zA-Z0-9_./:=,@'" \t-]/.test(command) || cliName !== ah.cfg('harness.own_mailbox_cli') || harness.name() !== cliName) return false;
  let terminal = null;
  for (let i = 0; i < toks.length; i++) {
    const word = toks[i];
    if (['orchestration', 'check', '--json', '--format', '--full', '--wait', '--unread'].includes(word)) continue;
    const eq = word.indexOf('=');
    const flag = eq < 0 ? word : word.slice(0, eq);
    if (!['--terminal', '--types', '--timeout-ms', '--retry-request'].includes(flag)) return false;
    const value = eq < 0 ? toks[++i] : word.slice(eq + 1);
    if (!value || value[0] === '-') return false;
    if (flag === '--terminal') {
      if (terminal !== null) return false;
      terminal = value;
    }
  }
  if (terminal === null || terminal === harness.envIdentity(ah.cfg('harness.field_terminal_handle'))) return true;
  const session = harness.envIdentity(ah.cfg('harness.field_session_id'));
  return !!session && terminal === ah.cfg('harness.mailbox_session_prefix') + session;
}

// The workspace a matched command names, written so it can be pasted into the command of its block ('' = it names none we can read).
function hostGuardArg(toks, own) {
  let v = '';
  toks.forEach((t, i) => own.arg_flags.forEach((f) => { if (t === f) v = toks[i + 1] || ''; else if (t.startsWith(f + '=')) v = t.slice(f.length + 1); }));
  if (!v || v[0] === '-' || /[$`'\n]/.test(v)) return '';
  for (const r of own.arg_map) v = v.replace(new RegExp(r[0]), r[1]);
  return new RegExp(own.arg_bare).test(v) ? v : "'" + v + "'";
}

// The mailbox a consuming read names (command.hostcmd_peek_target: the serving harness's flag and the shape of a value that needs no
// quoting), as the text the peek hint carries; '' when none is named, null when one is named but cannot be carried over.
function hostPeekTarget(toks, valueFlags) {
  return guarded(() => {
    const name = ah.harness.name(), rows = ah.cfg('command.hostcmd_peek_target');
    if (!name || !rows || typeof rows[name] !== 'object') return '';
    const own = rows[name];
    const v = hostGuardArg(toks, { arg_flags: [own.flag], arg_map: [], arg_bare: own.bare });
    if (v !== '' && v[0] !== "'") return own.format.replace('{value}', v);
    // the command names a mailbox but not in a shape that can be carried over (a variable, a value that needs quoting): the hint must not
    // fall back to the default inbox, which is a different mailbox than the one it asked for
    const named = toks.some((t) => t === own.flag || t.startsWith(own.flag + '='));
    return named ? null : '';
  });
}

function detectHostCommandGuard(command, rules, depth, harness, opts) {
  if (typeof command !== 'string' || !command.trim() || !rules || typeof rules !== 'object') return null;
  const cli = Array.isArray(rules.cli_verbs) ? rules.cli_verbs : [];
  if (!cli.length) return null;
  const guardedClis = cli.includes(ah.cfg('harness.own_mailbox_cli')) ? cli.concat(ah.cfg('harness.mailbox_cli_aliases')) : cli;
  const d = typeof depth === 'number' ? depth : 0;
  const list = (k) => (Array.isArray(rules[k]) ? rules[k] : []);
  const safe = list('consuming_read_safe_flags'), valueFlags = list('value_flags');
  let found = null;
  for (const seg of splitSegments(command)) {
    const all = tokenizeQuoted(seg);
    const parsed = effectiveVerbCandidates(all);
    if (parsed.overflow) return { kind: 'destructive', entry: '', flagged: true };
    for (const cand of parsed.cands) {
      if (cand.idx < all.length && guardedClis.indexOf(basename(all[cand.idx]).toLowerCase()) >= 0) {
        const toks = all.slice(cand.idx + 1);
        if (hostGuardHasFlag(toks, '--help', valueFlags) || hostGuardHasFlag(toks, '-h', valueFlags)) continue;
        for (const kind of ['destructive', 'focus_steal', 'consuming_read', 'interrupt', 'typed_send']) {
          for (const entry of list(kind)) {
            const m = hostGuardSplit(entry);
            if (!m.flags.length && !m.pos.length) continue;
            if (m.pos.length && !hostGuardPhrase(toks, m.pos, valueFlags)) continue;
            if (!m.flags.every((f) => hostGuardHasFlag(toks, f, valueFlags))) continue;
            if (kind === 'interrupt' && opts && typeof opts.interruptAllowed === 'function' && opts.interruptAllowed() === true) continue;
            if (kind === 'consuming_read' && !m.flags.length && safe.some((f) => hostGuardHasFlag(toks, f, valueFlags))) continue;
            if (kind === 'consuming_read' && entry === 'orchestration check' && d === 0 && cand.idx === 0
              && guarded(() => ownOrcaCheck(command, basename(all[0]), toks, harness))) continue;
            if (kind === 'typed_send') return { kind, entry, flagged: false, send: hostGuardSend(toks, m.pos.length, valueFlags) };
            const own = ah.cfg('command.hostcmd_entry_msgs')[entry];
            const hit = { kind, entry, flagged: m.flags.length > 0 };
            if (kind === 'consuming_read') hit.target = hostPeekTarget(toks, valueFlags);
            return own && own.arg_flags ? Object.assign(hit, { arg: hostGuardArg(toks, own) }) : hit;
          }
        }
      }
    }
    if (d < T.maxDepth) {
      for (const payload of [extractShellCPayload(seg), extractEvalPayload(seg), extractEnvSplitPayload(seg)]) {
        if (payload) { found = detectHostCommandGuard(payload, rules, d + 1, undefined, opts); if (found) return found; }
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) { found = detectHostCommandGuard(inner, rules, d + 1, undefined, opts); if (found) return found; }
  }
  return null;
}
// Test entry (engine conformance rows, host_seat.rs): wrapperOptionEnd on each row; `grammar`/`max`/`maxDepth` replace the shipped table for the call. No guard calls it.
function wrapperGrammarCases(args) {
  if (args.grammar) wgCache = { gen: ah.cfgGen(), g: { splitAppend: args.splitAppend || ah.cfg('shell.wrapper_split_append'), rows: new Map(Object.keys(args.grammar).map((n) => [n, args.grammar[n]])), max: args.max, maxDepth: args.maxDepth } };
  try { return args.rows.map((r) => wrapperOptionEnd(r.words, r.i, r.raws, r.wrappers, r.prefixes, r.stopAtSplit, r.denyOptional)); } finally { wgCache = { gen: -1, g: null }; }
}
function hostGuardCases(args) {
  cmdTables();
  const harness = { name: () => args.name, envIdentity: (field) => (args.identity || {})[field], role: () => args.role };
  return args.cmds.map((c) => detectHostCommandGuard(c, args.rules, 0, harness, hostGuardOpts(harness)));
}

// The role gate of the `interrupt` kind: true only when the serving harness resolves the caller to a role of command.hostcmd_interrupt_roles.
// Resolved once, on the first interrupt hit; an error or any other answer (a child, unresolved) refuses (fail closed).
function hostGuardOpts(harness) {
  let memo = null;
  return {
    interruptAllowed: () => {
      // An empty allowlist refuses every interrupt without starting a workspace lookup.
      // Role-dependent checks share the daemon's session and cwd cache (harness.lookup_cache_ttl_ms).
      if (memo === null) memo = !!guarded(() => {
        const roles = ah.cfg('command.hostcmd_interrupt_roles');
        return roles.length > 0 && roles.indexOf(harness.role()) >= 0;
      });
      return memo;
    },
  };
}

// ---- Tab close (build #1169, owner 2026-12-13; every word and limit: defaults/tab_close.toml) ----
// The host-command guard refuses `terminal close` to every agent. It lets ONE literal close of one handle through for the main session of a
// project, on one of two proofs (a name or a claim by the caller is neither):
//   (a) the tab is idle and this session opened it: logic/tab-open-record.js wrote {handle, title} for the session when the tab was
//       opened (a command by itself, its own JSON answer), the tab is still in the live tab list, no agent of that tab is working and
//       it printed nothing for tab_close.quiet_ms;
//   (b) the owner ordered it: the owner's recorded prompt of this session (ahHost.ownerPrompt: the owner-force consent record, same
//       window, session and harness process) holds a sentence with a closing word that is no question and no refusal and names the
//       handle, the recorded title or the live title (a title two live tabs carry names none).
// Not the main session (a subagent, a child, an unresolved role), no usable session, any form but one literal handle, or no proof: refused,
// with the one line that says what is missing. `env` is the seam of tabCloseCases (the test entry); the live one reads the real sources.
function tcSimpleWords(command) {
  const c = String(command).trim();
  if (c === '' || !new RegExp(ah.cfg('tab_close.simple_re')).test(c)) return null;
  return c.split(/\s+/);
}
// The handle of a command that is exactly one literal close of one handle, '' for any other command.
function tcCloseHandle(command) {
  const words = tcSimpleWords(command);
  if (words === null || !new RegExp(ah.cfg('tab_close.program_re')).test(basename(words[0]).toLowerCase())) return '';
  const hflag = ah.cfg('tab_close.handle_flag'), flags = ah.cfg('tab_close.allowed_flags'), verb = ah.cfg('tab_close.entry').split(' ');
  const rest = words.slice(1), pos = [], handles = [];
  for (let i = 0; i < rest.length; i++) {
    const w = rest[i];
    if (w === hflag) {
      if (i + 1 >= rest.length) return '';
      handles.push(rest[++i]);
    } else if (w.indexOf(hflag + '=') === 0) handles.push(w.slice(hflag.length + 1));
    else if (w.charAt(0) === '-') { if (flags.indexOf(w) < 0) return ''; } else pos.push(w);
  }
  if (pos.join(' ') !== verb.join(' ') || handles.length !== 1) return '';
  return new RegExp(ah.cfg('tab_close.handle_re')).test(handles[0]) ? handles[0] : '';
}
// The sentences of the owner's message that order a close: a closing word, no question, no refusal.
function tcOrderSentences(prompt) {
  const sentences = String(prompt).match(new RegExp(ah.cfg('tab_close.sentence_re'), 'g')) || [];
  const close = ah.cfg('tab_close.close_words').map(function (r) { return new RegExp(r, 'i'); });
  const qs = new RegExp(ah.cfg('tab_close.question_starts'), 'i'), qe = new RegExp(ah.cfg('tab_close.question_end')), neg = new RegExp(ah.cfg('tab_close.negations'), 'i');
  return sentences.filter(function (s) {
    return close.some(function (r) { return r.test(s); }) && !qs.test(s) && !qe.test(s) && !neg.test(s);
  });
}
// Whether one of the order sentences holds one of the names (whole word, case-insensitive; a name shorter than tab_close.title_min_chars never counts).
function tcNamed(sentences, names) {
  const min = ah.cfgNum('tab_close.title_min_chars');
  return names.some(function (n) {
    if (typeof n !== 'string' || n.trim().length < min) return false;
    const re = new RegExp('(?:^|[^A-Za-z0-9_-])' + n.trim().replace(/[.*+?^${}()|[\]\\\/-]/g, '\\$&') + '(?![A-Za-z0-9_-])', 'i');
    return sentences.some(function (s) { return re.test(s); });
  });
}
function tcRows(op) {
  let r = null;
  try { r = ah.harness.run(op, {}, { timeoutMs: ah.cfgNum('tab_close.op_timeout_ms') }); } catch (e) { r = null; }
  return r && r.ok && !r.truncated && Array.isArray(r.rows) ? r.rows : null;
}
// The one line that says why a close is refused (tab_close.msg_*), the handle filled in.
function tcLine(key, handle) {
  const msgs = {
    subagent: ah.cfg('tab_close.msg_why_subagent'), not_main: ah.cfg('tab_close.msg_why_not_main'), no_session: ah.cfg('tab_close.msg_why_no_session'),
    form: ah.cfg('tab_close.msg_why_form'), no_proof: ah.cfg('tab_close.msg_why_no_proof'), not_idle: ah.cfg('tab_close.msg_why_not_idle'),
    unknown: ah.cfg('tab_close.msg_why_unknown'), ambiguous: ah.cfg('tab_close.msg_why_ambiguous'),
  };
  return String(msgs[key]).split('{handle}').join(handle);
}
// null: the close may run. Else { why } (a key of tcLine) and the handle.
function tcVerdict(command, p, env) {
  if (env.subagent(p)) return { why: 'subagent', handle: '' };
  const raw = p && typeof p.session_id === 'string' ? p.session_id : '';
  if (raw === '' || !new RegExp(ah.cfg('tab_close.session_re')).test(raw)) return { why: 'no_session', handle: '' };
  const handle = tcCloseHandle(command);
  if (handle === '') return { why: 'form', handle: '' };
  // Ask for current role evidence only when the command could be allowed. Never authorize a close from a stale row.
  if (env.role() !== ah.cfg('harness.role_primary')) return { why: 'not_main', handle: '' };
  const rec = env.records(raw).filter(function (r) { return r && r.handle === handle; })[0];
  // (b) the owner's order
  let ambiguous = false;
  const prompt = env.prompt(raw), orders = typeof prompt === 'string' ? tcOrderSentences(prompt) : [];
  if (orders.length > 0) {
    if (tcNamed(orders, [handle, rec && rec.title])) return null;
    const rows = env.rows(ah.cfg('tab_close.op_terminal_list')), live = rows === null ? undefined : rows.filter(function (r) { return r && r.handle === handle; })[0];
    if (live !== undefined && typeof live.title === 'string' && tcNamed(orders, [live.title])) {
      const same = rows.filter(function (r) { return r && typeof r.title === 'string' && r.title.toLowerCase() === live.title.toLowerCase(); }).length;
      if (same === 1) return null;
      ambiguous = true;
    }
  }
  // (a) a tab this session opened, idle now
  if (rec === undefined) return { why: ambiguous ? 'ambiguous' : 'no_proof', handle: handle };
  const rows = env.rows(ah.cfg('tab_close.op_terminal_list')), agents = env.rows(ah.cfg('tab_close.op_agent_list'));
  const row = rows === null ? undefined : rows.filter(function (r) { return r && r.handle === handle; })[0];
  if (row === undefined || agents === null || typeof row.tab_id !== 'string' || row.tab_id === '' || typeof row.last_output_at !== 'number') return { why: 'unknown', handle: handle };
  const busy = ah.cfg('tab_close.busy_states'), prefix = row.tab_id + ah.cfg('tab_close.pane_sep');
  if (agents.some(function (a) { return a && typeof a.pane_key === 'string' && a.pane_key.indexOf(prefix) === 0 && busy.indexOf(a.state) >= 0; })) return { why: 'not_idle', handle: handle };
  if (env.now() - row.last_output_at < ah.cfgNum('tab_close.quiet_ms')) return { why: 'not_idle', handle: handle };
  return null;
}
// The open records of one session (the file tab-open-record.js keeps), the ones inside tab_close.record_ttl_ms.
function tcReadRecords(session) {
  const home = spawn.osHome();
  if (home === null) return [];
  const txt = ah.fs.readText(home + '/' + tcRecordRel(session), ah.cfgNum('script.read_max_bytes'));
  if (txt === null) return [];
  const r = jx.parse(txt);
  if (r.unsure || r.invalid || !Array.isArray(r.v)) return [];
  const now = ah.clock.now(), ttl = ah.cfgNum('tab_close.record_ttl_ms');
  return r.v.filter(function (e) { return e && typeof e.handle === 'string' && typeof e.at === 'number' && now - e.at <= ttl; });
}
function tcRecordRel(session) {
  return ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + ah.cfg('tab_close.record_dir') + '/' + session.slice(0, ah.cfgNum('tab_close.session_chars')) + '.json';
}
function tcLiveEnv(harness) {
  return {
    subagent: function (p) { return LIB['./coordinator-detect.js'].isSubagentByPayload(p); },
    role: function () { return guarded(function () { return harness.role(); }); },
    records: tcReadRecords,
    prompt: function (session) {
      try { return JSON.parse(ahHost.ownerPrompt(session)); } catch (e) { return null; }
    },
    rows: tcRows,
    now: function () { return ah.clock.now(); },
  };
}
// Test entry (host_seat.rs rows): each case {command, payload, role, subagent, prompt, records, terminals, agents, now} through tcVerdict with stubbed sources.
function tabCloseCases(args) {
  cmdTables();
  return args.cases.map(function (c) {
    const env = {
      subagent: function () { return c.subagent === true; },
      role: function () { return c.role; },
      records: function () { return c.records || []; },
      prompt: function () { return c.prompt === undefined ? null : c.prompt; },
      rows: function (op) { return op === ah.cfg('tab_close.op_terminal_list') ? (c.terminals === undefined ? null : c.terminals) : (c.agents === undefined ? null : c.agents); },
      now: function () { return c.now; },
    };
    const v = tcVerdict(c.command, c.payload, env);
    return v === null ? null : { why: v.why, line: tcLine(v.why, v.handle) };
  });
}

// The order of a refused typed send: the mail command with the recipient filled in.
function hostGuardMailOrder(send) {
  const on = send.on === '' ? '' : ah.cfg('command.hostcmd_typed_on').replace('{server}', () => send.on);
  return ah.cfg('command.msg_hostcmd_typed_instead').replace('{to}', () => send.to || ah.cfg('command.hostcmd_typed_to')).replace('{on}', () => on);
}

// The safe form of a consumed read on the serving host (command.hostcmd_peek_hint), its wait bound read from the harness op's own default
// (command.hostcmd_peek_timeout): null when this host has none, or the bound cannot be read.
function hostPeekHint(target) {
  return guarded(() => {
    const name = ah.harness.name(), hints = ah.cfg('command.hostcmd_peek_hint');
    if (!name || typeof hints[name] !== 'string') return null;
    const src = ah.cfg('command.hostcmd_peek_timeout'), ms = ah.harness.opDefault(src.op, src.arg);
    if (ms === null) return null;
    if (target === null) { // a mailbox was named that the hint cannot restate: generic guidance that keeps it
      const gen = ah.cfg('command.hostcmd_peek_hint_named'), own = ah.cfg('command.hostcmd_peek_target')[name];
      return typeof gen[name] === 'string' && own ? gen[name].replace('{flag}', () => own.flag).replace('{timeout_ms}', ms) : null;
    }
    return hints[name].replace('{target}', () => target || '').replace('{timeout_ms}', ms);
  }) || null;
}

function buildHostCommandReason(hit) {
  const peek = hit.kind === 'consuming_read' ? hostPeekHint(hit.target) : null;
  const consumingInstead = peek === null ? ah.cfg('command.msg_hostcmd_consuming_instead') : ah.cfg('command.msg_hostcmd_consuming_instead_peek').replace('{peek}', peek);
  const flaggedInstead = peek === null ? ah.cfg('command.msg_hostcmd_flagged_instead') : ah.cfg('command.msg_hostcmd_flagged_instead_peek').replace('{peek}', peek);
  const t = hit.kind === 'consuming_read'
    ? [ah.cfg('command.msg_hostcmd_consuming_what'), ah.cfg('command.msg_hostcmd_consuming_why'), hit.flagged ? flaggedInstead : consumingInstead]
    : hit.kind === 'destructive'
      ? [ah.cfg('command.msg_hostcmd_destructive_what'), ah.cfg('command.msg_hostcmd_destructive_why'), ah.cfg('command.msg_hostcmd_destructive_instead')]
      : hit.kind === 'interrupt'
        ? [ah.cfg('command.msg_hostcmd_interrupt_what'), ah.cfg('command.msg_hostcmd_interrupt_why'), ah.cfg('command.msg_hostcmd_interrupt_instead')]
        : hit.kind === 'typed_send'
          ? [ah.cfg('command.msg_hostcmd_typed_what'), ah.cfg('command.msg_hostcmd_typed_why'), '']
          : [ah.cfg('command.msg_hostcmd_focus_what'), ah.cfg('command.msg_hostcmd_focus_why'), ah.cfg('command.msg_hostcmd_focus_instead')];
  const own = hit.kind === 'destructive' ? ah.cfg('command.hostcmd_entry_msgs')[hit.entry] : undefined;
  if (own && typeof own === 'object') { t[0] = own.what || t[0]; t[1] = own.why || t[1]; t[2] = own.arg_flags && !hit.arg ? own.instead_none : own.instead ? own.instead.split('{arg}').join(hit.arg || '') : t[2]; }
  // the mail command stands on its own line: the message form moves a long action into the details file
  const order = hit.kind === 'typed_send' ? '\n' + hostGuardMailOrder(hit.send) : '';
  return bm().blockMessage({
    guard: ah.cfg('command.hostcmd_guard'),
    what: t[0].replace('{cmd}', hit.entry),
    why: t[1],
    instead: t[2],
    override: ah.cfg('command.msg_hostcmd_override'),
  }) + order;
}

function mailboxTouchInSegment(dequoted) {
  if (T.mbMailbox.test(dequoted)) return true;
  if (T.mbInbox.test(dequoted) && T.ackFlag.test(dequoted)) return true;
  if (T.mbMesh.test(dequoted) && !T.meshSafe.test(dequoted)) return true;
  if (T.mbRoster.test(dequoted) && T.rosterAck.test(dequoted)) return true;
  return false;
}

function detectSubagentMailboxTouch(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return false;
  const d = typeof depth === 'number' ? depth : 0;
  for (const seg of splitSegments(command)) {
    const dequoted = dequoteSegment(seg);
    if (mailboxTouchInSegment(dequoted)) return true;
    if (d < T.maxDepth) {
      const payload = extractShellCPayload(seg);
      if (payload && detectSubagentMailboxTouch(payload, d + 1)) return true;
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload && detectSubagentMailboxTouch(evalPayload, d + 1)) return true;
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      if (detectSubagentMailboxTouch(inner, d + 1)) return true;
    }
  }
  return false;
}
function buildSubagentMailboxReason() {
  return bm().blockMessage({
    guard: ah.cfg('command.msg_mailbox_guard'),
    what: ah.cfg('command.msg_mailbox_what'),
    why: ah.cfg('command.msg_mailbox_why'),
    instead: ah.cfg('command.msg_mailbox_instead'),
    allowed: ah.cfg('command.msg_mailbox_allowed'),
    override: ah.cfg('command.msg_mailbox_override'),
  });
}

function mutatingGitStashInSegment(seg) {
  if (effectiveVerb(seg) !== 'git') return null;
  const tokens = tokenizeQuoted(seg);
  let idx = 0;
  while (idx < tokens.length && basename(tokens[idx]).toLowerCase() !== 'git') idx++;
  if (idx >= tokens.length) return null;
  idx++; // skip the `git` token itself
  // Walk git's own GLOBAL options (before the subcommand) — `-C <path>`,
  // `--git-dir[=path]`, `-c <key>=<val>`, flag-only globals (`--no-pager`,
  // `--bare`, ...). Any unrecognized `-`-prefixed token is consumed as a
  // single (flag-only) token — a global option this file does not know about
  // can only cause a FALSE NEGATIVE here (miss a stash call), never a false
  // positive, which is the safe failure direction for a blocking guard.
  while (idx < tokens.length) {
    const tok = tokens[idx];
    if (tok === '--') { idx++; break; }
    if (!tok.startsWith('-')) break;
    if (RX25.test(tok)) { idx++; continue; }
    if (T.stashGlobalValue.has(tok)) {
      idx++;
      if (idx < tokens.length) idx++;
      continue;
    }
    idx++;
  }
  if (idx >= tokens.length || tokens[idx].toLowerCase() !== 'stash') return null;
  idx++; // skip the `stash` token itself
  // Walk `stash`'s own flags. A flag-only form (no subcommand word at all)
  // is git's own `push` shorthand — see T.stashPushValue / the header
  // comment's item 1.
  while (idx < tokens.length) {
    const tok = tokens[idx];
    if (!tok.startsWith('-')) break;
    if (RX26.test(tok)) { idx++; continue; }
    if (T.stashPushValue.has(tok)) {
      idx++;
      if (idx < tokens.length) idx++;
      continue;
    }
    idx++;
  }
  if (idx >= tokens.length) return 'push';
  const sub = tokens[idx].toLowerCase();
  if (T.stashReadSubs.has(sub)) return null;
  return T.stashMutatingSubs.has(sub) ? sub : null;
}
function detectMutatingGitStash(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const d = typeof depth === 'number' ? depth : 0;
  for (const seg of splitSegments(command)) {
    const hit = mutatingGitStashInSegment(seg);
    if (hit) return hit;
    if (d < T.maxDepth) {
      const shellCPayload = extractShellCPayload(seg);
      if (shellCPayload) {
        const r = detectMutatingGitStash(shellCPayload, d + 1);
        if (r) return r;
      }
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload) {
        const r = detectMutatingGitStash(evalPayload, d + 1);
        if (r) return r;
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      const r = detectMutatingGitStash(inner, d + 1);
      if (r) return r;
    }
  }
  return null;
}
// findGitToplevelForStashGuard used to live here as its own PURE fs walk-up
// (no git spawn) — Phase 2 mesh redesign, B3: retired in favor of the one
// canonical resolver (companion/lib/identity.js's resolveContext), which is
// the same zero-spawn-first walk. `ctx.toplevel`, not `worktreeRoot`, is the
// right field here: a stash acts on the nearest repo actually checked out at
// cwd (a submodule included), not its superproject.
// hasProtectedStashesMarker(cwd) -> bool. The repo opts INTO stash protection
// by creating `.anti-hall/protected-stashes` at its git toplevel (any
// content, existence-only check) — this marker (or the ANTIHALL_STASH_GUARD=1
// env opt-in, see the call site) is how a repo/operator ARMS the guard; a
// repo that has never heard of it stays fully unaffected (R2 Critic P1 —
// "no unconditional default block in a public plugin").
function hasProtectedStashesMarker(cwd) {
  try {
    const top = require('../companion/lib/identity.js').resolveContext(cwd || process.cwd(), { missingPath: 'ancestor' }).toplevel;
    if (!top) return false;
    fs.statSync(path.join(top, ah.cfg('command.stash_marker_rel')));
    return true;
  } catch (_) {
    return false;
  }
}
// buildGitStashReason(sub, subagent) -> closed-vocabulary block reason (NEVER
// reflects command/stdin text). `sub` is drawn from a fixed, code-defined set
// (see mutatingGitStashInSegment), never raw input.
function buildGitStashReason(sub, subagent) {
  const scope = ah.cfg(subagent ? 'command.msg_stash_scope_subagent' : 'command.msg_stash_scope_armed');
  return bm().blockMessage({
    guard: ah.cfg('command.stash_guard'),
    what: text.render(ah.cfg('command.msg_stash_what'), { sub, scope }),
    why: ah.cfg('command.msg_stash_why'),
    instead: ah.cfg('command.msg_stash_instead'),
    allowed: ah.cfg('command.msg_stash_allowed'),
  });
}

// buildDevswarmSendReason(kind) -> closed-vocabulary block reason (NEVER reflects
// command/stdin text — injection hygiene). Redirects to the mesh CLI verbs from
// PLAN.md's CLI VERB CONTRACT: `send --to-primary|--to <meshId>` to direct-
// message, `heartbeat <id> --summary "<text>"` to report status.
function buildDevswarmSendReason(kind) {
  return bm().blockMessage({
    guard: ah.cfg('command.msg_send_guard'),
    what: text.render(ah.cfg('command.msg_send_what'), { kind }),
    why: ah.cfg('command.msg_send_why'),
    instead: ah.cfg('command.msg_send_instead'),
    override: ah.cfg('command.msg_send_override'),
  });
}

// detectProtectedFileRead(command, home, cwd, depth) -> 'deny-inbox' | 'deny-store' | null.
// Parallels detectHivectlDestructiveRead: the SAME effectiveVerb command-position
// anchoring (computed on the RAW segment, as effectiveVerb always does), and the
// SAME recursion into bash -c / eval / $()/backtick payloads. For a read verb, its
// path args are recovered via tokenizeQuoted (quote delimiters stripped, content
// kept — so a bare, double-quoted, OR single-quoted path all yield the identical
// path string) and classified via the shared devswarm-inbox-paths module; the
// FIRST arg resolving to a deny path wins.
//   - This does NOT over-block quoted DATA: `echo "…/inbox/x"` never reaches here
//     because echo is not a read verb. For grep/sed/awk (T.patternFirstVerbs), the
//     first non-flag operand is the PATTERN/script and is SKIPPED — never
//     classified — regardless of quoting or content, so `grep 'inbox' docs/KB.md`
//     and even `grep '<the literal inbox path>' docs/KB.md` stay ALLOW; only a
//     trailing FILE operand (e.g. `grep pattern <realInboxPath>`) can classify deny.
// Fully fail-open: any throw / unavailable classifier -> null (never block).
function detectProtectedFileRead(command, home, cwd, depth) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const d = typeof depth === 'number' ? depth : 0;
  let classify;
  try {
    classify = require('./lib/devswarm-inbox-paths.js').classifyDevswarmPath;
  } catch (_) {
    return null; // classifier unavailable -> fail-open
  }
  for (const seg of splitSegments(command)) {
    const verb = effectiveVerb(seg);
    if (verb && T.fileReadVerbs.has(verb)) {
      const tokens = tokenizeQuoted(seg);
      let idx = 0;
      while (idx < tokens.length && basename(tokens[idx]).toLowerCase() !== verb) idx++;
      idx++; // skip the verb token itself
      // grep/sed/awk: the first non-flag operand is a PATTERN/script, not a path —
      // skip it once before classifying any further operands as files.
      let skipNextOperand = T.patternFirstVerbs.has(verb);
      for (; idx < tokens.length; idx++) {
        const tok = tokens[idx];
        if (!tok || tok.startsWith('-')) continue; // skip flags / empties
        if (skipNextOperand) { skipNextOperand = false; continue; }
        let v = 'allow';
        try { v = classify(tok, home, cwd); } catch (_) { v = 'allow'; }
        if (v === 'deny-inbox' || v === 'deny-store') return v;
      }
    }
    if (d < T.maxDepth) {
      const payload = extractShellCPayload(seg);
      if (payload) {
        const inner = detectProtectedFileRead(payload, home, cwd, d + 1);
        if (inner) return inner;
      }
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload) {
        const inner = detectProtectedFileRead(evalPayload, home, cwd, d + 1);
        if (inner) return inner;
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      const r = detectProtectedFileRead(inner, home, cwd, d + 1);
      if (r) return r;
    }
  }
  return null;
}

// buildRawFileReadReason(kind) -> closed-vocabulary block reason for a raw shell
// read (cat/head/…) of the inbox/store. Uses the ACCURATE harm model (cursor
// desync + store-layering violation — NOT "drains the queue", which is false for
// the append-only inbox). NEVER echoes the path (injection hygiene).
function buildRawFileReadReason(kind) {
  // a raw store file needs the store module's presence check, which the engine does not make (classifyDevswarmPath defers it)
  return bm().blockMessage({
    guard: ah.cfg('command.msg_rawread_inbox_guard'),
    what: ah.cfg('command.msg_rawread_inbox_what'),
    why: ah.cfg('command.msg_rawread_inbox_why'),
    instead: ah.cfg('command.msg_rawread_inbox_instead'),
    override: ah.cfg('command.msg_rawread_override'),
  });
}

// buildDevswarmReason(kind, env) -> closed-vocabulary block reason. NEVER reflects
// command/stdin text (injection hygiene). Names ANTIHALL_DEVSWARM_INBOX_CMD (the
// var, not its value) as the read path when configured; always includes the
// do-not-delegate line, the wrapper redirect (`devswarm.js inbox pull`/`read`), and
// the DISABLE_ANTIHALL_DEVSWARM=1 kill-switch; for read-messages, states that
// message-count reflects the NATIVE queue only (a 0 there does NOT mean no pending
// messages under a durable inbox). References no wrapper/CLI that does not exist.
function buildDevswarmReason(kind, env) {
  let inboxCmd;
  try { inboxCmd = require('./lib/settings.js').getWithEnv('devswarm', 'inboxCmd', ''); }
  catch (e) { if (cmdFatal(e)) throw e; inboxCmd = process.env[ah.cfg('command.inbox_cmd_setting').env]; }
  const hasInboxCmd = typeof inboxCmd === 'string' && inboxCmd.trim() !== '';
  const instead = (hasInboxCmd ? ah.cfg('command.msg_dsread_inbox_cmd_prefix') : '') + ah.cfg('command.msg_dsread_instead');
  const override = ah.cfg('command.msg_dsread_override');
  if (kind === 'monitor') {
    return bm().blockMessage({
      guard: ah.cfg('command.dsread_guard'),
      what: ah.cfg('command.msg_dsread_monitor_what'),
      why: ah.cfg('command.msg_dsread_monitor_why'),
      instead,
      override,
    });
  }
  return bm().blockMessage({
    guard: ah.cfg('command.dsread_guard'),
    what: ah.cfg('command.msg_dsread_rm_what'),
    why: ah.cfg('command.msg_dsread_rm_why'),
    instead,
    allowed: ah.cfg('command.msg_dsread_rm_allowed'),
    override,
  });
}

// Heredoc handling (opener kept, body skipped) fixes the confirmed root cause
// of P2 fp dd88d2a72562/b183a9f1bbd5: without heredoc awareness, a heredoc
// BODY's own newlines are ordinary segment-split points (see the `\n` case
// below), so a message body written as `devswarm.js send ... <<'EOF' ... EOF`
// gets each body LINE parsed as its own command segment. A body line that
// happens to START with a heavy word ("make progress on X") then has
// effectiveVerb === 'make' (a HEAVY_VERB) and is misclassified as an executed
// command, not prose. The fix: keep the heredoc OPENER text (e.g. `<<'EOF'`)
// in the invoking segment so that command's own verb is still classified
// normally, but SKIP the heredoc BODY entirely — it is DATA, never re-parsed
// as segments/commands. HEREDOC_RE/parseHeredocAt live in ./lib/shell-scan.js
// (shared with git-guard.js — see that file's SCOPE DISCIPLINE note for why
// only the low-level heredoc-construct parser is shared, not segmentation
// itself).

// Split a full command line into logical segments on the shell operators
// ; && || | (and newlines), honoring single/double quotes so an operator inside
// a quoted string does not create a spurious segment. Mirrors git-guard.js's
// splitter (kept self-contained — hooks are standalone scripts). This is what
// makes per-segment heuristics work: `cd app && npm test` is two segments, and
// `npm test` is correctly seen as heavy even though the FIRST verb is `cd`.
// splitSegmentsDetailed(cmd) -> { segments, delims }. Same single scan as
// splitSegments (below, now a thin wrapper around this) — NOT a second
// parser: it is the identical character-by-character walk, only additionally
// recording WHICH delimiter terminated each segment (delims[i] is what
// followed segments[i] — '|', '&&', '||', ';', '&', '\n', 'heredoc', 'group',
// 'subst', or 'end'). The narrow-allow bounded-verification check (below)
// needs this to tell a real `<check> | tail` PIPE from a merely-adjacent
// `<check> ; tail` sequence, which splitSegments' plain string array cannot
// distinguish. segments/delims stay 1:1 and in the same order splitSegments
// has always produced.
function splitSegmentsDetailed(cmd) {
  return cmdMemo('split:' + cmd, function () { return splitSegmentsDetailedRaw(cmd); });
}
function splitSegmentsDetailedRaw(cmd) {
  const r = ahHost.shellSplit(cmd);
  return { segments: r[0], delims: r[1] };
}

// Split a full command line into logical segments on the shell operators
// ; && || | (and newlines), honoring single/double quotes so an operator inside
// a quoted string does not create a spurious segment. Mirrors git-guard.js's
// splitter (kept self-contained — hooks are standalone scripts). This is what
// makes per-segment heuristics work: `cd app && npm test` is two segments, and
// `npm test` is correctly seen as heavy even though the FIRST verb is `cd`.
function splitSegments(cmd) {
  return splitSegmentsDetailed(cmd).segments;
}

// The differential entries of the native shell scanners (ah-engine/src/script/host_shell.rs): for each command, its split, the words
// of every segment and the substitutions of the command and of every substitution found, once through the reference walks above
// (scannersReference) and once through the host functions (scannersNative). The engine tests require the two to be identical.
function scannersWith(cmds, fns) {
  return cmds.map(function (cmd) {
    const sp = fns.split(cmd);
    const subs = []; const queue = [cmd];
    for (let k = 0; k < queue.length && k < 64; k++) { const f = fns.subs(queue[k]); subs.push(f); for (const x of f) queue.push(x); }
    return { segments: sp.segments, delims: sp.delims, tokens: sp.segments.map(fns.tok), subs: subs };
  });
}
function scannersReference(args) { return scannersWith(args.cmds, { split: splitSegmentsDetailedJs, subs: extractSubstitutionsJs, tok: function (s) { return tokenizeQuotedJs(s); } }); }
function scannersNative(args) { return scannersWith(args.cmds, { split: splitSegmentsDetailedRaw, subs: extractSubstitutionsRaw, tok: tokenizeQuotedRaw }); }

// basename() is imported from ./lib/shell-scan.js (shared with git-guard.js).

// Find the effective command verb of one segment: skip leading VAR=value
// assignment prefixes and wrapper words (command/builtin/exec/sudo/env/...).
// Returns the lowercased cross-platform basename of the verb, or '' if none.
function effectiveVerb(segment) {
  return cmdMemo('verb:' + segment, function () { return effectiveVerbRaw(segment); });
}
function effectiveVerbRaw(segment) {
  const tokens = tokenizeQuoted(segment);
  const idx = effectiveVerbIndex(tokens);
  return idx < tokens.length ? basename(tokens[idx]).toLowerCase() : '';
}
function effectiveVerbCandidates(tokens, raws) {
  const parsed = wrapperCommands(tokens, 0, Array.from(T.wrappers), null, raws, true);
  if (parsed.overflow && S) S.wrapperOverflow = true;
  return parsed;
}
// Callers that need one verb use the first reading. Deny classifiers walk every reading below.
function effectiveVerbIndex(tokens) {
  const parsed = effectiveVerbCandidates(tokens);
  return parsed.cands.length ? parsed.cands[0].idx : tokens.length;
}
// Preserve each shell word as written so candidate suffixes keep quoted arguments as data.
function commandWrapperWords(segment) {
  return { words: tokenizeQuoted(segment), raws: tokenizeQuotedJs(segment, true) };
}
function commandWrapperCandidates(segment) {
  return cmdMemo('wrap:' + segment, function () {
    const t = commandWrapperWords(segment);
    return { parsed: effectiveVerbCandidates(t.words, t.raws), tokens: t };
  });
}

// Each possible command retains the raw spelling of its argv, including quoted data.
function commandCandidateSegments(segment) {
  const wrapped = commandWrapperCandidates(segment.replace(T.controlPrefix, ''));
  return wrapped.parsed.cands.map(function (cand) { return wrapped.tokens.raws.slice(cand.idx).join(' '); }).filter(Boolean);
}

// Neutralize the CONTENTS of single- and double-quoted string literals in a
// segment, replacing each quoted char with a space so a HEAVY_PATTERN cannot
// match text that is merely a quoted DATA argument (e.g. `echo "npm run build"`).
// The quote delimiters themselves are also turned into spaces; unquoted text is
// left intact so a real unquoted `npm run build` still matches. This is used FOR
// THE PATTERN TEST ONLY — the effective-verb check and the $(...)/backtick/`-c`/
// `eval` extraction all run against the ORIGINAL segment, so command
// substitutions and shell payloads are still extracted and recursed BEFORE this
// neutralization can affect anything (extraction order preserved).
function neutralizeQuotedContents(segment) {
  return cmdMemo('neut:' + segment, function () { return neutralizeQuotedContentsRaw(segment); });
}
function neutralizeQuotedContentsRaw(segment) {
  let out = [];
  let i = 0;
  const n = segment.length;
  let inSingle = false;
  let inDouble = false;
  while (i < n) {
    const c = segment[i];
    const c2 = i + 1 < n ? segment[i + 1] : '';
    if (inSingle) { out.push(' '); if (c === "'") inSingle = false; i++; continue; }
    if (inDouble) {
      if (c === '\\' && c2) { out.push('  '); i += 2; continue; }
      out.push(' '); if (c === '"') inDouble = false; i++; continue;
    }
    // Outside quotes, `\x` is a literal x (no quote state change) — keep it.
    if (c === '\\' && c2) { out.push(c + c2); i += 2; continue; }
    if (c === "'") { inSingle = true; out.push(' '); i++; continue; }
    if (c === '"') { inDouble = true; out.push(' '); i++; continue; }
    out.push(c); i++;
  }
  return out.join('');
}

// blankPatternArgument(text, verb): for a grep/sed/awk (T.patternFirstVerbs)
// segment, its FIRST non-flag operand is a search PATTERN/script — DATA, not
// a command — so blank it (replace with spaces, preserving length/offsets)
// before running T.heavyPatterns against the text. Fixes P2 fp b183a9f1bbd5:
// `git show <ref>:<path> | grep deploy` was misread as an executed "deploy"
// command because the pattern argument's own text was scanned like command
// text. Mirrors detectProtectedFileRead's skipNextOperand discipline (best-
// effort: does not special-case a SEPARATED flag value, e.g. `-A 5`, where
// the numeric operand would itself be (wrongly) treated as the pattern and
// blanked instead — same accepted limitation as the existing skipNextOperand
// logic above, not a new gap). Only ever narrows what is blanked (i.e. only
// ever ALLOWS more), never widens a block.
function blankPatternArgument(text, verb) {
  if (!verb || !T.patternFirstVerbs.has(verb)) return text;
  const tokenRe = /\S+/g;
  let m;
  let foundVerb = false;
  while ((m = tokenRe.exec(text))) {
    const tok = m[0];
    if (!foundVerb) {
      if (basename(tok).toLowerCase() === verb) foundVerb = true;
      continue;
    }
    if (tok.startsWith('-')) continue; // flag: skip, keep scanning for the pattern
    // First non-flag operand after the verb is the PATTERN/script -> blank it.
    const start = m.index;
    const end = start + tok.length;
    return text.slice(0, start) + ' '.repeat(tok.length) + text.slice(end);
  }
  return text;
}

function isSafeNodeEvalPayload(payload) {
  if (!payload) return false;
  // a quoted key with a character no method name has (`j["git-guard"]`) cannot reach an fs or process API: it is data access
  const scanned = payload.replace(T.nodeSafeBracket, '[]');
  for (const re of T.nodeEvalDeny) if (re.test(scanned)) return false;
  T.nodeFsCall.lastIndex = 0;
  let m;
  while ((m = T.nodeFsCall.exec(payload))) {
    if (!T.nodeFsRead.has(m[1])) return false;
  }
  return true;
}

function isSafeNodeEval(segment) {
  if (effectiveVerb(segment) !== 'node') return false;
  const tokens = tokenizeQuoted(segment);
  for (let i = 0; i < tokens.length; i++) {
    if (T.nodeEvalFlags.has(tokens[i])) {
      const payload = i + 1 < tokens.length ? tokens[i + 1] : '';
      return isSafeNodeEvalPayload(payload);
    }
  }
  return false;
}

// isNodeDashEInvocation(segment) -> true iff this segment is a `node -e`/
// `node --eval` invocation (regardless of payload safety). Root-cause fix:
// `node` is NOT in T.heavyVerbs and `node -e "..."` never matches the
// `\bnode\s+\S+\.(?:js|mjs|cjs)\b` HEAVY_PATTERN (there is no script FILE
// argument), so isSafeNodeEval()/isSafeNodeEvalPayload() above were
// previously dead code as far as isHeavySegment's BLOCK decision goes —
// an unsafe `-e` payload never got flagged heavy in the first place,
// regardless of what isSafeNodeEval returned. isHeavySegment now calls this
// after the isSafeNodeEval(segment) exemption check, so: safe payload ->
// exempted (returns false further up); unsafe/unknown payload -> this
// returns true -> BLOCKED.
function isNodeDashEInvocation(segment) {
  if (effectiveVerb(segment) !== 'node') return false;
  const tokens = tokenizeQuoted(segment);
  for (let i = 0; i < tokens.length; i++) {
    if (T.nodeEvalFlags.has(tokens[i])) return true;
  }
  return false;
}

// gitSubcommandIndex(tokens, gitIdx) -> index of the REAL git subcommand
// token (push/fetch/status/...), skipping any global options between `git`
// and the subcommand. Returns -1 if none is found. A value-taking global
// option (`-c`, `-C`, ...) consumes one extra token UNLESS its value is
// attached via `=` (`--git-dir=/x`). An unrecognized `-`-prefixed token
// before the subcommand is conservatively skipped by exactly one token too
// — git's own grammar never allows a subcommand-specific flag to appear
// before the subcommand name, so any leading `-` token here IS necessarily
// a global option, known or not.
function gitSubcommandIndex(tokens, gitIdx) {
  let idx = gitIdx + 1;
  while (idx < tokens.length) {
    const t = tokens[idx];
    if (!t.startsWith('-')) return idx;
    const eq = t.indexOf('=');
    const base = eq === -1 ? t : t.slice(0, eq);
    if (T.gitGlobalValue.has(base)) { idx += (eq === -1) ? 2 : 1; continue; }
    if (T.gitGlobalFlag.has(t)) { idx++; continue; }
    idx++; // unknown global flag: skip just this one token (fail-safe)
  }
  return -1;
}

// isSafeGitPull(segment) -> true for `git pull --ff-only ...`: it only fast-forwards the local branch (it refuses anything else), so like a
// safe fetch it changes no shared remote; a forced or refspec-carrying one is not safe.
function isSafeGitPull(segment) {
  if (effectiveVerb(segment) !== 'git') return false;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return false;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  if (subIdx === -1 || (tokens[subIdx] || '').toLowerCase() !== 'pull') return false;
  // a configuration given on the command line (git -c fetch.prune=true pull) can change what the pull does
  for (let i = gitIdx + 1; i < subIdx; i++) {
    if (tokens[i] === '-c' || tokens[i].startsWith('--config-env') || /^-c./.test(tokens[i])) return false;
  }
  // light only when every flag is on the allowlist (command.pull_light_flags, command.pull_light_short for bundled short flags) and --ff-only
  // is among them: any other flag (a mode, --squash, --autostash, --no-commit, a prune or force flag, a digit) makes the pull heavy
  const flags = ah.cfg('command.pull_light_flags'), shorts = ah.cfg('command.pull_light_short');
  let ffOnly = false;
  for (let i = subIdx + 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.startsWith('+') || t.includes(':')) return false;
    if (t.startsWith('--')) {
      if (flags.indexOf(t) < 0) return false;
      if (t === '--ff-only') ffOnly = true;
    } else if (t.startsWith('-') && t.length > 1) {
      if (flags.indexOf(t) < 0 && !Array.prototype.every.call(t.slice(1), function (ch) { return shorts.indexOf(ch) >= 0; })) return false;
    }
  }
  return ffOnly;
}

function isSafeGitFetch(segment) {
  if (effectiveVerb(segment) !== 'git') return false;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return false;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  if (subIdx === -1 || (tokens[subIdx] || '').toLowerCase() !== 'fetch') return false;
  for (let i = subIdx + 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (T.fetchDangerous.has(t)) return false;
    if (t.startsWith('+')) return false;
    if (t.includes(':')) return false;
  }
  return true;
}

// isHeavyGitSegment(segment) -> true iff this segment's git invocation has a
// REAL subcommand (found via gitSubcommandIndex, so a global option in
// between `git` and the subcommand cannot hide it) of push/pull/clone
// (always heavy) or fetch without isSafeGitFetch's safety. This is the fix
// for the P1 bypass above: the plain-substring git HEAVY_PATTERN
// (`\bgit\s+(?:pull|fetch|clone)\b`) only matches when the subcommand
// is textually ADJACENT to `git`, so it never even sees a global-option-
// prefixed invocation — this check runs the same tokenized, option-aware
// parse used by isSafeGitFetch, so the two can never disagree about where
// the subcommand actually is. Gated on effectiveVerb(segment) === 'git'
// first (same discipline as isSafeGitFetch/isSafeSqliteReadonly/
// isSafeNodeEval below) so `git` appearing only as quoted DATA in an
// unrelated command (`echo "git push origin"`) is never misread as a real
// git invocation.
function isHeavyGitSegment(segment) {
  if (effectiveVerb(segment) !== 'git') return false;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return false;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  if (subIdx === -1) return false;
  const sub = tokens[subIdx].toLowerCase();
  if (sub === 'pull') return !isSafeGitPull(segment);
  if (sub === 'clone') return true;
  if (sub === 'fetch') return !isSafeGitFetch(segment);
  return false;
}

// isGitPushSegment(segment) -> true iff the real git subcommand is `push`.
// Used only to pick the block-reason wording (state-changing, not "heavy").
function isGitPushSegment(segment) {
  if (effectiveVerb(segment) !== 'git') return false;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return false;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  return subIdx !== -1 && T.classifyPushSubs.has(tokens[subIdx].toLowerCase());
}

// isGitPullFetchSegment(segment) -> true for `git pull` / `git fetch` (they move
// refs/objects from a remote). Used ONLY to word the block reason; verdicts are
// unchanged (T.heavyPatterns already flags both).
function isGitPullFetchSegment(segment) {
  if (effectiveVerb(segment) !== 'git') return false;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return false;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  const sub = subIdx === -1 ? '' : tokens[subIdx].toLowerCase();
  return T.classifyPullSubs.has(sub);
}

// isPipedIntoSegment(wholeCommand, segment) -> true iff `segment` (an exact,
// contiguous substring of wholeCommand — guaranteed by how splitSegments
// builds it: characters are copied straight from the source, never
// reordered) is immediately preceded, modulo whitespace, by a single `|`
// (not `||`) in the original command text. splitSegments CONSUMES the `|`
// operator itself when it flushes a segment (see its `if (c === '|')`
// branch), so the piped-into segment's own text never contains any trace of
// the pipe — this is the only way to recover that fact.
function isPipedIntoSegment(wholeCommand, segment) {
  if (typeof wholeCommand !== 'string' || typeof segment !== 'string') return false;
  const idx = wholeCommand.indexOf(segment);
  if (idx <= 0) return false;
  let i = idx - 1;
  while (i >= 0 && RX30.test(wholeCommand[i])) i--;
  return i >= 0 && wholeCommand[i] === '|' && wholeCommand[i - 1] !== '|';
}

// isSafeSqliteReadonly(segment, wholeCommand) -> true iff this is a
// `sqlite3` invocation with `-readonly` present as its OWN argv token before
// the db path, the SQL/args after the db path contain none of sqlite3's
// dangerous dot-commands (see T.sqliteDangerous below), AND the
// invocation has NO stdin input at all (P1 fix below).
//
// P1 fix (`sqlite3 -readonly db.sqlite <<'EOF'` + a `.shell rm -rf /`
// heredoc BODY): the heredoc body is intentionally treated as inert DATA by
// splitSegments — it is never re-parsed as SQL/args, by design (see the
// heredoc-handling comment above splitSegments), so T.sqliteDangerous
// below can NEVER see a dangerous dot-command hidden in a heredoc body, a
// herestring, an input-file redirect, or piped stdin. The only sound fix is
// to deny the WHOLE exemption whenever this invocation has any stdin input
// at all: a heredoc (`<<`), herestring (`<<<`), input-file redirect (`<`),
// or being the receiving end of a shell pipe (`... | sqlite3 ...`) — the SQL
// text sqlite3 will actually execute is then not fully visible to this
// static check, so it is never eligible for the read-only exemption, full
// stop. The `<`/`<<`/`<<<` check runs against the QUOTE-NEUTRALIZED segment
// (neutralizeQuotedContents) so a literal `<` inside quoted SQL DATA
// (`"select 1 < 2"`) does not itself trigger this — only a real, unquoted
// shell redirect/heredoc/herestring token does.
function isSafeSqliteReadonly(segment, wholeCommand) {
  if (effectiveVerb(segment) !== 'sqlite3') return false;
  if (RX31.test(neutralizeQuotedContents(segment))) return false;
  if (isPipedIntoSegment(wholeCommand, segment)) return false;
  const tokens = tokenizeQuoted(segment);
  const verbIdx = effectiveVerbIndex(tokens);
  if (verbIdx === -1) return false;
  let readonlyIdx = -1;
  let dbPathIdx = -1;
  for (let i = verbIdx + 1; i < tokens.length; i++) {
    if (tokens[i] === '-readonly') { readonlyIdx = i; continue; }
    if (tokens[i].startsWith('-')) continue; // some other flag
    dbPathIdx = i;
    break; // first non-flag token is the db path (sqlite3 [OPTS] FILE [SQL])
  }
  if (readonlyIdx === -1 || dbPathIdx === -1 || readonlyIdx > dbPathIdx) return false;
  const rest = tokens.slice(dbPathIdx + 1).join(' ');
  return !T.sqliteDangerous.test(rest);
}

function gcloudReadGrammar(rest, verbs, sepValues) {
  let i = 0;
  const path = [];
  while (i < rest.length && !rest[i].startsWith('-')) {
    const w = rest[i];
    if (verbs.has(w.toLowerCase())) break;
    path.push(w);
    i++;
  }
  if (i >= rest.length || rest[i].startsWith('-')) return null; // no verb in the path
  const verb = rest[i].toLowerCase();
  i++;
  if (!path.length) return null;
  for (let k = 0; k < path.length; k++) {
    const w = path[k];
    if (!RX32.test(w)) return null;
    if (k === 0 && w === 'run') continue;
    if (T.gcloudRefused.test(w)) return null;
  }
  let positional = null;
  if (i < rest.length && !rest[i].startsWith('-')) { positional = rest[i]; i++; }
  const flags = [];
  for (; i < rest.length; i++) {
    const t = rest[i];
    if (!t.startsWith('--')) return null; // a second positional, a short flag, or a separated value
    if (RX33.test(t)) {
      if (RX34.test(t)) return null;
      flags.push(t);
      continue;
    }
    if (T.gcloudBool.has(t)) { flags.push(t); continue; }
    if (sepValues === true && T.gcloudValue.has(t) && i + 1 < rest.length && !rest[i + 1].startsWith('-')) {
      flags.push(t + '=' + rest[i + 1]);
      i++;
      continue;
    }
    return null;
  }
  return { path, verb, positional, flags };
}

// stripGcloudStderrMerge(segment) -> the segment minus ONE trailing, unquoted,
// space-separated `2>&1` (stderr merged into the stdout pipe). That exact
// token is the ONLY redirection a gcloud read may carry: `>f`, `2>f`, `&>f`,
// `>&2`, `<f`, other fd dups, a quoted/escaped or mid-argv `2>&1` are left in
// place, so the unquoted-redirect check that follows still refuses them.
function stripGcloudStderrMerge(segment) {
  return segment.replace(RX35, '$1');
}

function isReadOnlyCloudInspect(segment) {
  const tokens = tokenizeQuoted(segment);
  const binIdx = tokens.findIndex((t) => T.cloudBinaries.has(basename(t).toLowerCase()));
  if (binIdx === -1) return false;
  const bin = basename(tokens[binIdx]).toLowerCase();
  const rest = tokens.slice(binIdx + 1);
  if (bin === 'gcloud') {
    // Same strict grammar as the narrow gcloud-read carve-out (0.113 P1):
    // a read verb found in ANY position (e.g. as a separated flag value,
    // `gcloud compute instances reset vm --zone list`) no longer qualifies.
    // Redirection: only a trailing `2>&1`; any other unquoted `>`/`<`
    // (including one glued to a flag value, `--format=json>f`) is refused.
    const stripped = stripGcloudStderrMerge(segment);
    if (hasUnquotedRedirectChar(stripped)) return false;
    const st = tokenizeQuoted(stripped);
    const sIdx = st.findIndex((t) => basename(t).toLowerCase() === 'gcloud');
    if (sIdx === -1) return false;
    const g = gcloudReadGrammar(st.slice(sIdx + 1), T.gcloudInspect);
    if (!g) return false;
    if (g.verb === 'read' && g.path[g.path.length - 1] !== 'logging') return false;
    return true;
  }
  // gh / kubectl: the verb is exactly the first token after the binary.
  const first = (rest[0] || '').toLowerCase();
  if (!T.cloudReadonly.has(first)) return false;
  for (let i = 1; i < rest.length; i++) {
    if (rest[i].startsWith('-')) continue;
    if (T.cloudMutating.has(rest[i].toLowerCase())) return false;
  }
  return true;
}

function isWholeCommandReadOnlyForm(command) {
  const cmd = command.trim();
  if (!RX36.test(cmd)) return false;
  if (RX37.test(cmd) || hasShellExpansionAnywhere(cmd)) return false;
  const split = splitSegmentsDetailed(cmd);
  const segs = split.segments;
  if (!segs.length || split.delims[split.delims.length - 1] !== 'end') return false;
  for (let i = 0; i < split.delims.length - 1; i++) if (split.delims[i] !== '|') return false;
  const first = segs[0].trim();
  let ok = false;
  const vq = first.replace(RX38, '');
  if (T.versionCli.test(vq)) {
    ok = !hasUnquotedRedirectChar(vq);
  } else {
    const stripped = stripGcloudStderrMerge(first);
    if (!hasUnquotedRedirectChar(stripped)) {
      const st = tokenizeQuoted(stripped);
      if (st[0] === 'gcloud') {
        const g = gcloudReadGrammar(st.slice(1), T.gcloudInspect, true);
        ok = !!g && !(g.verb === 'read' && g.path[g.path.length - 1] !== 'logging');
      }
    }
  }
  if (!ok) return false;
  for (let i = 1; i < segs.length; i++) {
    if (!isClosedSinkStage(segs[i].trim())) return false;
  }
  return true;
}

// readOnlyFormUnits(split) -> Set of segment indexes that belong to a chain UNIT which is, on its
// own, exactly one isWholeCommandReadOnlyForm. A chain is cut into units at `;` / `&&` only (a unit is
// its pipe-joined segments). The exemption applies ONLY when EVERY unit of the chain is read-only on
// its face: a whole read-only form, or one plain read-only git segment (a safe `git fetch`, or
// `git rev-parse|status|log|show` in the plain-chain shapes). Any other unit leaves the set empty, so the
// line is judged segment by segment exactly as before. (command-guard.js readOnlyFormUnits)
function readOnlyFormUnits(split) {
  const none = new Set();
  const out = new Set();
  const { segments, delims } = split;
  if (segments.length < 2 || !delims.some((x) => x === '&&' || x === ';')) return none;
  let start = 0;
  for (let i = 0; i < segments.length; i++) {
    const last = i === segments.length - 1;
    const cut = last || delims[i] === '&&' || delims[i] === ';';
    if (!cut) { if (delims[i] !== '|') return none; continue; }
    let text = '';
    for (let j = start; j <= i; j++) text += (j > start ? ' | ' : '') + segments[j].trim();
    if (isWholeCommandReadOnlyForm(text)) {
      for (let j = start; j <= i; j++) out.add(j);
    } else if (!(start === i && isPlainReadGitSegment(segments[i].trim()))) {
      return none;
    }
    start = i + 1;
  }
  return out;
}

// One plain read-only git segment: a fetch that isSafeGitFetch accepts, or a log/status/show/rev-parse in
// the exact shapes classifyPlainGitChainSegment recognises (no redirect, no expansion, no extra flags).
function isPlainReadGitSegment(segment) {
  if (isSafeGitFetch(segment)) return !hasUnquotedRedirectChar(segment) && !hasShellExpansionAnywhere(segment);
  const cls = classifyPlainGitChainSegment(segment);
  return !!cls && T.plainReadGitKinds.has(cls.kind);
}

// isClosedSinkStage(segment) -> true iff the stage is EXACTLY one of the closed
// stdin-only sink shapes (no file operand, no unknown flag; only used by
// isWholeCommandReadOnlyForm AND isBoundedSinkSegment, so every sink that
// decides an allow uses this one grammar):
//   head|tail            [no args | -N | -n N | -nN | -n +N | -c N | -cN]   (numeric only)
//   wc                   [-l|-c|-w|-m ...], no operands
//   grep [-E|-F|-G|-i|-v|-w|-x|-n|-H|-h|-o|-a]... (-c | -m N) PATTERN   (one pattern token, no file operand)
function isClosedSinkStage(segment) {
  if (hasUnquotedRedirectChar(segment) || hasShellExpansionAnywhere(segment)) return false;
  return closedSinkTokens(tokenizeQuoted(segment));
}

function isReadOnlyGhGraphql(tokens, ghIdx) {
  if (!RX44.test(tokens[ghIdx + 2] || '')) return false;
  let queries = 0;
  for (let i = ghIdx + 3; i < tokens.length; i++) {
    const t = tokens[i];
    if (T.ghGqlBool.has(t)) continue;
    if (T.ghGqlValue.has(t)) {
      if (i + 1 >= tokens.length) return false;
      i++;
      continue;
    }
    if (T.ghField.has(t)) {
      if (i + 1 >= tokens.length) return false;
      const v = tokens[++i];
      const eq = v.indexOf('=');
      if (eq === -1) return false;
      if (v.slice(0, eq) !== 'query') continue;
      const q = v.slice(eq + 1);
      if (RX45.test(q) || q.startsWith('@') || RX46.test(q)) return false;
      const qt = q.trim();
      if (qt !== '' && !qt.startsWith('{') && !RX47.test(qt)) return false;
      queries++;
      continue;
    }
    return false;
  }
  return queries === 1;
}

// remoteWords(tokens, binIdx) -> the leading subcommand words after the binary, lowercased, global flags skipped (-R/--repo
// take a value, so `gh -R o/r issue create` is still issue create).
function remoteWords(tokens, binIdx) {
  const words = [];
  for (let i = binIdx + 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (t === '-R' || t === '--repo') { i++; continue; }
    if (t.startsWith('-')) continue;
    words.push(t.toLowerCase());
  }
  return words;
}

// remoteMatch(segment, entries) -> true when the segment starts (after global flags) with an entry's binary and subcommand words
// and carries each of its options with the value (`-X POST`, `-X=POST`, `-XPOST`).
function remoteMatch(segment, key) {
  const entries = remoteEntries(key);
  if (!entries.length) return false;
  const verb = effectiveVerb(segment);
  const hit = entries.filter((e) => e.bin === verb);
  if (!hit.length) return false;
  const tokens = tokenizeQuoted(segment);
  const binIdx = tokens.findIndex((t) => basename(t).toLowerCase() === verb);
  if (binIdx === -1) return false;
  const words = remoteWords(tokens, binIdx);
  const low = tokens.slice(binIdx + 1).map((t) => t.toLowerCase());
  return hit.some((e) => e.words.every((w, i) => words[i] === w) && e.opts.every((o) => low.some((t, i) => (t === o[0] && low[i + 1] === o[1]) || t === o[0] + '=' + o[1] || t === o[0] + o[1])));
}

// Only the configured argv prefixes bypass the heavy rule. The outer shell walk
// still checks every chained command and substitution independently.
function isConfiguredReadOnlyRemote(segment) {
  const verb = effectiveVerb(segment), allowed = ah.cfg('command.read_only_subcommands')[verb];
  if (!allowed) return false;
  const tokens = tokenizeQuoted(segment);
  const bin = tokens.findIndex((t) => basename(t).toLowerCase() === verb);
  if (bin < 0) return false;
  let sub = bin + 1;
  if (verb === 'git') sub = gitSubcommandIndex(tokens, bin);
  else {
    const flags = ah.cfg('command.read_only_global_value_flags');
    while (sub < tokens.length && tokens[sub].startsWith('-')) {
      const flag = tokens[sub].split('=')[0];
      if (flags.indexOf(flag) < 0) return false;
      sub += tokens[sub].includes('=') ? 1 : 2;
    }
  }
  if (sub < 0) return false;
  if (allowed.some((prefix) => prefix.split(' ').every((word, i) => tokens[sub + i] === word))) return true;
  const api = ah.cfg('command.read_only_api');
  if (verb !== api.bin || tokens[sub] !== api.subcommand) return false;
  const body = cmdRe(api.body_flags_re), attached = cmdRe(api.method_attached_re);
  for (let i = sub + 1; i < tokens.length; i++) {
    const t = tokens[i];
    if (api.denied_endpoints.indexOf(t) >= 0 || body.test(t)) return false;
    let method = null;
    if (api.method_flags.indexOf(t) >= 0) method = tokens[++i] || '';
    else { const m = attached.exec(t); if (m) method = m[1] === undefined ? m[2] : m[1]; }
    if (method !== null) { if (api.methods.indexOf(method.toUpperCase()) < 0) return false; continue; }
    if (ah.cfg('command.gh_gql_value_flags').indexOf(t) >= 0) i++;
  }
  return api.methods.indexOf(api.default_method) >= 0;
}

// isHeavyGhSegment(segment) -> true iff this is a `gh` invocation of a
// mutating subcommand: pr merge/close/edit/create/review, issue
// create/close/delete/edit, release create/delete/edit/upload, repo
// delete/edit, secret set/delete, `gh workflow run`, or `gh api` used with
// -X/--method POST|PATCH|PUT|DELETE or any -f/-F/--field/--raw-field data
// argument (all of which mutate via the REST/GraphQL API regardless of
// method). Gated on effectiveVerb(segment) === 'gh' first, same discipline
// as isHeavyGitSegment, so `gh` appearing only as quoted DATA is never
// misread as a real invocation.
function isHeavyGhSegment(segment, command, strict) {
  if (effectiveVerb(segment) !== 'gh') return false;
  const tokens = tokenizeQuoted(segment);
  const ghIdx = effectiveVerbIndex(tokens);
  if (ghIdx === -1) return false;
  const path = remoteWords(tokens, ghIdx);
  const group = path[0] || '';
  const sub = path[1] || '';
  if (group === 'workflow' && sub === 'run') return true;
  const oneLine = !strict && typeof command === 'string' && command.length <= T.ghOnelinerMax && !T.ghOnelinerRe.test(command);
  if (oneLine && T.ghOneliner[group] && T.ghOneliner[group].has(sub)) return false;
  if (T.ghMutating[group] && T.ghMutating[group].has(sub)) return true;
  if (group === 'api') {
    // The splitter cuts a segment AT a backtick, so a trailing `query=`\`cmd\``
    // looks empty here; any backtick in the whole command voids the read proof.
    if (isReadOnlyGhGraphql(tokens, ghIdx) && !(command || '').includes('`')) return false;
    // `gh api graphql` always POSTs: heavy unless proven a read above.
    if (tokens.slice(ghIdx + 2).some((t) => RX44.test(t))) return true;
    const api = ah.cfg('command.read_only_api'), body = cmdRe(api.body_flags_re), attached = cmdRe(api.method_attached_re);
    for (let i = ghIdx + 2; i < tokens.length; i++) {
      const t = tokens[i];
      if (body.test(t)) return true;
      let method = null;
      if (api.method_flags.indexOf(t) >= 0) method = tokens[++i] || '';
      else { const m = attached.exec(t); if (m) method = m[1] === undefined ? m[2] : m[1]; }
      if (method !== null && api.methods.indexOf(method.toUpperCase()) < 0) return true;
      if (ah.cfg('command.gh_gql_value_flags').indexOf(t) >= 0) i++;
    }
  }
  return false;
}

// `<script run> | tail -N` (or `| head -N`), nothing else on the line: the script's whole output is a bounded sink, so it cannot flood the
// main thread. The shapes are command.toml's bounded_script_re (the first stage, after a leading `timeout N`) and bounded_sink_re (the
// last stage); an empty pattern turns the exception off. Any other stage, delimiter or substitution keeps the line heavy.
function isBoundedScriptRun(command) {
  const srcRe = ah.cfg('command.bounded_script_re'), sinkRe = ah.cfg('command.bounded_sink_re');
  if (!srcRe || !sinkRe) return false;
  const sp = splitSegmentsDetailed(command);
  if (sp.segments.length !== 2 || sp.delims[0] !== '|' || sp.delims[1] !== 'end') return false;
  const head = sp.segments[0].replace(T.controlPrefix, '').replace(T.timeoutPrefix, '');
  if (!cmdRe(srcRe).test(head) || !cmdRe(sinkRe).test(sp.segments[1])) return false;
  // a test runner or build tool stays heavy however its output is cut: its CPU load is the point of the delegation
  const denyRe = ah.cfg('command.bounded_script_deny_re');
  if (denyRe && cmdRe(denyRe).test(head)) return false;
  const verbs = ah.cfg('command.heavy_verbs') || [];
  return !head.split(/\s+/).some(function (w) { return verbs.indexOf(w.replace(/^.*\//, '')) >= 0; });
}

// Per-segment checks that need tokenized/positional logic (not a plain regex
// substring match) — evaluated alongside lightList() in isHeavySegment.
const LIGHT_EXCEPTION_FNS = [isSafeGitFetch, isSafeGitPull, isSafeSqliteReadonly, isReadOnlyCloudInspect];

// isFlaggedInterpreterScript(segment) -> true when the segment is
// `python*|node <flag...> <script>.py|.js|.mjs|.cjs ...` — an interpreter
// invocation of a real script file with one or more interpreter FLAGS
// (dash-prefixed tokens, value-taking or not, e.g. `-i`, `-X importtime`,
// `--inspect`, `--env-file=.env`) sitting between the interpreter and the
// script. T.heavyPatterns above only matches the flagless shape
// (`python3 x.py`) because it requires the script token to sit immediately
// after the interpreter; without this check a flag placed BEFORE the script
// (`python3 -i x.py`, `node --inspect x.js`) never classifies heavy at all,
// so the command exits ALLOW before the --check carve-out's
// isInterpreterScriptCheck ever runs to refuse it (that refusal is correct
// but unreachable). This function only WIDENS the heavy net to make sure the
// carve-out is reached; it does not by itself decide the carve-out's ALLOW.
function isFlaggedInterpreterScript(segment) {
  const tokens = segment.trim().split(RX28).filter(Boolean);
  if (tokens.length < 3) return false;
  if (!T.scriptInterp.test(tokens[0])) return false;
  if (!tokens[1].startsWith('-')) return false; // flagless shape: T.heavyPatterns already covers it
  const ext = RX50.test(tokens[0]) ? RX51 : RX52;
  for (let i = 1; i < tokens.length; i++) {
    if (ext.test(tokens[i])) return true;
  }
  return false;
}

// hooks/command-guard.js isChildGitSyncChain: every segment is a `git ...` (or a leading `cd`) and the only heavy ones are push/pull/fetch.
function isChildGitSyncChain(command) {
  if (typeof command !== 'string' || !command.trim()) return false;
  const segs = splitSegments(command).map((x) => x.trim()).filter(Boolean);
  if (!segs.length) return false;
  let sawSync = false;
  for (const seg of segs) {
    const wrapped = commandWrapperCandidates(seg);
    if (wrapped.parsed.overflow || !wrapped.parsed.cands.length) return false;
    for (const cand of wrapped.parsed.cands) {
      if (cand.splits.length || cand.idx >= wrapped.tokens.words.length) return false;
      const suffix = wrapped.tokens.raws.slice(cand.idx).join(' ');
      const verb = basename(wrapped.tokens.words[cand.idx]).toLowerCase();
      if (verb === 'cd') continue;
      if (verb !== 'git') return false;
      if (isGitPushSegment(suffix) || isGitPullFetchSegment(suffix)) { sawSync = true; continue; }
      if (isHeavySegmentRaw(suffix, command)) return false;
    }
  }
  return sawSync;
}
function commandWrappersCertain(command) {
  if (S && S.wrapperOverflow) return false;
  return splitSegments(command).every(function (seg) {
    const parsed = commandWrapperCandidates(seg.replace(T.controlPrefix, '')).parsed;
    return !parsed.overflow && parsed.cands.length <= 1;
  });
}

function isHeavySegment(segment, command) {
  const wrapped = commandWrapperCandidates(segment.replace(T.controlPrefix, ''));
  if (wrapped.parsed.overflow) return true;
  if (wrapped.parsed.cands.length <= 1) return isHeavySegmentRaw(segment, command);
  return wrapped.parsed.cands.some(function (cand) {
    const suffix = wrapped.tokens.raws.slice(cand.idx).join(' ');
    return suffix !== '' && isHeavySegmentRaw(suffix, command);
  });
}
function isHeavySegmentRaw(segment, command) {
  segment = segment.replace(T.controlPrefix, '');
  const unwrapped = segment.replace(T.timeoutPrefix, '');
  if (isConfiguredReadOnlyRemote(segment)) return false;
  if (remoteMatch(segment, 'command.remote_block')) return true;
  if (remoteMatch(segment, 'command.remote_allow')) return false;
  for (const re of lightList()) {
    if (re.test(segment) || re.test(unwrapped)) return false;
  }
  for (const fn of LIGHT_EXCEPTION_FNS) {
    if (fn(segment, command)) return false;
  }
  if (isSafeNodeEval(segment)) return false;
  if (isNodeDashEInvocation(segment)) return true;
  if (isHeavyGitSegment(segment)) return true;
  if (isHeavyGhSegment(segment, command)) return true;
  if (isFlaggedInterpreterScript(segment)) return true;
  const verb = effectiveVerb(segment);
  if (verb && T.heavyVerbs.has(verb)) return true;
  // For PATTERN matching only, neutralize quoted string contents so a benign
  // command whose only heavy-looking text is inside a quoted DATA arg
  // (`echo "npm run build"`, `printf 'go test ./...'`) is NOT flagged. Real
  // unquoted heavy commands survive neutralization and still match.
  let forPatterns = neutralizeQuotedContents(segment);
  // Also blank the search-PATTERN operand of grep/sed/awk (T.patternFirstVerbs)
  // — a heavy word appearing inside a search pattern, quoted OR unquoted
  // (`grep deploy file`, `grep -n 'npm run build' f`), is DATA describing what
  // to search for, not a command to run. See blankPatternArgument().
  forPatterns = blankPatternArgument(forPatterns, verb);
  for (const re of T.heavyPatterns) {
    if (re.test(forPatterns)) return true;
  }
  return false;
}

// extractSubstitutions() and SHELL_VERBS are imported from
// ./lib/shell-scan.js (shared with git-guard.js). extractSubstitutions finds
// nested command strings hidden inside a segment so they are evaluated too
// (the segment splitter treats $(...) / backticks as plain boundaries and
// never inspects their CONTENTS):
//   (a) command substitution: $( ... ) and ` ... ` -> the inner command text.
// It is heredoc-aware (mirrors splitSegments' handling): a QUOTED delimiter
// (<<'EOF', <<"EOF") means the body is INERT DATA in a real shell — no
// $(...)/backtick expansion inside it — so its body is skipped from this
// substitution scan entirely, never treated as executable content. Root
// cause (field report): without this, a backtick-quoted span appearing as
// ordinary prose inside a `<<'EOF'` message body (e.g. `` `pytest tests -k
// <codebase>` `` inside a devswarm.js send message) was extracted as a real
// command substitution and recursed into isHeavyCommand, misclassifying
// quoted DATA as an executed command (verb: pytest). An UNQUOTED delimiter
// (<<EOF) DOES expand $(...)/backticks in a real shell, so its body is
// intentionally NOT skipped — the scan falls through and continues over it
// normally, still catching substitutions inside.
//   (b) shell -c payloads (extractShellCPayload below): when the effective
//       verb is a SHELL_VERBS member and a -c flag is present, the QUOTED
//       argument after -c is itself command(s).
// Depth bounding is handled by the recursive caller below (isHeavyCommand).

// If a segment is `bash -c '<payload>'` (or sh/zsh/dash -c "..."), return the
// unquoted payload command string, else ''. Best-effort tokenization.
function extractShellCPayload(segment) {
  return cmdMemo('shc:' + segment, function () { return extractShellCPayloadRaw(segment); });
}
function extractShellCPayloadRaw(segment) {
  const tokens = tokenizeQuoted(segment), parsed = effectiveVerbCandidates(tokens), payloads = [];
  for (const cand of parsed.cands) {
    if (cand.idx >= tokens.length || !T.shellVerbs.has(basename(tokens[cand.idx]).toLowerCase())) continue;
    for (let i = cand.idx + 1; i < tokens.length; i++) {
      // zsh reads `-c<CR>` (VT, FF too) as -c, though the shell does not split on them
      const t = tokens[i].replace(/[\r\v\f]+$/, '');
      if (t === '-c' || t === '--command' || RX53.test(t)) {
        if (i + 1 < tokens.length) payloads.push(tokens[i + 1]);
        break;
      }
    }
  }
  return payloads.join('\n');
}

// env splits its -S text itself, on space, tab, newline, VT, FF and CR (more than the shell does): those outside env's quotes and
// escapes become spaces, so the command is judged on the words env runs. `\_` separates words outside quotes and is a space inside
// double quotes; `\t \n \v \f \r` put that character inside a word (measured with printf, macOS and GNU env).
const ENV_ESCAPES = { t: '\t', n: '\n', v: '\v', f: '\f', r: '\r' };
function envBlanks(text) {
  const out = [];
  let q = '';
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '\\' && i + 1 < text.length) {
      const e = text[++i];
      if (q !== "'" && e === '_') out.push(' ');
      else if (q !== "'" && Object.prototype.hasOwnProperty.call(ENV_ESCAPES, e)) out.push(q ? ENV_ESCAPES[e] : '"' + ENV_ESCAPES[e] + '"');
      else out.push(c, e);
      continue;
    }
    if (q) { if (c === q) q = ''; out.push(c); continue; }
    if (c === "'" || c === '"') q = c;
    out.push(c === '\t' || c === '\n' || c === '\v' || c === '\f' || c === '\r' ? ' ' : c);
  }
  return out.join('');
}
function envSplitText(split) {
  const spaced = envBlanks(split);
  const words = tokenizeQuoted(spaced);
  return words.length === 1 ? envBlanks(words[0]) : spaced;
}
// The texts the split values of one candidate run: env's reading for an env in its chain, the shell's for a wrapper that hands its value
// to a shell (flock -c). With both in one chain, both readings are judged.
function splitTexts(cand, split) {
  const g = wgGrammar();
  const env = cand.chain.some(function (n) { return g.splitAppend.indexOf(n) >= 0; });
  const shell = !env || cand.chain.some(function (n) { return g.splitAppend.indexOf(n) < 0 && !!(g.rows.get(n) || {}).short_split; });
  return (env ? [envSplitText(split)] : []).concat(shell ? [commandSplitText(split)] : []);
}

// `env -S VALUE` / `--split-string VALUE` / `-SVALUE` / `--split-string=VALUE`: env splits VALUE
// into the command it runs (the rest of the words follow it). Returns that command string, or ''.
function commandSplitText(split) {
  const words = tokenizeQuoted(split);
  return words.length === 1 ? words[0] : split;
}
function extractEnvSplitPayload(segment) {
  return cmdMemo('envs:' + segment, function () {
    const wrapped = commandWrapperCandidates(segment);
    return wrapped.parsed.cands.flatMap(function (c) {
      const tail = wrapped.tokens.raws.slice(c.idx).join(' ');
      return c.splits.flatMap(function (split) { return splitTexts(c, split); }).map(function (text) { return text + (tail ? ' ' + tail : ''); });
    }).join('\n');
  });
}

// If a segment is `eval <payload>`, return the payload as a COMMAND string to be
// re-parsed (NOT treated as a quoted data literal). `eval` runs its argument(s)
// as a shell command, so heavy commands can hide behind it (`eval "npm test"`,
// `eval npm test`). We collect every token AFTER the `eval` verb, honoring quotes
// so a quoted multi-word payload (`eval "npm run build"`) stays a single command
// string, and join them with spaces. The quote delimiters are stripped so the
// payload is the COMMAND text itself — this is what makes `eval "npm test"` parse
// as `npm test` (heavy) rather than a benign quoted data arg. Returns '' if the
// effective verb is not `eval` or there is no payload. Best-effort tokenization,
// mirroring extractShellCPayload.
function extractEvalPayload(segment) {
  return cmdMemo('evl:' + segment, function () { return extractEvalPayloadRaw(segment); });
}
function extractEvalPayloadRaw(segment) {
  const tokens = tokenizeQuoted(segment), parsed = effectiveVerbCandidates(tokens);
  return parsed.cands.filter(function (cand) {
    return cand.idx < tokens.length && basename(tokens[cand.idx]).toLowerCase() === 'eval';
  }).map(function (cand) { return tokens.slice(cand.idx + 1).filter(Boolean).join(' '); }).join('\n');
}

// A command is heavy if ANY of its segments is heavy. This fixes the core bug:
// the old code only inspected the first verb of the whole unsegmented string and
// short-circuited lightList() on the whole string, so `cd app && npm test`,
// `git status && npm run build`, and `FOO=1 docker build .` all bypassed.
//
// RECURSION: also evaluates commands hidden in command substitution `$(...)` /
// backticks and in `bash -c '...'` payloads, so `echo "$(npm run build)"` and
// `bash -c "npm run build"` are caught. Depth-bounded to avoid pathological input.
function wrapperScriptBody(seg) { return wrapScript.body(seg, S, scriptRunToken, effectiveVerb, resolveScriptPath, T); }

function isHeavyCommand(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return false;
  const d = typeof depth === 'number' ? depth : 0;
  if (d === 0 && commandWrappersCertain(command) && isWholeCommandReadOnlyForm(command)) return false;
  const split = splitSegmentsDetailed(command);
  const exempt = d === 0 && commandWrappersCertain(command) ? readOnlyFormUnits(split) : null;
  for (let si = 0; si < split.segments.length; si++) {
    if (exempt && exempt.has(si)) continue;
    const seg = split.segments[si];
    if (isHeavySegment(seg, command)) return true;
    if (d < T.maxDepth) {
      // (b) shell -c payload: unwrap and evaluate as command(s).
      const payload = extractShellCPayload(seg);
      if (payload && isHeavyCommand(payload, d + 1)) return true;
      // (c) eval payload: unwrap eval's argument(s) and evaluate as command(s).
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload && isHeavyCommand(evalPayload, d + 1)) return true;
      const splitPayload = extractEnvSplitPayload(seg);
      if (splitPayload && isHeavyCommand(splitPayload, d + 1)) return true;
      for (const candidate of commandCandidateSegments(seg)) {
        const wb = wrapperScriptBody(candidate);
        if (wb !== null && wrapScript.note(S, isHeavyCommand(wb, d + 1))) return true;
      }
    }
  }
  // (a) command substitution: scan the WHOLE command (substitutions can span
  // segment boundaries / quotes) and recurse into each captured inner command.
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      if (isHeavyCommand(inner, d + 1)) return true;
    }
  }
  return false;
}

// The note that names the heavy segment of a chain, or '' (a single command, a heavy part inside a payload or substitution, or the
// setting off). The hook can only allow or deny the whole command, so the note says which part to take out, not that it was skipped.
const RX_SEG_LEAD = /^(?:do|then|else|elif|\{|\()\s+/;
function heavySegmentNote(command) {
  if (!ah.settings.bool('command.name_segment_setting')) return '';
  const segs = splitSegments(command).filter(function (s) { return s.trim() !== ''; });
  if (segs.length < 2) return '';
  const idx = segs.findIndex(function (s) { return isHeavySegment(s, command); });
  if (idx < 0) return '';
  const max = ah.cfgNum('command.segment_label_max');
  let seg = segs[idx].replace(/\s+/g, ' ').replace(/`/g, "'").trim().replace(RX_SEG_LEAD, '');
  if (seg.length > max) seg = seg.slice(0, max) + ah.cfg('command.segment_ellipsis');
  ah.advisory('flagged', 'command_heavy_segment_named');
  return text.render(ah.cfg('command.msg_heavy_segment'), { seg: seg, n: String(segs.length - 1) });
}

// Produce a SAFE classification label for the block reason — describes WHY the
// command was flagged WITHOUT reflecting any arbitrary user/command text back into
// the model-visible reason (injection hygiene). Returns either a detected heavy
// verb drawn from the fixed T.heavyVerbs allowlist, or a fixed category name.
// Every returned value is from a closed, code-defined set — never raw input.
function classifyHeavy(command, depth) {
  if (typeof command !== 'string' || !command.trim()) return null;
  const d = typeof depth === 'number' ? depth : 0;
  for (const seg of splitSegments(command)) {
    if (isHeavySegment(seg, command)) {
      if (remoteMatch(seg, 'command.remote_block')) return { kind: 'remote', label: ah.cfg('command.msg_heavy_remote'), risk: true };
      if (isGitPullFetchSegment(seg) && !isHeavyGhSegment(seg) && !isGitPushSegment(seg)) return { kind: 'remote', label: ah.cfg('command.msg_heavy_pull'), risk: false };
      if (isHeavyGhSegment(seg) || isGitPushSegment(seg)) return { kind: 'remote', label: ah.cfg('command.msg_heavy_remote'), risk: remoteMatch(seg, 'command.remote_block') };
      const verb = effectiveVerb(seg);
      if (verb && T.heavyVerbs.has(verb)) return { kind: 'verb', label: verb };
      return { kind: 'category', label: ah.cfg('command.heavy_pattern_label') };
    }
    if (d < T.maxDepth) {
      const payload = extractShellCPayload(seg);
      if (payload) {
        const inner = classifyHeavy(payload, d + 1);
        if (inner) return inner;
      }
      const evalPayload = extractEvalPayload(seg);
      if (evalPayload) {
        const inner = classifyHeavy(evalPayload, d + 1);
        if (inner) return inner;
      }
      const splitPayload = extractEnvSplitPayload(seg);
      if (splitPayload) { const inner = classifyHeavy(splitPayload, d + 1); if (inner) return inner; }
      for (const candidate of commandCandidateSegments(seg)) {
        const wb = wrapperScriptBody(candidate), wi = wb !== null && classifyHeavy(wb, d + 1);
        if (wi) return wi;
      }
    }
  }
  if (d < T.maxDepth) {
    for (const inner of extractSubstitutions(command)) {
      const c = classifyHeavy(inner, d + 1);
      if (c) return c;
    }
  }
  return null;
}

// The read-only carve-outs (bounded verification, scratch scripts, bounded sinks, Google Cloud reads) are in inc/command-carveouts.js, appended to this
// module's source by the engine (script.module_parts).

// ---------------------------------------------------------------------------
// WORK classifier (coordinator drift) + Bash edit parity (F3).
// classifyBashWork(command, payload, opts) -> { work, blockable, labels, editBlocks }.
// opts.editOnly (F3) skips the script-run and inline-code probes.
// WORK = a state-changing git segment, a gh mutation, or a Bash write into a
// non-notes repo file. Recovery git commands are WORK but never blockable.
// editBlocks = Bash write targets edit-guard's own verdict would block for
// the Edit tool (main() blocks on them; git segments never land here).
// ---------------------------------------------------------------------------

const GIT_TAG_LIST_RE = /^(?:-l|--list|-n\d*|--contains|--no-contains|--points-at|--merged|--no-merged|-v|--verify)(?:=|$)/;
// gitSubAndArgs(segment) -> { sub, args } for a real git invocation, else null.
function gitSubAndArgs(segment) {
  if (effectiveVerb(segment) !== 'git') return null;
  const tokens = tokenizeQuoted(segment);
  const gitIdx = effectiveVerbIndex(tokens);
  if (gitIdx === -1) return null;
  const subIdx = gitSubcommandIndex(tokens, gitIdx);
  if (subIdx === -1) return null;
  return { sub: tokens[subIdx].toLowerCase(), args: tokens.slice(subIdx + 1) };
}

function isStateChangingGitSegment(segment) {
  const g = gitSubAndArgs(segment);
  if (!g) return false;
  const { sub, args } = g;
  const has = (re) => args.some((t) => re.test(t));
  if (T.gitAlwaysWork.has(sub)) return true;
  if (sub === 'clean') return !has(RX105);
  if (sub === 'stash') return !['list', 'show'].includes((args[0] || '').toLowerCase());
  if (sub === 'apply') return has(RX106) || !has(RX107);
  if (sub === 'switch') return has(RX108) || has(RX109);
  if (sub === 'checkout') return args.includes('--') || has(RX110) || has(RX111);
  if (sub === 'branch') return has(RX112);
  if (sub === 'tag') {
    if (has(RX113)) return true;
    if (has(GIT_TAG_LIST_RE)) return false;
    for (let i = 0; i < args.length; i++) {
      const t = args[i];
      if (T.gitTagValue.has(t)) { i++; continue; }
      if (!t.startsWith('-')) return true; // a tag name: create
    }
    return false; // bare `git tag` (or flags only) lists
  }
  return false;
}

// Recovery (Decision 4): counted as WORK, never blockable. `git am --skip` is not recovery.
function isRecoveryGitSegment(segment) {
  const g = gitSubAndArgs(segment);
  if (!g) return false;
  const { sub, args } = g;
  if (['am', 'rebase', 'cherry-pick', 'revert'].includes(sub)) return args.includes('--abort') || args.includes('--quit');
  if (sub === 'merge') return args.includes('--abort');
  if (sub === 'stash') return ['pop', 'apply'].includes((args[0] || '').toLowerCase());
  return false;
}

// maskProcessSubstitutions(cmd) -> { text, inners }: `>(…)`/`<(…)` spans are
// blanked so the splitter (which cuts at `(`) keeps `tee >(grep x) out.txt`
// as one segment; the inner commands are returned for recursion, the same way
// `$(…)` substitutions are. Quote- and heredoc-aware.
function maskProcessSubstitutions(cmd) {
  const r = cmdMemo('mps:' + cmd, function () { return maskProcessSubstitutionsRaw(cmd); });
  return { text: r.text, inners: r.inners.slice() }; // the callers rewrite `text`
}

// readRedirectTarget(s, i) -> the dequoted shell word starting at i (after
// blanks), or null when it is an fd-dup/process target (`&…`, `(…`) or empty.
function readRedirectTarget(s, i) {
  while (i < s.length && (s[i] === ' ' || s[i] === '\t')) i++;
  if (i >= s.length || s[i] === '&' || s[i] === '(') return null;
  let out = [];
  let q = '';
  for (; i < s.length; i++) {
    const c = s[i];
    if (q) { if (c === q) q = ''; else out.push(c); continue; }
    if (c === "'" || c === '"') { q = c; continue; }
    if (c === '\\' && i + 1 < s.length) { out.push(s[i + 1]); i++; continue; }
    if (RX30.test(c) || RX114.test(c)) break;
    out.push(c);
  }
  return out.join('') || null;
}

function blankTestOperators(text) {
  return cmdMemo('bto:' + text, function () { return blankTestOperatorsRaw(text); });
}
function blankTestOperatorsRaw(text) {
  if (!RX115.test(text) || !RX116.test(text)) return text;
  const n = text.length;
  // 'A' $(( )), 'a' (( )), 'b' [[ ]], 'g' group inside a test, 'p' command
  const stack = [];
  const top = () => stack[stack.length - 1];
  const testCtx = () => { const t = top(); return t === 'A' || t === 'a' || t === 'b' || t === 'g'; };
  const cmdPos = (i) => {
    let j = i - 1;
    while (j >= 0 && (text[j] === ' ' || text[j] === '\t')) j--;
    if (j < 0 || RX117.test(text[j])) return true;
    let k = j;
    while (k >= 0 && RX118.test(text[k])) k--;
    if (!T.testKeywords.has(text.slice(k + 1, j + 1))) return false;
    while (k >= 0 && (text[k] === ' ' || text[k] === '\t')) k--;
    return k < 0 || RX117.test(text[k]);
  };
  const drop = (kinds) => { while (stack.length && kinds.includes(top())) stack.pop(); };
  let out = [];
  let i = 0;
  let q = '';
  while (i < n) {
    const c = text[i];
    const c2 = text[i + 1];
    if (q) {
      if (c === '\\' && q === '"' && i + 1 < n) { out.push(c + c2); i += 2; continue; }
      out.push(c); if (c === q) q = ''; i++; continue;
    }
    if (c === '\\' && i + 1 < n) { out.push(c + c2); i += 2; continue; }
    if (c === '$' && c2 === "'") {
      let j = i + 2;
      while (j < n && text[j] !== "'") j += text[j] === '\\' ? 2 : 1;
      j = Math.min(j + 1, n);
      out.push(text.slice(i, j)); i = j; continue;
    }
    if (c === "'" || c === '"') { q = c; out.push(c); i++; continue; }
    if (c === '<' && c2 === '<' && !testCtx()) {
      const h = parseHeredocAt(text, i);
      if (h) { out.push(text.slice(i, h.end)); i = h.end; continue; }
    }
    if (c === ';' || c === '\n') drop(['a', 'b', 'g']);
    else if ((c === '&' || c === '|') && c2 !== c && text[i - 1] !== c) drop(['b', 'g']);
    if (c === '$' && c2 === '(' && text[i + 2] === '(') { stack.push('A'); out.push('$(('); i += 3; continue; }
    if (c === '$' && c2 === '(') { stack.push('p'); out.push('$('); i += 2; continue; }
    if (c === '(' && c2 === '(' && !testCtx() && cmdPos(i)) { stack.push('a'); out.push('(('); i += 2; continue; }
    if (c === '(') { stack.push(testCtx() ? 'g' : 'p'); out.push(c); i++; continue; }
    if (c === ')') {
      if ((top() === 'a' || top() === 'A') && c2 === ')') { stack.pop(); out.push('))'); i += 2; continue; }
      if (stack.length) stack.pop();
      out.push(c); i++; continue;
    }
    if (c === '[' && c2 === '[' && !testCtx() && cmdPos(i) && RX30.test(text[i + 2] || '')) { stack.push('b'); out.push('[['); i += 2; continue; }
    if (c === ']' && c2 === ']' && top() === 'b' && RX119.test(text[i + 2] || '')) { stack.pop(); out.push(']]'); i += 2; continue; }
    out.push((c === '<' || c === '>') && testCtx() ? ' ' : c);
    i++;
  }
  return out.join('');
}

const REDIRECT_TOKEN_RE = /^\d*(?:&?>>?|>\||<)/;
const BARE_REDIRECT_TOKEN_RE = /^\d*(?:&?>>?|>\||<+)$/;

// bashWriteTargets(segment, cwd?) -> raw (dequoted) paths ONE segment writes:
// `>`/`>>`/`&>`/`>|` redirects, tee args, sed -i / perl -i files, and cp/mv
// destinations (mv also its sources). cwd (default process.cwd()) only
// resolves whether a cp/mv destination is an existing directory.
function bashWriteTargets(segment, cwd, superset) {
  const out = [];
  if (typeof segment !== 'string' || !segment.trim()) return out;
  const keep = (t) => {
    if (!t || t.startsWith('&') || t.startsWith('(') || t.includes('>') || RX120.test(t)) return;
    out.push(t);
  };
  // (a) redirects: operators found on the quote-neutralized text (test /
  // arithmetic comparisons blanked), targets read from the original. A `\>`
  // (odd run of backslashes before it) is a literal `>`, not a redirect.
  const neutral = blankTestOperators(neutralizeQuotedContents(segment));
  const re = /(^|[^<>&])(>\||&?>>?)/g;
  let m;
  while ((m = re.exec(neutral))) {
    const op = m.index + m[1].length;
    let bs = 0;
    while (op - 1 - bs >= 0 && neutral[op - 1 - bs] === '\\') bs++;
    if (bs % 2) continue;
    keep(readRedirectTarget(segment, op + m[2].length));
  }

  // (b) argv without redirect tokens (and the word after a bare operator).
  const raw = tokenizeQuoted(segment);
  const toks = [];
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] !== '' && REDIRECT_TOKEN_RE.test(raw[i])) { if (BARE_REDIRECT_TOKEN_RE.test(raw[i])) i++; continue; }
    toks.push(raw[i]);
  }
  const verb = effectiveVerb(segment);
  const vi = toks.findIndex((t) => basename(t).toLowerCase() === verb);
  if (!verb || vi === -1) return out;
  const rest = toks.slice(vi + 1);

  if (verb === 'tee') { // (c)
    for (const t of rest) if (!t.startsWith('-')) keep(t);
  } else if (verb === 'sed') { // (d)
    let inPlace = false;
    let scriptOpt = false;
    const pos = [];
    for (let i = 0; i < rest.length; i++) {
      const t = rest[i];
      if (t === '--') { pos.push(...rest.slice(i + 1)); break; }
      if (t === '-i') { inPlace = true; if (rest[i + 1] === '') i++; continue; } // '' = macOS suffix
      if (t === '-e' || t === '-f' || t === '--expression' || t === '--file') { scriptOpt = true; i++; continue; }
      if (RX121.test(t)) { scriptOpt = true; continue; }
      if (RX122.test(t)) { inPlace = true; continue; }
      if (t.startsWith('--')) continue;
      if (RX123.test(t)) {
        for (let k = 1; k < t.length; k++) {
          const ch = t[k];
          if (ch === 'i') { inPlace = true; break; } // rest of the cluster is the suffix
          if (ch === 'e' || ch === 'f') { scriptOpt = true; if (k === t.length - 1) i++; break; }
        }
        continue;
      }
      pos.push(t);
    }
    if (inPlace) for (const t of (scriptOpt ? pos : pos.slice(1))) keep(t);
  } else if (verb === 'perl') { // (e)
    let inPlace = false;
    let hasE = false;
    const pos = [];
    for (let i = 0; i < rest.length; i++) {
      const t = rest[i];
      if (t === '--') { pos.push(...rest.slice(i + 1)); break; }
      if (RX124.test(t)) {
        for (let k = 1; k < t.length; k++) {
          const ch = t[k];
          if (ch === 'i') { inPlace = true; break; }
          if (ch === 'e' || ch === 'E') { hasE = true; if (k === t.length - 1) i++; break; }
        }
        continue;
      }
      if (t.startsWith('--')) continue;
      pos.push(t);
    }
    if (inPlace) for (const t of (hasE ? pos : pos.slice(1))) keep(t);
  } else if (verb === 'cp' || verb === 'mv') { // (f)
    let tdir = null;
    const pos = [];
    for (let i = 0; i < rest.length; i++) {
      const t = rest[i];
      if (t === '--') { pos.push(...rest.slice(i + 1)); break; }
      if (t === '-t' || t === '--target-directory') { tdir = rest[i + 1] || null; i++; continue; }
      if (RX125.test(t)) { tdir = t.slice(t.indexOf('=') + 1); continue; }
      if (RX126.test(t)) { tdir = t.slice(2); continue; }
      if (t === '-S' || t === '--suffix') { i++; continue; }
      if (t.startsWith('-')) continue;
      pos.push(t);
    }
    let dest = tdir;
    let srcs = pos;
    if (dest === null) {
      if (pos.length < 2) return out;
      dest = pos[pos.length - 1];
      srcs = pos.slice(0, -1);
    }
    let isDir = tdir !== null || dest.endsWith('/');
    // `superset` (the write pre-check, no directory known): the targets of both answers
    if (!isDir && !superset) {
      try { isDir = fs.statSync(path.resolve(cwd || process.cwd(), dest)).isDirectory(); } catch (_) { isDir = false; }
    }
    if (isDir || superset) for (const s of srcs) keep(path.posix.join(dest, basename(s)));
    if (!isDir) keep(dest);
    if (verb === 'mv') for (const s of srcs) keep(s);
  }
  return out;
}

// cdAwareContexts(segments, delims, payload) -> per segment, the list of
// { cwd, cwdUnknown } it may run in. A literal `cd` before `&&` moves the cwd;
// before `;`/`||`/newline both cwds stay possible; a non-literal `cd` makes
// the cwd unknown.
function cdAwareContexts(segments, delims, payload) {
  const sp = require('./lib/scratchpad.js');
  const start = sp.realpathOrSelf(path.resolve((payload && typeof payload.cwd === 'string' && payload.cwd) || process.cwd()));
  let cur = [{ cwd: start, cwdUnknown: false }];
  const out = [];
  for (let i = 0; i < segments.length; i++) {
    out.push(cur);
    const d = delims[i];
    if (d !== '&&' && d !== ';' && d !== '||' && d !== '\n') continue;
    const toks = tokenizeQuoted(segments[i]);
    if (toks[0] !== 'cd') continue;
    const rawArg = segments[i].trim().slice(2).trim();
    const arg = toks[1];
    let next;
    if (toks.length !== 2 || !arg || arg === '-' || RX127.test(rawArg)) {
      next = cur.map((c) => ({ cwd: c.cwd, cwdUnknown: true }));
    } else {
      next = cur.map((c) => ({
        cwd: sp.realpathOrSelf(path.resolve(c.cwd, arg)),
        cwdUnknown: c.cwdUnknown && !path.isAbsolute(arg),
      }));
    }
    const merged = d === '&&' ? next : cur.concat(next);
    const seen = new Set();
    cur = merged.filter((c) => {
      const k = c.cwd + '\0' + c.cwdUnknown;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    }).slice(0, T.cdContextsMax);
  }
  return out;
}

// ---------------------------------------------------------------------------
// Script-file runs and inline interpreter code (coordinator drift, Phase 4).
// A script run is WORK unless an ordered exemption applies: an anti-hall CLI
// (T.antiHallCli), an anti-hall plugin root, a binary/non-file direct
// exec, a freshness-proof managed location, a tracked-and-clean (or
// non-coordinator-writable, old) repo script, or an old script in a personal
// tool dir. Inline `-c`/`-e` code is WORK when it runs state-changing git/gh
// or writes a literal non-notes repo file (precise, blockable); looser matches
// are count-only. Nothing here is executed.
// ---------------------------------------------------------------------------

// argvWithoutRedirects(segment) -> dequoted tokens minus redirect tokens (and a bare operator's target).
function argvWithoutRedirects(segment) {
  const raw = tokenizeQuoted(segment);
  const toks = [];
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] !== '' && REDIRECT_TOKEN_RE.test(raw[i])) { if (BARE_REDIRECT_TOKEN_RE.test(raw[i])) i++; continue; }
    toks.push(raw[i]);
  }
  return toks;
}

// scriptRunToken(segment) -> { token, direct } for `<interpreter> [flags] <file>`
// or a direct exec (argv[0] contains `/`), else null. source/., inline
// -c/-e/-E, -m, `bash -n` and stdin are never script runs.
function scriptRunToken(segment) {
  const verb = effectiveVerb(segment).replace(/["']/g, '');
  if (!verb || verb === 'source' || verb === '.') return null;
  const toks = argvWithoutRedirects(segment);
  const vi = toks.findIndex((t) => basename(t).toLowerCase() === verb);
  if (vi === -1) return null;
  if (T.scriptInterpreters.has(verb)) {
    const fam = T.scriptShells.has(verb) ? 'shell' : verb.startsWith('python') ? 'python' : verb === 'node' ? 'node' : 'rubyperl';
    for (let i = vi + 1; i < toks.length; i++) {
      const t = toks[i];
      if (t === '--') return toks[i + 1] ? { token: toks[i + 1], direct: false } : null;
      if (t === '-') return null;
      if (RX128.test(t) && t.length > 1) {
        if (T.scriptNotRunFlag[fam].test(t)) return null;
        if (T.scriptValueFlags[fam].has(t)) i++;
        continue;
      }
      return { token: t, direct: false };
    }
    return null;
  }
  return toks[vi].includes('/') ? { token: toks[vi], direct: true } : null;
}

// hookHomeRaw() -> the hook's HOME (resolveHome), '' when unavailable; hookHome() realpath'd.
function hookHomeRaw() {
  try { return io.homeOf(guardEnv) || ''; } catch (_) { return ''; }
}
function hookHome() {
  const h = hookHomeRaw();
  return h ? require('./lib/scratchpad.js').realpathOrSelf(h) : '';
}

// resolveScriptPath(token, ctx) -> { real } | { unresolvable: true } | null
// (null: a relative path under an unknown cwd). `~` expands from HOME,
// `$NAME`/`${NAME}` from process.env (PWD = the effective cwd).
function resolveScriptPath(token, ctx) {
  let t = String(token);
  if (t === '~' || t.startsWith('~/')) {
    const h = hookHomeRaw();
    if (!h) return { unresolvable: true };
    t = h + t.slice(1);
  }
  if (RX129.test(t)) return { unresolvable: true };
  let unset = false;
  t = t.replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)/g, (m, a, b) => {
    const name = a || b;
    const v = name === 'PWD' ? ctx.cwd : guardEnv[name];
    if (typeof v !== 'string' || !v) { unset = true; return ''; }
    return v;
  });
  if (unset || t.includes('$')) return { unresolvable: true };
  if (!path.isAbsolute(t)) {
    if (ctx.cwdUnknown) return null;
    t = ctx.cwd.replace(RX8, '') + '/' + t;
  }
  try { return { real: fs.realpathSync.native(t) }; } catch (_) {
    return { real: require('./lib/scratchpad.js').realpathOrSelf(path.resolve(t)) };
  }
}

// isTextScript(real, st) -> true for a regular file starting with `#!` or with
// no ELF/Mach-O magic in its first 4 bytes; false on a read error.
function isTextScript(real, st) {
  if (!st || !st.isFile()) return false;
  const hex = ah.fs.readHeadHex(real, 4);
  if (hex === null) return false;
  if (hex.length >= 4 && hex.slice(0, 4) === '2321') return true; // "#!"
  return !T.binaryMagics.includes(hex);
}

// gitCleanTracked(root, abs, cache) -> true only when `git status --porcelain
// --ignored -- <rel>` prints nothing (tracked and clean). Memoised per call.
// GIT_OPTIONAL_LOCKS=0: a read-only probe must not refresh/lock .git/index.
function gitCleanTracked(root, abs, cache) {
  const key = root + '\0' + abs;
  if (cache && cache.has(key)) return cache.get(key);
  let clean = false;
  try {
    const out = require('child_process').execFileSync('git', ['status', '--porcelain=v1', '--ignored', '--', path.relative(root, abs)],
      { cwd: root, encoding: 'utf8', timeout: T.gitStatusTimeout, stdio: ['ignore', 'pipe', 'ignore'], env: Object.assign({}, guardEnv, { GIT_OPTIONAL_LOCKS: '0' }) });
    clean = String(out).trim() === '';
  } catch (_) { clean = false; }
  if (cache) cache.set(key, clean);
  return clean;
}

// scriptPathVerdict(real, info) -> { work, step } (pure). info = { root, home,
// fresh, isScratchOrTmp, notesTarget: () => bool, gitClean: () => bool }.
// Decision 3 steps 5-8, first match wins.
function scriptPathVerdict(real, info) {
  const i = info || {};
  const under = (dir) => !!dir && real.startsWith(dir.replace(RX8, '') + '/');
  const root = i.root || null;
  const home = i.home || '';
  const inRoot = !!root && under(root);
  if (i.isScratchOrTmp || (root && under(path.join(root, '.anti-hall')))) return { work: true, step: 'scratch' };
  if (RX130.test(real) || (RX131.test(real) && !inRoot)
    || (home && T.homeManaged.some((d) => under(path.join(home, d))))
    || RX132.test(real) || RX133.test(real)) {
    return { work: false, step: 'managed' };
  }
  if (inRoot) {
    if (!i.fresh && !i.notesTarget()) return { work: false, step: 'in-repo' };
    return { work: !i.gitClean(), step: 'in-repo' };
  }
  if (home && T.homePersonal.some((d) => under(path.join(home, d)))) return { work: !!i.fresh, step: 'outside' };
  return { work: true, step: 'outside' };
}

// scriptFileRun(segment, ctx, payload, opts, cache, rootOf) -> null | { path, step }
// (non-null = a WORK script run). Steps 1-4 here, 5-8 in scriptPathVerdict.
function scriptFileRun(segment, ctx, payload, opts, cache, rootOf) {
  const run = scriptRunToken(segment);
  if (!run) return null;
  const r = resolveScriptPath(run.token, ctx);
  if (!r) return null;
  if (r.unresolvable) return { path: run.token, step: 'unresolvable' };
  if (antiHallCliMatch(segment)) return null;
  const real = r.real;
  if (isInsideAntiHallPlugin(real)) return null;
  let st = null;
  try { st = fs.statSync(real); } catch (_) { st = null; }
  if (run.direct && !isTextScript(real, st)) return null;
  const sp = require('./lib/scratchpad.js');
  const eg = require('./edit-guard.js');
  const home = hookHome();
  const { toplevel } = rootOf(ctx.cwd);
  const root = toplevel || ctx.cwd;
  // A tmp-root path counts as scratch only outside the cwd's git work tree and
  // outside HOME (a HOME that itself lives under a tmp root keeps its own steps).
  const inHome = !!home && sp.isInsideDir(real, home);
  const isScratchOrTmp = isScratchpadOrTmpPath(real, { payload, ownOnly: true })
    || (isScratchpadOrTmpPath(real, { payload }) && !(toplevel && sp.isInsideDir(real, toplevel)) && !inHome);
  const v = scriptPathVerdict(real, {
    root,
    home,
    fresh: !!st && st.isFile() && st.mtimeMs >= opts.sessionStartTs,
    isScratchOrTmp,
    notesTarget: () => eg.isNotesTarget(real, root, Object.assign({}, payload, { cwd: root })),
    gitClean: () => (toplevel ? gitCleanTracked(toplevel, real, cache) : false),
  });
  return v.work ? { path: real, step: v.step } : null;
}

const INLINE_EXEC_RE = /\b(?:subprocess|system|exec|execSync|execFileSync|spawn|spawnSync|popen|child_process)\b|\brun\s*\(|`/;
const INLINE_GIT_GH_LITERAL_RE = /(['"`])\s*((?:git|gh)\s[^'"`]*)\1/g;
const INLINE_GIT_GH_ARRAY_RE = /\[\s*(['"])(git|gh)\1((?:\s*,\s*(['"])[^'"]*\4)*)\s*\]/g;
const INLINE_OPEN_RE = /\bopen\s*\(\s*(['"])([^'"]+)\1\s*,\s*(['"])([^'"]*)\3\s*[,)]/g;
const INLINE_OPEN_NONLIT_RE = /\bopen\s*\(\s*[^'"\s)][^,)]*,\s*(['"])([^'"]*)\1\s*[,)]/g;
const INLINE_PERL_OPEN3_RE = /\bopen\s*\(?\s*(?:my\s+)?[$\w]+\s*,\s*(['"])\s*\+?(>>?|\+<)[:\w]*\s*\1\s*,\s*(['"])([^'"]+)\3/g;
// Perl dup modes (>&, >&=, >>&, 2-arg >-) open an existing handle, not a file: the 3-arg
// mode class [:\w]* cannot consume `&`, and the 2-arg target excludes `&`, `=`, `-` as first char.
const INLINE_PERL_OPEN2_RE = /\bopen\s*\(?\s*(?:my\s+)?[$\w]+\s*,\s*(['"])\s*\+?>>?\s*([^'"\s>&=-][^'"\s]*)\s*\1/g;
const INLINE_WRITEFILE_RE = /(?:(?:write|append)File(?:Sync)?|createWriteStream)\(\s*(['"])([^'"]+)\1/g;
const INLINE_FILE_WRITE_RE = /(?:File|IO)\.write\(\s*(['"])([^'"]+)\1/g;
const INLINE_WRITE_NONLIT_RE = /(?:(?:write|append)File(?:Sync)?|(?:File|IO)\.write)\(\s*[^'"\s)]/;
const INLINE_REDIRECT_RE = /['"][^'"]*\s>>?\s*([\w./~-]+)/;
const isWriteMode = (m) => RX134.test(m) && RX135.test(m);

// inlineCodeBody(segment) -> the `python|python3 -c` / `perl|ruby|node -e|-E`
// code string, or null when the segment carries none.
function inlineCodeBody(segment) {
  const verb = effectiveVerb(segment).replace(/["']/g, '');
  if (!T.inlineVerbs.has(verb)) return null;
  const toks = tokenizeQuoted(segment);
  const vi = toks.findIndex((t) => basename(t).toLowerCase() === verb);
  const flags = verb.startsWith('python') ? T.inlinePythonFlags : T.inlineOtherFlags;
  // python, perl and ruby also run code written onto the flag: `-c<CR>code` is one word to the shell
  const glued = (t) => flags.includes(t.slice(0, 2)) && /^[\r\v\f]/.test(t.slice(2));
  const fi = toks.findIndex((t, k) => k > vi && (flags.includes(t) || glued(t)));
  if (vi === -1 || fi === -1) return null;
  if (glued(toks[fi])) return toks[fi].slice(2);
  return typeof toks[fi + 1] === 'string' ? toks[fi + 1] : null;
}

// inlineWriteLiterals(segment) -> literal paths inline code writes: open(<lit>,
// <write mode>), (write|append)File[Sync](<lit>), File/IO.write(<lit>). A
// non-literal target is not returned (unknowable, fail open).
function inlineWriteLiterals(segment) {
  const body = inlineCodeBody(segment);
  if (body === null) return [];
  const literals = [];
  for (const m of body.matchAll(INLINE_OPEN_RE)) if (isWriteMode(m[4])) literals.push(m[2]);
  for (const m of body.matchAll(INLINE_PERL_OPEN3_RE)) literals.push(m[4]);
  for (const m of body.matchAll(INLINE_PERL_OPEN2_RE)) literals.push(m[2]);
  for (const m of body.matchAll(INLINE_WRITEFILE_RE)) literals.push(m[2]);
  for (const m of body.matchAll(INLINE_FILE_WRITE_RE)) literals.push(m[2]);
  return literals;
}

// inlineCodeWork(segment, ctx, payload, rootOf) -> null | { precise } for
// `python|python3 -c` / `perl|ruby|node -e|-E` bodies (Decision 3, never executed).
function inlineCodeWork(segment, ctx, payload, rootOf) {
  const body = inlineCodeBody(segment);
  if (body === null) return null;
  const exec = INLINE_EXEC_RE.test(body);
  if (exec) {
    const cmds = [];
    for (const m of body.matchAll(INLINE_GIT_GH_LITERAL_RE)) cmds.push(m[2]);
    for (const m of body.matchAll(INLINE_GIT_GH_ARRAY_RE)) {
      cmds.push([m[2]].concat([...m[3].matchAll(/(['"])([^'"]*)\1/g)].map((x) => x[2])).join(' '));
    }
    if (cmds.some((c) => isStateChangingGitSegment(c) || isHeavyGhSegment(c, c, true))) return { precise: true };
  }
  const sp = require('./lib/scratchpad.js');
  // 'tmp' (tmp/scratch), 'notes' (a coordinator-writable repo file), 'repo' (non-notes repo file) or 'outside'.
  const targetKind = (t) => {
    if (ctx.cwdUnknown && !path.isAbsolute(t) && !t.startsWith('~')) return 'outside';
    const expanded = t === '~' || t.startsWith('~/') ? hookHomeRaw() + t.slice(1) : t;
    const resolved = path.resolve(ctx.cwd, expanded);
    const abs = path.join(sp.realpathOrSelf(path.dirname(resolved)), path.basename(resolved));
    const r = rootOf(ctx.cwd);
    const inTop = !!r.toplevel && sp.isInsideDir(abs, r.toplevel);
    if (isScratchpadOrTmpPath(abs, { payload, ownOnly: true })) return 'tmp';
    if (!inTop && isScratchpadOrTmpPath(abs, { payload })) return 'tmp';
    if (!sp.isInsideDir(abs, r.base)) return 'outside';
    return require('./edit-guard.js').isNotesTarget(abs, r.base, Object.assign({}, payload, { cwd: r.base })) ? 'notes' : 'repo';
  };
  const literals = inlineWriteLiterals(segment);
  let loose = false;
  for (const t of literals) {
    const k = targetKind(t);
    if (k === 'repo') return { precise: true };
    if (k === 'outside') loose = true;
  }
  if ([...body.matchAll(INLINE_OPEN_NONLIT_RE)].some((m) => isWriteMode(m[2])) || INLINE_WRITE_NONLIT_RE.test(body)) loose = true;
  if (exec) {
    const m = body.match(INLINE_REDIRECT_RE);
    if (m && targetKind(m[1]) !== 'tmp') loose = true;
  }
  return loose ? { precise: false } : null;
}


// resolveWriteTarget(t, ctx, payload, rootOf) -> null (an expansion, glob, `~`
// or a relative path under an unknown cwd: unknowable, fail open) or
// { abs, base, toplevel, inBase, scratch }. abs has its directory part
// realpath'd (/tmp -> /private/tmp) and its last component kept, so edit-guard
// still sees a symlink. scratch = this session's own scratchpad, or a tmp root
// outside a git work tree (a repo that lives under /tmp is still a repo).
// base = the cwd's git toplevel, else the session's project base (rootOf).
function resolveWriteTarget(t, ctx, payload, rootOf) {
  if (typeof t !== 'string' || !t || RX136.test(t) || t.startsWith('~')) return null;
  if (ctx.cwdUnknown && !path.isAbsolute(t)) return null;
  const sp = require('./lib/scratchpad.js');
  const resolved = path.resolve(ctx.cwd, t);
  const abs = path.join(sp.realpathOrSelf(path.dirname(resolved)), path.basename(resolved));
  const r = rootOf(ctx.cwd);
  const inTop = !!r.toplevel && sp.isInsideDir(abs, r.toplevel);
  const scratch = isScratchpadOrTmpPath(abs, { payload, ownOnly: true })
    || (!inTop && isScratchpadOrTmpPath(abs, { payload }));
  return { abs, base: r.base, toplevel: r.toplevel, inBase: sp.isInsideDir(abs, r.base), scratch };
}

// projectRootResolver(payload) -> rootOf(cwd) -> { toplevel, base }, memoised.
// base = the cwd's git toplevel; with none, the SESSION's project base (the
// payload cwd's toplevel, or the payload cwd itself). A `cd` into a non-git
// dir (e.g. ~/.claude/projects/<slug>/memory) does not make that dir a
// project root: its files are judged against the session project, as an
// Edit-tool write to the same file would be.
function projectRootResolver(payload) {
  const sp = require('./lib/scratchpad.js');
  const p = payload || {};
  const roots = new Map();
  const startCwd = sp.realpathOrSelf(path.resolve((typeof p.cwd === 'string' && p.cwd) || process.cwd()));
  const rootOf = (cwd) => {
    if (!roots.has(cwd)) {
      let toplevel = null;
      try { toplevel = require('../companion/lib/identity.js').resolveContext(cwd, { missingPath: 'ancestor' }).toplevel || null; } catch (_) { toplevel = null; }
      if (toplevel) toplevel = sp.realpathOrSelf(toplevel);
      const base = toplevel || (cwd === startCwd ? cwd : rootOf(startCwd).base);
      roots.set(cwd, { toplevel, base });
    }
    return roots.get(cwd);
  };
  return rootOf;
}

// shellRunPayloads(segments, text) -> the command strings these segments run
// inline: `sh -c '<cmd>'`, `eval <cmd>`, and a heredoc fed to a shell
// (`bash <<EOF` with no -c: the body is a script, not data).
// withIndex: return [{ cmd, i }] (i = the segment that runs it) instead.
// Whether the Bash write scan could find a target Node would judge, in the command or anything it runs inline: no cwd is needed to
// say that nothing can be a write target (a target Node skips without looking at the file system, one with an expansion or glob
// character or a leading `~`, does not count). It lets the edit parity skip the repository questions for the common command.
function cmdResolvableTarget(t) {
  if (!t) return false;
  for (const ch of T.unknowable) if (t.includes(ch)) return false;
  return t.charAt(0) !== '~';
}
function cmdMayWrite(command, depth) {
  if (typeof command !== 'string' || !command.trim() || command.length > T.maxLen) return false;
  const masked = RX137.test(command) ? maskProcessSubstitutions(command) : { text: command, inners: [] };
  const text = blankTestOperators(masked.text);
  const { segments } = splitSegmentsDetailed(text.replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}(?![A-Za-z0-9_])/g, '$$$1'));
  for (const seg of segments) {
    if (effectiveVerb(seg) === 'git') continue; // a git segment never adds an edit block
    if (bashWriteTargets(seg, undefined, true).some(cmdResolvableTarget)) return true;
    const body = inlineCodeBody(seg);
    if (body !== null && T.inlineWriteMarkers.some((m) => body.includes(m))) return true;
  }
  if (depth < T.maxDepth) {
    const inner = shellRunPayloads(segments, text);
    inner.push(...extractSubstitutions(text), ...masked.inners);
    return inner.some((s) => cmdMayWrite(s, depth + 1));
  }
  return false;
}

function shellRunPayloads(segments, text, withIndex) {
  const out = [];
  let bodies = null;
  const add = (cmd, i) => out.push(withIndex ? { cmd, i } : cmd);
  segments.forEach((seg, i) => {
    const c = extractShellCPayload(seg);
    if (c) add(c, i);
    const e = extractEvalPayload(seg);
    if (e) add(e, i);
    if (!c && T.shellVerbs.has(effectiveVerb(seg)) && seg.includes('<<')) {
      if (!bodies) bodies = segmentHeredocBodies(segments, text);
      const b = bodies[i] || [];
      if (b.length && b[b.length - 1]) add(b[b.length - 1], i);
    }
  });
  return out;
}

// forEachShellSegment(command, payload, fn) -> calls fn(seg, ctxs, segments,
// delims, i) for every segment of `command` and, up to depth 3, of the
// commands it runs inline (`sh -c`, eval, `$(…)`, backticks, `>(…)`). ctxs =
// the cd-aware cwds the segment may run in. The same walk classifyBashWork
// does; used by lib/shell-writes.js. No-op on non-string / oversized input.
function forEachShellSegment(command, payload, fn, depth = 0) {
  if (typeof command !== 'string' || !command.trim() || command.length > T.maxLen) return;
  const p = payload || {};
  const masked = RX137.test(command) ? maskProcessSubstitutions(command) : { text: command, inners: [] };
  masked.text = blankTestOperators(masked.text);
  const { segments, delims } = splitSegmentsDetailed(masked.text.replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}(?![A-Za-z0-9_])/g, '$$$1'));
  const ctxs = cdAwareContexts(segments, delims, p);
  segments.forEach((seg, i) => fn(seg, ctxs[i], segments, delims, i, masked.text));
  if (depth >= T.maxDepth) return;
  // An inline command runs in its segment's cwd: recurse with that cwd when it
  // is the one known cwd, else skip it (its relative targets are unknowable).
  for (const { cmd, i } of shellRunPayloads(segments, masked.text, true)) {
    const c = ctxs[i] || [];
    if (c.length === 1 && !c[0].cwdUnknown) forEachShellSegment(cmd, Object.assign({}, p, { cwd: c[0].cwd }), fn, depth + 1);
  }
  for (const sub of extractSubstitutions(masked.text).concat(masked.inners)) forEachShellSegment(sub, payload, fn, depth + 1);
}

// opts.env: score under that env (the caller's evaluate() env), restored on return.
function classifyBashWork(command, payload, opts = {}, depth = 0, shared = null) {
  if (depth !== 0 || !opts || !opts.env) return classifyBashWorkImpl(command, payload, opts, depth, shared);
  const prev = guardEnv;
  guardEnv = opts.env;
  try { return classifyBashWorkImpl(command, payload, opts, depth, shared); } finally { guardEnv = prev; }
}

function classifyBashWorkImpl(command, payload, opts = {}, depth = 0, shared = null) {
  const res = { work: false, blockable: false, labels: new Set(), editBlocks: [], editHard: [] };
  if (typeof command !== 'string' || !command.trim() || command.length > T.maxLen) return res;
  const o = Object.assign({ sessionStartTs: ah.clock.now() - 21600000 }, opts || {});
  const p = payload || {};
  const sh = shared || { command, gitCache: new Map(), trusted: undefined };
  const trusted = () => {
    if (sh.trusted === undefined) {
      try { sh.trusted = !!matchedProjectCommandAllowPattern(sh.command, (typeof p.cwd === 'string' && p.cwd) || ''); } catch (_) { sh.trusted = false; }
    }
    return sh.trusted;
  };
  const eg = require('./edit-guard.js');
  // Session project roots (see projectRootResolver).
  const rootOf = projectRootResolver(p);
  const blocks = new Set();
  const hard = new Set(); // blocked targets whose verdict is not the plain delegation block (the trusted allowlist, handover redirects)

  const masked = RX137.test(command) ? maskProcessSubstitutions(command) : { text: command, inners: [] };
  // `(( n > 5 ))` / `$((3 > 2))`: the splitter cuts at `(`, so comparisons are
  // blanked before splitting or they would read as redirects.
  masked.text = blankTestOperators(masked.text);
  // `${NAME}` -> `$NAME` (not before an identifier char): the splitter cuts at braces.
  const { segments, delims } = splitSegmentsDetailed(masked.text.replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}(?![A-Za-z0-9_])/g, '$$$1'));
  const ctxs = cdAwareContexts(segments, delims, p);
  segments.forEach((seg, i) => {
    let segWork = false;
    let recovery = false;
    if (isStateChangingGitSegment(seg)) {
      segWork = true;
      res.labels.add('git');
      if (isRecoveryGitSegment(seg)) { recovery = true; res.labels.add('recovery'); }
    }
    if (isHeavyGhSegment(seg, command)) { segWork = true; res.labels.add('gh'); }
    const isGit = effectiveVerb(seg) === 'git';
    for (const ctx of ctxs[i]) {
      if (!o.editOnly && commandCandidateSegments(seg).some((candidate) => scriptFileRun(candidate, ctx, p, o, sh.gitCache, rootOf)) && !trusted()) { segWork = true; res.labels.add('script'); }
      const inl = o.editOnly ? null : inlineCodeWork(seg, ctx, p, rootOf);
      if (inl) {
        res.work = true;
        res.labels.add('inline');
        if (inl.precise) segWork = true;
      }
      // Inline-code literal targets (python -c open(..,'w')) only feed the
      // edit block; their WORK count already comes from inlineCodeWork above.
      const targets = bashWriteTargets(seg, ctx.cwd).map((t) => [t, true])
        .concat(inlineWriteLiterals(seg).map((t) => [t, false]));
      for (const [t, countsAsWork] of targets) {
        const w = resolveWriteTarget(t, ctx, p, rootOf);
        if (!w || w.scratch || !w.inBase) continue; // F3 judges writes into the session project only
        const egPayload = Object.assign({}, p, { cwd: w.base });
        if (countsAsWork && !eg.isNotesTarget(w.abs, w.base, egPayload)) {
          segWork = true;
          res.labels.add('repo-write');
        }
        if (!isGit) {
          const ev = eg.editVerdict(w.abs, w.base, egPayload);
          if (ev !== 'allow') blocks.add(w.abs);
          if (ev !== 'allow' && ev !== 'block') hard.add(w.abs);
        }
      }
    }
    if (segWork) {
      res.work = true;
      if (!recovery) res.blockable = true;
    }
  });

  if (depth < T.maxDepth) {
    const inner = shellRunPayloads(segments, masked.text);
    inner.push(...extractSubstitutions(masked.text), ...masked.inners);
    for (const sub of inner) {
      const r = classifyBashWork(sub, payload, o, depth + 1, sh);
      res.work = res.work || r.work;
      res.blockable = res.blockable || r.blockable;
      for (const l of r.labels) res.labels.add(l);
      for (const b of r.editBlocks) blocks.add(b);
      for (const b of r.editHard) hard.add(b);
    }
  }
  res.editBlocks = [...blocks];
  res.editHard = [...hard];
  return res;
}

// Returns the decision ({exitCode, stdout, stderr}); every block is a RETURNED
// io.blockDecision(), never an exit, so the fail-open try/catch blocks below
// cannot swallow it. `payload` is the parsed stdin (undefined when unreadable).

// ---------------------------------------------------------------------------------------------------------------------
// the decision (hooks/command-guard.js `main`)

// guard-io `homeOf(env)`: HOME, else USERPROFILE; with neither the hook asks the system, which is not reproduced
var io = {
  homeOf: function () {
    var h = ah.env.get(ah.cfg('env.home'));
    if (h === null || h === '') h = ah.env.get(ah.cfg('env.home_alt'));
    if (h === null || h === '') { ah.unable('command:home_of'); h = ah.env.passwdHome() || ''; }
    return h;
  },
};
var guardEnv = process.env;
var bm = function () { return LIB['./lib/block-message.js']; };

function lightList() { return S.light; }
function antiHallCliMatch(segment) {
  return T.antiHallCli.some(function (re) { return re.test(segment); }) || launcherRegexes(segment).some(function (re) { return re.test(segment); });
}

// anchoredAntiHallStableLauncher: `node ~/.anti-hall/bin/<script>` in any of the forms the request's homes allow
function launcherRegexes(cmd) {
  if (cmd.toLowerCase().indexOf(ah.cfg('command.launcher_marker')) < 0) return [];
  var homes = [], sh = spawn.stateHome();
  if (sh.unknown) ah.unable('command:launcher_no_home');
  if (sh.ok) homes.push(sh.ok);
  var pw = ah.env.passwdHome();
  if (pw && homes.indexOf(pw) < 0) homes.push(pw);
  var alt = '(?:~|"?\\$\\{HOME\\}"?|\\$HOME' + (homes.length ? '|' + homes.map(cmdEsc).join('|') : '') + ')';
  return ah.cfg('command.launcher_scripts').map(function (s) {
    return new RegExp('^\\s*(?:[A-Za-z_][A-Za-z0-9_]*=\\S*\\s+)*node\\s+' + alt + '[\\\\/]\\.anti-hall[\\\\/]bin[\\\\/]' + cmdEsc(s) + '(?=\\s|$)', 'i');
  });
}

function blockExact(reason) {
  return { exact: { code: 2, out: JSON.stringify({ decision: 'block', reason: reason }) + '\n', err: reason + '\n' } };
}

// A fail-open block of Node: its own failures allow, ours (a question only the hook can answer, a stack overflow) defer.
function guarded(fn) {
  try { return fn(); } catch (e) { if (cmdFatal(e)) throw e; ah.log('command_swallowed', String((e && e.stack) || e)); return undefined; }
}

function irBlocked(kind) { ah.metric('inline_rule_blocked', ['guard', ah.cfg('inline_rule.guard_command'), 'kind', ah.cfg(kind)]); } // R-inline (guards.inlineRule)

// GH #800 owner-approval pass-through (switch guards.ownerApprovalPass, default off; config in defaults/owner_approval.toml).
// The approval is BOUND to the exact command: the assistant message right before the owner's approving prompt must propose ONE
// command (a single command-shaped code span or block, in its final paragraph, which ends with a question, no negation near it), the
// owner's prompt must be a short plain "yes", and the executed command must equal that command after whitespace normalisation. One approving prompt lifts one run (its uuid is claimed once in the session state).
function ownerEntryText(e) {
  const c = e && e.message && e.message.content;
  if (typeof c === 'string') return c;
  if (!Array.isArray(c)) return '';
  return c.filter(function (b) { return b && b.type === 'text' && typeof b.text === 'string'; }).map(function (b) { return b.text; }).join('\n');
}

// The latest GENUINE owner prompt of the transcript: an entry the host tagged origin.kind = human (never a tool result, a
// cross-session or teammate message, a system note or a sidechain entry), with the assistant text right before it.
// {text, ts, uuid, prev}, or null when none is found or readable.
function ownerLatestPrompt(payload) {
  const tp = payload && payload.transcript_path;
  if (typeof tp !== 'string' || tp === '') return null;
  const keep = [['type'], ['uuid'], ['origin', 'kind'], ['isMeta'], ['isSidechain'], ['timestamp'], ['message', 'content'], ['message', 'content', '*', 'type'], ['message', 'content', '*', 'text']];
  const r = ah.transcript.tailEntries(tp, ah.cfgNum('owner_approval.window_bytes'), ah.cfgNum('owner_approval.line_max_bytes'), keep, ah.cfgNum('owner_approval.max_lines'));
  if (r === null || !Array.isArray(r.lines)) return null;
  const human = ah.cfg('owner_approval.prompt_origin_kind');
  const entry = function (i) {
    let e = r.lines[i][1];
    if (typeof e === 'string') { try { e = JSON.parse(e); } catch (x) { return null; } }
    return e && typeof e === 'object' ? e : null;
  };
  const genuine = function (e) {
    if (!e || e.type !== 'user' || e.isMeta || e.isSidechain || !e.origin || e.origin.kind !== human) return false;
    const c = e.message && e.message.content;
    return !(Array.isArray(c) && c.some(function (b) { return b && b.type === 'tool_result'; }));
  };
  for (let i = r.lines.length - 1; i >= 0; i--) {
    const e = entry(i);
    if (!genuine(e)) continue;
    const t = ownerEntryText(e);
    if (t.trim() === '') continue;
    let prev = '';
    for (let j = i - 1; j >= 0; j--) {
      const p = entry(j);
      if (!p || p.isSidechain) continue;
      if (genuine(p)) break; // another owner prompt came in between: no assistant text is "right before" this one
      if (p.type === 'assistant') { const pt = ownerEntryText(p); if (pt.trim() !== '') { prev = pt; break; } }
    }
    return { text: t, ts: typeof e.timestamp === 'string' ? e.timestamp : '', uuid: typeof e.uuid === 'string' ? e.uuid : '', prev: prev };
  }
  return null;
}

function ownerNorm(s) { return String(s).replace(new RegExp(ah.cfg('owner_approval.ws_re'), 'g'), ' ').trim(); }

// The code spans an assistant text quotes: each fenced block and each inline code span, as {cmd (whitespace-normalised), raw (as written)}.
function ownerSpans(t) {
  const out = [];
  const take = function (re, str) {
    const g = new RegExp(re, 'g');
    let m;
    while ((m = g.exec(str)) !== null) { out.push({ cmd: ownerNorm(m[1]), raw: m[0] }); if (m[0] === '') g.lastIndex++; }
  };
  take(ah.cfg('owner_approval.quote_fenced_re'), t);
  take(ah.cfg('owner_approval.quote_inline_re'), t.replace(new RegExp(ah.cfg('owner_approval.quote_fenced_re'), 'g'), ' '));
  return out;
}

// The ONE command the assistant text proposes, or null. The text must hold exactly one command-shaped span (owner_approval.command_shape_re:
// two spans = ambiguous), it must sit in the FINAL paragraph, that paragraph must end like a question, and no negation word may stand near the span.
function ownerQuotedCommand(t) {
  const paras = String(t).trim().split(new RegExp(ah.cfg('owner_approval.paragraph_re')));
  const last = paras[paras.length - 1];
  const shape = new RegExp(ah.cfg('owner_approval.command_shape_re'));
  const cmds = function (s) { return ownerSpans(s).filter(function (sp) { return shape.test(sp.cmd); }); };
  const all = cmds(String(t));
  const inLast = cmds(last);
  if (all.length !== 1 || inLast.length !== 1) return null;
  if (!new RegExp(ah.cfg('owner_approval.question_end_re')).test(last)) return null;
  const sp = inLast[0];
  const at = last.indexOf(sp.raw);
  const w = ah.cfgNum('owner_approval.negation_window_chars');
  const near = last.slice(Math.max(0, at - w), at) + ' ' + last.slice(at + sp.raw.length, at + sp.raw.length + w);
  const words = ah.cfg('owner_approval.negation_words');
  if (words.length && new RegExp('(?:^|[^A-Za-z0-9_])(?:' + words.join('|') + ')(?![A-Za-z0-9_])', 'i').test(near)) return null;
  return sp.cmd;
}

// The one eligible kind of a command (owner_approval.kinds), or null: ONE shell segment, no chain/pipe/substitution/-c/eval, and a
// target (the PR number, the script path): a bare `gh pr merge` is never eligible.
function ownerApprovalKind(command) {
  if (new RegExp(ah.cfg('owner_approval.chain_re')).test(command)) return null;
  if (extractSubstitutions(command).length) return null;
  const segs = splitSegments(command).filter(function (x) { return x.trim() !== ''; });
  if (segs.length !== 1) return null;
  const seg = segs[0];
  if (extractShellCPayload(seg) || extractEvalPayload(seg)) return null;
  if (!isHeavySegment(seg, command)) return null;
  const kinds = ah.cfg('owner_approval.kinds');
  for (let k = 0; k < kinds.length; k++) {
    const m = new RegExp(kinds[k].segment_re).exec(seg);
    if (m) return m[1] ? { id: kinds[k].id, target: m[1] } : null;
  }
  return null;
}

// Is the owner's prompt a plain short approval? An approval word, no negation/question, no relay/paste marker, not only a quote.
function ownerPromptApproves(promptText) {
  if (promptText.length > ah.cfgNum('owner_approval.max_prompt_chars')) return false;
  const low = promptText.toLowerCase();
  const marks = ah.cfg('owner_approval.reject_markers');
  for (let i = 0; i < marks.length; i++) if (low.indexOf(String(marks[i]).toLowerCase()) !== -1) return false;
  const own = promptText.replace(new RegExp(ah.cfg('owner_approval.quote_fenced_re'), 'g'), ' ').split(/\r?\n/).filter(function (l) { return !new RegExp(ah.cfg('owner_approval.quote_line_re')).test(l); }).join('\n');
  if (own.trim() === '') return false; // the prompt only quotes
  if (new RegExp(ah.cfg('owner_approval.deny_re'), 'i').test(own)) return false;
  return new RegExp(ah.cfg('owner_approval.approve_re'), 'i').test(own);
}

// One approving prompt lifts one run: its uuid is claimed once (an exclusive create) in the session state. False when it was
// already claimed or the state cannot be written (fail closed: the block stands).
function ownerClaim(uuid, home) {
  try {
    if (!new RegExp(ah.cfg('owner_approval.uuid_re')).test(uuid)) return false;
    const dir = ah.cfg('spawn_ctx.state_root') + '/' + ah.cfg('owner_approval.used_dir');
    ah.commit();
    ah.state.op(home, 'mkdir', dir);
    return ah.state.op(home, 'create', dir + '/' + spawn.sanitize(uuid), JSON.stringify({ at: ah.clock.now() })) === true;
  } catch (e) { if (cmdFatal(e)) throw e; return false; }
}

// Does a never-exempt pattern (owner_approval.never_exempt_re) match the WHOLE command? No prompt lifts it and no `! <cmd>` hint is offered for it.
function ownerNeverExempt(command) {
  const never = ah.cfg('owner_approval.never_exempt_re');
  for (let i = 0; i < never.length; i++) if (new RegExp(never[i], 'i').test(command)) return true;
  return false;
}

// The command with its secrets masked (owner_approval.redact: assignment prefixes `VAR=value`, tokens, --token/--password values,
// credentials in a URL): the form of a command that may appear in a block text or the saved details file.
function ownerRedact(command) {
  const rules = ah.cfg('owner_approval.redact');
  let out = String(command);
  for (let i = 0; i < rules.length; i++) out = out.replace(new RegExp(rules[i].re, rules[i].flags), rules[i].rep);
  return out;
}

// The pass: an advisory (the command runs) when the owner's latest genuine prompt approves exactly this command, else undefined (the block stands).
function ownerApprovalPass(command, payload) {
  if (!ah.settings.bool('owner_approval.sw')) return undefined;
  const count = function (r) { ah.metric('owner_approval_pass', ['result', r]); };
  if (ownerNeverExempt(command)) { count('never_exempt'); return undefined; }
  const kind = ownerApprovalKind(command);
  const prompt = kind ? ownerLatestPrompt(payload) : null;
  const age = prompt ? ah.clock.now() - Date.parse(prompt.ts) : NaN;
  const sh = spawn.stateHome();
  const ok = kind && prompt && age >= 0 && age <= ah.cfgNum('owner_approval.max_age_ms') && ownerPromptApproves(prompt.text)
    && ownerQuotedCommand(prompt.prev) === ownerNorm(command) && sh.ok !== undefined && ownerClaim(prompt.uuid, sh.ok);
  if (!ok) { count('no_approval'); return undefined; }
  count('allowed');
  return { advisory: text.advisoryJson('PreToolUse', text.render(ah.cfg('owner_approval.msg_allowed'), { kind: kind.id, ts: prompt.ts })) };
}

function mainFlow(payload) {
  const isSkipped = (name) => cmdSkipped(name);
  const command = (payload && payload.tool_input && payload.tool_input.command) || '';
  // a command over the classify cap is judged in parts by the Node hook (a head/tail scan the engine does not reproduce): defer it
  // before any parsing (the edit prefilter is false for it, so a gate behind that prefilter never fired)
  // a command over the classify cap is judged in parts (the edit gate below scans its head and tail); the heavy-command gates skip it, as in Node
  let hit;
  // GH #802: no agent writes a session transcript (every agent, inside or outside the session project, even when the command is otherwise allowed)
  hit = guarded(() => {
    if (!ah.settings.bool('transcript_protect.sw') || !command) return undefined;
    const scans = command.length > T.maxLen ? (function () { const bp = cmdBigParts(command); return bp.rest ? [bp.head, bp.rest] : [bp.head]; })() : [command];
    for (let i = 0; i < scans.length; i++) {
      const kind = tp.bashHit(scans[i], payload);
      if (kind) {
        ah.metric('transcript_write_blocked', ['kind', kind]);
        return blockExact(text.message('block', ah.cfg('command.guard_name'), { what: ah.cfg('transcript_protect.msg_what'), why: ah.cfg('transcript_protect.msg_why'), instead: ah.cfg('transcript_protect.msg_instead') }));
      }
      // #1282: the engine's install record (its installers write it from their own process, never through a tool call)
      const rkind = tp.within('record', function () { return tp.bashHit(scans[i], payload); });
      if (rkind) {
        ah.metric('install_record_write_blocked', ['kind', rkind]);
        return blockExact(text.message('block', ah.cfg('command.guard_name'), { what: ah.cfg('transcript_protect.record_msg_what'), why: ah.cfg('transcript_protect.record_msg_why'), instead: ah.cfg('transcript_protect.record_msg_instead') }));
      }
    }
    return undefined;
  });
  if (hit) return hit;
  hit = guarded(() => {
    const devswarmActive = guarded(() => LIB['./lib/devswarm-detect.js'].isDevswarmActive()) || false;
    if (devswarmActive && !isSkipped(ah.cfg('command.dsread_guard'))) {
      const kind = detectHivectlDestructiveRead(command);
      if (kind) return blockExact(buildDevswarmReason(kind, guardEnv));
      const cwd = (payload && payload.cwd) || '';
      const fileKind = detectProtectedFileRead(command, io.homeOf(), cwd);
      if (fileKind) return blockExact(buildRawFileReadReason(fileKind));
    }
    return undefined;
  });
  if (hit) return hit;
  hit = guarded(() => {
    // the serving harness's [guards] lists drive the generic matcher (DevSwarm keeps its detectors above)
    if (!isSkipped(ah.cfg('command.hostcmd_guard'))) {
      const rules = guarded(() => ah.harness.guards());
      if (cb.codexPayload(payload) && ah.env.get(ah.cfg('auto_rotate.env_forward').session)) {
        const mail = ah.cfg('command.codex_worker_mail');
        const sends = { cli_verbs: [ah.cfg('harness.own_mailbox_cli')], value_flags: rules && rules.value_flags, destructive: mail.verbs };
        if (detectHostCommandGuard(command, sends, 0) && !cb.codexLead(payload)) {
          return blockExact(text.message('block', ah.cfg('command.guard_name'), mail));
        }
      }
      // the DevSwarm detectors above own the verbs of command.devswarm_cli_verbs: a harness anchored there is never matched twice
      const hostHit = rules && !(rules.cli_verbs || []).some((v) => T.devswarmVerbs.has(v)) ? detectHostCommandGuard(command, rules, 0, ah.harness, hostGuardOpts(ah.harness)) : null;
      if (hostHit && hostHit.kind === 'destructive' && hostHit.entry === ah.cfg('tab_close.entry') && ah.settings.bool('tab_close.sw_main')) {
        // build #1169: the main session may close an idle tab it opened, or a tab the owner ordered closed; every other close stays refused
        const v = tcVerdict(command, payload, tcLiveEnv(ah.harness));
        if (v === null) return undefined;
        return blockExact(bm().blockMessage({ guard: ah.cfg('command.hostcmd_guard'), what: ah.cfg('tab_close.msg_what').replace('{cmd}', hostHit.entry), why: tcLine(v.why, v.handle), instead: ah.cfg('tab_close.msg_instead'), override: ah.cfg('tab_close.msg_override') }));
      }
      if (hostHit) return blockExact(buildHostCommandReason(hostHit));
    }
    return undefined;
  });
  if (hit) return hit;
  hit = guarded(() => {
    const devswarmActive = guarded(() => LIB['./lib/devswarm-detect.js'].isDevswarmActive()) || false;
    if (devswarmActive && !isSkipped(ah.cfg('command.dssend_guard'))) {
      const sendKind = detectHivectlMessageSend(command);
      if (sendKind) return blockExact(buildDevswarmSendReason(sendKind));
    }
    return undefined;
  });
  if (hit) return hit;
  hit = guarded(() => {
    const { isSubagentByPayload } = LIB['./coordinator-detect.js'];
    if (isSubagentByPayload(payload)
      && settingsGet('guards', 'allowSubagentMailbox') !== true
      && !isSkipped(ah.cfg('command.mailbox_guard'))
      && detectSubagentMailboxTouch(command)) {
      return blockExact(buildSubagentMailboxReason());
    }
    return undefined;
  });
  if (hit) return hit;
  hit = guarded(() => {
    if (!isSkipped(ah.cfg('command.stash_guard'))) {
      const stashSub = detectMutatingGitStash(command);
      if (stashSub) {
        const cwd = (payload && payload.cwd) || '';
        const armed = hasProtectedStashesMarker(cwd) || settingsGet('guards', 'stashGuard') === true;
        if (armed) {
          const subagent = LIB['./coordinator-detect.js'].isSubagentByPayload(payload);
          return blockExact(buildGitStashReason(stashSub, subagent));
        }
      }
    }
    return undefined;
  });
  if (hit) return hit;
  if (isSkipped(ah.cfg('command.guard_name'))) return 'allow';
  guarded(() => { if (!settings.enabled('safety', 'commandGuard')) S.off = true; });
  if (S.off) return 'allow';
  hit = guarded(() => {
    // the read-only role agents (edit_guard.read_only_agent_types) may not write a file through Bash either: sed -i, a redirect, tee, cp/mv...
    // (edit-guard fences their edit tools; wd.bashWrites is the shared parser, a write it cannot name counts). Read-only commands pass.
    if (!ah.settings.bool('edit_guard.setting') || isSkipped(ah.cfg('command.edit_guard_name'))) return undefined;
    const t = payload && typeof payload.agent_type === 'string' ? payload.agent_type : '';
    if (t === '') return undefined;
    const bare = t.slice(t.lastIndexOf(':') + 1).toLowerCase();
    if (!ah.cfg('edit_guard.read_only_agent_types').some(function (a) { return a.toLowerCase() === bare; })) return undefined;
    const cx = { cwd: payload && typeof payload.cwd === 'string' && payload.cwd ? payload.cwd : null };
    if (!wd.bashWrites(command, cx).some(function (w) { return w.abs === null || wd.countablePath(w.abs, cx); })) return undefined;
    return blockExact(text.message('block', ah.cfg('edit_guard.guard_name'), {
      what: text.render(ah.cfg('edit_guard.msg_read_only_what'), { agent: t, tool: 'Bash' }), why: ah.cfg('edit_guard.msg_read_only_why'),
      instead: ah.cfg('edit_guard.msg_read_only_instead'),
    }));
  });
  if (hit) return hit;
  if (!coordinator.isCoordinator(payload)) return 'allow';
  hit = guarded(() => {
    if ((command.length > T.maxLen || cmdMayWrite(command, 0))
      && settingsGet('guards', 'bashEditParity') !== false
      && settings.enabled('safety', 'editGuard')
      && !isSkipped(ah.cfg('command.edit_guard_name'))
      && !matchedProjectCommandAllowPattern(command, (payload && payload.cwd) || '')) {
      var scans = [command];
      if (command.length > T.maxLen) { var bp = cmdBigParts(command); scans = bp.rest ? [bp.head, bp.rest] : [bp.head]; }
      var egHard = false;
      var egRes = scans.map(function (c) { var r = classifyBashWork(c, payload, { editOnly: true }); if (r.editHard.length) egHard = true; return r.editBlocks.length; }); // every part is read: a protected target in any part keeps the block
      if (egRes.some(function (n) { return n > 0; })) {
        // a DevSwarm child workspace is a worker on its own branch (hooks/lib/devswarm-role.js isChildWorker): its edits are its job
        if (cmdChildWorker((payload && payload.cwd) || '')) return undefined;
        if (ah.settings.bool('inline_rule.sw') && !egHard) { // R-inline: stands down while spawning is stopped (decide() counts it and tells the note); the allowlist and handover verdicts keep their block, as edit-guard keeps them
          S.parityStop = sd.applies(payload, ah.cfg('command.edit_guard_name'));
          if (S.parityStop) return undefined;
          irBlocked('inline_rule.kind_write');
        }
        return blockExact(LIB['./edit-guard.js'].delegationReason('Bash (sed -i/perl -i/tee/cp/mv/redirect/inline-code write)', payload.cwd, payload));
      }
    }
    return undefined;
  });
  if (hit) return hit;
  S.light = T.light.concat(launcherRegexes(command));
  S.wrapCwd = wrapScript.cwd(payload);
  const heavyNow = isHeavyCommand(command);
  wrapScript.count(S);
  if (!heavyNow) return 'allow';
  if (commandWrappersCertain(command)) {
    if (guarded(() => settingsGet('guards', 'allowReadOnlyVerify') !== false && settingsGet('guards', 'allowReadOnlyVerifyScripts') !== false && isBoundedScriptRun(command))) return 'allow';
    if (guarded(() => settingsGet('guards', 'allowReadOnlyVerify') !== false && isBoundedVerificationCommand(command, { payload: payload }))) return 'allow';
    if (guarded(() => {
      if (settingsGet('guards', 'projectCommandAllow') !== false) {
        const cwd = (payload && payload.cwd) || '';
        const matched = matchedProjectCommandAllowPattern(command, cwd);
        if (matched) {
          let repoTop = '';
          try { repoTop = LIB['../companion/lib/identity.js'].resolveContext(cwd || process.cwd(), { missingPath: 'ancestor' }).toplevel || ''; } catch (e) { if (cmdFatal(e)) throw e; }
          appendProjectCommandAllowAudit({ cwd: cwd, repo: repoTop, pattern: matched, command: command });
          return true;
        }
      }
      return false;
    })) return 'allow';
    if (guarded(() => {
      if (settingsGet('guards', 'allowPlainPush') !== false) {
        if (isAllowedPlainPushChain(command, (payload && payload.cwd) || '', payload)) return true;
      }
      return false;
    })) return 'allow';
    if (guarded(() => isAllowedScratchCloneSync(command, payload))) return 'allow'; // issue #55: a pull/fetch in a clone outside the session's tree
    if (guarded(() => settingsGet('guards', 'allowBackgroundScratchScripts') !== false && isBackgroundScratchScript(command, payload))) return 'allow';
    if (guarded(() => settingsGet('guards', 'allowGcloudReads') !== false && isAllowedGcloudReadCommand(command))) return 'allow';

    // a DevSwarm child worker commits and pushes its own branch inline (hooks/command-guard.js isChildGitSyncChain)
    if (guarded(() => cmdChildWorker((payload && payload.cwd) || '') && isChildGitSyncChain(command))) return 'allow';
    const approved = guarded(() => ownerApprovalPass(command, payload));
    if (approved) return approved;
  }
  const cls = classifyHeavy(command);
  const remote = !!cls && cls.kind === 'remote';
  const detail = remote ? '' : cls
    ? (cls.kind === 'verb' ? text.render(ah.cfg('command.msg_heavy_detail_verb'), { label: cls.label }) : text.render(ah.cfg('command.msg_heavy_detail_category'), { label: cls.label }))
    : text.render(ah.cfg('command.msg_heavy_detail_category'), { label: ah.cfg('command.heavy_default_label') });
  const devswarmPrimary = guarded(() => LIB['./lib/devswarm-detect.js'].isDevswarmActive() && !LIB['./lib/devswarm-role.js'].isChildWorkspace()) || false;
  let cdJoinHint = '';
  guarded(() => {
    const m = RX138.exec(command);
    if (m && isBoundedVerificationCommand(m[1] + ' &&' + command.slice(m[0].length), { payload: payload })) cdJoinHint = ah.cfg('command.msg_heavy_cd_hint');
  });
  let tierText = false;
  guarded(() => { tierText = devswarmPrimary && LIB['./lib/primary-tier.js'].primaryTierTextOn(guardEnv, (payload && payload.cwd) || process.cwd()); });
  const H = LIB['./lib/host-text.js'];
  const codexHost = H.isCodex(payload);
  // a remote kind is named as classified: a pull or fetch reads from the remote, only a push or a gh write changes it
  const kindText = remote ? (cls && cls.kind === 'remote' && cls.label ? cls.label : ah.cfg('command.msg_heavy_remote')) : ah.cfg('command.msg_heavy_plain');
  const heavyWhat = text.render(ah.cfg('command.msg_heavy_what'), { kind: kindText, detail: detail })
    + (S.wrapperOverflow ? ah.cfg('command.msg_wrapper_ambiguous') : '');
  const SUB = codexHost ? H.CODEX_SUBAGENT : ah.cfg('command.claude_subagent');
  const segNote = guarded(() => heavySegmentNote(command)) || '';
  // the visible block names the rule that fired (the generic brief headline names none): the verb or category label, or the shared remote
  const ruleLabel = cls && cls.label ? cls.label : ah.cfg('command.heavy_default_label');
  const ruleNote = text.render(ah.cfg(remote ? 'command.msg_brief_rule_remote' : 'command.msg_brief_rule'), { kind: kindText, label: ruleLabel });
  const delegateTo = text.render(ah.cfg('command.msg_heavy_delegate'), { to: codexHost ? H.CODEX_CHEAP : SUB });
  // while spawning is stopped (the usage hard stop) there is nobody to delegate to: a heavy command with bounded output runs inline
  const standStop = guarded(() => sd.applies(payload, ah.cfg('command.guard_name')));
  if (standStop && commandWrappersCertain(command)) {
    if (guarded(() => cmdOutputBounded(command))) {
      const standNote = guarded(() => sd.note(payload, standStop)) || '';
      return standNote ? { advisory: text.advisoryJson('PreToolUse', standNote) } : 'allow';
    }
  }
  const allowedShapes = ah.cfg('command.msg_heavy_allowed') + ah.cfg(codexHost ? 'command.msg_heavy_allowed_codex' : 'command.msg_heavy_allowed_claude') + ah.cfg('command.msg_heavy_suite_place') + (standStop ? ' ' + ah.cfg('standdown.msg_bound_hint') : '');
  // Part C (GH #800): the owner can run it themselves; the command shown is REDACTED (secrets masked) and is never offered for a never-exempt command
  const ownerRun = { text: '', saved: '', long: false };
  if (!ownerNeverExempt(command)) {
    const shown = ownerRedact(command);
    if (shown !== command) {
      // secrets were masked: the owner must fill the value in, so the command is named only in the saved details
      ownerRun.text = ah.cfg('owner_approval.msg_owner_run_redacted_long');
      ownerRun.saved = ' ' + text.render(ah.cfg('owner_approval.msg_owner_run_saved_redacted'), { cmd: shown });
      ownerRun.long = true;
    } else {
      ownerRun.text = text.render(ah.cfg('owner_approval.msg_owner_run'), { cmd: shown });
      ownerRun.saved = ' ' + text.render(ah.cfg('owner_approval.msg_owner_run_saved'), { cmd: shown });
      if (shown.length > ah.cfgNum('owner_approval.owner_run_max_chars') || /[\r\n]/.test(shown)) { ownerRun.text = ah.cfg('owner_approval.msg_owner_run_long'); ownerRun.long = true; }
    }
  }
  const reason = text.detailsMessage('block', ah.cfg('command.guard_name'), {
    what: heavyWhat,
    why: ah.cfg(cls && cls.risk ? 'command.msg_remote_block_why' : remote ? 'command.msg_heavy_remote_why' : 'command.msg_heavy_why'),
    instead: (devswarmPrimary && tierText
      ? text.render(ah.cfg('command.msg_heavy_instead_tier'), { delegate: delegateTo, sub: SUB })
      : delegateTo + '.') + cdJoinHint + ownerRedact(segNote) + ownerRun.saved,
    briefInsteadExtra: ownerRun.text,
    details: ownerRun.long,
    allowed: allowedShapes,
    briefExtra: (ownerRedact(segNote) ? ruleNote + ' ' + ownerRedact(segNote) : ruleNote)
      + (S.wrapperOverflow ? ah.cfg('command.msg_wrapper_ambiguous') : ''),
  }, payload && payload.session_id);
  if (ah.settings.bool('inline_rule.sw')) irBlocked(remote ? 'inline_rule.kind_remote' : cls && cls.kind === 'verb' ? 'inline_rule.kind_verb' : 'inline_rule.kind_category');
  return blockExact(reason);
}

// the state of one call: the tables, the per-call state `S`, the hooks directory and a fresh heredoc scan
function cmdBegin(opts) {
  cmdTables();
  S = { unsure: false, off: false, wrapperOverflow: false, light: [], pluginRoot: '' };
  S.pluginRoot = (opts && typeof opts.plugin_root === 'string' && opts.plugin_root) || ah.env.get(ah.cfg('env.plugin_root')) || '';
  __dirname = S.pluginRoot ? S.pluginRoot.replace(RX8, '') + '/hooks' : '';
  shellScan.reset();
}
// true when something only the Node hook can answer came up during the call
function cmdEnd() {
  var bad = S.unsure;
  S = null;
  return bad;
}

function decide(p, opts, event) {
  if (!p || typeof p !== 'object') return null;
  const ti = p.tool_input;
  if (!ti || typeof ti !== 'object' || typeof ti.command !== 'string') return null;
  cmdBegin(opts);
  let v;
  try {
    v = mainFlow(p);
    if (S.parityStop && (v === 'allow' || v == null || (v && v.advisory !== undefined))) { // R-inline: counted; the once-per-session note rides the allow
      ah.metric('inline_rule_standdown', ['guard', ah.cfg('inline_rule.guard_parity')]);
      const n = v && v.advisory !== undefined ? '' : guarded(() => sd.note(p, S.parityStop));
      if (n) v = { advisory: text.advisoryJson(ah.cfg('standdown.pre_event'), n) };
    }
  } finally { cmdEnd(); } // a fatal exception (stack, memory, time) reaches the engine's own failure policy
  return v === null || v === undefined ? 'allow' : v;
}
