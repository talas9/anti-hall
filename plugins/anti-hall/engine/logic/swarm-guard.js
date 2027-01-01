// check = "swarm-guard" (PreToolUse on Agent and Task; the anti fork bomb; also on Workflow and on Bash, where it judges only the weekly
// usage stop and nothing else: see swgWeeklyBlock). Two gates in this order: critical memory pressure
// (available memory under a few percent of the total blocks the spawn) and the spawn rate (the cap per rolling window, counted
// in ~/.anti-hall/swarm-spawns.log under the lock file the Node hook shares). An allowed spawn is recorded, a blocked one is not
// (a blocked retry must never extend the window) but is noted in the trip log, which the decision never reads. The shared-tree
// advisory (a write-capable agent started while another runs in the same tree) rides an allowed spawn. What this script cannot
// reproduce exactly is decided natively and counted (native_unable): a log over the read cap is read from its tail (entries ascend,
// so the window is at the end), a shared-tree note it cannot settle says nothing, and the rate cap still applies. Any trouble taking the lock,
// reading the memory figures or writing the log allows the spawn. Mirrors hooks/swarm-guard.js and lib/shared-tree-note.js.
// Keys and messages: spawn_guards.toml (swarm_guard.*).
'use strict';

function swgToolList(v) {
  if (Array.isArray(v)) return v.map(function (x) { return String(x).trim().toLowerCase(); }).filter(Boolean);
  if (typeof v === 'string' && v.trim()) return v.split(',').map(function (x) { return x.trim().toLowerCase(); }).filter(Boolean);
  return null;
}

// `a || b || c` over the named fields of the spawn input.
function swgFirst(inp, names) {
  for (var i = 0; i < names.length; i++) if (inp[names[i]]) return inp[names[i]];
  return inp[names[names.length - 1]];
}

function swgIsObj(v) { return v !== null && typeof v === 'object'; }

function swgWriteCapable(inp) {
  var i = swgIsObj(inp) ? inp : {};
  var t = typeof i.subagent_type === 'string' ? i.subagent_type.trim().toLowerCase() : '';
  if (t && ah.cfg('swarm_guard.read_only_types').indexOf(t) >= 0) return false;
  var writeTools = ah.cfg('swarm_guard.write_tools');
  var allow = swgToolList(swgFirst(i, ah.cfg('swarm_guard.allow_fields')));
  if (allow && !allow.some(function (x) { return writeTools.indexOf(x) >= 0; })) return false;
  var deny = swgToolList(swgFirst(i, ah.cfg('swarm_guard.deny_fields')));
  if (deny && ah.cfg('swarm_guard.write_tools_every').every(function (x) { return deny.indexOf(x) >= 0; })) return false;
  return !swgReadOnlyBrief(swgBrief(i));
}

// The brief of a spawn (prompt, then description) with its path shorthands written out: after "W=/a/b", "W/c" reads "/a/b/c".
function swgBrief(inp) {
  var i = swgIsObj(inp) ? inp : {}, t = String(i.prompt || '') + '\n' + String(i.description || '');
  var re = new RegExp(ah.cfg('swarm_guard.re_path_alias'), 'g'), names = Object.create(null), m;
  while ((m = re.exec(t)) !== null) if (names[m[1]] === undefined) names[m[1]] = m[2];
  return t.replace(new RegExp(ah.cfg('swarm_guard.re_path_alias_use'), 'g'), function (all, lead, name) { return names[name] === undefined ? all : lead + names[name]; });
}

// True when the brief itself says its agent changes nothing (swarm_guard.re_read_only_brief) and nowhere orders a change
// (swarm_guard.re_write_order, read without the read-only statements and the prohibitions).
function swgReadOnlyBrief(t) {
  var said = new RegExp(ah.cfg('swarm_guard.re_read_only_brief'), 'gi');
  if (!said.test(t)) return false;
  said.lastIndex = 0;
  var rest = t.replace(said, ', ').replace(new RegExp(ah.cfg('swarm_guard.re_prohibition'), 'gi'), ' ');
  return !new RegExp(ah.cfg('swarm_guard.re_write_order'), 'i').test(rest);
}

function swgIsolated(inp) {
  var v = swgIsObj(inp) && typeof inp.isolation === 'string' ? inp.isolation.trim().toLowerCase() : '';
  return ah.cfg('swarm_guard.isolation_values').indexOf(v) >= 0;
}

// The session's working tree: {dirs} (its cwd and git toplevel, lexical and real), null when there is no cwd (the named-tree reading is then off), or 'unsure' (counted).
function swgTree(cwd) {
  if (!cwd || typeof cwd !== 'string') return null;
  var ctx = ah.repo.context(cwd);
  if (ctx.unsure) return 'unsure';
  var dirs = [ah.path.resolveAbs(cwd)];
  if (ctx.toplevel) dirs.push(ah.path.resolveAbs(ctx.toplevel));
  dirs.slice().forEach(function (d) { var r = ah.fs.realpath(d); if (r && dirs.indexOf(r) < 0) dirs.push(r); });
  return { dirs: dirs };
}

// True when `abs` (or, when it exists, its real path) lies inside one of the session tree's directories (lexical and real).
function swgInTree(abs, tree) {
  var cands = [abs], r = ah.fs.realpath(abs);
  if (r && r !== abs) cands.push(r);
  return cands.some(function (a) { return tree.dirs.some(function (d) { return swgUnder(a, d); }); });
}

function swgUnder(abs, dir) {
  if (!dir) return false;
  var rel = ah.path.relative(dir, abs);
  return rel === '' || (rel !== '..' && rel.indexOf('../') !== 0 && !ah.path.isAbsolute(rel));
}

// True when the brief names its own working tree (a clone, worktree, cd or work-in target) at an absolute or ~ path outside the
// session's tree: that agent works in another checkout, so it shares nothing with this one.
// The bare fresh-clone matcher (swarm_guard.re_named_tree_bare, guards.sharedTreeBareClone) runs only after the main one found nothing;
// swgBareHit tells the shared-tree note that the bare matcher alone made the difference, so it can count the exemption once per spawn.
var swgBareHit = false, swgBareSpans = [], swgBareAvoided = false;

