// check = "devswarm-child-role" (SessionStart; devswarm-parent-gate.js and devswarm-child-drain.js build on this script). Injects the
// DevSwarm mesh-only messaging directive for a child workspace. The texts name the engine binary directly; no launcher file is written. A Primary in a checkout adopts, or on its first run in real DevSwarm
// registers, its seat in the mesh store and gets the seat notices (ah.mesh.adoptSeat). Mirrors `main` of
// hooks/devswarm-child-role.js. Keys and texts: devswarm_role.toml (devswarm_role.*).
'use strict';

function dwRealHomeUnderTest(home) {
  var marked = ah.cfg('devswarm_role.test_markers').some(function (m) { var v = ah.env.get(m); return v !== null && v !== ''; });
  var escape = ah.env.get(ah.cfg('devswarm_role.real_home_escape'));
  if (!marked || (escape !== null && escape !== '')) return false;
  var real = ah.env.passwdHome(), strip = function (p) { return posix.normalize(p).replace(/\/+$/, ''); };
  return real === null || strip(real) === strip(home);
}

// The home directory of the settings reads and the file paths, when it is one this script can use exactly as Node does: HOME set,
// absolute, already normalized (Node joins paths lexically), and not the real home under a test marker (where the Node settings reader
// refuses). null otherwise.
function dwUsableHome() {
  var home = ah.env.get(ah.cfg('env.home'));
  if (home === null || home.charAt(0) !== '/' || posix.normalize(home) !== home) return null;
  return dwRealHomeUnderTest(home) ? null : home;
}

function dwJudgeChild() { return ah.env.get(ah.cfg('devswarm_role.judge_env')) === '1'; }

// `isDevswarmActive(env)`: the kill switch, then the supervisor mode (`on`, `off` or detect from the environment).
function dwActive() {
  if (ah.env.get(ah.cfg('devswarm_role.kill_env')) === '1') return false;
  var mode = ah.settings.enum('devswarm_role.sw_supervisor_mode');
  if (mode === 'off') return false;
  if (mode === 'on') return true;
  return spawn.repoMarked(ah.cfg('devswarm_role.repo_env'));
}

// The real path of the plugin root's parent of `hooks`, which is where a Node hook's `path.join(__dirname, '..')` points.
function dwNodeRoot(root) {
  var hooks = ah.fs.realpath(root + '/' + ah.cfg('devswarm_role.hooks_dir'));
  return hooks === null ? null : ah.path.resolveAbs(hooks + '/..');
}

// The command agents run for the DevSwarm CLI / the mailbox watcher: the engine binary (devswarm_role.engine_bin) plus the verbs.
function dwEngineCmd(key, home) { return text.render(ah.cfg(key), { home: home }); }

// A path as one sh word: bare when it holds only characters sh never treats specially, else in single quotes (nothing inside expands).
function dwShWord(s) { return /^[A-Za-z0-9_\-.\/:@%+=,]+$/.test(s) ? s : "'" + s.split("'").join("'\\''") + "'"; }

// The CLI command the texts name ({cli}): the engine binary (quoted when its path needs it) then the verb.
function dwCliCmd(home) { return dwShWord(dwEngineCmd('devswarm_role.engine_bin', home)) + ' ' + ah.cfg('devswarm_role.engine_verb'); }

// The mailbox watcher command the texts name ({watcher}, armed with `Monitor`): the engine binary (quoted when its path needs it) then the watcher verbs.
function dwWatcherCmd(home) { return dwShWord(dwEngineCmd('devswarm_role.engine_bin', home)) + ' ' + ah.cfg('devswarm_role.watcher_verb'); }

// {home, cli, watcher, bin, verb, wverb}: the commands the texts name (the engine binary, shell-quoted, plus the verbs); null only without
// a usable home or plugin root. The engine writes no launcher file.
function dwLaunchers(root, wantWatcher) {
  var home = dwUsableHome();
  if (home === null || !root) return null;
  return { home: home, cli: dwCliCmd(home), watcher: dwWatcherCmd(home),
    bin: dwEngineCmd('devswarm_role.engine_bin', home), verb: ah.cfg('devswarm_role.engine_verb'), wverb: ah.cfg('devswarm_role.watcher_verb') };
}