// Fail safe: any negation token ("not", "never", "without", "rather than", "n't" ...) anywhere in the sentence that holds the bare statement,
// before or after it and with any words between, keeps the shared-tree note. Only an unambiguous affirmative sentence exempts the spawn.
// Whatever is uncertain WIDENS the sentence, never narrows it: a sentence ends only at a stop, ! or ? before white space and a capital
// letter (never a semicolon), and never inside brackets, quotes, code ticks, emphasis or dashes (an unclosed one runs to the end), after
// an abbreviation, a lone letter or digit, or in an ellipsis. A single quote or emphasis mark opens a span only by its place in the text
// (swarm_guard.bare_mark_groups): an apostrophe in a word opens nothing. The negation test then reads the unmasked sentence, with path
// words blanked ("~/no-tree" is no negation). The breaks of a text are found once per text (swgBareBreaks), not once per hit.
function swgBareMask(t) {
  var m = t.split(''), spans = ah.re.findAll(ah.cfg('swarm_guard.re_named_tree_bare_mask'), 'r', t), i, j, k;
  for (i = 0; i < spans.length; i++) for (k = spans[i][0]; k < spans[i][1] && k < m.length; k++) m[k] = '_';
  var open = ah.cfg('swarm_guard.bare_nest_open'), close = ah.cfg('swarm_guard.bare_nest_close'), toggle = ah.cfg('swarm_guard.bare_nest_toggle');
  var groups = ah.cfg('swarm_guard.bare_mark_groups').split(' '), word = new RegExp(ah.cfg('swarm_guard.bare_mark_word'), 'u');
  var before = new RegExp(ah.cfg('swarm_guard.bare_mark_before'), 'u'), dash = {}, dashes = ah.re.findAll(ah.cfg('swarm_guard.re_named_tree_bare_dash'), 'r', t);
  for (i = 0; i < dashes.length; i++) dash[dashes[i][0] + t.slice(dashes[i][0], dashes[i][1]).indexOf('-')] = true;
  var pairs = ah.cfg('swarm_guard.bare_nest_toggle_pairs').split(' '), stack = [], tog = {}, togOpen = 0;
  for (i = 0; i < m.length; i++) {
    var c = t.charAt(i), o = open.indexOf(c), inside = stack.length > 0 || togOpen > 0, g = -1;
    for (j = 0; j < groups.length; j++) if (groups[j].indexOf(c) >= 0) g = j;
    if (pairs.indexOf(t.substr(i, 2)) >= 0 && (i === 0 || t.charAt(i - 1) !== c)) {
      inside = true; if (tog[c + c]) { tog[c + c] = false; togOpen--; } else { tog[c + c] = true; togOpen++; }
      m[i++] = '_';
    } else if (dash[i]) { inside = true; if (tog['-']) { tog['-'] = false; togOpen--; } else { tog['-'] = true; togOpen++; } }
    else if (stack.length && c === stack[stack.length - 1]) stack.pop();
    else if (o >= 0) { inside = true; stack.push(close.charAt(o)); }
    else if (toggle.indexOf(c) >= 0) { inside = true; if (tog[c]) { tog[c] = false; togOpen--; } else { tog[c] = true; togOpen++; } }
    else if (g >= 0) {
      var prev = i > 0 ? t.charAt(i - 1) : '', next = i + 1 < t.length ? t.charAt(i + 1) : '', tok = '\u0001' + g;
      if (stack.length && stack[stack.length - 1] === tok && prev !== '' && !/\s/.test(prev) && !word.test(next)) stack.pop();
      else if (before.test(prev) && next !== '' && !/\s/.test(next)) { inside = true; stack.push(tok); }
    }
    if (inside) m[i] = '_';
  }
  return m.join('');
}

function swgBareBreaks(t) { return ah.re.findAll(ah.cfg('swarm_guard.re_named_tree_bare_clause_break'), 'r', swgBareMask(t)); }

// `upto`: only the sentence up to the end of the match is read (a label such as "Worktree: <path>" is not taken back by what follows it).
function swgBareClauseNegated(t, from, to, brk, upto) {
  var lead = ah.re.find(ah.cfg('swarm_guard.re_named_tree_bare_lead'), '', t.slice(from, to));
  var at = from + (lead ? lead[1] : 0), start = 0, end = t.length;
  // a break's own match opens with its stop and ends on the next sentence's first letter: both bounds use its start
  for (var i = 0; i < brk.length; i++) {
    if (brk[i][0] < at) start = brk[i][0];
    else { end = brk[i][0]; break; }
  }
  if (upto) end = to;
  var clause = t.slice(start, end).replace(new RegExp(ah.cfg('swarm_guard.re_named_tree_bare_invisible'), 'g'), '')
    .replace(new RegExp(ah.cfg('swarm_guard.re_named_tree_bare_pathtok'), 'g'), '$1 ');
  return ah.re.test(ah.cfg('swarm_guard.re_named_tree_bare_negation'), 'r', clause);
}

// `t` with command-line flags blanked by offset (swarm_guard.re_own_clone_flag), for the negation test: --no-checkout negates nothing.
function swgBlankFlags(t) { return t.replace(new RegExp(ah.cfg('swarm_guard.re_own_clone_flag'), 'g'), function (f) { return ' '.repeat(f.length); }); }

// For the bare matcher every exempting statement is collected (swgBareSpans, offsets into t): the in-place check blanks them all,
// "use ~/x as the working copy" would otherwise trip the in-place word "working copy".
function swgNamedTreeOutside(t, tree, key, home, bare) {
  var hits = ah.re.findAll(ah.cfg(key), 'i', t), found = false, brk = null, said = null;
  for (var i = 0; i < hits.length; i++) {
    var m = t.slice(hits[i][0], hits[i][1]), at = ah.re.find(ah.cfg('swarm_guard.re_named_tree_path'), '', m);
    if (!at) continue;
    // a negated bare statement ("do not use ~/x as the working copy") names no tree of this agent's
    if (bare) { if (said === null) { said = swgBlankFlags(t); brk = swgBareBreaks(said); } if (swgBareClauseNegated(said, hits[i][0], hits[i][1], brk)) continue; }
    var raw = m.slice(at[0], at[1]), trim = ah.re.find(ah.cfg('swarm_guard.re_named_tree_trim'), '', raw);
    if (trim) raw = raw.slice(0, trim[0]);
    var tilde = ah.re.find(ah.cfg('swarm_guard.re_named_tree_home'), '', raw);
    if (tilde) { if (!home) continue; raw = home + raw.slice(tilde[1]); }
    if (!ah.path.isAbsolute(raw)) continue;
    var abs = ah.path.resolveAbs(raw);
    if (!swgInTree(abs, tree)) { if (!bare) return true; swgBareSpans.push(hits[i]); found = true; }
  }
  return found;
}

// True when the brief sends its agent to a nested worktree of the session tree: a path strictly below one of
// swarm_guard.nested_worktree_dirs, given as its working place and not negated in that sentence.
function swgNamesNestedTree(t, tree, home) {
  var hits = ah.re.findAll(ah.cfg('swarm_guard.re_nested_tree'), 'i', t), dirs = ah.cfg('swarm_guard.nested_worktree_dirs'), brk = null, said = null;
  for (var i = 0; i < hits.length; i++) {
    var m = t.slice(hits[i][0], hits[i][1]), at = ah.re.find(ah.cfg('swarm_guard.re_nested_tree_path'), '', m);
    if (!at) continue;
    var raw = m.slice(at[0], at[1]), trim = ah.re.find(ah.cfg('swarm_guard.re_named_tree_trim'), '', raw);
    if (trim) raw = raw.slice(0, trim[0]);
    if (raw.indexOf('~/') === 0) { if (!home) continue; raw = home + raw.slice(1); }
    var abs = ah.path.resolveAbs(ah.path.isAbsolute(raw) ? raw : ah.path.join(tree.dirs[0], raw)), real = ah.fs.realpath(abs) || abs;
    var below = function (a) { return tree.dirs.some(function (d) { return dirs.some(function (n) { var root = ah.path.join(d, n); return a !== root && swgUnder(a, root); }); }); };
    if (!below(abs) || !below(real)) continue;
    if (said === null) { said = swgBlankFlags(t); brk = swgBareBreaks(said); }
    if (!swgBareClauseNegated(said, hits[i][0], hits[i][1], brk)) return true;
  }
  return false;
}

// True when the brief orders the agent's own clone by its command (swarm_guard.re_own_clone) into a destination outside the session tree.
function swgClonesElsewhere(t, tree, home) {
  var hits = ah.re.findAll(ah.cfg('swarm_guard.re_own_clone'), 'i', t), brk = null, said = null;
  for (var i = 0; i < hits.length; i++) {
    if (!ah.re.test(ah.cfg('swarm_guard.re_own_clone_end'), '', t.slice(hits[i][1]))) continue;
    var m = t.slice(hits[i][0], hits[i][1]), paths = ah.re.findAll(ah.cfg('swarm_guard.re_named_tree_path'), '', m);
    if (!paths.length) continue;
    var last = paths[paths.length - 1], raw = m.slice(last[0], last[1]), trim = ah.re.find(ah.cfg('swarm_guard.re_named_tree_trim'), '', raw);
    if (trim) raw = raw.slice(0, trim[0]);
    var tilde = ah.re.find(ah.cfg('swarm_guard.re_named_tree_home'), '', raw);
    if (tilde) { if (!home) continue; raw = home + raw.slice(tilde[1]); }
    if (!ah.path.isAbsolute(raw) || swgInTree(ah.path.resolveAbs(raw), tree)) continue;
    if (said === null) { said = swgBlankFlags(t); brk = swgBareBreaks(said); }
    if (!swgBareClauseNegated(said, hits[i][0], hits[i][1], brk)) return true;
  }
  return false;
}

function swgNamesOtherTree(t, tree) {
  if (!tree) return false;
  var home = ah.home();
  if (swgNamedTreeOutside(t, tree, 'swarm_guard.re_named_tree', home)) return true;
  if (swgNamesNestedTree(t, tree, home)) return true;
  if (swgClonesElsewhere(t, tree, home)) return true;
  if (ah.settings.bool('swarm_guard.named_tree_bare_setting') && swgNamedTreeOutside(t, tree, 'swarm_guard.re_named_tree_bare', home, true)) { swgBareHit = true; return true; }
  return false;
}

// true when a rule in the owner's memory files (the project's memory folder, listed in swarm_guard.memory_sources) forbids worktrees.
function swgMemoryNoWorktrees(cwd) {
  var home = ah.home();
  if (!home) return false;
  var slug = ah.path.resolveAbs(cwd).replace(new RegExp(ah.cfg('swarm_guard.memory_slug_re'), 'g'), '-'), cap = ah.cfgNum('script.read_max_bytes');
  var dirs = ah.cfg('swarm_guard.memory_sources').map(function (d) { return ah.path.join(home, d.split('{slug}').join(slug)); });
  var re = ah.cfg('swarm_guard.re_no_worktrees');
  for (var i = 0; i < dirs.length; i++) {
    var names = ah.fs.readdir(dirs[i]);
    if (names === null) continue;
    for (var j = 0; j < names.length && j < ah.cfgNum('swarm_guard.memory_files_max'); j++) {
      if (!/\.md$/.test(names[j])) continue;
      var f = ah.path.join(dirs[i], names[j]), size = ah.fs.size(f);
      if (size === null || size > cap) continue;
      var t = ah.fs.readText(f, cap);
      if (t !== null && ah.re.test(re, 'i', t)) return true;
    }
  }
  return false;
}

function swgInScratch(inp, tree) {
  var t = swgBrief(inp);
  var path = ah.cfg('swarm_guard.scratch_path');
  var scratch = ah.cfg('swarm_guard.scratch_alternatives').map(function (a) { return a.split('{path}').join(path); }).join('|');
  // A prohibition names the same objects as an affirmative write. Remove only those negated
  // spans; an independent affirmative clause still cancels the exemption.
  var place = ah.cfg('swarm_guard.re_in_place');
  var negated = ah.cfg('swarm_guard.re_negated_in_place').split('{place}').join(place);
  swgBareSpans = [];
  // an agent that only writes a report or results under the scratch location touches no checkout, unless it also says it edits repo files
  var scratchOnly = ah.settings.bool('swarm_guard.scratch_only_setting') &&
    ah.re.test(ah.cfg('swarm_guard.re_scratch_only').split('{path}').join(path), 'i', t) && !ah.re.test(ah.cfg('swarm_guard.re_repo_write'), 'i', t);
  var exempt = scratchOnly || ah.re.test(scratch, 'i', t) || ah.re.test(ah.cfg('swarm_guard.re_api_only'), 'i', t) || swgNamesOtherTree(t, tree);
  if (!exempt || ah.re.test(ah.cfg('swarm_guard.re_scratch_negated'), 'i', t)) return false;
  // blank each exempting bare statement by offset (same length, so the replace below keeps its place)
  var blanked = t;
  swgBareSpans.forEach(function (h) { blanked = blanked.slice(0, h[0]) + ' '.repeat(h[1] - h[0]) + blanked.slice(h[1]); });
  return !ah.re.test(place, 'i', blanked.replace(new RegExp(negated, 'gi'), ' '));
}