// The same commands (kept under this name for the scripts that build on this one).
function dwLaunchersNative(root, wantWatcher) { return dwLaunchers(root, wantWatcher); }

// `dwLaunchers` for the read side of a hook that needs only that the launchers are current.
function dwLaunchersCurrent(root, wantWatcher) {
  var l = dwLaunchers(root, wantWatcher);
  return l === null || (wantWatcher && l.watcher === null) ? null : l;
}

// `wakeCron(env)` of hooks/lib/devswarm-wake.js: the configured schedule when it is exactly the right number of whitespace-separated
// fields made only of cron characters (re-joined with single spaces), else the default.
function dwWakeCron() {
  var dflt = ah.cfg('devswarm_role.sw_wake_cron').default, expr = ah.settings.str('devswarm_role.sw_wake_cron').trim();
  if (expr === '') return dflt;
  var fields = expr.split(/\s+/).filter(function (f) { return f !== ''; }), charset = ah.cfg('devswarm_role.cron_charset');
  if (fields.length !== ah.cfgNum('devswarm_role.cron_fields') || !fields.every(function (f) { return f.split('').every(function (c) { return charset.indexOf(c) >= 0; }); })) return dflt;
  return fields.join(' ');
}

// The Primary seat (primarySeatResult of hooks/devswarm-child-role.js): the seat adopted, or registered for the first time under real
// DevSwarm, and the notices it owes; {notices, id}. A seat the host cannot settle exactly is counted (mesh:seat) and says nothing.
function dwIso(ms) { return new Date(ms).toISOString().replace(/\.\d{3}Z$/, 'Z'); }
function dwSeatNotices(v, adopted, cli, cur) {
  var out = [], r = function (k, a) { return text.render(ah.cfg(k), a); };
  if (!v || v.state === ah.cfg('devswarm_cli.seat_state_na') || v.unsure === true) return out;
  var unknownHolder = ah.cfg('devswarm_role.seat_holder_unknown');
  if (adopted && v.state === 'none') out.push(r('devswarm_role.seat_notice_registered', { id: v.id }));
  else if (adopted) {
    out.push(r('devswarm_role.seat_notice_adopted', { id: v.id, holder: v.holder || ah.cfg('devswarm_role.seat_holder_unclaimed'),
      handover: v.handover ? r('devswarm_role.seat_handover_found', { path: v.handover.path }) : ah.cfg('devswarm_role.seat_handover_none') }));
  } else if (v.state === 'conflict') out.push(r('devswarm_role.seat_notice_conflict', { holder: v.holder, id: v.id, cli: cli }));
  else if (v.state === 'unknown' && v.reason === 'corrupt-descriptor') {
    out.push(r('devswarm_role.seat_notice_corrupt', { id: v.id, path: v.descriptorPath || 'workspaces/' + v.id + '.json', cli: cli }));
  } else if (v.state === 'unknown') out.push(r('devswarm_role.seat_notice_unknown', { holder: v.holder || unknownHolder, cli: cli }));
  if (v.stale) {
    out.push(r('devswarm_role.seat_notice_stale', { current: cur || ah.cfg('devswarm_role.seat_current_session'), other: v.stale.sessionId, until: dwIso(v.stale.activeUntilMs),
      handover: v.handover ? r('devswarm_role.seat_stale_handover', { path: v.handover.path }) : '' }));
  }
  return out;
}