function swgSharesTree(inp, tree) { return swgWriteCapable(inp) && !swgIsolated(inp) && !swgInScratch(inp, tree); }

// The first statement of `key` (a list of regexes) in the brief that names a path and is not negated, resolved against `base`:
// {at, path}, or null. `exists`: only a path that is there counts.
function swgStated(t, said, brk, key, home, base, exists) {
  var res = ah.cfg(key), best = null;
  var plain = said.replace(new RegExp(ah.cfg('swarm_guard.re_checkout_aside'), 'gi'), function (a) { return ' '.repeat(a.length); });
  for (var r = 0; r < res.length; r++) {
    var hits = ah.re.findAll(res[r], 'i', t);
    for (var i = 0; i < hits.length && (!best || hits[i][0] < best.at); i++) {
      var m = t.slice(hits[i][0], hits[i][1]), at = ah.re.find(ah.cfg('swarm_guard.re_nested_tree_path'), '', m);
      if (!at || ah.re.test(ah.cfg('swarm_guard.re_checkout_foreign'), 'i', m) || swgBareClauseNegated(plain, hits[i][0], hits[i][1], brk, true)) continue;
      var raw = m.slice(at[0], at[1]), trim = ah.re.find(ah.cfg('swarm_guard.re_named_tree_trim'), '', raw);
      if (trim) raw = raw.slice(0, trim[0]);
      if (raw.indexOf('~/') === 0) { if (!home) continue; raw = home + raw.slice(1); }
      // a path under a shell variable cannot be resolved: its text is the name of the tree
      if (raw.charAt(0) !== '$') raw = ah.path.resolveAbs(ah.path.isAbsolute(raw) ? raw : ah.path.join(base, raw));
      var real = ah.fs.realpath(raw);
      if (exists && real === null) continue;
      best = { at: hits[i][0], path: real || raw };
    }
  }
  return best;
}

// The checkout a writer works in, as its brief says: the worktree it is given, else the git toplevel of its stated working place,
// else the session's. Two writers collide only in one checkout.
function swgCheckout(inp, tree) {
  if (!tree) return '';
  var t = swgBrief(inp);
  var home = ah.home(), said = swgBlankFlags(t), brk = swgBareBreaks(said);
  var top = function (d) {
    var ctx = ah.repo.context(d);
    if (ctx.unsure || !ctx.toplevel) return null;
    return ah.fs.realpath(ctx.toplevel) || ah.path.resolveAbs(ctx.toplevel);
  };
  var session = top(tree.dirs[0]) || ah.fs.realpath(tree.dirs[0]) || tree.dirs[0];
  var shared = ah.re.findAll(ah.cfg('swarm_guard.re_checkout_session'), 'i', t);
  if (shared.some(function (h) { return !swgBareClauseNegated(said, h[0], h[1], brk); })) return session;
  var place = swgStated(t, said, brk, 'swarm_guard.re_checkout_place', home, tree.dirs[0], true);
  var own = swgStated(t, said, brk, 'swarm_guard.re_checkout_tree', home, place ? place.path : tree.dirs[0], false);
  if (own) return own.path;
  return (place && top(place.path)) || session;
}

// A path as the note shows it: under ~ for the home directory, and cut from the left to the configured length.
function swgShownPath(path) {
  var home = ah.home(), max = ah.cfgNum('swarm_guard.shared_path_max');
  var s = home && swgUnder(path, home) ? '~/' + ah.path.relative(home, path) : path;
  return s.length <= max ? s : '…' + s.slice(s.length - max + 1);
}

function swgDirname(d) { var i = d.lastIndexOf('/'); return i <= 0 ? '/' : d.slice(0, i); }

// true / false, or null when the answer needs something this script cannot reproduce (counted by the caller).
function swgRepoDocsMatch(dir0, re) {
  var ctx = ah.repo.context(dir0);
  if (ctx.unsure) return null;
  if (dir0 !== '/' && dir0.split('/').slice(1).some(function (s) { return s === '' || s === '.' || s === '..'; })) return null;
  var dir = dir0, cap = ah.cfgNum('script.read_max_bytes'), docs = ah.cfg('swarm_guard.repo_docs');
  for (var n = 0, levels = ah.cfgNum('swarm_guard.repo_docs_levels'); n < levels; n++) {
    for (var i = 0; i < docs.length; i++) {
      var f = ah.path.join(dir, docs[i]), size = ah.fs.size(f);
      if (size === null) continue;
      if (size > cap) return null;
      var t = ah.fs.readText(f, cap);
      if (t !== null && ah.re.test(re, 'i', t)) return true;
    }
    if (ctx.root === dir) break;
    var up = swgDirname(dir);
    if (up === dir) break;
    dir = up;
  }
  return false;
}

// The advisory text, '' when silent, null when the answer cannot be reproduced (counted; no note).
function swgSharedTreeNote(p) {
  swgBareAvoided = false; // a stale flag from the previous call must never count
  if (!ah.settings.bool('swarm_guard.shared_tree_setting')) return '';
  var inp = swgIsObj(p.tool_input) ? p.tool_input : null;
  var tree = swgTree(p.cwd);
  if (tree === 'unsure') return null;
  swgBareHit = false;
  // exempt only by the bare matcher: flagged below once the warning is known to have been due (the caller counts it only when the spawn is allowed); later scans clobber swgBareHit
  var bareExempt = false;
  if (!inp || !swgSharesTree(inp, tree)) {
    if (!swgBareHit) return '';
    bareExempt = true;
  }
  var tp = p.transcript_path;
  if (!tp || typeof tp !== 'string') return '';
  var scan = ah.transcript.agentsWindow(tp); // Node's runningAgents: the default window only
  if (scan === null) return '';
  if (scan.unsure) return null;
  // Another agent counts only when its own spawn input is known, write-capable and not isolated.
  var mine = null, other = null;
  for (var r = 0; r < scan.rows.length && !other; r++) {
    var a = scan.rows[r].spawnInput;
    if (!a || !swgSharesTree(a, tree)) continue;
    if (mine === null) mine = swgCheckout(inp, tree);
    if (swgCheckout(a, tree) === mine) other = a;
  }
  // bare-only exemption: the new spawn's own checkout is what the bare statement named, so any running writer makes the note due
  if (bareExempt && !other) other = scan.rows.map(function (a) { return a.spawnInput; }).filter(function (a) { return a && swgSharesTree(a, tree); })[0] || null;
  if (!other) return '';
  // `String(payload.cwd || process.cwd())`: the daemon cannot know the hook process's directory
  if (!p.cwd) return null;
  var noWt = swgRepoDocsMatch(String(p.cwd), ah.cfg('swarm_guard.re_no_worktrees'));
  if (noWt === null) return null;
  if (ah.settings.bool('swarm_guard.quiet_no_worktrees_setting')) { // a rule that says main-only / no worktrees makes the hint moot
    if (noWt || swgMemoryNoWorktrees(String(p.cwd))) return '';
  }
  if (bareExempt) { swgBareAvoided = true; return ''; }
  return text.message('warn', ah.cfg('swarm_guard.shared_tree_label'), {
    what: text.render(ah.cfg('swarm_guard.msg_shared_what'), {
      agent: text.short(text.clean(other.name || other.description || ah.cfg('swarm_guard.unknown_label')), ah.cfgNum('swarm_guard.shared_agent_max')),
      path: swgShownPath(mine || String(p.cwd)),
    }), why: ah.cfg('swarm_guard.msg_shared_why'),
    instead: ah.cfg(noWt ? 'swarm_guard.msg_shared_instead_no_worktrees' : 'swarm_guard.msg_shared_instead'),
  });
}

function swgDescribe(p) {
  var tool = (p && typeof p.tool_name === 'string' && p.tool_name) || ah.cfg('swarm_guard.unknown_label');
  var inp = p && p.tool_input && typeof p.tool_input === 'object' ? p.tool_input : {};
  var fields = ah.cfg('swarm_guard.agent_type_fields'), atype = '';
  for (var i = 0; i < fields.length && !atype; i++) if (typeof inp[fields[i]] === 'string' && inp[fields[i]]) atype = inp[fields[i]];
  return atype ? tool + ':' + atype : tool;
}


// ---- usage-aware dispatch and the fan-out ceiling (GH #270). Both read what the engine already has: the usage cache the limit-conserve
// check reads (ctxbudget.usage_cache) and the running agents of the session transcript (the tracker's scan). Tokens against outcome is the
// metric; parallelism itself is fine, so the ceiling is a generous safety net that shrinks only when the 5-hour or weekly limit is near.

// The owner's concurrent-agent cap (guards.maxConcurrentAgents): a block reason, or null with the allowed spawn's slot reserved. The
// whole decision (the running agents, the reservations, the count, the new reservation) is taken under the reservation lock, never a
// snapshot read before it, so overlapping checks cannot pass the cap however launches interleave (GH #494). A reservation (keyed by the
// tool call id) counts until a tool result of its call shows in the transcript (an async launch or a foreground answer, running or
// finished) or it is older than spawn_ceiling.reservation_ttl_ms. Only a background call reserves (spawn_ceiling.background_field);
// an agent type of guards.cap_excluded_agent_types is outside the cap. Lock busy: the same count, read unlocked, decides and nothing
// is reserved; a lock left by a dead or hung check is taken over (the spawn_reservation lock group).
function swgCapGate(p, home) {
  var cap = ah.settings.num('spawn_ceiling.max_concurrent_setting');
  if (!(cap > 0) || typeof p.transcript_path !== 'string' || p.transcript_path === '') return null; // no transcript: nothing to count against, as before
  var inp = swgIsObj(p.tool_input) ? p.tool_input : {};
  if (swgCapExcluded(swgAgentType(inp))) { ah.metric('spawn_reservations', ['outcome', 'excluded_type']); return null; }
  var bgv = inp[ah.cfg('spawn_ceiling.background_field')];
  var bg = typeof bgv === 'boolean' ? bgv : ah.cfg('spawn_ceiling.reserve_unflagged');
  var session = typeof p.session_id === 'string' ? p.session_id : '', dir = ah.cfg('swarm_guard.state_dir');
  var rel = dir + '/' + ah.cfg('spawn_ceiling.reservation_file');
  var lock = ah.state.lock(dir + '/' + ah.cfg('spawn_ceiling.reservation_lock'), ah.cfg('spawn_ceiling.reservation_lock_group'));
  if (lock === null) { ah.unable('swarm-guard:cap_lock_busy'); ah.metric('spawn_reservations', ['outcome', 'lock_busy']); }
  var all = swgCapRunning(p), now = Date.now(), ttl = ah.cfgNum('spawn_ceiling.reservation_ttl_ms');
  var rows = [], raw = ah.fs.readText(ah.path.join(home, rel)), doc = null;
  if (raw !== null) { try { doc = JSON.parse(raw); } catch (e) { doc = null; } }
  if (doc && Array.isArray(doc.rows)) rows = doc.rows.filter(function (r) {
    return r && typeof r.id === 'string' && typeof r.at === 'number' && now - r.at < ttl && !(r.session === session && all.toolUseIds[r.id]);
  });
  // A counted tracker child with no launch id in its meta is still the launch of one reservation: the oldest open reservation of this
  // session with its agent type (an unknown type on either side matches) is released, one to one. The children already matched are
  // kept in the file (doc.matched), so a child releases one reservation once, not one on every later check.
  var matched = {}, nowMatched = {};
  if (doc && doc.matched && typeof doc.matched === 'object') Object.keys(doc.matched).forEach(function (k) { if (doc.matched[k] === true) matched[k] = true; });
  all.children.forEach(function (c) {
    if (c.toolUseId !== '') return;
    nowMatched[c.id] = true;
    if (matched[c.id]) return;
    var best = -1;
    rows.forEach(function (r, i) {
      if (r.session !== session) return;
      var rt = typeof r.type === 'string' ? r.type : '';
      if (rt !== '' && c.agentType !== '' && rt !== c.agentType) return;
      if (best < 0 || r.at < rows[best].at) best = i;
    });
    if (best >= 0) rows.splice(best, 1);
  });
  var open = {};
  rows.forEach(function (r) { if (r.session === session) open[r.id] = true; });
  var answered = swgAnsweredIds(p.transcript_path, open);
  rows = rows.filter(function (r) { return !(r.session === session && answered[r.id]); });
  var mine = rows.filter(function (r) { return r.session === session; }).length, n = all.n + mine;
  if (n >= cap) {
    if (lock !== null) ah.state.unlock(lock);
    ah.advisory('flagged', 'spawn_cap_block');
    ah.metric('spawns_denied_over_cap', []);
    return text.message('block', ah.cfg('spawn_ceiling.guard_name'), {
      what: text.render(ah.cfg('spawn_ceiling.msg_cap_what'), { n: n, cap: cap, names: all.names.join(ah.cfg('spawn_ceiling.join')), more: n > all.names.length ? text.render(ah.cfg('spawn_ceiling.msg_more'), { n: n - all.names.length }) : '' }),
      why: ah.cfg('spawn_ceiling.msg_why'), instead: ah.cfg('spawn_ceiling.msg_cap_instead'),
    });
  }
  if (lock === null) return null;
  if (bg) {
    var id = typeof p.tool_use_id === 'string' && p.tool_use_id !== '' ? p.tool_use_id : now + '-' + Math.random().toString(36).slice(2);
    rows.push({ id: id, session: session, at: now, type: swgAgentType(inp) });
  }
  var ok = ah.state.writeAtomic(rel, JSON.stringify({ rows: rows, matched: nowMatched }));
  ah.state.unlock(lock);
  if (!ok) ah.unable('swarm-guard:cap_reserve_write');
  ah.metric('spawn_reservations', ['outcome', !ok ? 'write_failed' : bg ? 'reserved' : 'foreground']);
  return null;
}