function dwPrimarySeat(p, cli, real) {
  var none = { notices: [], id: null };
  if (!spawn.primary(ah.cfg('devswarm_role.branch_env'))) return none; // no seat adoption without positive Primary evidence
  var sid = jx.isObj(p) && typeof p.session_id === 'string' ? p.session_id : '';
  if (sid === '') return none;
  var cwd = jx.isObj(p) && typeof p.cwd === 'string' && p.cwd !== '' ? p.cwd : hookProc.cwd(p); // Node's own working directory: the stand-in
  if (cwd.charAt(0) !== '/') { ah.unable('devswarm-child-role:relative_cwd'); cwd = hookProc.cwd(p); }
  ah.commit(); // the adoption writes the Primary's descriptor and registry row
  var res = ah.mesh.adoptSeat(cwd, sid, ah.clock.now(), real), v = res.verdict;
  if (res.unsure === true || !v || v.state === ah.cfg('devswarm_cli.seat_state_na')) return none;
  if (res.why) ah.unable('devswarm-child-role:seat_register_deferred');
  if (v.evidence && v.evidence.sessionsDir === false) ah.unable('devswarm-child-role:seat_app_terminals'); // the app's active terminals are not consulted: heartbeat age decides
  if (v.state === 'conflict') {
    var marker = ah.cfg('paths.base_dir') + '/' + ah.cfg('devswarm_prompt.seat_dir') + '/' + sid.replace(/[^A-Za-z0-9_-]/g, '') + '.json';
    ah.state.writeAtomic(marker, JSON.stringify({ holder: v.holder, id: v.id, shown: ah.cfgNum('devswarm_role.seat_marker_shown'), at: Date.now() })); // best effort
  }
  return { notices: dwSeatNotices(v, res.adopted === true, cli, sid), id: v.id || null };
}

// ---- the mailbox cron only while a child workspace is alive (devswarm.wakeCronOnlyWithChild, #709) ----
// A cron tick is a full model turn that re-reads the whole context, whether or not there is mail. With no live child there is nothing to
// hear, so a Primary arms the Monitor wake-watch alone, is ordered to delete a cron it armed earlier when the last child is gone, and is
// asked for the cron back by the wake line at the next live child. The per-session record {deleted, at} says which side it is on.
function dwCronOnlyWithChild() { return ah.settings.bool('devswarm_role.sw_wake_cron_child_only') === true; }
function dwCronCtlRel(sid) {
  return ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_parent.dir_cron_ctl') + '/' + String(sid).replace(/[^A-Za-z0-9_.-]/g, '_') + '.json';
}
// {deleted, at} or null (no record, or one that is not an object).
function dwCronCtlRead(sid) {
  var raw = ah.state.readText(dwCronCtlRel(sid));
  if (raw === null) return null;
  try { var o = JSON.parse(raw); return o && typeof o === 'object' && !Array.isArray(o) ? { deleted: o.deleted === true, at: typeof o.at === 'number' && isFinite(o.at) ? o.at : null } : null; } catch (e) { return null; }
}
function dwCronCtlWrite(sid, rec) {
  try { ah.state.writeAtomic(dwCronCtlRel(sid), JSON.stringify(rec)); } catch (e) { /* best effort: the next turn decides again */ }
}
// A session that starts with no cron (a new one; a cleared or resumed one may keep a cron, jobs live as long as the process) is recorded as cron-less, so it is not ordered to delete a cron it never had.
function dwCronCtlSeed(p) {
  var sid = jx.isObj(p) && typeof p.session_id === 'string' && p.session_id !== '' ? p.session_id : null;
  var src = jx.isObj(p) && typeof p.source === 'string' ? p.source : null;
  if (sid === null || src === null || ah.cfg('devswarm_role.cron_ctl_fresh_sources').indexOf(src) === -1 || dwCronCtlRead(sid) !== null) return;
  ah.commit();
  dwCronCtlWrite(sid, { deleted: true, at: ah.clock.now() });
}

// ---- inbox advisories speak on change or after a cooldown (devswarm.inboxAdvisoryOnChange, #709) ----
// The unread-inbox advisory of a child and of a Primary used to repeat on every prompt while the same mail sat unread. Now it speaks when the
// unread SET (a signature of its message identities, never a count alone) differs from the last one spoken in this session, or when the
// cooldown since that emission has passed. A new unread message always differs, so it speaks at once. The records of every session and kind
// live in ONE store file ({e: {"<kind>:<sid>": {sig, at}}}), capped in entries and pruned by age; the check and the record of an emission are
// one step under the store lock (the same lock helper the spawn reservation uses), so two prompts cannot both speak or overwrite each other.
function dwUnreadStoreRel() { return ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_prompt.unread_seen_file'); }
function dwUnreadStore() {
  var raw = ah.state.readText(dwUnreadStoreRel()), doc = null;
  try { doc = raw === null ? null : JSON.parse(raw); } catch (e) { doc = null; }
  return doc && typeof doc === 'object' && doc.e && typeof doc.e === 'object' && !Array.isArray(doc.e) ? doc.e : {};
}
// true: speak (the emission is recorded in the same step); false: the same unread set was spoken within the cooldown. `kind`: child | own.
function dwUnreadDecide(kind, sid, sig, now) {
  if (!sid || ah.settings.bool('devswarm_prompt.sw_unread_on_change') !== true) return true;
  var lock = null;
  try { lock = ah.state.lock(ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + ah.cfg('devswarm_prompt.unread_seen_lock'), ah.cfg('devswarm_prompt.unread_seen_lock_group')); } catch (e) { lock = null; }
  if (lock === null) return true; // the store cannot be held: speak, record nothing (the next turn decides again)
  try {
    var store = dwUnreadStore(), k = kind + ':' + String(sid), rec = store[k], speak = true;
    if (rec && typeof rec === 'object' && rec.sig === sig && typeof rec.at === 'number' && isFinite(rec.at)) {
      var gap = now - rec.at;
      speak = gap < 0 || gap >= ah.settings.num('devswarm_prompt.set_unread_cooldown_min') * ah.cfgNum('devswarm_prompt.ms_per_minute');
    }
    if (speak) {
      store[k] = { sig: sig, at: now };
      var ttl = ah.cfgNum('devswarm_prompt.unread_seen_ttl_hours') * ah.cfgNum('devswarm_parent.ms_per_hour'), max = ah.cfgNum('devswarm_prompt.unread_seen_max');
      var keys = Object.keys(store).filter(function (x) { var r = store[x]; return r && typeof r === 'object' && typeof r.at === 'number' && isFinite(r.at) && !(now - r.at > ttl); });
      keys.sort(function (x, y) { return store[y].at - store[x].at; }); // newest first
      var kept = {};
      keys.slice(0, max).forEach(function (x) { kept[x] = store[x]; });
      // staged until the reply is delivered (the dispatcher drops it with an answer it discards, e.g. over the CPU budget): the notice that was never delivered is not recorded as shown
      var home = ah.env.get(ah.cfg('env.home')), body = JSON.stringify({ e: kept });
      try { if (!(home && home.charAt(0) === '/' && ah.state.op(home, 'after_reply', dwUnreadStoreRel(), body))) ah.state.writeAtomic(dwUnreadStoreRel(), body); } catch (e) { /* best effort: the next turn speaks again */ }
    }
    return speak;
  } finally { try { ah.state.unlock(lock); } catch (e) { /* the host releases a lock still held when the call ends */ } }
}

function dwChildContext(cli, watcher, agent, id, cron, tickOnly) {
  return dwContext(true, cli, watcher, agent, id, cron, tickOnly);
}

// The directive of a child workspace (`child`) or of a Primary: the same wake text but for the drain command it names.
function dwContext(child, cli, watcher, agent, id, cron, tickOnly) {
  var out = text.render(ah.cfg(child ? 'devswarm_role.msg_base' : 'devswarm_role.msg_base_parent'), { cli: cli });
  if (agent === '') return out;
  if (agent === ah.cfg('devswarm_role.claude_agent')) {
    // a Primary with the cron only while a child is alive arms the Monitor alone (the cron is ordered later, by the wake line)
    if (!child && dwCronOnlyWithChild()) return out + text.render(ah.cfg('devswarm_role.msg_wake_claude_parent_nocron'), { watcher: watcher, expiry: ah.cfg('devswarm_role.msg_expiry_nocron') });
    var expiry = ah.cfg(tickOnly ? 'devswarm_role.msg_expiry_tick' : 'devswarm_role.msg_expiry_inline');
    return out + text.render(ah.cfg(child ? 'devswarm_role.msg_wake_claude' : 'devswarm_role.msg_wake_claude_parent'), { cli: cli, watcher: watcher, id: id, cron: cron, expiry: expiry });
  }
  return out + text.render(ah.cfg(child ? 'devswarm_role.msg_wake_other' : 'devswarm_role.msg_wake_other_parent'), { cli: cli, id: id, agent: agent });
}

function decide(p, opts, event) {
  if (event !== 'SessionStart') return 'allow'; // this script answers SessionStart only
  if (dwJudgeChild()) return 'allow';
  var root = jx.isObj(opts) && typeof opts.plugin_root === 'string' ? opts.plugin_root : ah.env.get(ah.cfg('env.plugin_root'));
  var l = dwLaunchersNative(root, true);
  if (l === null) { ah.unable('devswarm-child-role:no_home_or_root', 'abandoned'); return 'allow'; } // no usable home or plugin root: no launcher can be named
  if (!ah.settings.bool('devswarm_role.sw_child_role') || !dwActive()) return 'allow';
  // the Primary's seat, inbox and wording only on positive Primary evidence: a child AND an unresolved role take the child's side
  var child = !spawn.primary(ah.cfg('devswarm_role.branch_env'));
  var seat = child ? { notices: [], id: null } : dwPrimarySeat(p, l.cli, spawn.repoMarked(ah.cfg('devswarm_role.repo_env')));
  var agentRaw = ah.env.get(ah.cfg('devswarm_role.agent_env')) || '';
  if (/[^\x00-\x7f]/.test(agentRaw)) ah.unable('devswarm-child-role:agent_non_ascii'); // only the ASCII letters are lower-cased: the agent name is matched as given
  var agent = agentRaw.trim().replace(/[A-Z]/g, function (c) { return c.toLowerCase(); });
  var rawId = spawn.harness() === null ? ah.env.get(ah.cfg('devswarm_role.builder_env')) : ah.harness.workspaceId(), extra = ah.cfg('devswarm_role.id_extra_chars');
  var id = rawId !== null && rawId !== '' && rawId.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; }) ? rawId : ah.cfg('devswarm_role.id_placeholder');
  // a Primary names its registered `primary-<hash>` id in the wake commands (the one the store and the watcher key on)
  if (seat.id !== null && /^[A-Za-z0-9._-]+$/.test(seat.id)) id = seat.id;
  var ctx;
  if (agent === ah.cfg('devswarm_role.claude_agent') && sess.wakeWatchLive(l.home, jx.isObj(p) ? p.session_id : null, ah.clock.now())) {
    var cronPart = !child && dwCronOnlyWithChild() ? ah.cfg('devswarm_role.msg_wake_live_nocron') : text.render(ah.cfg('devswarm_role.msg_wake_live_cron'), { cli: l.cli, id: id, cron: dwWakeCron(), child: child ? ah.cfg('devswarm_role.wake_child_flag') : '' });
    ctx = text.render(ah.cfg(child ? 'devswarm_role.msg_base' : 'devswarm_role.msg_base_parent'), { cli: l.cli }) + text.render(ah.cfg('devswarm_role.msg_wake_live'), { cron_part: cronPart });
  } else ctx = dwContext(child, l.cli, l.watcher, agent, id, dwWakeCron(), ah.settings.bool('devswarm_role.sw_rearm'));
  if (!child && agent === ah.cfg('devswarm_role.claude_agent') && dwCronOnlyWithChild()) dwCronCtlSeed(p);
  if (seat.notices.length) ctx = seat.notices.join(ah.cfg('devswarm_role.seat_notice_joiner')) + ah.cfg('devswarm_role.seat_notice_joiner') + ctx;
  return { exact: { code: 0, out: ah.cfg('devswarm_role.out_prefix') + JSON.stringify(ctx) + ah.cfg('devswarm_role.out_suffix') + '\n', err: '' } };
}