// Render the provider-specific weekly stop after its threshold check.
function swgWeeklyBlock(p, wk) {
  if (wk === null) return null;
  ah.advisory('flagged', 'weekly_stop_block');
  ah.metric('weekly_stop_blocks', ['tool', swgDescribe(p)]);
  return text.message('block', ah.cfg('spawn_usage.guard_name'), {
    what: text.render(ah.cfg('spawn_usage.msg_weekly_what'), { limit: wk.name, pct: Math.round(wk.pct), cap: ah.settings.num('spawn_usage.weekly_stop_pct'), resets: swgResetText(wk) }),
    why: ah.cfg('spawn_usage.msg_weekly_why'), instead: ah.cfg('spawn_usage.msg_weekly_instead'),
  });
}

function swgCodexWeekly(p, reading) {
  var cap = ah.settings.num('spawn_usage.weekly_stop_pct');
  if (cap === 0) return { block: null, note: '' };
  var cfg = ah.cfg('spawn_usage.codex_weekly');
  var week = reading && reading.windows.find(function (w) {
    return !w.stale && w.usedPercent >= 0 && w.usedPercent <= ah.cfgNum('codex_handover.recovery_limit_percent') &&
      w.windowMinutes === ah.cfgNum('codex_scripts.rollout_weekly_minutes');
  });
  if (!week) {
    var note = text.message('warn', ah.cfg('spawn_usage.guard_name'), { what: cfg.warning });
    return { block: null, note: modelRouteFirstNotice(p, cfg.subject, '') ? note : '' };
  }
  return { block: week.usedPercent >= cap ? swgWeeklyBlock(p, { name: cfg.name, pct: week.usedPercent, resetsAt: week.resetsAt }) : null, note: '' };
}

// A command word, lower-cased, its directory and script extension dropped.
function swgWord(w) { return shellScan.basename(w).toLowerCase().replace(new RegExp(ah.cfg('spawn_usage.weekly_stop_script_ext_re')), ''); }

// An existing worker is work in hand unless a recent terminal listing identifies its provider.
// Only inspect tool results already in this transcript. Never issue an Orca lookup on the hook path.
function swgTerminalProvider(p, target) {
  if (!target || !p.transcript_path) return null;
  var log = ah.transcript.evidence(p.transcript_path, ah.cfgNum('spawn_ceiling.answered_window_bytes'));
  var items = log && log.items || [];
  for (var i = items.length - 1; i >= 0; i--) {
    if (items[i][0] !== 'r' || items[i][1].indexOf(target) < 0) continue;
    var reply;
    try { reply = JSON.parse(items[i][1]); } catch (e) { continue; }
    var terminals = reply && reply.ok && reply.result && reply.result.terminals;
    if (!Array.isArray(terminals)) continue;
    var row = terminals.find(function (t) { return t && t.handle === target; });
    if (row) return row.agentIdentity;
  }
  return null;
}

function swgCreatesWorkspace(cmd, p) {
  // Use only the quote-preserving reading. The more conservative readings can turn mail or commit text into commands.
  var sets = ah.cfg('spawn_usage.weekly_stop_create_sets'), normalized = shellScan.normalize(cmd), lower = normalized.toLowerCase();
  if (!sets.some(function (entry) { return lower.indexOf(entry.words[0]) >= 0; })) return false;
  var cmds = laneWaste.commands(roles.heredocSplit(normalized).text, 0), opt = ah.cfg('spawn_usage.weekly_stop_options');
  var flags = ah.cfg('spawn_usage.weekly_stop_agent_flags'), values = opt.values.concat(flags, opt.commands, opt.targets);
  var max = ah.cfgNum('spawn_usage.weekly_stop_max_commands');
  for (var i = 0; i < cmds.length && i < max; i++) {
    var w = cmds[i].words.slice();
    if (!w.length) continue;
    w[0] = swgWord(w[0]);
    var hit = sets.find(function (entry) { return hostGuardPhrase(w, entry.words, values); });
    if (!hit || opt.passive.some(function (flag) { return hostGuardHasFlag(w, flag, values); })) continue;
    var agent = hostGuardValue(w, flags, values);
    if (hit.worker) {
      var target = hostGuardValue(w, opt.targets, values);
      if (target !== null) {
        if (swgTerminalProvider(p, target) === opt.provider) return true;
        continue;
      }
    }
    if (hit.terminal) {
      var command = hostGuardValue(w, opt.commands, values);
      if (command && laneWaste.commands(command, 0).some(function (c) {
        return swgWord(c.words[0]) === opt.provider && !opt.resume.concat(opt.passive).some(function (f) { return hostGuardHasFlag(c.words, f, values); });
      })) return true;
      continue;
    }
    if (!agent || agent.toLowerCase() !== ah.cfg('spawn_usage.weekly_stop_exempt_agent')) return true;
  }
  return false;
}

// A block reason, an advisory line to ride an allowed spawn ('' for none).
function swgBudgetGates(p, home, codex, reading) {
  var full = null, usageOn = ah.settings.bool('spawn_usage.setting') && !ah.settings.skipped(ah.cfg('spawn_usage.guard_name'));
  var ceilOn = !codex && ah.settings.bool('spawn_ceiling.setting') && !ah.settings.skipped(ah.cfg('spawn_ceiling.guard_name'));
  if (!usageOn && !ceilOn) return { block: null, note: '' };
  full = swgFullest(codex ? (reading ? reading.windows.filter(function (w) { return !w.stale && w.windowMinutes !== ah.cfgNum('codex_scripts.rollout_weekly_minutes'); }).map(function (w) {
    return { name: w.name, pct: w.usedPercent, resetsAt: w.resetsAt };
  }) : null) : swgUsageBuckets(home));
  if (codex && usageOn && !full) {
    usage.unjudged(ah.cfg('ctxbudget.usage_reader_codex_spawn'), ah.cfg('usage_state.unknown'), ah.cfg('usage_state.reason_missing_bucket'));
    try { ah.state.appendFile(ah.cfg('ctxbudget.codex_usage_misses'), '1'); } catch (e) { ah.unable('swarm-guard:usage_miss'); }
  }
  var note = '';
  if (usageOn && full) {
    if (full.pct >= ah.cfgNum('spawn_usage.block_pct')) {
      dedupe.advisory(p, 'usage', null, ''); // observe the changed facts; the block text is never deduped
      ah.advisory('flagged', 'spawn_usage_block');
      return { block: text.message('block', ah.cfg('spawn_usage.guard_name'), {
        what: text.render(ah.cfg('spawn_usage.msg_block_what'), { limit: full.name, pct: Math.round(full.pct), cap: ah.cfgNum('spawn_usage.block_pct'), resets: swgResetText(full) }),
        why: ah.cfg('spawn_usage.msg_block_why'), instead: ah.cfg('spawn_usage.msg_block_instead'),
      }), note: '' };
    }
    if (full.pct >= ah.cfgNum('spawn_usage.soft_pct')) {
      ah.advisory('injected', 'spawn_usage_soft');
      note = text.message('warn', ah.cfg('spawn_usage.guard_name'), {
        what: text.render(ah.cfg('spawn_usage.msg_soft_what'), { limit: full.name, pct: Math.round(full.pct), resets: swgResetText(full) }),
        why: ah.cfg('spawn_usage.msg_soft_why'), instead: ah.cfg('spawn_usage.msg_soft_instead'),
      });
    }
  }
  var usageFacts = full ? [full.name, Math.floor(full.pct / ah.settings.num('tool_advisory.usage_bucket_pct')), swgResetText(full), !!note] : null;
  if (ceilOn) {
    var capBlock = swgCapGate(p, home);
    if (capBlock !== null) return { block: capBlock, note: '' };
    var run = swgRunning(p), ceil = swgCeiling(full);
    if (run !== null && run.n >= ceil) {
      ah.advisory('flagged', 'spawn_ceiling_block');
      return { block: text.message('block', ah.cfg('spawn_ceiling.guard_name'), {
        what: text.render(ah.cfg('spawn_ceiling.msg_what'), { n: run.n, ceiling: ceil, names: run.names.join(ah.cfg('spawn_ceiling.join')), more: run.n > run.names.length ? text.render(ah.cfg('spawn_ceiling.msg_more'), { n: run.n - run.names.length }) : '' }),
        why: ah.cfg('spawn_ceiling.msg_why'), instead: ah.cfg('spawn_ceiling.msg_instead'),
      }), note: '' };
    }
  }
  return { block: null, note: note, usageFacts: usageFacts };
}

function swgBlock(reason) { return { exact: { code: 2, out: text.blockJson(reason), err: '' } }; }

function decide(p) {
  if (p === null || typeof p !== 'object') p = {};
  var home = hookProc.home(p);
  if (home === null) { ah.unable('swarm-guard:no_home', 'abandoned'); return 'allow'; } // no home at all: no log to count in (Node's own fail-open)
  // The weekly stop (owner 2026-12-13) comes first and covers an agent (Agent, Task), a Workflow run and a workspace creation (a
  // shell command that creates one). A Workflow run and a creation are not agent spawns: they take no part in the rate log, the cap
  // reservations, the memory gate or the nested-spawn rule, only the weekly stop. Everything else a shell runs (commits, handovers,
  // messages, ...) never gets past the first check. A Codex host is never judged by Claude's figure.
  var toolName = typeof p.tool_name === 'string' ? p.tool_name : '', covered = ah.cfg('spawn_usage.weekly_stop_tools');
  var isBash = toolName === ah.cfg('spawn_usage.weekly_stop_bash_tool'), isCodex = coordinator.isCodexPayload(p) || cb.codexPayload(p);
  var codexLaunch = false;
  if (isBash) {
    var cmd0 = p.tool_input && typeof p.tool_input === 'object' && typeof p.tool_input.command === 'string' ? p.tool_input.command : '';
    if (cmd0 === '') return 'allow';
    codexLaunch = workerStarts(cmd0).some(function (start) { return start.provider === ah.cfg('spawn_usage.weekly_stop_exempt_agent'); });
    if (!codexLaunch && (isCodex || !swgCreatesWorkspace(cmd0, p))) return 'allow';
  } else {
    codexLaunch = isCodex && new RegExp(ah.cfg('spawn_usage.codex_weekly').native_re).test(toolName);
  }
  var reading = codexLaunch ? csCodex(home) : null;
  var codexGate = codexLaunch ? swgCodexWeekly(p, reading) : { block: null, note: '' };
  if (codexGate.block !== null) {
    return isCodex ? { exact: { code: 2, out: text.blockJson(codexGate.block), err: codexGate.block + '\n' } } : swgBlock(codexGate.block);
  }
  if (!isCodex && (isBash ? swgCreatesWorkspace(cmd0, p) : toolName === '' || covered.indexOf(toolName) >= 0)) {
    var wsb = swgWeeklyBlock(p, swgWeeklyStop(home));
    if (wsb !== null) return swgBlock(wsb);
  }
  var codexNote = codexGate.note ? { advisory: text.advisoryJson(ah.cfg('standdown.pre_event'), codexGate.note) } : 'allow';
  if (isBash || toolName === ah.cfg('spawn_usage.weekly_stop_workflow_tool')) return codexNote;
  // nested spawn: a worker (subagent or teammate) starting agents of its own; independent of the swarm-guard switch
  if (!ah.settings.bool('nested_spawn.setting') && !ah.settings.skipped(ah.cfg('nested_spawn.guard_name')) && coordinator.subagentByPayload(p)) {
    ah.advisory('flagged', 'nested_spawn_block');
    var nested = text.message('block', ah.cfg('nested_spawn.guard_name'), {
      what: ah.cfg('nested_spawn.msg_what'), why: ah.cfg('nested_spawn.msg_why'), instead: ah.cfg('nested_spawn.msg_instead'),
    });
    // Codex reads the reason from stderr on exit 2; Claude's block keeps its empty stderr
    return coordinator.isCodexPayload(p) ? { exact: { code: 2, out: text.blockJson(nested), err: nested + '\n' } } : swgBlock(nested);
  }
  var codex = coordinator.isCodexPayload(p) || cb.codexPayload(p);
  if (!ah.settings.bool('swarm_guard.setting')) return codexNote;
  if (ah.settings.skipped(ah.cfg('swarm_guard.guard_name'))) return codexNote;
  if (codex) {
    if (!cb.codexPayload(p) || !cb.orcaChat(p)) return codexNote;
    var gate = swgBudgetGates(p, home, true, reading);
    if (gate.block !== null) return { exact: { code: 2, out: text.blockJson(gate.block), err: gate.block + '\n' } };
    return gate.note ? { advisory: text.advisoryJson(ah.cfg('standdown.pre_event'), gate.note) } : codexNote;
  }
  var now = Date.now(), label = swgDescribe(p);

  var mem = ah.sys.memory();
  if (mem.available !== null && mem.total > 0 && mem.available / mem.total < ah.cfgNum('swarm_guard.mem_floor_percent') / 100) {
    var mb = function (b) { return Math.round(b / 1024 / 1024); };
    return swgBlock(text.render(ah.cfg('swarm_guard.msg_mem'), { avail: mb(mem.available), total: mb(mem.total) }));
  }

  var gates = swgBudgetGates(p, home);
  if (gates.block !== null) return swgBlock(gates.block);

  var note = swgSharedTreeNote(p);
  if (note === null) { ah.unable('swarm-guard:shared_tree_note_unsure'); note = ''; }

  var dir = ah.cfg('swarm_guard.state_dir');
  var logRel = dir + '/' + ah.cfg('swarm_guard.log_file');
  // Could not lock: allow without recording, and without the advisory, exactly as Node does.
  var lock = ah.state.lock(dir + '/' + ah.cfg('swarm_guard.lock_file'), 'swarm_guard');
  if (lock === null) return 'allow';

  var cutoff = now - ah.cfgNum('swarm_guard.window_ms'), cap = ah.cfgNum('swarm_guard.spawn_cap');
  var recent = [], logPath = ah.path.join(home, logRel);
  var raw = null, size = ah.fs.size(logPath);
  if (size !== null && size > ah.cfgNum('script.read_max_bytes')) {
    ah.unable('swarm-guard:log_big'); // the window is at the end of the log: read its tail, without the partly cut first line
    raw = ah.fs.readEnd(logPath, ah.cfgNum('script.read_max_bytes'));
    if (raw !== null) raw = raw.slice(raw.indexOf('\n') + 1);
  } else if (size !== null) raw = ah.fs.readText(logPath, size + 1);
  if (raw !== null) {
    recent = raw.trim().split(/\r?\n/).map(function (l) { return parseInt(l.trim(), 10); })
      .filter(function (n) { return isFinite(n) && n > 0; }).filter(function (t) { return t > cutoff; });
  }
  var tripped = -1, reason = null;
  if (recent.length >= cap) {
    tripped = recent.length;
    reason = text.message('block', ah.cfg('swarm_guard.guard_name'), {
      what: text.render(ah.cfg('swarm_guard.msg_rate_what'), { count: recent.length, cap: cap }),
      why: ah.cfg('swarm_guard.msg_rate_why'), instead: ah.cfg('swarm_guard.msg_rate_instead'),
    });
  } else {
    if (recent.some(function (t) { return t > ah.cfgNum('swarm_guard.exact_int_limit'); })) ah.unable('swarm-guard:int_past_exact'); // kept in the window as they are
    recent.push(now);
    ah.state.writeAtomic(logRel, recent.join('\n') + '\n'); // a failed write allows the spawn unrecorded, as Node
  }
  ah.state.unlock(lock);
  if (reason === null) {
    // an avoided warning is counted only on an allowed spawn that was recorded: a rate block or an unlocked allow shows no note either way
    if (swgBareAvoided) { ah.advisory('swarm_guard_fp', 'named_tree_bare'); ah.metric('named_tree_bare', []); }
    if (dedupe.advisory(p, 'usage', gates.usageFacts, gates.note) && gates.note) note = note ? gates.note + '\n' + note : gates.note;
    return note ? { advisory: text.advisoryJson('PreToolUse', note) } : 'allow';
  }
  // telemetry only, after the lock: a trip is observable but never feeds the rate window
  ah.state.appendFile(dir + '/' + ah.cfg('swarm_guard.trip_file'), new Date(now).toISOString() + '\t' + tripped + '\t' + label + '\n');
  return swgBlock(reason);
}
